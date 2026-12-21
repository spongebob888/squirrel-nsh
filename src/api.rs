use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, StatusCode};
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::models::{
    ConnectionItem, CustomRuleList, InboundTraffic, LogRecord, MemoryMetrics, OutboundRuntime,
    ProbeResult, RuntimeSnapshot, TokioMetrics,
};

const PATH_SEGMENT_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

fn encode_segment(segment: &str) -> String {
    utf8_percent_encode(segment, PATH_SEGMENT_SET).to_string()
}

/// Normalizes a user-entered API base URL (`http://127.0.0.1:9090` or `http://127.0.0.1:9090/api/v1`)
/// to `http://host:port/api/v1` without trailing slash.
pub fn normalize_api_base(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Enter a ShadowQUIC REST API address (e.g. http://127.0.0.1:9090)".to_owned());
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).map_err(|e| format!("Invalid API URL: {e}"))?;
    if parsed.host_str().is_none() {
        return Err("API URL must include a host".to_owned());
    }
    let clean = with_scheme.trim_end_matches('/');
    if clean.ends_with("/api/v1") {
        Ok(clean.to_owned())
    } else {
        Ok(format!("{clean}/api/v1"))
    }
}

/// Converts an `http://.../api/v1` base URL into `ws://.../api/v1/logs`.
pub fn logs_ws_url(api_base: &str) -> Result<String, String> {
    let base = normalize_api_base(api_base)?;
    if let Some(rest) = base.strip_prefix("http://") {
        Ok(format!("ws://{rest}/logs"))
    } else if let Some(rest) = base.strip_prefix("https://") {
        Ok(format!("wss://{rest}/logs"))
    } else {
        Err("Unsupported API URL scheme".to_owned())
    }
}

/// Monotonic traffic baseline used to calculate exact upload/download throughput deltas.
#[derive(Debug, Clone)]
pub struct TrafficBaseline {
    pub sampled_at: Instant,
    pub total_up: u64,
    pub total_down: u64,
}

async fn http_json(
    method: Method,
    url: &str,
    secret: &str,
    body: Option<String>,
    timeout: Duration,
) -> Result<(StatusCode, Value), String> {
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build_http();
    let payload = body
        .map(|s| Bytes::from(s.into_bytes()))
        .unwrap_or_default();

    let mut builder = Request::builder().method(method).uri(url);
    if !secret.is_empty() {
        builder = builder.header("Authorization", format!("Bearer {secret}"));
    }
    if !payload.is_empty() {
        builder = builder.header("Content-Type", "application/json");
    }
    let req = builder
        .body(Full::new(payload))
        .map_err(|e| format!("Invalid HTTP request: {e}"))?;

    let resp = tokio::time::timeout(timeout, client.request(req))
        .await
        .map_err(|_| "API request timed out".to_owned())?
        .map_err(|e| format!("Connection failed: {e}"))?;

    let status = resp.status();
    let bytes = tokio::time::timeout(timeout, resp.into_body().collect())
        .await
        .map_err(|_| "Reading API response timed out".to_owned())?
        .map_err(|e| format!("Failed reading body: {e}"))?
        .to_bytes();

    if bytes.is_empty() {
        return Ok((status, Value::Null));
    }
    let value: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    Ok((status, value))
}

fn check_api_status(status: StatusCode, value: &Value) -> Result<(), String> {
    if status.is_success() {
        return Ok(());
    }
    if let Some(msg) = value
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        return Err(format!("HTTP {}: {msg}", status.as_u16()));
    }
    Err(format!("HTTP {}", status.as_u16()))
}

#[derive(Deserialize)]
struct OutboundsWrapper {
    #[serde(default)]
    outbounds: Vec<OutboundRuntime>,
}

#[derive(Deserialize)]
struct ConnectionsWrapper {
    #[serde(default)]
    connections: Vec<ConnectionItem>,
}

#[derive(Deserialize)]
struct TrafficWrapper {
    #[serde(default)]
    inbounds: Vec<InboundTraffic>,
}

#[derive(Deserialize)]
struct CustomRulesWrapper {
    #[serde(default)]
    lists: Vec<CustomRuleList>,
}

/// Polls `/outbounds`, `/connections`, `/traffic`, `/tokio_metric`, and `/memory` concurrently.
pub async fn poll_runtime_snapshot(
    api_base: &str,
    secret: &str,
    baseline: &mut Option<TrafficBaseline>,
) -> Result<RuntimeSnapshot, String> {
    let base = normalize_api_base(api_base)?;
    let timeout = Duration::from_secs(3);

    let outbounds_url = format!("{base}/outbounds");
    let conns_url = format!("{base}/connections");
    let traffic_url = format!("{base}/traffic");
    let tokio_url = format!("{base}/tokio_metric");
    let memory_url = format!("{base}/memory");

    let (out_res, conn_res, traf_res, tok_res, mem_res) = tokio::join!(
        http_json(Method::GET, &outbounds_url, secret, None, timeout),
        http_json(Method::GET, &conns_url, secret, None, timeout),
        http_json(Method::GET, &traffic_url, secret, None, timeout),
        http_json(Method::GET, &tokio_url, secret, None, timeout),
        http_json(Method::GET, &memory_url, secret, None, timeout),
    );

    let (out_status, out_val) = out_res?;
    check_api_status(out_status, &out_val)?;
    let outbounds = serde_json::from_value::<OutboundsWrapper>(out_val)
        .map(|w| w.outbounds)
        .unwrap_or_default();

    let connections = match conn_res {
        Ok((st, val)) if st.is_success() => serde_json::from_value::<ConnectionsWrapper>(val)
            .map(|w| w.connections)
            .unwrap_or_default(),
        _ => Vec::new(),
    };

    let inbounds = match traf_res {
        Ok((st, val)) if st.is_success() => serde_json::from_value::<TrafficWrapper>(val)
            .map(|w| w.inbounds)
            .unwrap_or_default(),
        _ => Vec::new(),
    };

    // Optional endpoints: missing `jemalloc` (404/501) or `tokio_metric` never fails the snapshot.
    let tokio = match tok_res {
        Ok((st, val)) if st.is_success() => serde_json::from_value::<TokioMetrics>(val).ok(),
        _ => None,
    };
    let memory = match mem_res {
        Ok((st, val)) if st.is_success() => serde_json::from_value::<MemoryMetrics>(val).ok(),
        _ => None,
    };

    let mut total_tcp_up = 0u64;
    let mut total_tcp_down = 0u64;
    let mut total_udp_up = 0u64;
    let mut total_udp_down = 0u64;
    let mut active_tcp_sessions = 0u64;
    let mut active_udp_sessions = 0u64;

    for ib in &inbounds {
        total_tcp_up = total_tcp_up.saturating_add(ib.tcp_upload_bytes);
        total_tcp_down = total_tcp_down.saturating_add(ib.tcp_download_bytes);
        total_udp_up = total_udp_up.saturating_add(ib.udp_upload_bytes);
        total_udp_down = total_udp_down.saturating_add(ib.udp_download_bytes);
        active_tcp_sessions = active_tcp_sessions.saturating_add(ib.tcp_conns);
        active_udp_sessions = active_udp_sessions.saturating_add(ib.udp_conns);
    }

    let total_up = total_tcp_up.saturating_add(total_udp_up);
    let total_down = total_tcp_down.saturating_add(total_udp_down);
    let now = Instant::now();

    let (upload_bps, download_bps) = match baseline.as_ref() {
        Some(prev) => {
            let dt = now.duration_since(prev.sampled_at).as_secs_f64();
            if dt >= 0.05 && total_up >= prev.total_up && total_down >= prev.total_down {
                (
                    (total_up - prev.total_up) as f64 / dt,
                    (total_down - prev.total_down) as f64 / dt,
                )
            } else {
                // Counter reset or engine restart: establish new baseline without spike.
                (0.0, 0.0)
            }
        }
        None => (0.0, 0.0),
    };

    *baseline = Some(TrafficBaseline {
        sampled_at: now,
        total_up,
        total_down,
    });

    Ok(RuntimeSnapshot {
        connected: true,
        stale: false,
        last_error: None,
        upload_bps,
        download_bps,
        total_tcp_up,
        total_tcp_down,
        total_udp_up,
        total_udp_down,
        active_tcp_sessions,
        active_udp_sessions,
        inbounds,
        outbounds,
        connections,
        tokio,
        memory,
    })
}

/// Switches a selector outbound's active member via `PUT /api/v1/outbounds/{tag}/selection`.
pub async fn select_outbound_member(
    api_base: &str,
    secret: &str,
    selector_tag: &str,
    member_tag: &str,
) -> Result<(), String> {
    let base = normalize_api_base(api_base)?;
    let url = format!(
        "{base}/outbounds/{}/selection",
        encode_segment(selector_tag)
    );
    let body = json!({ "selected": member_tag }).to_string();
    let (status, val) = http_json(
        Method::PUT,
        &url,
        secret,
        Some(body),
        Duration::from_secs(5),
    )
    .await?;
    check_api_status(status, &val)
}

/// Runs an HTTP probe on an outbound via `POST /api/v1/outbounds/{tag}/probe`.
/// Note: ShadowQUIC probes require an `http://` URL returning 2xx without redirects.
pub async fn probe_outbound(
    api_base: &str,
    secret: &str,
    outbound_tag: &str,
    probe_url: &str,
    timeout_ms: u64,
) -> Result<ProbeResult, String> {
    let trimmed = probe_url.trim();
    if !trimmed.starts_with("http://") {
        return Err(
            "ShadowQUIC probes require an http:// URL (HTTPS is not supported by /probe)"
                .to_owned(),
        );
    }
    let base = normalize_api_base(api_base)?;
    let url = format!("{base}/outbounds/{}/probe", encode_segment(outbound_tag));
    let body = json!({
        "url": trimmed,
        "timeout_ms": timeout_ms.clamp(500, 60_000),
    })
    .to_string();

    let (status, val) = http_json(
        Method::POST,
        &url,
        secret,
        Some(body),
        Duration::from_millis(timeout_ms + 2500),
    )
    .await?;

    if (status.is_success()
        || status == StatusCode::BAD_GATEWAY
        || status == StatusCode::GATEWAY_TIMEOUT)
        && let Ok(parsed) = serde_json::from_value::<ProbeResult>(val.clone())
        && !parsed.status.is_empty()
    {
        return Ok(parsed);
    }
    check_api_status(status, &val)?;
    serde_json::from_value::<ProbeResult>(val).map_err(|e| format!("Invalid probe response: {e}"))
}

/// Fetches all rule lists of a `type: custom` router database via `GET /api/v1/databases/{tag}/rules`.
pub async fn fetch_custom_database_rules(
    api_base: &str,
    secret: &str,
    db_tag: &str,
) -> Result<Vec<CustomRuleList>, String> {
    let base = normalize_api_base(api_base)?;
    let url = format!("{base}/databases/{}/rules", encode_segment(db_tag));
    let (status, val) = http_json(Method::GET, &url, secret, None, Duration::from_secs(5)).await?;
    check_api_status(status, &val)?;
    serde_json::from_value::<CustomRulesWrapper>(val)
        .map(|w| w.lists)
        .map_err(|e| e.to_string())
}

/// Adds a rule to a custom database list (creating the list with PUT if missing, or POSTing to `/rules`).
pub async fn add_custom_database_rule(
    api_base: &str,
    secret: &str,
    db_tag: &str,
    list_name: &str,
    rule: &str,
    list_exists: bool,
) -> Result<(), String> {
    let base = normalize_api_base(api_base)?;
    let url = if list_exists {
        format!(
            "{base}/databases/{}/lists/{}/rules",
            encode_segment(db_tag),
            encode_segment(list_name)
        )
    } else {
        format!(
            "{base}/databases/{}/lists/{}",
            encode_segment(db_tag),
            encode_segment(list_name)
        )
    };
    let method = if list_exists {
        Method::POST
    } else {
        Method::PUT
    };
    let body = json!({ "rules": [rule.trim()] }).to_string();
    let (status, val) = http_json(method, &url, secret, Some(body), Duration::from_secs(5)).await?;
    check_api_status(status, &val)
}

/// Removes a rule from a custom database list via `DELETE /api/v1/databases/{tag}/lists/{name}/rules`.
pub async fn remove_custom_database_rule(
    api_base: &str,
    secret: &str,
    db_tag: &str,
    list_name: &str,
    rule: &str,
) -> Result<(), String> {
    let base = normalize_api_base(api_base)?;
    let url = format!(
        "{base}/databases/{}/lists/{}/rules",
        encode_segment(db_tag),
        encode_segment(list_name)
    );
    let body = json!({ "rules": [rule] }).to_string();
    let (status, val) = http_json(
        Method::DELETE,
        &url,
        secret,
        Some(body),
        Duration::from_secs(5),
    )
    .await?;
    check_api_status(status, &val)
}

/// Streams live structured JSON records from `ws://.../api/v1/logs` until `stop_rx` signals true.
pub async fn stream_live_logs(
    api_base: String,
    secret: String,
    mut stop_rx: watch::Receiver<bool>,
    mut on_record: impl FnMut(LogRecord) + Send,
) {
    let Ok(ws_url) = logs_ws_url(&api_base) else {
        return;
    };
    let mut seq = 1u64;

    loop {
        if *stop_rx.borrow() {
            break;
        }
        let Ok(mut req) = ws_url.as_str().into_client_request() else {
            break;
        };
        if !secret.is_empty()
            && let Ok(val) = hyper::header::HeaderValue::from_str(&format!("Bearer {secret}"))
        {
            req.headers_mut().insert("Authorization", val);
        }

        let connect_fut = tokio_tungstenite::connect_async(req);
        let stream_res = tokio::select! {
            _ = stop_rx.changed() => break,
            res = tokio::time::timeout(Duration::from_secs(5), connect_fut) => res,
        };

        let Ok(Ok((mut ws_stream, _))) = stream_res else {
            tokio::select! {
                _ = stop_rx.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
            }
        };

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    let _ = ws_stream.close(None).await;
                    return;
                }
                msg = ws_stream.next() => {
                    match msg {
                        Some(Ok(tungstenite_msg)) => {
                            if let Ok(txt) = tungstenite_msg.into_text()
                                && let Some(record) = parse_ws_log_record(seq, &txt)
                            {
                                seq += 1;
                                on_record(record);
                            }
                        }
                        Some(Err(_)) | None => break,
                    }
                }
            }
        }

        if *stop_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = stop_rx.changed() => break,
            _ = tokio::time::sleep(Duration::from_millis(1200)) => {}
        }
    }
}

/// Parses one JSON message emitted by ShadowQUIC `/api/v1/logs`.
pub fn parse_ws_log_record(seq: u64, raw: &str) -> Option<LogRecord> {
    let val: Value = serde_json::from_str(raw).ok()?;

    // Handle lag notice: `{"event":"api:logs_lagged","dropped":128}`
    if val.get("event").and_then(Value::as_str) == Some("api:logs_lagged") {
        let dropped = val.get("dropped").and_then(Value::as_u64).unwrap_or(0);
        return Some(LogRecord {
            seq,
            timestamp: String::new(),
            level: "WARN".to_owned(),
            target: "shadowquic::api::logs".to_owned(),
            event: "api:logs_lagged".to_owned(),
            message: format!("Stream lagged: {dropped} intermediate trace records were skipped"),
            req_id: None,
            raw_fields: raw.to_owned(),
            spans_summary: String::new(),
        });
    }

    let timestamp = val
        .get("timestamp")
        .and_then(Value::as_str)
        .map(|ts| {
            // Trim RFC3339 date prefix to concise HH:MM:SS.mmm if present
            if let Some((_, time_part)) = ts.split_once('T') {
                time_part.trim_end_matches('Z').to_owned()
            } else {
                ts.to_owned()
            }
        })
        .unwrap_or_default();

    let level = val
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("INFO")
        .to_uppercase();
    let target = val
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("shadowquic")
        .to_owned();
    let event = val
        .get("event")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let fields = val.get("fields");
    let mut message = fields
        .and_then(|f| f.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    // Enrich message with destination/outbound fields if message is concise
    if let Some(obj) = fields.and_then(Value::as_object) {
        let mut extras = Vec::new();
        for key in ["dst", "outbound", "inbound", "addr", "error", "latency_ms"] {
            if let Some(v) = obj.get(key) {
                let rendered = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if !rendered.is_empty() && !message.contains(&rendered) {
                    extras.push(format!("{key}={rendered}"));
                }
            }
        }
        if message.is_empty() {
            message = if !event.is_empty() {
                event.clone()
            } else {
                target.clone()
            };
        }
        if !extras.is_empty() {
            message = format!("{message}  [{}]", extras.join(" "));
        }
    }

    // Extract req_id correlation following ShadowQUIC spec:
    // 1. fields.req_id  2. top-level req_id  3. spans from leaf to root
    let normalize_id = |v: &Value| -> Option<String> {
        match v {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            _ => None,
        }
    };

    let mut req_id = fields
        .and_then(|f| f.get("req_id"))
        .and_then(normalize_id)
        .or_else(|| val.get("req_id").and_then(normalize_id));

    let mut span_parts = Vec::new();
    if let Some(spans) = val.get("spans").and_then(Value::as_array) {
        for sp in spans.iter().rev() {
            if req_id.is_none()
                && let Some(id) = sp
                    .get("fields")
                    .and_then(|f| f.get("req_id"))
                    .and_then(normalize_id)
            {
                req_id = Some(id);
            }
        }
        for sp in spans {
            let name = sp.get("name").and_then(Value::as_str).unwrap_or("span");
            if let Some(f) = sp.get("fields") {
                span_parts.push(format!("{name}{f}"));
            } else {
                span_parts.push(name.to_owned());
            }
        }
    }

    let raw_fields = fields
        .map(|f| serde_json::to_string_pretty(f).unwrap_or_else(|_| f.to_string()))
        .unwrap_or_else(|| "{}".to_owned());

    Some(LogRecord {
        seq,
        timestamp,
        level,
        target,
        event,
        message,
        req_id,
        raw_fields,
        spans_summary: span_parts.join(" → "),
    })
}

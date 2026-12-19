use nsh_core::prelude::SharedString;
use serde::{Deserialize, Serialize};

/// Primary Surge-style sidebar navigation destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavTab {
    Activity,
    Connections,
    Requests,
    Policy,
    Rules,
    Profiles,
    Tools,
}

impl NavTab {
    pub fn title(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Connections => "Clients & Sessions",
            Self::Requests => "Requests & Trace",
            Self::Policy => "Policy Groups",
            Self::Rules => "Rules & DNS",
            Self::Profiles => "Profiles",
            Self::Tools => "Tools & Admin",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Activity => "Real-time throughput, active listeners, and ShadowQUIC runtime telemetry",
            Self::Connections => "Live TCP sessions and UDP associations tracked after routing & fake-IP restoration",
            Self::Requests => "Structured live event stream from /api/v1/logs correlated by request & span",
            Self::Policy => "Outbound policy selectors, HTTP latency probes, and 0-RTT QUIC link quality",
            Self::Rules => "Lua routing script, GeoIP/GeoSite & custom rule databases, and DNS resolvers",
            Self::Profiles => "YAML configuration profiles, remote subscription sync, validation, and editor",
            Self::Tools => "Backend connection mode, remote ShadowQUIC server administration, and settings",
        }
    }
}

/// Surge-style 3-way outbound mode selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OutboundMode {
    #[default]
    RuleBased,
    GlobalProxy,
    Direct,
}

impl OutboundMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::RuleBased => "Rule-Based",
            Self::GlobalProxy => "Global Proxy",
            Self::Direct => "Direct",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::RuleBased => "Rule",
            Self::GlobalProxy => "Proxy",
            Self::Direct => "Direct",
        }
    }
}

/// How Squirrel connects to ShadowQUIC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BackendMode {
    /// Runs `shadowquic::Manager` directly inside this process.
    #[default]
    Embedded,
    /// Attaches to an external `shadowquic` daemon's `/api/v1` REST & WebSocket endpoint.
    ExternalApi,
}

impl BackendMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Embedded => "Embedded Core",
            Self::ExternalApi => "External API",
        }
    }
}

/// Lifecycle state of the ShadowQUIC engine or external API session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EnginePhase {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    Error(String),
}

impl EnginePhase {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Starting | Self::Stopping)
    }

    pub fn status_text(&self) -> SharedString {
        match self {
            Self::Stopped => SharedString::from("Stopped"),
            Self::Starting => SharedString::from("Starting…"),
            Self::Running => SharedString::from("Active"),
            Self::Stopping => SharedString::from("Stopping…"),
            Self::Error(_) => SharedString::from("Error"),
        }
    }
}

/// Appearance preference stored by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Auto",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }
}

/// Saved YAML profile metadata (`profiles.json`, compatible with existing `~/.local/share/dev.squirrel.nsh`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub source_url: String,
}

/// Root document stored in `profiles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileIndex {
    pub selected_id: String,
    pub profiles: Vec<ProfileMeta>,
    #[serde(default = "default_next_id")]
    pub next_id: u32,
    #[serde(default)]
    pub probe_url: Option<String>,
    #[serde(default)]
    pub backend_mode: Option<BackendMode>,
    #[serde(default)]
    pub external_api_url: Option<String>,
    #[serde(default)]
    pub appearance: Option<AppearanceMode>,
}

fn default_next_id() -> u32 {
    4
}

/// Summary extracted statically from a YAML profile so Policy, Rules, and Activity
/// display complete topology even before the engine starts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParsedProfileSummary {
    pub valid: bool,
    pub error: Option<String>,
    pub inbounds: Vec<InboundSummary>,
    pub outbounds: Vec<OutboundSummary>,
    pub dns_servers: Vec<DnsSummary>,
    pub databases: Vec<DatabaseSummary>,
    pub default_outbound: String,
    pub router_lua: Option<String>,
    pub router_path: Option<String>,
    pub rest_api_addr: Option<String>,
    pub rest_api_secret: String,
    pub has_tun: bool,
    pub log_level: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundSummary {
    pub tag: String,
    pub kind: String,
    pub bind_or_detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundSummary {
    pub tag: String,
    pub kind: String,
    pub endpoint: String,
    pub sni: Option<String>,
    pub zero_rtt: Option<bool>,
    pub congestion: Option<String>,
    pub members: Vec<String>,
    pub selected: Option<String>,
    pub username: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsSummary {
    pub tag: String,
    pub kind: String,
    pub bind_addr: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseSummary {
    pub tag: String,
    pub kind: String,
    pub path: String,
}

/// One sample in the rolling 60-tick throughput history.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SpeedSample {
    pub upload_bps: f64,
    pub download_bps: f64,
}

/// Aggregated snapshot polled from ShadowQUIC `/api/v1`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RuntimeSnapshot {
    pub connected: bool,
    pub stale: bool,
    pub last_error: Option<String>,
    pub upload_bps: f64,
    pub download_bps: f64,
    pub total_tcp_up: u64,
    pub total_tcp_down: u64,
    pub total_udp_up: u64,
    pub total_udp_down: u64,
    pub active_tcp_sessions: u64,
    pub active_udp_sessions: u64,
    pub inbounds: Vec<InboundTraffic>,
    pub outbounds: Vec<OutboundRuntime>,
    pub connections: Vec<ConnectionItem>,
    pub tokio: Option<TokioMetrics>,
    pub memory: Option<MemoryMetrics>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct InboundTraffic {
    pub inbound: String,
    #[serde(default)]
    pub tcp_upload_bytes: u64,
    #[serde(default)]
    pub tcp_download_bytes: u64,
    #[serde(default)]
    pub udp_upload_bytes: u64,
    #[serde(default)]
    pub udp_download_bytes: u64,
    #[serde(default)]
    pub tcp_conns: u64,
    #[serde(default)]
    pub udp_conns: u64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct OutboundRuntime {
    pub tag: String,
    #[serde(default)]
    pub selector: Option<SelectorState>,
    #[serde(default)]
    pub quality: Option<OutboundQuality>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SelectorState {
    pub selected: String,
    #[serde(default)]
    pub outbounds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct OutboundQuality {
    #[serde(default)]
    pub sq_conn_stats: Option<QuicConnStats>,
    #[serde(default)]
    pub probe: Option<ProbeResult>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct QuicConnStats {
    #[serde(default)]
    pub uplink: Option<QuicDirectionStats>,
    #[serde(default)]
    pub downlink: Option<QuicDirectionStats>,
    #[serde(default)]
    pub sample_age_ms: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct QuicDirectionStats {
    #[serde(default)]
    pub lost_packets: u64,
    #[serde(default)]
    pub sent_packets: u64,
    #[serde(default)]
    pub rtt: u64,
    #[serde(default)]
    pub current_mtu: u64,
}

impl QuicDirectionStats {
    pub fn loss_percent(&self) -> f64 {
        if self.sent_packets == 0 {
            0.0
        } else {
            (self.lost_packets as f64 / self.sent_packets as f64) * 100.0
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct ProbeResult {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub measured_at: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct SnifferInfo {
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct ConnectionItem {
    pub id: serde_json::Value,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub inbound: Option<String>,
    #[serde(default)]
    pub outbound: Option<String>,
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub dst_ip: Option<String>,
    #[serde(default)]
    pub dst_domain: Option<String>,
    #[serde(default)]
    pub dst_port: Option<u16>,
    #[serde(default)]
    pub upload_bytes: Option<u64>,
    #[serde(default)]
    pub download_bytes: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub first_response_ms: Option<u64>,
    #[serde(default)]
    pub half_closed: bool,
    #[serde(default)]
    pub sniffer: Option<SnifferInfo>,
}

impl ConnectionItem {
    pub fn id_key(&self) -> String {
        match &self.id {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }

    pub fn display_destination(&self) -> String {
        let port = self
            .dst_port
            .map(|p| format!(":{p}"))
            .unwrap_or_default();
        if let Some(domain) = self.dst_domain.as_deref().filter(|d| !d.is_empty()) {
            if let Some(ip) = self.dst_ip.as_deref().filter(|i| !i.is_empty()) {
                format!("{domain} ({ip}){port}")
            } else {
                format!("{domain}{port}")
            }
        } else if let Some(sniff) = self
            .sniffer
            .as_ref()
            .and_then(|s| s.domain.as_deref())
            .filter(|d| !d.is_empty())
        {
            let ip = self.dst_ip.as_deref().unwrap_or("?");
            format!("{sniff} [{ip}]{port}")
        } else if let Some(ip) = self.dst_ip.as_deref().filter(|i| !i.is_empty()) {
            format!("{ip}{port}")
        } else {
            format!("unknown{port}")
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.upload_bytes.unwrap_or(0) + self.download_bytes.unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct TokioMetrics {
    pub num_workers: usize,
    pub num_alive_tasks: usize,
    pub global_queue_depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct MemoryMetrics {
    #[serde(default)]
    pub allocator: String,
    #[serde(default)]
    pub allocated_bytes: u64,
    #[serde(default)]
    pub active_bytes: u64,
    #[serde(default)]
    pub resident_bytes: u64,
}

/// Custom router database list fetched from `/api/v1/databases/{tag}/rules`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct CustomRuleList {
    pub name: String,
    #[serde(default)]
    pub rules: Vec<String>,
}

/// Structured live event from `/api/v1/logs` or local engine lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    pub seq: u64,
    pub timestamp: String,
    pub level: String,
    pub target: String,
    pub event: String,
    pub message: String,
    pub req_id: Option<String>,
    pub raw_fields: String,
    pub spans_summary: String,
}

impl LogRecord {
    pub fn to_jsonl(&self) -> String {
        serde_json::json!({
            "seq": self.seq,
            "timestamp": self.timestamp,
            "level": self.level,
            "target": self.target,
            "event": self.event,
            "message": self.message,
            "req_id": self.req_id,
            "fields": self.raw_fields,
            "spans": self.spans_summary,
        })
        .to_string()
    }
}

/// Remote ShadowQUIC / SunnyQUIC admin outbound candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminOutboundCandidate {
    pub tag: String,
    pub protocol: String,
    pub username: String,
    pub is_admin: bool,
}

/// User traffic stats from remote ShadowQUIC server admin API.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RemoteUserStatRow {
    pub username: String,
    pub conn_num: u64,
    pub tcp_conns: u64,
    pub udp_conns: u64,
    pub tcp_sent: u64,
    pub tcp_recv: u64,
    pub udp_sent: u64,
    pub udp_recv: u64,
}

/// Human-readable byte formatter (`0 B`, `14.2 KB`, `3.85 MB`, `1.20 GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Human-readable throughput formatter (`0 B/s`, `42.5 KB/s`, `12.4 MB/s`).
pub fn format_rate(bps: f64) -> String {
    if !bps.is_finite() || bps <= 1.0 {
        return "0 B/s".to_owned();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bps >= GB {
        format!("{:.2} GB/s", bps / GB)
    } else if bps >= MB {
        format!("{:.2} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.1} KB/s", bps / KB)
    } else {
        format!("{:.0} B/s", bps)
    }
}

/// Human-readable duration formatter (`850 ms`, `14.2 s`, `3m 12s`, `1h 04m`).
pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else if ms < 3_600_000 {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1000;
        format!("{mins}m {secs:02}s")
    } else {
        let hours = ms / 3_600_000;
        let mins = (ms % 3_600_000) / 60_000;
        format!("{hours}h {mins:02}m")
    }
}

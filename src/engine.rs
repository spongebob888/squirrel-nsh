use std::{
    path::Path,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use tokio::{runtime::Runtime, sync::oneshot, task::JoinHandle};
use tracing_subscriber::prelude::*;

use crate::{
    profiles::prepare_runtime_config_with_tun,
    tun_route::{TunRouteHandle, TunRoutingStatus},
};

/// Information about a running embedded ShadowQUIC core instance.
#[derive(Debug, Clone)]
pub struct RunningCoreInfo {
    pub api_base_url: Option<String>,
    pub api_secret: String,
    pub tun_routing: Option<TunRoutingStatus>,
}

struct EmbeddedSession {
    runtime: Runtime,
    stop_tx: oneshot::Sender<()>,
    task: JoinHandle<Result<(), String>>,
    tun_routes: Option<TunRouteHandle>,
    info: RunningCoreInfo,
}

static EMBEDDED_CORE: Mutex<Option<EmbeddedSession>> = Mutex::new(None);
static TRACING_INIT: OnceLock<()> = OnceLock::new();

/// Ensures `shadowquic::api::logs::LogLayer` is installed on the global tracing registry
/// so `/api/v1/logs` WebSocket clients receive structured trace events.
pub fn init_tracing_log_layer() {
    TRACING_INIT.get_or_init(|| {
        let _ = tracing_subscriber::registry()
            .with(
                shadowquic::api::logs::LogLayer.with_filter(shadowquic::api::logs::trace_filter()),
            )
            .try_init();
    });
}

/// Starts the embedded ShadowQUIC `Manager` with automatic TUN OS routing enabled.
pub fn start_embedded_core(yaml: &str, private_root: &Path) -> Result<RunningCoreInfo, String> {
    start_embedded_core_with_options(yaml, private_root, true)
}

/// Starts the embedded ShadowQUIC `Manager` in its own multi-thread Tokio runtime,
/// optionally installing Linux policy routing rules for a configured `type: tun` inbound.
pub fn start_embedded_core_with_options(
    yaml: &str,
    private_root: &Path,
    enable_tun_routing: bool,
) -> Result<RunningCoreInfo, String> {
    init_tracing_log_layer();

    let mut guard = EMBEDDED_CORE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = guard.as_ref() {
        if !existing.task.is_finished() {
            return Err("Embedded ShadowQUIC core is already running".to_owned());
        }
        // Clean up finished stale session before starting anew.
        if let Some(old) = guard.take() {
            if let Some(routes) = old.tun_routes {
                routes.teardown();
            }
            old.runtime.shutdown_timeout(Duration::from_millis(500));
        }
    }

    let prepared = prepare_runtime_config_with_tun(yaml, private_root, enable_tun_routing)?;
    let cfg = prepared.config;
    let api_endpoint = prepared.api_endpoint;
    let tun_plan = prepared.tun_plan;

    let has_tun_inbound = cfg
        .inbounds
        .iter()
        .any(|ib| matches!(ib, shadowquic::config::InboundCfg::Tun(_)));
    if has_tun_inbound {
        crate::wintun_bundle::ensure_wintun_ready(private_root)
            .map_err(|err| enhance_startup_error(&err))?;
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("shadowquic-core")
        .enable_all()
        .build()
        .map_err(|e| format!("Failed to create Tokio runtime: {e}"))?;

    let manager = match runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), cfg.build_manager())
            .await
            .map_err(|_| "ShadowQUIC manager startup timed out after 20s".to_owned())?
            .map_err(|e| format!("ShadowQUIC startup error: {e}"))
    }) {
        Ok(mgr) => mgr,
        Err(err) => {
            runtime.shutdown_timeout(Duration::from_millis(500));
            return Err(enhance_startup_error(&err));
        }
    };

    // Install OS policy routes once the TUN device has been created by `build_manager()`.
    let (tun_routes, tun_routing_status) = if let Some(ref plan) = tun_plan {
        match TunRouteHandle::install(plan) {
            Ok((handle, status)) => (Some(handle), Some(status)),
            Err(err) => {
                drop(manager);
                runtime.shutdown_timeout(Duration::from_millis(500));
                return Err(enhance_startup_error(&err));
            }
        }
    } else {
        (None, None)
    };

    let info = RunningCoreInfo {
        api_base_url: api_endpoint.as_ref().map(|(u, _)| u.clone()),
        api_secret: api_endpoint.map(|(_, s)| s).unwrap_or_default(),
        tun_routing: tun_routing_status,
    };

    let task_tun_routes = tun_routes.clone();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let task = runtime.spawn(async move {
        tracing::info!(target: "shadowquic::squirrel", "Embedded ShadowQUIC manager started");
        let res = manager
            .run_until(async {
                let _ = stop_rx.await;
            })
            .await
            .map_err(|e| e.to_string());
        if let Some(routes) = task_tun_routes {
            routes.teardown();
        }
        if let Err(ref error) = res {
            tracing::error!(target: "shadowquic::squirrel", %error, "ShadowQUIC manager exited with error");
        } else {
            tracing::info!(target: "shadowquic::squirrel", "Embedded ShadowQUIC manager stopped");
        }
        res
    });

    // Brief health check (80ms) to catch immediate listener bind failures in `run_until`.
    std::thread::sleep(Duration::from_millis(80));
    if task.is_finished() {
        if let Some(routes) = tun_routes {
            routes.teardown();
        }
        let outcome = runtime.block_on(task);
        runtime.shutdown_timeout(Duration::from_millis(500));
        return match outcome {
            Ok(Err(e)) => Err(enhance_startup_error(&e)),
            Err(join_err) => Err(format!("ShadowQUIC task panicked: {join_err}")),
            Ok(Ok(())) => Err("ShadowQUIC exited immediately (no active listeners)".to_owned()),
        };
    }

    let ret = info.clone();
    *guard = Some(EmbeddedSession {
        runtime,
        stop_tx,
        task,
        tun_routes,
        info,
    });
    Ok(ret)
}

fn enhance_startup_error(raw: &str) -> String {
    let lower = raw.to_lowercase();
    if cfg!(target_os = "windows")
        && (lower.contains("access is denied")
            || lower.contains("error_access_denied")
            || lower.contains("os error 5")
            || lower.contains("privilege")
            || lower.contains("wintun"))
        && (lower.contains("tun")
            || lower.contains("wintun")
            || lower.contains("route")
            || lower.contains("ipforward")
            || lower.contains("ipinterface")
            || lower.contains("adapter"))
    {
        format!(
            "{raw} — Windows Wintun & TUN routing require Administrator privileges (right-click Squirrel and choose 'Run as administrator'), or disable TUN Route in Tools / switch to a Mixed/SOCKS profile."
        )
    } else if cfg!(target_os = "macos")
        && (lower.contains("operation not permitted")
            || lower.contains("permission denied")
            || lower.contains("privilege")
            || lower.contains("must be run as root"))
        && (lower.contains("tun")
            || lower.contains("utun")
            || lower.contains("route")
            || lower.contains("networksetup")
            || lower.contains("dns")
            || lower.contains("ioctl"))
    {
        format!(
            "{raw} — macOS utun & system routing require root privileges (launch with sudo), or disable TUN Route in Tools / switch to a Mixed/SOCKS profile."
        )
    } else if (lower.contains("operation not permitted") || lower.contains("permission denied"))
        && (lower.contains("tun")
            || lower.contains("net_admin")
            || lower.contains("ioctl")
            || lower.contains("netlink")
            || lower.contains("policy rule")
            || lower.contains("route")
            || lower.contains("mark"))
    {
        format!(
            "{raw} — Linux TUN & policy routing require CAP_NET_ADMIN (run with sudo or `sudo setcap cap_net_admin+ep <binary>`), or disable TUN Route in Tools / switch to a Mixed/SOCKS profile."
        )
    } else if lower.contains("address already in use")
        || lower.contains("only one usage of each socket address")
    {
        format!(
            "{raw} — A configured inbound or REST API port (e.g. 1089 or 9090) is already bound by another process."
        )
    } else {
        raw.to_owned()
    }
}

/// Stops the running embedded ShadowQUIC instance cleanly, removing any installed TUN routes first.
pub fn stop_embedded_core() -> Result<(), String> {
    let session = EMBEDDED_CORE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    if let Some(EmbeddedSession {
        runtime,
        stop_tx,
        mut task,
        tun_routes,
        ..
    }) = session
    {
        // Tear down OS routes before stopping the TUN device so host routing recovers immediately.
        if let Some(routes) = tun_routes {
            routes.teardown();
        }
        let _ = stop_tx.send(());
        runtime.block_on(async {
            if tokio::time::timeout(Duration::from_secs(3), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        });
        runtime.shutdown_timeout(Duration::from_secs(1));
    }
    Ok(())
}

/// Checks whether the embedded core is still alive; if it exited unexpectedly, returns its error.
pub fn check_embedded_health() -> Result<Option<RunningCoreInfo>, String> {
    let mut guard = EMBEDDED_CORE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(session) = guard.as_ref() else {
        return Ok(None);
    };
    if !session.task.is_finished() {
        return Ok(Some(session.info.clone()));
    }
    if let Some(finished) = guard.take() {
        if let Some(routes) = finished.tun_routes {
            routes.teardown();
        }
        let res = finished.runtime.block_on(finished.task);
        finished
            .runtime
            .shutdown_timeout(Duration::from_millis(500));
        match res {
            Ok(Err(e)) => return Err(enhance_startup_error(&e)),
            Err(e) => return Err(format!("Core runtime error: {e}")),
            Ok(Ok(())) => return Ok(None),
        }
    }
    Ok(None)
}

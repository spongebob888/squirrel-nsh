//! Automatic OS system proxy management for `type: mixed` and `type: socks` inbounds.
//!
//! When enabled, Squirrel configures the host operating system's desktop proxy settings
//! to point at the profile's local proxy listener (preferring `type: mixed` for combined
//! HTTP/HTTPS + SOCKS5 support, falling back to `type: socks` for SOCKS5-only profiles)
//! and restores the exact previous OS settings on clean stop, toggle-off, core crash,
//! window close, or `Drop`.
//!
//! - **Linux**: configures GNOME/GTK desktops via `gsettings` (`org.gnome.system.proxy`)
//!   or KDE Plasma via `kwriteconfig6`/`kwriteconfig5` (`kioslaverc`).
//! - **macOS**: configures the active network service's HTTP, HTTPS, SOCKS, and bypass
//!   domains via `/usr/sbin/networksetup`.
//! - **Windows**: updates `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`
//!   (`ProxyEnable`, `ProxyServer`, `ProxyOverride`) and broadcasts the change via WinINET
//!   `InternetSetOptionW` (no Administrator privilege required).

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::profiles::loopback_client_addr;

const DEFAULT_BYPASS_ENTRIES: &[&str] = &[
    "localhost",
    "127.0.0.0/8",
    "::1",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "*.local",
];

fn default_true() -> bool {
    true
}

/// Optional Squirrel-specific `system-proxy:` YAML section.
/// Stripped before passing the YAML document to `shadowquic::config::Config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SystemProxyConfig {
    /// Allow automatic OS system proxy setup for this profile (when Tools -> System Proxy is Auto).
    #[serde(default = "default_true")]
    pub enable: bool,
    /// Additional bypass hostnames / CIDRs appended to the default local bypass list.
    #[serde(default)]
    pub bypass: Vec<String>,
}

impl Default for SystemProxyConfig {
    fn default() -> Self {
        Self {
            enable: true,
            bypass: Vec::new(),
        }
    }
}

impl SystemProxyConfig {
    pub fn validate(&self) -> Result<(), String> {
        for entry in &self.bypass {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                return Err("system-proxy.bypass entries must not be empty".to_owned());
            }
            if trimmed.contains(['\n', '\r', '\0']) {
                return Err(format!(
                    "system-proxy.bypass entry '{trimmed}' must be single-line"
                ));
            }
        }
        Ok(())
    }
}

/// Static summary of the profile's system-proxy target inbound for UI display before startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemProxySummary {
    pub enabled: bool,
    pub inbound_tag: String,
    pub inbound_kind: String,
    pub http_addr: Option<String>,
    pub socks_addr: Option<String>,
}

impl SystemProxySummary {
    pub fn endpoint_label(&self) -> String {
        match (&self.http_addr, &self.socks_addr) {
            (Some(http), Some(_)) => format!("HTTP/SOCKS {http}"),
            (Some(http), None) => format!("HTTP {http}"),
            (None, Some(socks)) => format!("SOCKS {socks}"),
            (None, None) => "none".to_owned(),
        }
    }
}

/// Concrete, validated OS system-proxy plan derived from a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemProxyPlan {
    pub inbound_tag: String,
    pub inbound_kind: String,
    pub http: Option<SocketAddr>,
    pub socks: Option<SocketAddr>,
    pub bypass: Vec<String>,
}

/// Live OS system-proxy state reported after installation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemProxyStatus {
    pub active: bool,
    pub inbound_tag: String,
    pub backend: String,
    pub http_addr: Option<String>,
    pub socks_addr: Option<String>,
    pub warning: Option<String>,
}

impl SystemProxyStatus {
    pub fn summary_line(&self) -> String {
        let ep = match (&self.http_addr, &self.socks_addr) {
            (Some(http), Some(_)) => format!("HTTP/SOCKS {http}"),
            (Some(http), None) => format!("HTTP {http}"),
            (None, Some(socks)) => format!("SOCKS {socks}"),
            (None, None) => "disabled".to_owned(),
        };
        if self.backend.is_empty() {
            ep
        } else {
            format!("{} · {}", self.backend, ep)
        }
    }
}

/// Extracts and removes the optional Squirrel-specific `system-proxy:` section from a YAML root.
pub fn extract_system_proxy_config(
    root: &mut serde_json::Map<String, Value>,
) -> Result<SystemProxyConfig, String> {
    let Some(raw) = root.remove("system-proxy") else {
        return Ok(SystemProxyConfig::default());
    };
    let cfg: SystemProxyConfig = serde_json::from_value(raw)
        .map_err(|e| format!("Invalid system-proxy configuration: {e}"))?;
    cfg.validate()?;
    Ok(cfg)
}

/// Builds a static UI summary of the profile's system-proxy target inbound (if any).
pub fn summarize_system_proxy(doc: &Value) -> Option<SystemProxySummary> {
    let cfg = doc
        .get("system-proxy")
        .and_then(|v| serde_json::from_value::<SystemProxyConfig>(v.clone()).ok())
        .unwrap_or_default();
    let plan = build_system_proxy_plan(doc, &cfg)?;
    Some(SystemProxySummary {
        enabled: cfg.enable,
        inbound_tag: plan.inbound_tag,
        inbound_kind: plan.inbound_kind,
        http_addr: plan.http.map(|a| a.to_string()),
        socks_addr: plan.socks.map(|a| a.to_string()),
    })
}

/// Resolves the best local proxy inbound (`mixed` preferred over `socks`) and builds a `SystemProxyPlan`.
pub fn build_system_proxy_plan(doc: &Value, cfg: &SystemProxyConfig) -> Option<SystemProxyPlan> {
    let inbounds: Vec<&Value> = if let Some(arr) = doc.get("inbounds").and_then(Value::as_array) {
        arr.iter().collect()
    } else if let Some(single) = doc.get("inbound") {
        vec![single]
    } else {
        Vec::new()
    };

    let mut chosen_mixed: Option<(String, SocketAddr)> = None;
    let mut chosen_socks: Option<(String, SocketAddr)> = None;

    for item in inbounds {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(raw_addr) = item.get("bind-addr").and_then(Value::as_str) else {
            continue;
        };
        let Ok(parsed_addr) = raw_addr.parse::<SocketAddr>() else {
            continue;
        };
        if parsed_addr.port() == 0 {
            continue;
        }
        let client_addr = system_proxy_client_addr(parsed_addr);
        let tag = item
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or(kind)
            .to_owned();

        if kind == "mixed" && chosen_mixed.is_none() {
            chosen_mixed = Some((tag, client_addr));
        } else if kind == "socks" && chosen_socks.is_none() {
            chosen_socks = Some((tag, client_addr));
        }
    }

    let (inbound_tag, inbound_kind, http, socks) = if let Some((tag, addr)) = chosen_mixed {
        (tag, "mixed".to_owned(), Some(addr), Some(addr))
    } else if let Some((tag, addr)) = chosen_socks {
        (tag, "socks".to_owned(), None, Some(addr))
    } else {
        return None;
    };

    let mut bypass: Vec<String> = DEFAULT_BYPASS_ENTRIES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    for raw in &cfg.bypass {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !bypass.iter().any(|b| b.eq_ignore_ascii_case(trimmed)) {
            bypass.push(trimmed.to_owned());
        }
    }

    Some(SystemProxyPlan {
        inbound_tag,
        inbound_kind,
        http,
        socks,
        bypass,
    })
}

/// Normalizes a listener `SocketAddr` into a local client-reachable address for OS proxy settings.
/// Wildcard IPv4 (`0.0.0.0`) becomes `127.0.0.1`; wildcard IPv6 (`[::]`) uses `127.0.0.1` as well
/// because dual-stack `[::]:port` listeners accept IPv4 loopback and OS proxy dialogs (GNOME, macOS,
/// WinINET) handle IPv4 `127.0.0.1` far more reliably than `::1`.
fn system_proxy_client_addr(addr: SocketAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        return SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port());
    }
    loopback_client_addr(addr)
}

/// Shared, idempotent handle owning installed OS system proxy settings.
/// Calling `teardown()` or dropping the last handle restores the prior OS proxy configuration.
#[derive(Clone)]
pub struct SystemProxyHandle {
    inner: Arc<Mutex<Option<PlatformProxyGuard>>>,
}

impl SystemProxyHandle {
    /// Installs OS system proxy settings for the given plan.
    pub fn install(plan: &SystemProxyPlan) -> Result<(Self, SystemProxyStatus), String> {
        let (guard, status) = PlatformProxyGuard::install(plan)?;
        Ok((
            Self {
                inner: Arc::new(Mutex::new(Some(guard))),
            },
            status,
        ))
    }

    /// Idempotently restores previous OS system proxy settings.
    pub fn teardown(&self) {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(mut g) = guard {
            g.cleanup();
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn format_gsettings_ignore_hosts(bypass: &[String]) -> String {
    let items: Vec<String> = bypass
        .iter()
        .map(|s| format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")))
        .collect();
    format!("[{}]", items.join(", "))
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct MacProxyState {
    enabled: bool,
    server: String,
    port: u16,
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_proxy_state(output: &str) -> MacProxyState {
    let mut state = MacProxyState::default();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("Enabled:") {
            state.enabled = val.trim().eq_ignore_ascii_case("yes");
        } else if let Some(val) = trimmed.strip_prefix("Server:") {
            state.server = val.trim().to_owned();
        } else if let Some(val) = trimmed.strip_prefix("Port:") {
            state.port = val.trim().parse::<u16>().unwrap_or(0);
        }
    }
    state
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_bypass_domains(output: &str) -> Vec<String> {
    if output.contains("There aren't any bypass domains") {
        return Vec::new();
    }
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_enabled_services(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with("An asterisk") && !line.starts_with('*')
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(any(target_os = "windows", test))]
fn format_windows_proxy_server(plan: &SystemProxyPlan) -> Option<String> {
    if let Some(http) = plan.http {
        Some(http.to_string())
    } else {
        plan.socks.map(|socks| format!("socks={socks}"))
    }
}

#[cfg(any(target_os = "windows", test))]
fn format_windows_proxy_override(bypass: &[String]) -> String {
    let mut entries: Vec<String> = Vec::new();
    for raw in bypass {
        let mapped = match raw.as_str() {
            "127.0.0.0/8" => "127.*".to_owned(),
            "10.0.0.0/8" => "10.*".to_owned(),
            "172.16.0.0/12" => "172.16.*".to_owned(),
            "192.168.0.0/16" => "192.168.*".to_owned(),
            "169.254.0.0/16" => "169.254.*".to_owned(),
            other => other.to_owned(),
        };
        if !entries.iter().any(|e| e.eq_ignore_ascii_case(&mapped)) {
            entries.push(mapped);
        }
    }
    if !entries.iter().any(|e| e.eq_ignore_ascii_case("<local>")) {
        entries.push("<local>".to_owned());
    }
    entries.join(";")
}

#[cfg(target_os = "linux")]
mod platform {
    use std::process::Command;

    use super::{SystemProxyPlan, SystemProxyStatus, format_gsettings_ignore_hosts};

    enum LinuxBackend {
        Gsettings {
            saved: Vec<(&'static str, &'static str, String)>,
        },
        Kde {
            write_bin: &'static str,
            saved: Vec<(&'static str, String)>,
        },
        None,
    }

    pub struct PlatformProxyGuard {
        backend: LinuxBackend,
        cleaned: bool,
    }

    impl Drop for PlatformProxyGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    fn gsettings_get(schema: &str, key: &str) -> Option<String> {
        let out = Command::new("gsettings")
            .args(["get", schema, key])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<(), String> {
        let out = Command::new("gsettings")
            .args(["set", schema, key, value])
            .output()
            .map_err(|e| format!("Failed executing gsettings: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            Err(format!("gsettings set {schema} {key} failed: {stderr}"))
        }
    }

    fn detect_kde_tools() -> Option<(&'static str, &'static str)> {
        for (read_bin, write_bin) in [
            ("kreadconfig6", "kwriteconfig6"),
            ("kreadconfig5", "kwriteconfig5"),
        ] {
            if Command::new(write_bin).arg("--version").output().is_ok() {
                return Some((read_bin, write_bin));
            }
        }
        None
    }

    fn kde_read(read_bin: &str, key: &str) -> String {
        Command::new(read_bin)
            .args([
                "--file",
                "kioslaverc",
                "--group",
                "Proxy Settings",
                "--key",
                key,
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    }

    fn kde_write(write_bin: &str, key: &str, value: &str) -> Result<(), String> {
        let out = Command::new(write_bin)
            .args([
                "--file",
                "kioslaverc",
                "--group",
                "Proxy Settings",
                "--key",
                key,
                value,
            ])
            .output()
            .map_err(|e| format!("Failed executing {write_bin}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            Err(format!("{write_bin} {key} failed: {stderr}"))
        }
    }

    fn notify_kde_kio() {
        let _ = Command::new("dbus-send")
            .args([
                "--type=signal",
                "/KIO/Scheduler",
                "org.kde.KIO.Scheduler.reparseSlaveConfiguration",
                "string:",
            ])
            .status();
    }

    fn prefer_kde() -> bool {
        std::env::var("XDG_CURRENT_DESKTOP")
            .map(|v| v.to_uppercase().contains("KDE"))
            .unwrap_or(false)
    }

    fn install_gsettings(
        plan: &SystemProxyPlan,
    ) -> Result<(PlatformProxyGuard, SystemProxyStatus), String> {
        const KEYS: &[(&str, &str)] = &[
            ("org.gnome.system.proxy", "mode"),
            ("org.gnome.system.proxy", "ignore-hosts"),
            ("org.gnome.system.proxy.http", "host"),
            ("org.gnome.system.proxy.http", "port"),
            ("org.gnome.system.proxy.https", "host"),
            ("org.gnome.system.proxy.https", "port"),
            ("org.gnome.system.proxy.socks", "host"),
            ("org.gnome.system.proxy.socks", "port"),
        ];

        let mut saved = Vec::with_capacity(KEYS.len());
        for &(schema, key) in KEYS {
            if let Some(val) = gsettings_get(schema, key) {
                saved.push((schema, key, val));
            }
        }

        let mut guard = PlatformProxyGuard {
            backend: LinuxBackend::Gsettings { saved },
            cleaned: false,
        };

        let apply = (|| -> Result<(), String> {
            if let Some(http) = plan.http {
                let host = http.ip().to_string();
                let port = http.port().to_string();
                gsettings_set("org.gnome.system.proxy.http", "host", &host)?;
                gsettings_set("org.gnome.system.proxy.http", "port", &port)?;
                gsettings_set("org.gnome.system.proxy.https", "host", &host)?;
                gsettings_set("org.gnome.system.proxy.https", "port", &port)?;
            }
            if let Some(socks) = plan.socks {
                let host = socks.ip().to_string();
                let port = socks.port().to_string();
                gsettings_set("org.gnome.system.proxy.socks", "host", &host)?;
                gsettings_set("org.gnome.system.proxy.socks", "port", &port)?;
            }
            let ignore = format_gsettings_ignore_hosts(&plan.bypass);
            gsettings_set("org.gnome.system.proxy", "ignore-hosts", &ignore)?;
            gsettings_set("org.gnome.system.proxy", "mode", "'manual'")?;
            Ok(())
        })();

        if let Err(err) = apply {
            guard.cleanup();
            return Err(err);
        }

        let status = SystemProxyStatus {
            active: true,
            inbound_tag: plan.inbound_tag.clone(),
            backend: "GNOME".to_owned(),
            http_addr: plan.http.map(|a| a.to_string()),
            socks_addr: plan.socks.map(|a| a.to_string()),
            warning: None,
        };
        tracing::info!(
            target: "squirrel::sys_proxy",
            backend = "GNOME",
            http = ?status.http_addr,
            socks = ?status.socks_addr,
            "Installed Linux system proxy"
        );
        Ok((guard, status))
    }

    fn install_kde(
        plan: &SystemProxyPlan,
        read_bin: &'static str,
        write_bin: &'static str,
    ) -> Result<(PlatformProxyGuard, SystemProxyStatus), String> {
        const KEYS: &[&str] = &[
            "ProxyType",
            "httpProxy",
            "httpsProxy",
            "socksProxy",
            "NoProxyFor",
        ];
        let saved: Vec<(&'static str, String)> =
            KEYS.iter().map(|&k| (k, kde_read(read_bin, k))).collect();

        let mut guard = PlatformProxyGuard {
            backend: LinuxBackend::Kde { write_bin, saved },
            cleaned: false,
        };

        let apply = (|| -> Result<(), String> {
            if let Some(http) = plan.http {
                let val = format!("http://{} {}", http.ip(), http.port());
                kde_write(write_bin, "httpProxy", &val)?;
                kde_write(write_bin, "httpsProxy", &val)?;
            }
            if let Some(socks) = plan.socks {
                let val = format!("socks://{} {}", socks.ip(), socks.port());
                kde_write(write_bin, "socksProxy", &val)?;
            }
            kde_write(write_bin, "NoProxyFor", &plan.bypass.join(","))?;
            kde_write(write_bin, "ProxyType", "1")?;
            notify_kde_kio();
            Ok(())
        })();

        if let Err(err) = apply {
            guard.cleanup();
            return Err(err);
        }

        let status = SystemProxyStatus {
            active: true,
            inbound_tag: plan.inbound_tag.clone(),
            backend: "KDE".to_owned(),
            http_addr: plan.http.map(|a| a.to_string()),
            socks_addr: plan.socks.map(|a| a.to_string()),
            warning: None,
        };
        tracing::info!(
            target: "squirrel::sys_proxy",
            backend = "KDE",
            http = ?status.http_addr,
            socks = ?status.socks_addr,
            "Installed Linux system proxy"
        );
        Ok((guard, status))
    }

    impl PlatformProxyGuard {
        pub fn install(plan: &SystemProxyPlan) -> Result<(Self, SystemProxyStatus), String> {
            let has_gsettings = gsettings_get("org.gnome.system.proxy", "mode").is_some();
            let kde_tools = detect_kde_tools();

            if prefer_kde()
                && let Some((read_bin, write_bin)) = kde_tools
            {
                return install_kde(plan, read_bin, write_bin);
            }
            if has_gsettings {
                return install_gsettings(plan);
            }
            if let Some((read_bin, write_bin)) = kde_tools {
                return install_kde(plan, read_bin, write_bin);
            }

            Ok((
                Self {
                    backend: LinuxBackend::None,
                    cleaned: true,
                },
                SystemProxyStatus {
                    active: false,
                    inbound_tag: plan.inbound_tag.clone(),
                    backend: "Unavailable".to_owned(),
                    http_addr: plan.http.map(|a| a.to_string()),
                    socks_addr: plan.socks.map(|a| a.to_string()),
                    warning: Some(
                        "No supported Linux desktop proxy backend (gsettings/KDE) detected."
                            .to_owned(),
                    ),
                },
            ))
        }

        pub fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;

            match &self.backend {
                LinuxBackend::Gsettings { saved } => {
                    for &(schema, key, ref value) in saved {
                        let _ = gsettings_set(schema, key, value);
                    }
                    tracing::info!(
                        target: "squirrel::sys_proxy",
                        backend = "GNOME",
                        "Restored Linux system proxy"
                    );
                }
                LinuxBackend::Kde { write_bin, saved } => {
                    for &(key, ref value) in saved {
                        let _ = kde_write(write_bin, key, value);
                    }
                    notify_kde_kio();
                    tracing::info!(
                        target: "squirrel::sys_proxy",
                        backend = "KDE",
                        "Restored Linux system proxy"
                    );
                }
                LinuxBackend::None => {}
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::process::Command;

    use super::{
        MacProxyState, SystemProxyPlan, SystemProxyStatus, parse_macos_bypass_domains,
        parse_macos_enabled_services, parse_macos_proxy_state,
    };

    #[derive(Debug, Clone)]
    struct SavedServiceProxy {
        service: String,
        web: MacProxyState,
        secure_web: MacProxyState,
        socks: MacProxyState,
        bypass: Vec<String>,
    }

    pub struct PlatformProxyGuard {
        saved: Vec<SavedServiceProxy>,
        cleaned: bool,
    }

    impl Drop for PlatformProxyGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    fn run_networksetup(args: &[&str]) -> Result<String, String> {
        let out = Command::new("/usr/sbin/networksetup")
            .args(args)
            .output()
            .map_err(|e| format!("Failed executing networksetup: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).to_string())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            Err(format!("networksetup {} failed: {detail}", args.join(" ")))
        }
    }

    fn detect_primary_network_service() -> Option<String> {
        let route_out = Command::new("/sbin/route")
            .args(["-n", "get", "default"])
            .output()
            .ok()?;
        if !route_out.status.success() {
            return None;
        }
        let route_text = String::from_utf8_lossy(&route_out.stdout);
        let device = route_text.lines().find_map(|line| {
            line.trim()
                .strip_prefix("interface:")
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty() && v != "lo0")
        })?;

        let order_text = run_networksetup(&["-listnetworkserviceorder"]).ok()?;
        let mut current_service: Option<String> = None;
        for line in order_text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                current_service = None;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('(')
                && let Some((prefix, after)) = rest.split_once(')')
            {
                if prefix == "*" {
                    current_service = None;
                } else if prefix.chars().all(|c| c.is_ascii_digit()) {
                    let name = after.trim();
                    current_service = (!name.is_empty()).then(|| name.to_owned());
                } else if let Some(dev_idx) = trimmed.find("Device:")
                    && let Some(ref svc) = current_service
                {
                    let dev = trimmed[dev_idx + "Device:".len()..]
                        .trim_end_matches(')')
                        .trim();
                    if dev == device {
                        return Some(svc.clone());
                    }
                }
            }
        }
        None
    }

    fn target_network_services() -> Result<Vec<String>, String> {
        if let Some(primary) = detect_primary_network_service() {
            return Ok(vec![primary]);
        }
        let all = run_networksetup(&["-listallnetworkservices"])?;
        Ok(parse_macos_enabled_services(&all))
    }

    fn snapshot_service(service: &str) -> Result<SavedServiceProxy, String> {
        let web = parse_macos_proxy_state(&run_networksetup(&["-getwebproxy", service])?);
        let secure_web =
            parse_macos_proxy_state(&run_networksetup(&["-getsecurewebproxy", service])?);
        let socks =
            parse_macos_proxy_state(&run_networksetup(&["-getsocksfirewallproxy", service])?);
        let bypass =
            parse_macos_bypass_domains(&run_networksetup(&["-getproxybypassdomains", service])?);
        Ok(SavedServiceProxy {
            service: service.to_owned(),
            web,
            secure_web,
            socks,
            bypass,
        })
    }

    fn restore_service(saved: &SavedServiceProxy) {
        let svc = saved.service.as_str();
        if !saved.web.server.is_empty() && saved.web.port != 0 {
            let port = saved.web.port.to_string();
            let _ = run_networksetup(&["-setwebproxy", svc, &saved.web.server, &port]);
        }
        let _ = run_networksetup(&[
            "-setwebproxystate",
            svc,
            if saved.web.enabled { "on" } else { "off" },
        ]);

        if !saved.secure_web.server.is_empty() && saved.secure_web.port != 0 {
            let port = saved.secure_web.port.to_string();
            let _ = run_networksetup(&["-setsecurewebproxy", svc, &saved.secure_web.server, &port]);
        }
        let _ = run_networksetup(&[
            "-setsecurewebproxystate",
            svc,
            if saved.secure_web.enabled {
                "on"
            } else {
                "off"
            },
        ]);

        if !saved.socks.server.is_empty() && saved.socks.port != 0 {
            let port = saved.socks.port.to_string();
            let _ = run_networksetup(&["-setsocksfirewallproxy", svc, &saved.socks.server, &port]);
        }
        let _ = run_networksetup(&[
            "-setsocksfirewallproxystate",
            svc,
            if saved.socks.enabled { "on" } else { "off" },
        ]);

        let mut bypass_args: Vec<&str> = vec!["-setproxybypassdomains", svc];
        if saved.bypass.is_empty() {
            bypass_args.push("Empty");
        } else {
            for entry in &saved.bypass {
                bypass_args.push(entry.as_str());
            }
        }
        let _ = run_networksetup(&bypass_args);
    }

    impl PlatformProxyGuard {
        pub fn install(plan: &SystemProxyPlan) -> Result<(Self, SystemProxyStatus), String> {
            let services = target_network_services()?;
            if services.is_empty() {
                return Ok((
                    Self {
                        saved: Vec::new(),
                        cleaned: true,
                    },
                    SystemProxyStatus {
                        active: false,
                        inbound_tag: plan.inbound_tag.clone(),
                        backend: "macOS".to_owned(),
                        http_addr: plan.http.map(|a| a.to_string()),
                        socks_addr: plan.socks.map(|a| a.to_string()),
                        warning: Some(
                            "No active macOS network service found for system proxy.".to_owned(),
                        ),
                    },
                ));
            }

            let mut guard = Self {
                saved: Vec::with_capacity(services.len()),
                cleaned: false,
            };

            for svc in &services {
                let prev = snapshot_service(svc)?;
                guard.saved.push(prev);

                let apply = (|| -> Result<(), String> {
                    if let Some(http) = plan.http {
                        let host = http.ip().to_string();
                        let port = http.port().to_string();
                        run_networksetup(&["-setwebproxy", svc, &host, &port])?;
                        run_networksetup(&["-setwebproxystate", svc, "on"])?;
                        run_networksetup(&["-setsecurewebproxy", svc, &host, &port])?;
                        run_networksetup(&["-setsecurewebproxystate", svc, "on"])?;
                    }
                    if let Some(socks) = plan.socks {
                        let host = socks.ip().to_string();
                        let port = socks.port().to_string();
                        run_networksetup(&["-setsocksfirewallproxy", svc, &host, &port])?;
                        run_networksetup(&["-setsocksfirewallproxystate", svc, "on"])?;
                    }
                    let mut bypass_args: Vec<&str> = vec!["-setproxybypassdomains", svc];
                    for entry in &plan.bypass {
                        bypass_args.push(entry.as_str());
                    }
                    run_networksetup(&bypass_args)?;
                    Ok(())
                })();

                if let Err(err) = apply {
                    guard.cleanup();
                    return Err(err);
                }
            }

            let backend = if services.len() == 1 {
                format!("macOS ({})", services[0])
            } else {
                format!("macOS ({} services)", services.len())
            };
            let status = SystemProxyStatus {
                active: true,
                inbound_tag: plan.inbound_tag.clone(),
                backend,
                http_addr: plan.http.map(|a| a.to_string()),
                socks_addr: plan.socks.map(|a| a.to_string()),
                warning: None,
            };
            tracing::info!(
                target: "squirrel::sys_proxy",
                services = ?services,
                http = ?status.http_addr,
                socks = ?status.socks_addr,
                "Installed macOS system proxy"
            );
            Ok((guard, status))
        }

        pub fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;
            for saved in self.saved.drain(..) {
                restore_service(&saved);
            }
            tracing::info!(
                target: "squirrel::sys_proxy",
                "Restored macOS system proxy"
            );
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use windows::{
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
            Networking::WinInet::{
                INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
            },
            System::Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
                RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
            },
        },
        core::PCWSTR,
    };

    use super::{
        SystemProxyPlan, SystemProxyStatus, format_windows_proxy_override,
        format_windows_proxy_server,
    };

    const INTERNET_SETTINGS_KEY: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    fn open_internet_settings() -> Result<RegKeyGuard, String> {
        let subkey = to_wide_null(INTERNET_SETTINGS_KEY);
        let mut hkey = HKEY::default();
        let err = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_READ | KEY_WRITE,
                &mut hkey,
            )
        };
        if err == ERROR_SUCCESS {
            Ok(RegKeyGuard(hkey))
        } else {
            Err(format!("RegOpenKeyExW Internet Settings failed: {}", err.0))
        }
    }

    fn query_dword(hkey: HKEY, name: &str) -> Option<u32> {
        let wname = to_wide_null(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut buf = [0u8; 4];
        let mut len = buf.len() as u32;
        let err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(wname.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
        };
        if err == ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
            Some(u32::from_le_bytes(buf))
        } else {
            None
        }
    }

    fn query_sz(hkey: HKEY, name: &str) -> Option<String> {
        let wname = to_wide_null(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        let err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(wname.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut len),
            )
        };
        if err != ERROR_SUCCESS || len == 0 {
            return None;
        }
        let mut bytes = vec![0u8; len as usize];
        let err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(wname.as_ptr()),
                None,
                Some(&mut ty),
                Some(bytes.as_mut_ptr()),
                Some(&mut len),
            )
        };
        if err != ERROR_SUCCESS {
            return None;
        }
        let words: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        let nul = words.iter().position(|&w| w == 0).unwrap_or(words.len());
        Some(String::from_utf16_lossy(&words[..nul]))
    }

    fn set_dword(hkey: HKEY, name: &str, value: u32) -> Result<(), String> {
        let wname = to_wide_null(name);
        let bytes = value.to_le_bytes();
        let err = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR(wname.as_ptr()),
                Some(0),
                REG_DWORD,
                Some(&bytes),
            )
        };
        check_reg_err(name, err)
    }

    fn set_sz(hkey: HKEY, name: &str, value: &str) -> Result<(), String> {
        let wname = to_wide_null(name);
        let wide = to_wide_null(value);
        let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
        let err =
            unsafe { RegSetValueExW(hkey, PCWSTR(wname.as_ptr()), Some(0), REG_SZ, Some(&bytes)) };
        check_reg_err(name, err)
    }

    fn delete_value(hkey: HKEY, name: &str) {
        let wname = to_wide_null(name);
        let err = unsafe { RegDeleteValueW(hkey, PCWSTR(wname.as_ptr())) };
        if err != ERROR_SUCCESS && err != ERROR_FILE_NOT_FOUND {
            tracing::warn!(
                target: "squirrel::sys_proxy",
                value = name,
                code = err.0,
                "Failed deleting registry value during restore"
            );
        }
    }

    fn check_reg_err(name: &str, err: WIN32_ERROR) -> Result<(), String> {
        if err == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("RegSetValueExW '{name}' failed: {}", err.0))
        }
    }

    fn notify_wininet() {
        unsafe {
            let _ = InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, None, 0);
            let _ = InternetSetOptionW(None, INTERNET_OPTION_REFRESH, None, 0);
        }
    }

    pub struct PlatformProxyGuard {
        prev_enable: Option<u32>,
        prev_server: Option<String>,
        prev_override: Option<String>,
        cleaned: bool,
    }

    impl Drop for PlatformProxyGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    impl PlatformProxyGuard {
        pub fn install(plan: &SystemProxyPlan) -> Result<(Self, SystemProxyStatus), String> {
            let Some(proxy_server) = format_windows_proxy_server(plan) else {
                return Err("Profile has no mixed or socks inbound for system proxy.".to_owned());
            };
            let proxy_override = format_windows_proxy_override(&plan.bypass);

            let key = open_internet_settings()?;
            let mut guard = Self {
                prev_enable: query_dword(key.0, "ProxyEnable"),
                prev_server: query_sz(key.0, "ProxyServer"),
                prev_override: query_sz(key.0, "ProxyOverride"),
                cleaned: false,
            };

            let apply = (|| -> Result<(), String> {
                set_sz(key.0, "ProxyServer", &proxy_server)?;
                set_sz(key.0, "ProxyOverride", &proxy_override)?;
                set_dword(key.0, "ProxyEnable", 1)?;
                notify_wininet();
                Ok(())
            })();

            if let Err(err) = apply {
                drop(key);
                guard.cleanup();
                return Err(err);
            }

            let status = SystemProxyStatus {
                active: true,
                inbound_tag: plan.inbound_tag.clone(),
                backend: "WinINET".to_owned(),
                http_addr: plan.http.map(|a| a.to_string()),
                socks_addr: plan.socks.map(|a| a.to_string()),
                warning: None,
            };
            tracing::info!(
                target: "squirrel::sys_proxy",
                backend = "WinINET",
                server = %proxy_server,
                "Installed Windows system proxy"
            );
            Ok((guard, status))
        }

        pub fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;

            if let Ok(key) = open_internet_settings() {
                match self.prev_enable {
                    Some(v) => {
                        let _ = set_dword(key.0, "ProxyEnable", v);
                    }
                    None => {
                        let _ = set_dword(key.0, "ProxyEnable", 0);
                    }
                }
                match &self.prev_server {
                    Some(v) => {
                        let _ = set_sz(key.0, "ProxyServer", v);
                    }
                    None => delete_value(key.0, "ProxyServer"),
                }
                match &self.prev_override {
                    Some(v) => {
                        let _ = set_sz(key.0, "ProxyOverride", v);
                    }
                    None => delete_value(key.0, "ProxyOverride"),
                }
                notify_wininet();
                tracing::info!(
                    target: "squirrel::sys_proxy",
                    backend = "WinINET",
                    "Restored Windows system proxy"
                );
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    use super::{SystemProxyPlan, SystemProxyStatus};

    pub struct PlatformProxyGuard;

    impl PlatformProxyGuard {
        pub fn install(plan: &SystemProxyPlan) -> Result<(Self, SystemProxyStatus), String> {
            Ok((
                Self,
                SystemProxyStatus {
                    active: false,
                    inbound_tag: plan.inbound_tag.clone(),
                    backend: "Unsupported".to_owned(),
                    http_addr: plan.http.map(|a| a.to_string()),
                    socks_addr: plan.socks.map(|a| a.to_string()),
                    warning: Some(
                        "Automatic OS system proxy is implemented on Linux, macOS, and Windows."
                            .to_owned(),
                    ),
                },
            ))
        }

        pub fn cleanup(&mut self) {}
    }
}

use platform::PlatformProxyGuard;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{TEMPLATE_MIXED_CN, TEMPLATE_TUN_CN, parse_yaml_value};

    #[test]
    fn mixed_template_builds_http_and_socks_system_proxy_plan() {
        let mut doc = parse_yaml_value(TEMPLATE_MIXED_CN).expect("parse mixed template");
        let cfg = extract_system_proxy_config(doc.as_object_mut().unwrap()).unwrap();
        assert!(cfg.enable);
        let plan = build_system_proxy_plan(&doc, &cfg).expect("mixed plan");
        assert_eq!(plan.inbound_tag, "mixed-in");
        assert_eq!(plan.inbound_kind, "mixed");
        assert_eq!(plan.http, Some("127.0.0.1:1089".parse().unwrap()));
        assert_eq!(plan.socks, Some("127.0.0.1:1089".parse().unwrap()));
        assert!(plan.bypass.iter().any(|b| b == "localhost"));
    }

    #[test]
    fn tun_template_falls_back_to_socks_inbound_and_normalizes_wildcard_ipv6() {
        let mut doc = parse_yaml_value(TEMPLATE_TUN_CN).expect("parse tun template");
        let cfg = extract_system_proxy_config(doc.as_object_mut().unwrap()).unwrap();
        let plan = build_system_proxy_plan(&doc, &cfg).expect("socks fallback plan");
        assert_eq!(plan.inbound_tag, "socks-in");
        assert_eq!(plan.inbound_kind, "socks");
        assert_eq!(plan.http, None);
        assert_eq!(plan.socks, Some("127.0.0.1:1089".parse().unwrap()));
    }

    #[test]
    fn extracts_custom_system_proxy_yaml_section_and_merges_bypass() {
        let yaml = r#"inbounds:
  - type: mixed
    tag: local-mix
    bind-addr: "0.0.0.0:7890"
outbounds:
  - tag: direct
    type: direct
system-proxy:
  enable: true
  bypass:
    - "corp.internal"
    - "localhost"
"#;
        let mut doc = parse_yaml_value(yaml).unwrap();
        let cfg = extract_system_proxy_config(doc.as_object_mut().unwrap()).unwrap();
        assert!(doc.get("system-proxy").is_none());
        let plan = build_system_proxy_plan(&doc, &cfg).expect("plan");
        assert_eq!(plan.http, Some("127.0.0.1:7890".parse().unwrap()));
        assert_eq!(plan.socks, Some("127.0.0.1:7890".parse().unwrap()));
        assert!(plan.bypass.iter().any(|b| b == "corp.internal"));
        assert_eq!(
            plan.bypass
                .iter()
                .filter(|b| b.as_str() == "localhost")
                .count(),
            1
        );
    }

    #[test]
    fn rejects_invalid_system_proxy_yaml_section() {
        for bad in [
            "system-proxy:\n  unknown-field: true\n",
            "system-proxy:\n  bypass:\n    - \"   \"\n",
        ] {
            let mut doc = parse_yaml_value(bad).unwrap();
            assert!(extract_system_proxy_config(doc.as_object_mut().unwrap()).is_err());
        }
    }

    #[test]
    fn platform_proxy_formatters_and_parsers_work() {
        let bypass = vec![
            "localhost".to_owned(),
            "127.0.0.0/8".to_owned(),
            "192.168.0.0/16".to_owned(),
            "*.local".to_owned(),
        ];
        assert_eq!(
            format_gsettings_ignore_hosts(&bypass),
            "['localhost', '127.0.0.0/8', '192.168.0.0/16', '*.local']"
        );
        assert_eq!(
            format_windows_proxy_override(&bypass),
            "localhost;127.*;192.168.*;*.local;<local>"
        );

        let mixed_plan = SystemProxyPlan {
            inbound_tag: "mixed-in".to_owned(),
            inbound_kind: "mixed".to_owned(),
            http: Some("127.0.0.1:1089".parse().unwrap()),
            socks: Some("127.0.0.1:1089".parse().unwrap()),
            bypass: bypass.clone(),
        };
        assert_eq!(
            format_windows_proxy_server(&mixed_plan),
            Some("127.0.0.1:1089".to_owned())
        );

        let socks_plan = SystemProxyPlan {
            inbound_tag: "socks-in".to_owned(),
            inbound_kind: "socks".to_owned(),
            http: None,
            socks: Some("127.0.0.1:1089".parse().unwrap()),
            bypass,
        };
        assert_eq!(
            format_windows_proxy_server(&socks_plan),
            Some("socks=127.0.0.1:1089".to_owned())
        );

        let mac_web = "\
Enabled: Yes
Server: 127.0.0.1
Port: 1089
Authenticated Proxy Enabled: 0
";
        assert_eq!(
            parse_macos_proxy_state(mac_web),
            MacProxyState {
                enabled: true,
                server: "127.0.0.1".to_owned(),
                port: 1089,
            }
        );
        assert_eq!(
            parse_macos_bypass_domains("There aren't any bypass domains set on Wi-Fi.\n"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_macos_bypass_domains("localhost\n*.local\n192.168.0.0/16\n"),
            vec![
                "localhost".to_owned(),
                "*.local".to_owned(),
                "192.168.0.0/16".to_owned()
            ]
        );
        let services = "\
An asterisk (*) denotes that a network service is disabled.
Wi-Fi
*Thunderbolt Bridge
USB 10/100/1000 LAN
";
        assert_eq!(
            parse_macos_enabled_services(services),
            vec!["Wi-Fi".to_owned(), "USB 10/100/1000 LAN".to_owned()]
        );
    }
}

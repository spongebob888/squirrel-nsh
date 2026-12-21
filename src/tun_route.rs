//! OS-level policy routing management for `type: tun` inbounds.
//!
//! ShadowQUIC's `tun` inbound creates and configures the layer-3 TUN adapter
//! (addresses & MTU) but intentionally leaves OS routing to the host client.
//!
//! - **Linux**: configures kernel policy routing directly over `NETLINK_ROUTE`
//!   (no external `ip` binary required):
//!   - Routing table `table` (default `5351`): `default dev <tun>` (IPv4 & optional IPv6)
//!   - `pref 9000`: `fwmark <mark> lookup main` for every ShadowQUIC outbound mark (loop prevention)
//!   - `pref 9005`: optional `ipproto udp/tcp dport 53 lookup <table>` (intercepts LAN/upstream DNS)
//!   - `pref 9006`: optional `to <fake-ip-cidr> lookup <table>`
//!   - `pref 9008`: `to <excluded-cidr> lookup main` (multicast/broadcast + custom exclusions)
//!   - `pref 9010`: `lookup main suppress_prefixlength 0` (keeps local/LAN/VPN subnets reachable)
//!   - `pref 9020`: `lookup <table>` (full tunnel) or scoped `to <include-cidr> lookup <table>`
//!
//! - **Windows**: configures the Wintun adapter's IP routing table and DNS directly via
//!   the Win32 IP Helper API (`CreateIpForwardEntry2` / `SetIpInterfaceEntry` /
//!   `SetInterfaceDnsSettings`) and binds ShadowQUIC outbounds to the primary physical
//!   network interface (`bind-interface` -> `IP_UNICAST_IF` / `IPV6_UNICAST_IF`) to
//!   prevent routing loops without touching physical adapter DNS settings.
//!
//! - **macOS**: allocates an available `utunN` interface, binds ShadowQUIC outbounds to
//!   the primary physical egress interface (`bind-interface` -> `IP_BOUND_IF` /
//!   `IPV6_BOUND_IF`), installs split-default (`0.0.0.0/1` + `128.0.0.0/1`, `::/1` +
//!   `8000::/1`) or scoped routes via `/sbin/route`, and configures & restores the primary
//!   network service's DNS servers via `/usr/sbin/networksetup`.
//!
//! Every installed rule, route, interface metric, DNS override, and `rp_filter` adjustment
//! is rolled back on error, clean stop, core crash, or `Drop`.

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{Arc, Mutex},
};

use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(target_os = "macos")]
pub const DEFAULT_TUN_DEVICE_NAME: &str = "utun8";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_TUN_DEVICE_NAME: &str = "sq-tun0";
pub const DEFAULT_TUN_ROUTE_TABLE: u32 = 5351;
/// `0x5351` = `"SQ"` in ASCII (`21329`).
pub const DEFAULT_TUN_FW_MARK: u32 = 0x5351;

pub const PRIO_FWMARK_BYPASS: u32 = 9000;
pub const PRIO_DNS_INTERCEPT: u32 = 9005;
pub const PRIO_FAKEIP_TUN: u32 = 9006;
pub const PRIO_EXCLUDE_CIDR: u32 = 9008;
pub const PRIO_SUPPRESS_MAIN: u32 = 9010;
pub const PRIO_TUN_DEFAULT: u32 = 9020;

const RT_TABLE_DEFAULT: u32 = 253;
const RT_TABLE_MAIN: u32 = 254;
const RT_TABLE_LOCAL: u32 = 255;

fn default_true() -> bool {
    true
}

fn default_route_table() -> u32 {
    DEFAULT_TUN_ROUTE_TABLE
}

fn default_fw_mark() -> u32 {
    DEFAULT_TUN_FW_MARK
}

/// Optional Squirrel-specific `tun-routing:` YAML section.
/// Stripped before passing the YAML document to `shadowquic::config::Config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TunRoutingConfig {
    /// Enable automatic OS routing when a `type: tun` inbound is present.
    #[serde(default = "default_true")]
    pub enable: bool,
    /// Dedicated Linux policy routing table ID (must not be 0, 253, 254, or 255).
    #[serde(default = "default_route_table")]
    pub table: u32,
    /// `SO_MARK` / `fw-mark` automatically injected into outbounds without an explicit mark.
    #[serde(default = "default_fw_mark")]
    pub fw_mark: u32,
    /// Route unmarked UDP/TCP port-53 traffic into TUN even for LAN DNS servers.
    /// Defaults to `true` when the profile defines any `dns` service, otherwise `false`.
    #[serde(default)]
    pub intercept_dns: Option<bool>,
    /// Additional CIDR prefixes that bypass TUN and use the `main` routing table.
    #[serde(default)]
    pub exclude_routes: Vec<String>,
    /// Optional allow-list of CIDR prefixes routed into TUN instead of the full default route.
    #[serde(default)]
    pub include_routes: Vec<String>,
}

impl Default for TunRoutingConfig {
    fn default() -> Self {
        Self {
            enable: true,
            table: DEFAULT_TUN_ROUTE_TABLE,
            fw_mark: DEFAULT_TUN_FW_MARK,
            intercept_dns: None,
            exclude_routes: Vec::new(),
            include_routes: Vec::new(),
        }
    }
}

impl TunRoutingConfig {
    pub fn validate(&self) -> Result<(), String> {
        if matches!(
            self.table,
            0 | RT_TABLE_DEFAULT | RT_TABLE_MAIN | RT_TABLE_LOCAL
        ) {
            return Err(format!(
                "tun-routing.table ({}) must not be a reserved Linux table (0, 253, 254, 255)",
                self.table
            ));
        }
        if self.fw_mark == 0 {
            return Err("tun-routing.fw-mark must be non-zero".to_owned());
        }
        for cidr in &self.exclude_routes {
            cidr.parse::<IpNet>()
                .map_err(|e| format!("Invalid tun-routing.exclude-routes CIDR '{cidr}': {e}"))?;
        }
        for cidr in &self.include_routes {
            cidr.parse::<IpNet>()
                .map_err(|e| format!("Invalid tun-routing.include-routes CIDR '{cidr}': {e}"))?;
        }
        Ok(())
    }
}

/// Static summary of TUN routing configuration for UI display before or during execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunRoutingSummary {
    pub enabled: bool,
    pub inbound_tag: String,
    pub device: String,
    pub table: u32,
    pub fw_mark: u32,
    pub ipv6_enabled: bool,
    pub intercept_dns: bool,
    pub full_tunnel: bool,
    pub exclude_count: usize,
    pub include_count: usize,
}

/// Live OS routing state reported after TUN routes are installed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TunRoutingStatus {
    pub active: bool,
    pub inbound_tag: String,
    pub device: String,
    pub table: u32,
    pub fw_mark: u32,
    pub bind_interface: Option<String>,
    pub ipv4_active: bool,
    pub ipv6_active: bool,
    pub intercept_dns: bool,
    pub full_tunnel: bool,
    pub rules_installed: usize,
    pub warning: Option<String>,
}

impl TunRoutingStatus {
    pub fn summary_line(&self) -> String {
        let stack = match (self.ipv4_active, self.ipv6_active) {
            (true, true) => "IPv4+IPv6",
            (true, false) => "IPv4",
            (false, true) => "IPv6",
            (false, false) => "none",
        };
        let scope = if self.full_tunnel { "full" } else { "scoped" };
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            if let Some(ref iface) = self.bind_interface {
                format!("{} · via {} · {} · {}", self.device, iface, stack, scope)
            } else {
                format!("{} · {} · {}", self.device, stack, scope)
            }
        } else {
            format!(
                "{} · table {} · mark {:#x} · {} · {}",
                self.device, self.table, self.fw_mark, stack, scope
            )
        }
    }
}

/// Concrete, validated OS routing plan derived from a profile before installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunRoutingPlan {
    pub inbound_tag: String,
    pub device: String,
    pub tun_ipv4: Ipv4Net,
    pub tun_ipv6: Option<Ipv6Net>,
    pub table: u32,
    pub fw_mark: u32,
    pub bypass_fw_marks: Vec<u32>,
    pub bind_interface: Option<String>,
    pub ipv4_enabled: bool,
    pub ipv6_enabled: bool,
    pub intercept_dns: bool,
    pub scoped_mode: bool,
    pub fake_ip_v4: Option<Ipv4Net>,
    pub fake_ip_v6: Option<Ipv6Net>,
    pub exclude_v4: Vec<Ipv4Net>,
    pub exclude_v6: Vec<Ipv6Net>,
    pub user_exclude_v4: Vec<Ipv4Net>,
    pub user_exclude_v6: Vec<Ipv6Net>,
    pub include_v4: Vec<Ipv4Net>,
    pub include_v6: Vec<Ipv6Net>,
}

/// Computes a valid peer IPv4 address inside the TUN interface subnet so OS DNS
/// queries targeting this address traverse the TUN adapter instead of loopback.
pub fn tun_dns_peer_v4(net: Ipv4Net) -> Ipv4Addr {
    if net.prefix_len() >= 32 {
        return Ipv4Addr::new(1, 1, 1, 1);
    }
    net.hosts()
        .find(|&ip| ip != net.addr())
        .unwrap_or(Ipv4Addr::new(1, 1, 1, 1))
}

/// Computes a valid peer IPv6 address inside the TUN interface subnet so OS DNS
/// queries targeting this address traverse the TUN adapter instead of loopback.
pub fn tun_dns_peer_v6(net: Ipv6Net) -> Ipv6Addr {
    if net.prefix_len() >= 128 {
        return "2606:4700:4700::1111".parse().unwrap();
    }
    let network = u128::from(net.network());
    let local = u128::from(net.addr());
    let candidates = [
        local ^ 1,
        network.saturating_add(2),
        network.saturating_add(1),
    ];
    for cand in candidates {
        let ip = Ipv6Addr::from(cand);
        if ip != net.addr() && ip != net.network() && net.contains(&ip) {
            return ip;
        }
    }
    "2606:4700:4700::1111".parse().unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrFamily {
    V4,
    V6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleProto {
    Udp,
    Tcp,
}

/// Platform-independent specification of a single Linux FIB policy rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRuleSpec {
    pub family: AddrFamily,
    pub priority: u32,
    pub table: u32,
    pub fw_mark: Option<u32>,
    pub destination: Option<(IpAddr, u8)>,
    pub suppress_prefixlen: Option<u32>,
    pub ip_proto: Option<RuleProto>,
    pub dport: Option<u16>,
    /// True for rules that may be unsupported on older kernels (e.g., port match).
    pub optional: bool,
}

/// Platform-independent specification of a route in the dedicated TUN table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteSpec {
    pub family: AddrFamily,
    pub table: u32,
    pub oif: u32,
}

impl TunRoutingPlan {
    pub fn is_full_tunnel_v4(&self) -> bool {
        self.ipv4_enabled && !self.scoped_mode
    }

    pub fn is_full_tunnel_v6(&self) -> bool {
        self.ipv6_enabled && !self.scoped_mode
    }

    pub fn is_full_tunnel(&self) -> bool {
        self.is_full_tunnel_v4() || self.is_full_tunnel_v6()
    }

    fn has_tun_targets(&self, family: AddrFamily) -> bool {
        match family {
            AddrFamily::V4 => {
                self.ipv4_enabled
                    && (!self.scoped_mode
                        || !self.include_v4.is_empty()
                        || self.fake_ip_v4.is_some()
                        || self.intercept_dns)
            }
            AddrFamily::V6 => {
                self.ipv6_enabled
                    && (!self.scoped_mode
                        || !self.include_v6.is_empty()
                        || self.fake_ip_v6.is_some()
                        || self.intercept_dns)
            }
        }
    }

    pub fn build_route_specs(&self, ifindex: u32) -> Vec<RouteSpec> {
        let mut routes = Vec::new();
        if self.has_tun_targets(AddrFamily::V4) {
            routes.push(RouteSpec {
                family: AddrFamily::V4,
                table: self.table,
                oif: ifindex,
            });
        }
        if self.has_tun_targets(AddrFamily::V6) {
            routes.push(RouteSpec {
                family: AddrFamily::V6,
                table: self.table,
                oif: ifindex,
            });
        }
        routes
    }

    pub fn build_rule_specs(&self) -> Vec<PolicyRuleSpec> {
        let mut rules = Vec::new();
        if self.has_tun_targets(AddrFamily::V4) {
            self.push_family_rules(&mut rules, AddrFamily::V4);
        }
        if self.has_tun_targets(AddrFamily::V6) {
            self.push_family_rules(&mut rules, AddrFamily::V6);
        }
        rules
    }

    fn push_family_rules(&self, out: &mut Vec<PolicyRuleSpec>, family: AddrFamily) {
        // 1. Bypass marked ShadowQUIC outbound sockets -> main table (prevents loops).
        for &mark in &self.bypass_fw_marks {
            out.push(PolicyRuleSpec {
                family,
                priority: PRIO_FWMARK_BYPASS,
                table: RT_TABLE_MAIN,
                fw_mark: Some(mark),
                destination: None,
                suppress_prefixlen: None,
                ip_proto: None,
                dport: None,
                optional: false,
            });
        }

        // 2. Intercept unmarked DNS port-53 traffic into TUN (including LAN DNS resolvers).
        if self.intercept_dns {
            for proto in [RuleProto::Udp, RuleProto::Tcp] {
                out.push(PolicyRuleSpec {
                    family,
                    priority: PRIO_DNS_INTERCEPT,
                    table: self.table,
                    fw_mark: None,
                    destination: None,
                    suppress_prefixlen: None,
                    ip_proto: Some(proto),
                    dport: Some(53),
                    optional: true,
                });
            }
        }

        // 3. Always route configured Fake-IP pool into TUN before main-table lookups.
        let fake_ip = match family {
            AddrFamily::V4 => self
                .fake_ip_v4
                .map(|n| (IpAddr::V4(n.network()), n.prefix_len())),
            AddrFamily::V6 => self
                .fake_ip_v6
                .map(|n| (IpAddr::V6(n.network()), n.prefix_len())),
        };
        if let Some(dst) = fake_ip {
            out.push(PolicyRuleSpec {
                family,
                priority: PRIO_FAKEIP_TUN,
                table: self.table,
                fw_mark: None,
                destination: Some(dst),
                suppress_prefixlen: None,
                ip_proto: None,
                dport: None,
                optional: false,
            });
        }

        // 4. Bypass multicast/broadcast and user-excluded CIDRs -> main table.
        match family {
            AddrFamily::V4 => {
                for net in &self.exclude_v4 {
                    out.push(PolicyRuleSpec {
                        family,
                        priority: PRIO_EXCLUDE_CIDR,
                        table: RT_TABLE_MAIN,
                        fw_mark: None,
                        destination: Some((IpAddr::V4(net.network()), net.prefix_len())),
                        suppress_prefixlen: None,
                        ip_proto: None,
                        dport: None,
                        optional: false,
                    });
                }
            }
            AddrFamily::V6 => {
                for net in &self.exclude_v6 {
                    out.push(PolicyRuleSpec {
                        family,
                        priority: PRIO_EXCLUDE_CIDR,
                        table: RT_TABLE_MAIN,
                        fw_mark: None,
                        destination: Some((IpAddr::V6(net.network()), net.prefix_len())),
                        suppress_prefixlen: None,
                        ip_proto: None,
                        dport: None,
                        optional: false,
                    });
                }
            }
        }

        // 5. Full tunnel vs scoped include-routes.
        let is_full = match family {
            AddrFamily::V4 => self.is_full_tunnel_v4(),
            AddrFamily::V6 => self.is_full_tunnel_v6(),
        };
        if is_full {
            // Preserve all non-default routes in `main` (LAN subnets, VPNs, bridges, link-local).
            out.push(PolicyRuleSpec {
                family,
                priority: PRIO_SUPPRESS_MAIN,
                table: RT_TABLE_MAIN,
                fw_mark: None,
                destination: None,
                suppress_prefixlen: Some(0),
                ip_proto: None,
                dport: None,
                optional: false,
            });
            // Route all remaining default traffic into the TUN routing table.
            out.push(PolicyRuleSpec {
                family,
                priority: PRIO_TUN_DEFAULT,
                table: self.table,
                fw_mark: None,
                destination: None,
                suppress_prefixlen: None,
                ip_proto: None,
                dport: None,
                optional: false,
            });
        } else {
            match family {
                AddrFamily::V4 => {
                    for net in &self.include_v4 {
                        out.push(PolicyRuleSpec {
                            family,
                            priority: PRIO_TUN_DEFAULT,
                            table: self.table,
                            fw_mark: None,
                            destination: Some((IpAddr::V4(net.network()), net.prefix_len())),
                            suppress_prefixlen: None,
                            ip_proto: None,
                            dport: None,
                            optional: false,
                        });
                    }
                }
                AddrFamily::V6 => {
                    for net in &self.include_v6 {
                        out.push(PolicyRuleSpec {
                            family,
                            priority: PRIO_TUN_DEFAULT,
                            table: self.table,
                            fw_mark: None,
                            destination: Some((IpAddr::V6(net.network()), net.prefix_len())),
                            suppress_prefixlen: None,
                            ip_proto: None,
                            dport: None,
                            optional: false,
                        });
                    }
                }
            }
        }
    }
}

/// Parses and strips the optional top-level `tun-routing:` YAML section.
pub fn extract_tun_routing_config(
    root: &mut serde_json::Map<String, Value>,
) -> Result<TunRoutingConfig, String> {
    match root.remove("tun-routing") {
        Some(Value::Null) | None => Ok(TunRoutingConfig::default()),
        Some(val) => {
            let cfg: TunRoutingConfig = serde_json::from_value(val)
                .map_err(|e| format!("Invalid tun-routing configuration: {e}"))?;
            cfg.validate()?;
            Ok(cfg)
        }
    }
}

/// Inspects a parsed YAML document to build a static `TunRoutingSummary` without mutating it.
pub fn summarize_tun_routing(doc: &Value) -> Option<TunRoutingSummary> {
    let tun_inbound = find_first_tun_inbound_ref(doc)?;
    let tun_cfg = match doc.get("tun-routing") {
        Some(Value::Null) | None => TunRoutingConfig::default(),
        Some(val) => serde_json::from_value::<TunRoutingConfig>(val.clone()).ok()?,
    };
    let inbound_tag = tun_inbound
        .get("tag")
        .and_then(Value::as_str)
        .unwrap_or("tun-in")
        .to_owned();
    let device = tun_inbound
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_TUN_DEVICE_NAME)
        .to_owned();
    let ipv6_enabled = !matches!(tun_inbound.get("ipv6"), Some(Value::Null));
    let has_dns = doc
        .get("dns")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    let intercept_dns = tun_cfg.intercept_dns.unwrap_or(has_dns);

    Some(TunRoutingSummary {
        enabled: tun_cfg.enable,
        inbound_tag,
        device,
        table: tun_cfg.table,
        fw_mark: tun_cfg.fw_mark,
        ipv6_enabled,
        intercept_dns,
        full_tunnel: tun_cfg.include_routes.is_empty(),
        exclude_count: tun_cfg.exclude_routes.len(),
        include_count: tun_cfg.include_routes.len(),
    })
}

/// Prepares a mutable YAML root mapping for TUN policy routing:
/// - Ensures the `type: tun` inbound has an explicit device `name`
/// - Injects `fw-mark` into every socket-creating outbound that lacks one
/// - Collects all outbound `fw-mark`s, Fake-IP pools, DNS presence, and exclude/include CIDRs
pub fn apply_tun_routing_to_doc(
    root: &mut serde_json::Map<String, Value>,
    tun_cfg: &TunRoutingConfig,
    enable_tun_routing: bool,
) -> Result<Option<TunRoutingPlan>, String> {
    if !enable_tun_routing || !tun_cfg.enable {
        return Ok(None);
    }

    // Locate the first `type: tun` inbound and ensure it has a deterministic interface name.
    let mut tun_info: Option<(String, String, Ipv4Net, Option<Ipv6Net>)> = None;
    let mut tun_counter = 0usize;

    let mut visit_inbound = |item: &mut Value| {
        let Some(obj) = item.as_object_mut() else {
            return;
        };
        if obj.get("type").and_then(Value::as_str) != Some("tun") {
            return;
        }
        #[cfg(target_os = "macos")]
        let name = {
            let start_unit = 8u32.saturating_add(tun_counter as u32);
            tun_counter += 1;
            match obj.get("name").and_then(Value::as_str) {
                Some(existing) if is_valid_macos_utun_name(existing.trim()) => {
                    existing.trim().to_owned()
                }
                _ => {
                    let picked = platform::pick_available_utun_name(start_unit);
                    obj.insert("name".to_owned(), json!(picked));
                    picked
                }
            }
        };

        #[cfg(not(target_os = "macos"))]
        let name = {
            let default_name = if tun_counter == 0 {
                DEFAULT_TUN_DEVICE_NAME.to_owned()
            } else {
                format!("sq-tun{tun_counter}")
            };
            tun_counter += 1;

            match obj.get("name").and_then(Value::as_str) {
                Some(existing) if !existing.trim().is_empty() => existing.to_owned(),
                _ => {
                    obj.insert("name".to_owned(), json!(default_name));
                    default_name
                }
            }
        };

        if tun_info.is_none() {
            let tag = obj
                .get("tag")
                .and_then(Value::as_str)
                .unwrap_or("inbound")
                .to_owned();
            let tun_ipv4 = obj
                .get("ipv4")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Ipv4Net>().ok())
                .unwrap_or_else(|| "172.19.0.1/30".parse().unwrap());
            let tun_ipv6 = match obj.get("ipv6") {
                Some(Value::Null) => None,
                Some(Value::String(s)) => s.parse::<Ipv6Net>().ok(),
                _ => Some("fdfe:dcba:9876::1/126".parse().unwrap()),
            };
            tun_info = Some((tag, name, tun_ipv4, tun_ipv6));
        }
    };

    if let Some(arr) = root.get_mut("inbounds").and_then(Value::as_array_mut) {
        for item in arr {
            visit_inbound(item);
        }
    } else if let Some(single) = root.get_mut("inbound") {
        visit_inbound(single);
    }

    let Some((inbound_tag, device, tun_ipv4, tun_ipv6)) = tun_info else {
        return Ok(None);
    };
    let ipv6_enabled = tun_ipv6.is_some();

    // On Windows and macOS, detect the primary physical network interface before installing TUN routes
    // so outbound sockets can bind to it (`IP_UNICAST_IF` / `IP_BOUND_IF`) to prevent loops.
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let detected_bind_interface = platform::detect_default_egress_interface(&device);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let detected_bind_interface: Option<String> = None;

    // Inject `fw-mark` (Linux) and `bind-interface` (Windows/macOS) into all socket-creating outbounds.
    let mut marks = BTreeSet::new();
    marks.insert(tun_cfg.fw_mark);
    let mut active_bind_interface = detected_bind_interface.clone();

    let mut visit_outbound = |item: &mut Value| {
        let Some(obj) = item.as_object_mut() else {
            return;
        };
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "direct" | "shadowquic" | "sunnyquic" | "socks") {
            return;
        }
        if let Some(existing_mark) = obj.get("fw-mark").and_then(Value::as_u64)
            && let Ok(m) = u32::try_from(existing_mark)
            && m != 0
        {
            marks.insert(m);
        } else {
            obj.insert("fw-mark".to_owned(), json!(tun_cfg.fw_mark));
        }
        if let Some(existing_iface) = obj.get("bind-interface").and_then(Value::as_str)
            && !existing_iface.trim().is_empty()
        {
            if active_bind_interface.is_none() {
                active_bind_interface = Some(existing_iface.to_owned());
            }
        } else if let Some(ref iface) = detected_bind_interface {
            obj.insert("bind-interface".to_owned(), json!(iface));
        }
    };

    if let Some(arr) = root.get_mut("outbounds").and_then(Value::as_array_mut) {
        for item in arr {
            visit_outbound(item);
        }
    } else if let Some(single) = root.get_mut("outbound") {
        visit_outbound(single);
    }

    // Inspect DNS configuration for fake-IP ranges & default DNS interception.
    let mut has_dns = false;
    let mut fake_ip_v4: Option<Ipv4Net> = None;
    let mut fake_ip_v6: Option<Ipv6Net> = None;

    if let Some(dns_arr) = root.get("dns").and_then(Value::as_array) {
        has_dns = !dns_arr.is_empty();
        for d in dns_arr {
            if d.get("type").and_then(Value::as_str) == Some("dns-fakeip") {
                if let Some(v4) = d.get("ipv4-range").and_then(Value::as_str) {
                    fake_ip_v4 = v4.parse::<Ipv4Net>().ok();
                } else {
                    fake_ip_v4 = "198.18.0.0/15".parse().ok();
                }
                if let Some(v6) = d.get("ipv6-range").and_then(Value::as_str) {
                    fake_ip_v6 = v6.parse::<Ipv6Net>().ok();
                } else if !matches!(d.get("ipv6-range"), Some(Value::Null)) {
                    fake_ip_v6 = "2001:2::/48".parse().ok();
                }
            }
        }
    }

    let intercept_dns = tun_cfg.intercept_dns.unwrap_or(has_dns);

    // Default exclusions (multicast & limited broadcast) plus any user exclusions.
    let mut exclude_v4: Vec<Ipv4Net> = vec![
        "224.0.0.0/4".parse().unwrap(),
        "255.255.255.255/32".parse().unwrap(),
    ];
    let mut exclude_v6: Vec<Ipv6Net> = vec!["ff00::/8".parse().unwrap()];
    let mut user_exclude_v4: Vec<Ipv4Net> = Vec::new();
    let mut user_exclude_v6: Vec<Ipv6Net> = Vec::new();

    for raw in &tun_cfg.exclude_routes {
        match raw
            .parse::<IpNet>()
            .map_err(|e| format!("Invalid exclude route '{raw}': {e}"))?
        {
            IpNet::V4(net) => {
                if !exclude_v4.contains(&net) {
                    exclude_v4.push(net);
                }
                if !user_exclude_v4.contains(&net) {
                    user_exclude_v4.push(net);
                }
            }
            IpNet::V6(net) => {
                if !exclude_v6.contains(&net) {
                    exclude_v6.push(net);
                }
                if !user_exclude_v6.contains(&net) {
                    user_exclude_v6.push(net);
                }
            }
        }
    }

    let mut include_v4 = Vec::new();
    let mut include_v6 = Vec::new();
    for raw in &tun_cfg.include_routes {
        match raw
            .parse::<IpNet>()
            .map_err(|e| format!("Invalid include route '{raw}': {e}"))?
        {
            IpNet::V4(net) => {
                if !include_v4.contains(&net) {
                    include_v4.push(net);
                }
            }
            IpNet::V6(net) => {
                if !include_v6.contains(&net) {
                    include_v6.push(net);
                }
            }
        }
    }

    let scoped_mode = !tun_cfg.include_routes.is_empty();

    Ok(Some(TunRoutingPlan {
        inbound_tag,
        device,
        tun_ipv4,
        tun_ipv6,
        table: tun_cfg.table,
        fw_mark: tun_cfg.fw_mark,
        bypass_fw_marks: marks.into_iter().collect(),
        bind_interface: active_bind_interface,
        ipv4_enabled: true,
        ipv6_enabled,
        intercept_dns,
        scoped_mode,
        fake_ip_v4,
        fake_ip_v6,
        exclude_v4,
        exclude_v6,
        user_exclude_v4,
        user_exclude_v6,
        include_v4,
        include_v6,
    }))
}

fn find_first_tun_inbound_ref(doc: &Value) -> Option<&Value> {
    if let Some(arr) = doc.get("inbounds").and_then(Value::as_array) {
        arr.iter()
            .find(|item| item.get("type").and_then(Value::as_str) == Some("tun"))
    } else if let Some(single) = doc.get("inbound") {
        (single.get("type").and_then(Value::as_str) == Some("tun")).then_some(single)
    } else {
        None
    }
}

/// Checks whether the current process has network administration privileges
/// (`CAP_NET_ADMIN` / root on Linux, root on macOS, or Administrator elevation on Windows).
pub fn has_net_admin_privilege() -> bool {
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::geteuid() } == 0 {
            return true;
        }
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(hex) = line.strip_prefix("CapEff:")
                    && let Ok(mask) = u64::from_str_radix(hex.trim(), 16)
                {
                    const CAP_NET_ADMIN: u32 = 12;
                    return (mask & (1u64 << CAP_NET_ADMIN)) != 0;
                }
            }
        }
        false
    }
    #[cfg(target_os = "macos")]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(target_os = "windows")]
    {
        platform::is_elevated_administrator()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

#[cfg(any(target_os = "macos", test))]
fn is_valid_macos_utun_name(name: &str) -> bool {
    name.strip_prefix("utun")
        .is_some_and(|suffix| !suffix.is_empty() && suffix.parse::<u32>().is_ok())
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_route_get_output(output: &str) -> (Option<String>, Option<String>) {
    let mut interface = None;
    let mut gateway = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("interface:") {
            let v = val.trim();
            if !v.is_empty() {
                interface = Some(v.to_owned());
            }
        } else if let Some(val) = trimmed.strip_prefix("gateway:") {
            let v = val.trim();
            if !v.is_empty() {
                gateway = Some(v.to_owned());
            }
        }
    }
    (interface, gateway)
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_service_for_device(order_output: &str, device: &str) -> Option<String> {
    let mut current_service: Option<String> = None;
    for line in order_output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            current_service = None;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('(')
            && let Some((prefix, after)) = rest.split_once(')')
        {
            if prefix == "*" {
                // Disabled service; ignore until next header.
                current_service = None;
            } else if prefix.chars().all(|c| c.is_ascii_digit()) {
                let name = after.trim();
                current_service = (!name.is_empty()).then(|| name.to_owned());
            } else if let Some(dev_idx) = trimmed.find("Device:")
                && let Some(ref svc) = current_service
            {
                let dev_part = trimmed[dev_idx + "Device:".len()..]
                    .trim_end_matches(')')
                    .trim();
                if dev_part == device {
                    return Some(svc.clone());
                }
            }
        }
    }
    None
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_dns_servers_output(output: &str) -> Vec<String> {
    if output.contains("There aren't any DNS Servers") {
        return Vec::new();
    }
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('*'))
        .map(str::to_owned)
        .collect()
}

/// Shared, idempotent handle owning installed OS TUN routes and policy rules.
/// Calling `teardown()` or dropping the last handle removes all installed rules/routes.
#[derive(Clone)]
pub struct TunRouteHandle {
    inner: Arc<Mutex<Option<PlatformRouteGuard>>>,
}

impl TunRouteHandle {
    /// Installs OS routes and policy rules for the given TUN routing plan.
    pub fn install(plan: &TunRoutingPlan) -> Result<(Self, TunRoutingStatus), String> {
        let (guard, status) = PlatformRouteGuard::install(plan)?;
        Ok((
            Self {
                inner: Arc::new(Mutex::new(Some(guard))),
            },
            status,
        ))
    }

    /// Idempotently removes all installed routes, policy rules, and sysctl overrides.
    pub fn teardown(&self) {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(mut g) = guard {
            g.cleanup();
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{ffi::CString, fs, io, os::fd::AsRawFd, thread, time::Duration};

    use netlink_packet_core::{
        NLM_F_ACK, NLM_F_CREATE, NLM_F_DUMP, NLM_F_EXCL, NLM_F_REPLACE, NLM_F_REQUEST,
        NetlinkBuffer, NetlinkHeader, NetlinkMessage, NetlinkPayload,
    };
    use netlink_packet_route::{
        AddressFamily, IpProtocol, RouteNetlinkMessage,
        route::{RouteAttribute, RouteHeader, RouteMessage, RouteProtocol, RouteScope, RouteType},
        rule::{RuleAction, RuleAttribute, RuleHeader, RuleMessage, RulePortRange},
    };
    use netlink_sys::{Socket, SocketAddr, protocols::NETLINK_ROUTE};

    use super::{
        AddrFamily, PRIO_DNS_INTERCEPT, PRIO_EXCLUDE_CIDR, PRIO_FWMARK_BYPASS, PRIO_SUPPRESS_MAIN,
        PolicyRuleSpec, RT_TABLE_MAIN, RouteSpec, RuleProto, TunRoutingPlan, TunRoutingStatus,
    };

    const ALL_RP_FILTER_PATH: &str = "/proc/sys/net/ipv4/conf/all/rp_filter";

    pub struct PlatformRouteGuard {
        installed_rules: Vec<RuleMessage>,
        installed_routes: Vec<RouteMessage>,
        saved_all_rp_filter: Option<String>,
        device: String,
        table: u32,
        cleaned: bool,
    }

    impl Drop for PlatformRouteGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    impl PlatformRouteGuard {
        pub fn install(plan: &TunRoutingPlan) -> Result<(Self, TunRoutingStatus), String> {
            let ifindex = wait_for_interface_index(&plan.device)?;
            let mut nl = NetlinkClient::open()
                .map_err(|e| format!("Failed opening NETLINK_ROUTE socket: {e}"))?;

            // Clean up any stale rules targeting our custom routing table from a prior crash.
            let _ = cleanup_stale_rules(&mut nl, plan);

            let mut guard = Self {
                installed_rules: Vec::new(),
                installed_routes: Vec::new(),
                saved_all_rp_filter: None,
                device: plan.device.clone(),
                table: plan.table,
                cleaned: false,
            };

            let mut warnings: Vec<String> = Vec::new();
            let mut ipv4_active = false;
            let mut ipv6_active = false;

            // 1. Install routes into the dedicated TUN routing table.
            for route_spec in plan.build_route_specs(ifindex) {
                let msg = route_spec_to_message(&route_spec);
                match nl.add_route(msg.clone()) {
                    Ok(()) => {
                        guard.installed_routes.push(msg);
                        match route_spec.family {
                            AddrFamily::V4 => ipv4_active = true,
                            AddrFamily::V6 => ipv6_active = true,
                        }
                    }
                    Err(err)
                        if route_spec.family == AddrFamily::V6 && is_ipv6_unavailable(&err) =>
                    {
                        warnings.push(format!(
                            "IPv6 TUN route skipped (IPv6 unavailable on host: {err})"
                        ));
                    }
                    Err(err) => {
                        guard.cleanup();
                        return Err(format!(
                            "Failed adding {:?} TUN route on '{}' (table {}): {err}",
                            route_spec.family, plan.device, plan.table
                        ));
                    }
                }
            }

            // 2. Relax strict IPv4 rp_filter if needed for full-tunnel policy routing.
            if plan.is_full_tunnel_v4() && ipv4_active {
                match ensure_loose_rp_filter() {
                    Ok(saved) => guard.saved_all_rp_filter = saved,
                    Err(warn_msg) => warnings.push(warn_msg),
                }
            }

            // 3. Install FIB policy rules.
            let mut dport_warning_emitted = false;
            for rule_spec in plan.build_rule_specs() {
                if rule_spec.family == AddrFamily::V6 && !ipv6_active {
                    continue;
                }
                if rule_spec.family == AddrFamily::V4 && !ipv4_active {
                    continue;
                }
                let msg = rule_spec_to_message(&rule_spec);
                match nl.add_rule(msg.clone()) {
                    Ok(added) => {
                        if added {
                            guard.installed_rules.push(msg);
                        }
                    }
                    Err(err) if rule_spec.optional => {
                        if !dport_warning_emitted {
                            dport_warning_emitted = true;
                            warnings.push(format!(
                                "Kernel skipped optional DNS port-53 policy rule ({err}); non-LAN DNS still routes via TUN"
                            ));
                        }
                    }
                    Err(err) if rule_spec.family == AddrFamily::V6 && is_ipv6_unavailable(&err) => {
                        ipv6_active = false;
                        // Roll back any IPv6 rules/routes installed prior to hitting IPv6 unavailability.
                        let mut i = guard.installed_rules.len();
                        while i > 0 {
                            i -= 1;
                            if guard.installed_rules[i].header.family == AddressFamily::Inet6 {
                                let removed = guard.installed_rules.remove(i);
                                let _ = nl.del_rule(removed);
                            }
                        }
                        let mut j = guard.installed_routes.len();
                        while j > 0 {
                            j -= 1;
                            if guard.installed_routes[j].header.address_family
                                == AddressFamily::Inet6
                            {
                                let removed = guard.installed_routes.remove(j);
                                let _ = nl.del_route(removed);
                            }
                        }
                        warnings.push(format!("IPv6 policy routing skipped: {err}"));
                    }
                    Err(err) => {
                        guard.cleanup();
                        return Err(format!(
                            "Failed adding {:?} policy rule (pref {}, table {}): {err}",
                            rule_spec.family, rule_spec.priority, rule_spec.table
                        ));
                    }
                }
            }

            let warning = if warnings.is_empty() {
                None
            } else {
                Some(warnings.join("; "))
            };

            let status = TunRoutingStatus {
                active: ipv4_active || ipv6_active,
                inbound_tag: plan.inbound_tag.clone(),
                device: plan.device.clone(),
                table: plan.table,
                fw_mark: plan.fw_mark,
                bind_interface: None,
                ipv4_active,
                ipv6_active,
                intercept_dns: plan.intercept_dns,
                full_tunnel: plan.is_full_tunnel(),
                rules_installed: guard.installed_rules.len(),
                warning,
            };

            tracing::info!(
                target: "shadowquic::squirrel",
                device = %status.device,
                table = status.table,
                fw_mark = status.fw_mark,
                ipv4 = status.ipv4_active,
                ipv6 = status.ipv6_active,
                rules = status.rules_installed,
                "Installed Linux TUN policy routes"
            );

            Ok((guard, status))
        }

        pub fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;

            if let Ok(mut nl) = NetlinkClient::open() {
                // Remove policy rules first (reverse order) so traffic returns to `main` immediately.
                for rule in self.installed_rules.drain(..).rev() {
                    if let Err(err) = nl.del_rule(rule) {
                        tracing::warn!(
                            target: "shadowquic::squirrel",
                            device = %self.device,
                            table = self.table,
                            %err,
                            "Failed removing TUN policy rule during cleanup"
                        );
                    }
                }
                for route in self.installed_routes.drain(..).rev() {
                    if let Err(err) = nl.del_route(route) {
                        tracing::warn!(
                            target: "shadowquic::squirrel",
                            device = %self.device,
                            table = self.table,
                            %err,
                            "Failed removing TUN route during cleanup"
                        );
                    }
                }
            } else {
                self.installed_rules.clear();
                self.installed_routes.clear();
            }

            if let Some(prev) = self.saved_all_rp_filter.take()
                && let Err(err) = fs::write(ALL_RP_FILTER_PATH, format!("{prev}\n"))
            {
                tracing::warn!(
                    target: "shadowquic::squirrel",
                    %err,
                    "Failed restoring net.ipv4.conf.all.rp_filter"
                );
            }

            tracing::info!(
                target: "shadowquic::squirrel",
                device = %self.device,
                table = self.table,
                "Cleaned up Linux TUN policy routes"
            );
        }
    }

    fn wait_for_interface_index(device: &str) -> Result<u32, String> {
        let c_name = CString::new(device)
            .map_err(|_| format!("TUN device name '{device}' contains NUL byte"))?;
        for attempt in 0..15 {
            let idx = unsafe { libc::if_nametoindex(c_name.as_ptr()) };
            if idx != 0 {
                return Ok(idx);
            }
            if attempt < 14 {
                thread::sleep(Duration::from_millis(20));
            }
        }
        Err(format!(
            "TUN interface '{device}' was not found in the kernel network stack"
        ))
    }

    fn is_ipv6_unavailable(err: &io::Error) -> bool {
        matches!(
            err.raw_os_error(),
            Some(libc::EAFNOSUPPORT | libc::EOPNOTSUPP | libc::ENETUNREACH | libc::EADDRNOTAVAIL)
        )
    }

    /// Checks whether any IPv4 interface enforces strict `rp_filter=1`.
    /// If so, sets `net.ipv4.conf.all.rp_filter=2` (loose mode, since effective RPF is
    /// `max(all, dev)` and `max(2, 1) == 2`) and returns the original value for restoration.
    fn ensure_loose_rp_filter() -> Result<Option<String>, String> {
        let mut any_strict = false;
        if let Ok(entries) = fs::read_dir("/proc/sys/net/ipv4/conf") {
            for entry in entries.flatten() {
                let p = entry.path().join("rp_filter");
                if let Ok(val) = fs::read_to_string(&p)
                    && val.trim() == "1"
                {
                    any_strict = true;
                    break;
                }
            }
        }
        if !any_strict {
            return Ok(None);
        }

        let original = fs::read_to_string(ALL_RP_FILTER_PATH)
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|_| "1".to_owned());

        if original == "2" {
            return Ok(None);
        }

        match fs::write(ALL_RP_FILTER_PATH, "2\n") {
            Ok(()) => {
                tracing::info!(
                    target: "shadowquic::squirrel",
                    previous = %original,
                    "Temporarily switched net.ipv4.conf.all.rp_filter to 2 (loose) for TUN policy routing"
                );
                Ok(Some(original))
            }
            Err(err) => Err(format!(
                "Strict rp_filter=1 detected and cannot write {ALL_RP_FILTER_PATH} ({err}); reply packets on physical NICs may be dropped unless net.ipv4.conf.all.rp_filter=2 (or run as root)"
            )),
        }
    }

    fn cleanup_stale_rules(nl: &mut NetlinkClient, plan: &TunRoutingPlan) -> io::Result<()> {
        let mut families = vec![AddressFamily::Inet];
        if plan.ipv6_enabled {
            families.push(AddressFamily::Inet6);
        }
        for family in families {
            let Ok(existing) = nl.dump_rules(family) else {
                continue;
            };
            let has_our_table = existing
                .iter()
                .any(|r| rule_table_id(r) == Some(plan.table));
            if !has_our_table {
                continue;
            }
            for rule in existing {
                let table = rule_table_id(&rule);
                let prio = rule_priority(&rule);
                let is_ours = table == Some(plan.table)
                    || (table == Some(RT_TABLE_MAIN)
                        && matches!(
                            prio,
                            Some(
                                PRIO_FWMARK_BYPASS
                                    | PRIO_DNS_INTERCEPT
                                    | PRIO_EXCLUDE_CIDR
                                    | PRIO_SUPPRESS_MAIN
                            )
                        ));
                if is_ours {
                    let _ = nl.del_rule(rule);
                }
            }
        }
        Ok(())
    }

    fn rule_table_id(rule: &RuleMessage) -> Option<u32> {
        for attr in &rule.attributes {
            if let RuleAttribute::Table(t) = attr {
                return Some(*t);
            }
        }
        if rule.header.table != 0 {
            Some(u32::from(rule.header.table))
        } else {
            None
        }
    }

    fn rule_priority(rule: &RuleMessage) -> Option<u32> {
        for attr in &rule.attributes {
            if let RuleAttribute::Priority(p) = attr {
                return Some(*p);
            }
        }
        None
    }

    fn to_nl_family(family: AddrFamily) -> AddressFamily {
        match family {
            AddrFamily::V4 => AddressFamily::Inet,
            AddrFamily::V6 => AddressFamily::Inet6,
        }
    }

    fn route_spec_to_message(spec: &RouteSpec) -> RouteMessage {
        let mut msg = RouteMessage::default();
        msg.header = RouteHeader {
            address_family: to_nl_family(spec.family),
            destination_prefix_length: 0,
            source_prefix_length: 0,
            tos: 0,
            table: u8::try_from(spec.table).unwrap_or(RouteHeader::RT_TABLE_UNSPEC),
            protocol: RouteProtocol::Static,
            scope: match spec.family {
                AddrFamily::V4 => RouteScope::Link,
                AddrFamily::V6 => RouteScope::Universe,
            },
            kind: RouteType::Unicast,
            flags: Default::default(),
        };
        msg.attributes = vec![
            RouteAttribute::Table(spec.table),
            RouteAttribute::Oif(spec.oif),
        ];
        msg
    }

    fn rule_spec_to_message(spec: &PolicyRuleSpec) -> RuleMessage {
        let mut msg = RuleMessage::default();
        let (dst_len, dst_attr) = match spec.destination {
            Some((ip, prefix)) => (prefix, Some(RuleAttribute::Destination(ip))),
            None => (0, None),
        };
        msg.header = RuleHeader {
            family: to_nl_family(spec.family),
            dst_len,
            src_len: 0,
            tos: 0,
            table: u8::try_from(spec.table).unwrap_or(0),
            action: RuleAction::ToTable,
            flags: Default::default(),
        };
        let mut attrs = Vec::with_capacity(6);
        attrs.push(RuleAttribute::Priority(spec.priority));
        attrs.push(RuleAttribute::Table(spec.table));
        if let Some(mark) = spec.fw_mark {
            attrs.push(RuleAttribute::FwMark(mark));
            attrs.push(RuleAttribute::FwMask(u32::MAX));
        }
        if let Some(dst) = dst_attr {
            attrs.push(dst);
        }
        if let Some(suppress) = spec.suppress_prefixlen {
            attrs.push(RuleAttribute::SuppressPrefixLen(suppress));
        }
        if let Some(proto) = spec.ip_proto {
            attrs.push(RuleAttribute::IpProtocol(match proto {
                RuleProto::Udp => IpProtocol::Udp,
                RuleProto::Tcp => IpProtocol::Tcp,
            }));
        }
        if let Some(port) = spec.dport {
            attrs.push(RuleAttribute::DestinationPortRange(RulePortRange {
                start: port,
                end: port,
            }));
        }
        msg.attributes = attrs;
        msg
    }

    struct NetlinkClient {
        socket: Socket,
        seq: u32,
    }

    impl NetlinkClient {
        fn open() -> io::Result<Self> {
            let mut socket = Socket::new(NETLINK_ROUTE)?;
            let _ = socket.bind_auto()?;
            socket.connect(&SocketAddr::new(0, 0))?;
            // Guard against blocking forever on unexpected kernel responses.
            let tv = libc::timeval {
                tv_sec: 5,
                tv_usec: 0,
            };
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVTIMEO,
                    &tv as *const libc::timeval as *const libc::c_void,
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                );
            }
            Ok(Self { socket, seq: 1 })
        }

        fn next_seq(&mut self) -> u32 {
            let s = self.seq;
            self.seq = self.seq.wrapping_add(1).max(1);
            s
        }

        fn send_and_ack(&mut self, msg: RouteNetlinkMessage, extra_flags: u16) -> io::Result<()> {
            let seq = self.next_seq();
            let mut header = NetlinkHeader::default();
            header.sequence_number = seq;
            header.flags = NLM_F_REQUEST | NLM_F_ACK | extra_flags;

            let mut packet = NetlinkMessage::new(header, NetlinkPayload::InnerMessage(msg));
            packet.finalize();

            let mut tx = vec![0u8; packet.header.length as usize];
            packet.serialize(&mut tx[..]);
            self.socket.send(&tx, 0)?;

            let mut rx = vec![0u8; 16384];
            loop {
                let mut slice = &mut rx[..];
                let n = self.socket.recv(&mut slice, 0)?;
                let mut offset = 0usize;
                while offset < n {
                    let remaining = &rx[offset..n];
                    let nl_buf = NetlinkBuffer::new_checked(remaining)
                        .map_err(|e| io::Error::other(format!("Invalid netlink reply: {e}")))?;
                    let msg_len = nl_buf.length() as usize;
                    if msg_len == 0 {
                        return Err(io::Error::other("Zero-length netlink reply"));
                    }
                    let reply =
                        NetlinkMessage::<RouteNetlinkMessage>::deserialize(&remaining[..msg_len])
                            .map_err(|e| io::Error::other(format!("Netlink decode error: {e}")))?;

                    if reply.header.sequence_number == seq {
                        match reply.payload {
                            NetlinkPayload::Error(err) => {
                                if err.code.is_none() {
                                    return Ok(());
                                }
                                return Err(err.to_io());
                            }
                            NetlinkPayload::Done(_) => return Ok(()),
                            _ => {}
                        }
                    }

                    let aligned = (msg_len + 3) & !3;
                    offset = offset.saturating_add(aligned);
                }
            }
        }

        fn dump_rules(&mut self, family: AddressFamily) -> io::Result<Vec<RuleMessage>> {
            let seq = self.next_seq();
            let mut req = RuleMessage::default();
            req.header.family = family;

            let mut header = NetlinkHeader::default();
            header.sequence_number = seq;
            header.flags = NLM_F_REQUEST | NLM_F_DUMP;

            let mut packet = NetlinkMessage::new(
                header,
                NetlinkPayload::InnerMessage(RouteNetlinkMessage::GetRule(req)),
            );
            packet.finalize();

            let mut tx = vec![0u8; packet.header.length as usize];
            packet.serialize(&mut tx[..]);
            self.socket.send(&tx, 0)?;

            let mut rules = Vec::new();
            let mut rx = vec![0u8; 32768];
            loop {
                let mut slice = &mut rx[..];
                let n = self.socket.recv(&mut slice, 0)?;
                let mut offset = 0usize;
                while offset < n {
                    let remaining = &rx[offset..n];
                    let nl_buf = NetlinkBuffer::new_checked(remaining).map_err(|e| {
                        io::Error::other(format!("Invalid netlink dump reply: {e}"))
                    })?;
                    let msg_len = nl_buf.length() as usize;
                    if msg_len == 0 {
                        return Err(io::Error::other("Zero-length netlink dump reply"));
                    }
                    let reply = NetlinkMessage::<RouteNetlinkMessage>::deserialize(
                        &remaining[..msg_len],
                    )
                    .map_err(|e| io::Error::other(format!("Netlink dump decode error: {e}")))?;

                    if reply.header.sequence_number == seq {
                        match reply.payload {
                            NetlinkPayload::InnerMessage(RouteNetlinkMessage::NewRule(r)) => {
                                rules.push(r);
                            }
                            NetlinkPayload::Done(_) => return Ok(rules),
                            NetlinkPayload::Error(err) => {
                                if err.code.is_some() {
                                    return Err(err.to_io());
                                }
                                return Ok(rules);
                            }
                            _ => {}
                        }
                    }

                    let aligned = (msg_len + 3) & !3;
                    offset = offset.saturating_add(aligned);
                }
            }
        }

        fn add_route(&mut self, msg: RouteMessage) -> io::Result<()> {
            self.send_and_ack(
                RouteNetlinkMessage::NewRoute(msg),
                NLM_F_CREATE | NLM_F_REPLACE,
            )
        }

        fn del_route(&mut self, msg: RouteMessage) -> io::Result<()> {
            match self.send_and_ack(RouteNetlinkMessage::DelRoute(msg), 0) {
                Ok(()) => Ok(()),
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::ESRCH | libc::ENOENT | libc::ENODEV)
                    ) =>
                {
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }

        /// Adds a policy rule, returning `Ok(true)` if newly added or `Ok(false)` if already present.
        fn add_rule(&mut self, msg: RuleMessage) -> io::Result<bool> {
            match self.send_and_ack(RouteNetlinkMessage::NewRule(msg), NLM_F_CREATE | NLM_F_EXCL) {
                Ok(()) => Ok(true),
                Err(e) if e.raw_os_error() == Some(libc::EEXIST) => Ok(false),
                Err(e) => Err(e),
            }
        }

        fn del_rule(&mut self, msg: RuleMessage) -> io::Result<()> {
            match self.send_and_ack(RouteNetlinkMessage::DelRule(msg), 0) {
                Ok(()) => Ok(()),
                Err(e) if matches!(e.raw_os_error(), Some(libc::ESRCH | libc::ENOENT)) => Ok(()),
                Err(e) => Err(e),
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::{
        ffi::c_void,
        mem,
        net::{Ipv4Addr, Ipv6Addr},
        ptr, slice, thread,
        time::Duration,
    };

    use ipnet::{Ipv4Net, Ipv6Net};
    use windows::{
        Win32::{
            Foundation::{
                CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND,
                ERROR_OBJECT_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, WIN32_ERROR,
            },
            NetworkManagement::{
                IpHelper::{
                    ConvertInterfaceAliasToLuid, ConvertInterfaceLuidToAlias,
                    ConvertInterfaceLuidToGuid, ConvertInterfaceLuidToIndex, CreateIpForwardEntry2,
                    DNS_INTERFACE_SETTINGS, DNS_INTERFACE_SETTINGS_VERSION1, DNS_SETTING_IPV6,
                    DNS_SETTING_NAMESERVER, DeleteIpForwardEntry2, FreeMibTable,
                    GetIpForwardTable2, GetIpInterfaceEntry, InitializeIpForwardEntry,
                    InitializeIpInterfaceEntry, MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
                    MIB_IPINTERFACE_ROW, SetIpInterfaceEntry,
                },
                Ndis::NET_LUID_LH,
            },
            Networking::WinSock::{
                ADDRESS_FAMILY, AF_INET, AF_INET6, IN_ADDR, IN6_ADDR, SOCKADDR_IN, SOCKADDR_IN6,
                SOCKADDR_INET,
            },
            Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
            System::{
                LibraryLoader::{GetModuleHandleW, GetProcAddress},
                Threading::{GetCurrentProcess, OpenProcessToken},
            },
        },
        core::{GUID, PCSTR, PCWSTR, PWSTR},
    };

    use super::{AddrFamily, TunRoutingPlan, TunRoutingStatus, tun_dns_peer_v4, tun_dns_peer_v6};

    const IF_TYPE_SOFTWARE_LOOPBACK: u16 = 24;
    const TUN_INTERFACE_METRIC: u32 = 1;

    type SetInterfaceDnsSettingsFn =
        unsafe extern "system" fn(GUID, *const DNS_INTERFACE_SETTINGS) -> WIN32_ERROR;

    pub fn is_elevated_administrator() -> bool {
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>()),
                mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            ok && elevation.TokenIsElevated != 0
        }
    }

    /// Detects the primary physical egress interface alias (e.g. `"Ethernet"`, `"Wi-Fi"`)
    /// from the lowest-metric non-loopback default route (`0.0.0.0/0`, falling back to `::/0`),
    /// excluding `exclude_alias` (the TUN device itself).
    pub fn detect_default_egress_interface(exclude_alias: &str) -> Option<String> {
        let excluded_luid = alias_to_luid(exclude_alias).ok();
        let best = find_best_default_route(AF_INET, excluded_luid)
            .or_else(|| find_best_default_route(AF_INET6, excluded_luid))?;
        luid_to_alias(&best.luid)
    }

    #[derive(Clone, Copy)]
    struct DefaultGateway {
        luid: NET_LUID_LH,
        next_hop: SOCKADDR_INET,
    }

    #[derive(Clone, Copy)]
    struct SavedInterfaceMetric {
        family: ADDRESS_FAMILY,
        luid: NET_LUID_LH,
        use_automatic_metric: bool,
        metric: u32,
    }

    pub struct PlatformRouteGuard {
        installed_routes: Vec<MIB_IPFORWARD_ROW2>,
        saved_metrics: Vec<SavedInterfaceMetric>,
        tun_guid: Option<GUID>,
        dns_v4_set: bool,
        dns_v6_set: bool,
        device: String,
        cleaned: bool,
    }

    impl Drop for PlatformRouteGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    impl PlatformRouteGuard {
        pub fn install(plan: &TunRoutingPlan) -> Result<(Self, TunRoutingStatus), String> {
            let (tun_luid, _tun_ifindex) = wait_for_interface_luid(&plan.device)?;
            let mut tun_guid = GUID::default();
            let has_guid =
                unsafe { ConvertInterfaceLuidToGuid(&tun_luid, &mut tun_guid) } == ERROR_SUCCESS;

            // Discover physical default gateways BEFORE adding TUN routes (for exclude-routes).
            let phys_v4 = find_best_default_route(AF_INET, Some(tun_luid));
            let phys_v6 = find_best_default_route(AF_INET6, Some(tun_luid));

            let mut guard = Self {
                installed_routes: Vec::new(),
                saved_metrics: Vec::new(),
                tun_guid: has_guid.then_some(tun_guid),
                dns_v4_set: false,
                dns_v6_set: false,
                device: plan.device.clone(),
                cleaned: false,
            };

            let mut warnings: Vec<String> = Vec::new();
            let mut ipv4_active = false;
            let mut ipv6_active = false;

            if plan.is_full_tunnel() && plan.bind_interface.is_none() {
                warnings.push(
                    "No active physical default interface was detected for outbound bind-interface; ensure outbounds specify bind-interface to avoid TUN routing loops".to_owned(),
                );
            }

            // 1. IPv4 routes & interface metric.
            if plan.has_tun_targets(AddrFamily::V4) {
                if plan.is_full_tunnel_v4() {
                    match set_interface_metric(AF_INET, tun_luid, TUN_INTERFACE_METRIC) {
                        Ok(saved) => guard.saved_metrics.push(saved),
                        Err(err) => {
                            guard.cleanup();
                            return Err(format!(
                                "Failed setting IPv4 metric on Wintun adapter '{}': {err}",
                                plan.device
                            ));
                        }
                    }
                }

                if let Some(fake_v4) = plan.fake_ip_v4 {
                    let row = build_v4_route(tun_luid, fake_v4, on_link_v4_next_hop(), 0);
                    match add_forward_entry(&row) {
                        Ok(true) => guard.installed_routes.push(row),
                        Ok(false) => {}
                        Err(err) => {
                            guard.cleanup();
                            return Err(format!(
                                "Failed adding IPv4 Fake-IP route {fake_v4} on '{}': {err}",
                                plan.device
                            ));
                        }
                    }
                }

                if plan.is_full_tunnel_v4() {
                    let default_v4: Ipv4Net = "0.0.0.0/0".parse().unwrap();
                    let row = build_v4_route(tun_luid, default_v4, on_link_v4_next_hop(), 0);
                    match add_forward_entry(&row) {
                        Ok(true) => guard.installed_routes.push(row),
                        Ok(false) => {}
                        Err(err) => {
                            guard.cleanup();
                            return Err(format!(
                                "Failed adding IPv4 default route on '{}': {err}",
                                plan.device
                            ));
                        }
                    }

                    // User-configured exclude-routes bypass TUN via the physical default gateway.
                    if let Some(gw) = phys_v4 {
                        for &net in &plan.user_exclude_v4 {
                            let row = build_v4_route(gw.luid, net, gw.next_hop, 0);
                            match add_forward_entry(&row) {
                                Ok(true) => guard.installed_routes.push(row),
                                Ok(false) => {}
                                Err(err) => warnings
                                    .push(format!("Skipped IPv4 exclude route {net}: {err}")),
                            }
                        }
                    } else if !plan.user_exclude_v4.is_empty() {
                        warnings.push(
                            "No physical IPv4 gateway found for tun-routing.exclude-routes"
                                .to_owned(),
                        );
                    }
                } else {
                    for &net in &plan.include_v4 {
                        let row = build_v4_route(tun_luid, net, on_link_v4_next_hop(), 0);
                        match add_forward_entry(&row) {
                            Ok(true) => guard.installed_routes.push(row),
                            Ok(false) => {}
                            Err(err) => {
                                guard.cleanup();
                                return Err(format!(
                                    "Failed adding IPv4 include route {net} on '{}': {err}",
                                    plan.device
                                ));
                            }
                        }
                    }
                }
                ipv4_active = true;
            }

            // 2. IPv6 routes & interface metric (best-effort if host lacks IPv6).
            if plan.has_tun_targets(AddrFamily::V6) {
                let mut v6_failed: Option<String> = None;
                let v6_route_start = guard.installed_routes.len();
                let v6_metric_start = guard.saved_metrics.len();

                if plan.is_full_tunnel_v6() {
                    match set_interface_metric(AF_INET6, tun_luid, TUN_INTERFACE_METRIC) {
                        Ok(saved) => guard.saved_metrics.push(saved),
                        Err(err) => v6_failed = Some(err),
                    }
                }

                if v6_failed.is_none()
                    && let Some(fake_v6) = plan.fake_ip_v6
                {
                    let row = build_v6_route(tun_luid, fake_v6, on_link_v6_next_hop(), 0);
                    match add_forward_entry(&row) {
                        Ok(true) => guard.installed_routes.push(row),
                        Ok(false) => {}
                        Err(err) => v6_failed = Some(err),
                    }
                }

                if v6_failed.is_none() {
                    if plan.is_full_tunnel_v6() {
                        let default_v6: Ipv6Net = "::/0".parse().unwrap();
                        let row = build_v6_route(tun_luid, default_v6, on_link_v6_next_hop(), 0);
                        match add_forward_entry(&row) {
                            Ok(true) => guard.installed_routes.push(row),
                            Ok(false) => {}
                            Err(err) => v6_failed = Some(err),
                        }

                        if v6_failed.is_none()
                            && let Some(gw) = phys_v6
                        {
                            for &net in &plan.user_exclude_v6 {
                                let row = build_v6_route(gw.luid, net, gw.next_hop, 0);
                                match add_forward_entry(&row) {
                                    Ok(true) => guard.installed_routes.push(row),
                                    Ok(false) => {}
                                    Err(err) => warnings
                                        .push(format!("Skipped IPv6 exclude route {net}: {err}")),
                                }
                            }
                        }
                    } else {
                        for &net in &plan.include_v6 {
                            let row = build_v6_route(tun_luid, net, on_link_v6_next_hop(), 0);
                            match add_forward_entry(&row) {
                                Ok(true) => guard.installed_routes.push(row),
                                Ok(false) => {}
                                Err(err) => {
                                    v6_failed = Some(err);
                                    break;
                                }
                            }
                        }
                    }
                }

                if let Some(err) = v6_failed {
                    // Roll back partial IPv6 changes and proceed with IPv4.
                    for row in guard.installed_routes.drain(v6_route_start..).rev() {
                        let _ = delete_forward_entry(&row);
                    }
                    for saved in guard.saved_metrics.drain(v6_metric_start..).rev() {
                        let _ = restore_interface_metric(&saved);
                    }
                    warnings.push(format!("IPv6 TUN routing skipped: {err}"));
                } else {
                    ipv6_active = true;
                }
            }

            // 3. Configure Wintun adapter DNS so Windows DNS queries traverse TUN for interception.
            if plan.intercept_dns {
                if let Some(guid) = guard.tun_guid {
                    if ipv4_active {
                        let peer_v4 = tun_dns_peer_v4(plan.tun_ipv4);
                        match set_interface_dns(guid, false, &peer_v4.to_string()) {
                            Ok(()) => guard.dns_v4_set = true,
                            Err(err) => {
                                warnings.push(format!("Skipped Wintun IPv4 DNS assignment ({err})"))
                            }
                        }
                    }
                    if ipv6_active && let Some(v6_net) = plan.tun_ipv6 {
                        let peer_v6 = tun_dns_peer_v6(v6_net);
                        match set_interface_dns(guid, true, &peer_v6.to_string()) {
                            Ok(()) => guard.dns_v6_set = true,
                            Err(err) => {
                                warnings.push(format!("Skipped Wintun IPv6 DNS assignment ({err})"))
                            }
                        }
                    }
                } else {
                    warnings.push(
                        "Could not resolve Wintun adapter GUID for automatic DNS configuration"
                            .to_owned(),
                    );
                }
            }

            let warning = if warnings.is_empty() {
                None
            } else {
                Some(warnings.join("; "))
            };

            let status = TunRoutingStatus {
                active: ipv4_active || ipv6_active,
                inbound_tag: plan.inbound_tag.clone(),
                device: plan.device.clone(),
                table: plan.table,
                fw_mark: plan.fw_mark,
                bind_interface: plan.bind_interface.clone(),
                ipv4_active,
                ipv6_active,
                intercept_dns: plan.intercept_dns,
                full_tunnel: plan.is_full_tunnel(),
                rules_installed: guard.installed_routes.len(),
                warning,
            };

            tracing::info!(
                target: "shadowquic::squirrel",
                device = %status.device,
                bind_interface = ?status.bind_interface,
                ipv4 = status.ipv4_active,
                ipv6 = status.ipv6_active,
                routes = status.rules_installed,
                "Installed Windows TUN routes"
            );

            Ok((guard, status))
        }

        pub fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;

            if let Some(guid) = self.tun_guid {
                if self.dns_v4_set {
                    let _ = set_interface_dns(guid, false, "");
                    self.dns_v4_set = false;
                }
                if self.dns_v6_set {
                    let _ = set_interface_dns(guid, true, "");
                    self.dns_v6_set = false;
                }
            }

            for row in self.installed_routes.drain(..).rev() {
                if let Err(err) = delete_forward_entry(&row) {
                    tracing::warn!(
                        target: "shadowquic::squirrel",
                        device = %self.device,
                        %err,
                        "Failed removing Windows TUN route during cleanup"
                    );
                }
            }

            for saved in self.saved_metrics.drain(..).rev() {
                let _ = restore_interface_metric(&saved);
            }

            tracing::info!(
                target: "shadowquic::squirrel",
                device = %self.device,
                "Cleaned up Windows TUN routes"
            );
        }
    }

    fn alias_to_luid(alias: &str) -> Result<NET_LUID_LH, WIN32_ERROR> {
        let wide: Vec<u16> = alias.encode_utf16().chain(std::iter::once(0)).collect();
        let mut luid = NET_LUID_LH::default();
        let err = unsafe { ConvertInterfaceAliasToLuid(PCWSTR(wide.as_ptr()), &mut luid) };
        if err == ERROR_SUCCESS {
            Ok(luid)
        } else {
            Err(err)
        }
    }

    fn luid_to_alias(luid: &NET_LUID_LH) -> Option<String> {
        let mut buf = [0u16; 257];
        let err = unsafe { ConvertInterfaceLuidToAlias(luid, &mut buf) };
        if err != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let alias = String::from_utf16_lossy(&buf[..len]);
        (!alias.trim().is_empty()).then_some(alias)
    }

    fn wait_for_interface_luid(device: &str) -> Result<(NET_LUID_LH, u32), String> {
        for attempt in 0..30 {
            if let Ok(luid) = alias_to_luid(device) {
                let mut ifindex = 0u32;
                if unsafe { ConvertInterfaceLuidToIndex(&luid, &mut ifindex) } == ERROR_SUCCESS
                    && ifindex != 0
                {
                    return Ok((luid, ifindex));
                }
            }
            if attempt < 29 {
                thread::sleep(Duration::from_millis(30));
            }
        }
        Err(format!(
            "Wintun interface '{device}' was not found in the Windows network stack"
        ))
    }

    fn is_loopback_luid(luid: NET_LUID_LH) -> bool {
        let if_type = (unsafe { luid.Value } >> 48) as u16;
        if_type == IF_TYPE_SOFTWARE_LOOPBACK
    }

    fn interface_metric(family: ADDRESS_FAMILY, luid: NET_LUID_LH) -> Option<u32> {
        let mut row = MIB_IPINTERFACE_ROW::default();
        unsafe { InitializeIpInterfaceEntry(&mut row) };
        row.Family = family;
        row.InterfaceLuid = luid;
        if unsafe { GetIpInterfaceEntry(&mut row) } == ERROR_SUCCESS {
            Some(row.Metric)
        } else {
            None
        }
    }

    fn find_best_default_route(
        family: ADDRESS_FAMILY,
        exclude_luid: Option<NET_LUID_LH>,
    ) -> Option<DefaultGateway> {
        let mut table_ptr: *mut MIB_IPFORWARD_TABLE2 = ptr::null_mut();
        let err = unsafe { GetIpForwardTable2(family, &mut table_ptr) };
        if err != ERROR_SUCCESS || table_ptr.is_null() {
            return None;
        }

        let excluded_val = exclude_luid.map(|l| unsafe { l.Value });
        let mut best: Option<(u64, DefaultGateway)> = None;

        unsafe {
            let count = (*table_ptr).NumEntries as usize;
            let entries = slice::from_raw_parts((*table_ptr).Table.as_ptr(), count);
            for row in entries {
                if row.DestinationPrefix.PrefixLength != 0 || row.Loopback {
                    continue;
                }
                if is_loopback_luid(row.InterfaceLuid) {
                    continue;
                }
                if excluded_val == Some(row.InterfaceLuid.Value) {
                    continue;
                }
                let if_metric = interface_metric(family, row.InterfaceLuid).unwrap_or(0);
                let total_metric = u64::from(if_metric).saturating_add(u64::from(row.Metric));
                if best.is_none_or(|(m, _)| total_metric < m) {
                    best = Some((
                        total_metric,
                        DefaultGateway {
                            luid: row.InterfaceLuid,
                            next_hop: row.NextHop,
                        },
                    ));
                }
            }
            FreeMibTable(table_ptr.cast());
        }

        best.map(|(_, gw)| gw)
    }

    fn set_interface_metric(
        family: ADDRESS_FAMILY,
        luid: NET_LUID_LH,
        metric: u32,
    ) -> Result<SavedInterfaceMetric, String> {
        let mut row = MIB_IPINTERFACE_ROW::default();
        unsafe { InitializeIpInterfaceEntry(&mut row) };
        row.Family = family;
        row.InterfaceLuid = luid;
        let get_err = unsafe { GetIpInterfaceEntry(&mut row) };
        if get_err != ERROR_SUCCESS {
            return Err(format_win32_error("GetIpInterfaceEntry", get_err));
        }

        let saved = SavedInterfaceMetric {
            family,
            luid,
            use_automatic_metric: row.UseAutomaticMetric,
            metric: row.Metric,
        };

        row.UseAutomaticMetric = false;
        row.Metric = metric;
        // Win32 requires `SitePrefixLength = 0` for IPv4 calls to `SetIpInterfaceEntry`.
        if family == AF_INET {
            row.SitePrefixLength = 0;
        }

        let set_err = unsafe { SetIpInterfaceEntry(&mut row) };
        if set_err != ERROR_SUCCESS {
            return Err(format_win32_error("SetIpInterfaceEntry", set_err));
        }
        Ok(saved)
    }

    fn restore_interface_metric(saved: &SavedInterfaceMetric) -> Result<(), String> {
        let mut row = MIB_IPINTERFACE_ROW::default();
        unsafe { InitializeIpInterfaceEntry(&mut row) };
        row.Family = saved.family;
        row.InterfaceLuid = saved.luid;
        let get_err = unsafe { GetIpInterfaceEntry(&mut row) };
        if get_err == ERROR_NOT_FOUND {
            return Ok(());
        }
        if get_err != ERROR_SUCCESS {
            return Err(format_win32_error("GetIpInterfaceEntry", get_err));
        }
        row.UseAutomaticMetric = saved.use_automatic_metric;
        row.Metric = saved.metric;
        if saved.family == AF_INET {
            row.SitePrefixLength = 0;
        }
        let set_err = unsafe { SetIpInterfaceEntry(&mut row) };
        if set_err == ERROR_SUCCESS || set_err == ERROR_NOT_FOUND {
            Ok(())
        } else {
            Err(format_win32_error("SetIpInterfaceEntry", set_err))
        }
    }

    fn on_link_v4_next_hop() -> SOCKADDR_INET {
        sockaddr_v4(Ipv4Addr::UNSPECIFIED)
    }

    fn on_link_v6_next_hop() -> SOCKADDR_INET {
        sockaddr_v6(Ipv6Addr::UNSPECIFIED)
    }

    fn sockaddr_v4(addr: Ipv4Addr) -> SOCKADDR_INET {
        let sin = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_addr: IN_ADDR {
                S_un: windows::Win32::Networking::WinSock::IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes(addr.octets()),
                },
            },
            ..Default::default()
        };
        SOCKADDR_INET { Ipv4: sin }
    }

    fn sockaddr_v6(addr: Ipv6Addr) -> SOCKADDR_INET {
        let sin6 = SOCKADDR_IN6 {
            sin6_family: AF_INET6,
            sin6_addr: IN6_ADDR {
                u: windows::Win32::Networking::WinSock::IN6_ADDR_0 {
                    Byte: addr.octets(),
                },
            },
            ..Default::default()
        };
        SOCKADDR_INET { Ipv6: sin6 }
    }

    fn build_v4_route(
        luid: NET_LUID_LH,
        net: Ipv4Net,
        next_hop: SOCKADDR_INET,
        metric: u32,
    ) -> MIB_IPFORWARD_ROW2 {
        let mut row = MIB_IPFORWARD_ROW2::default();
        unsafe { InitializeIpForwardEntry(&mut row) };
        row.InterfaceLuid = luid;
        row.DestinationPrefix.Prefix = sockaddr_v4(net.network());
        row.DestinationPrefix.PrefixLength = net.prefix_len();
        row.NextHop = next_hop;
        row.Metric = metric;
        row
    }

    fn build_v6_route(
        luid: NET_LUID_LH,
        net: Ipv6Net,
        next_hop: SOCKADDR_INET,
        metric: u32,
    ) -> MIB_IPFORWARD_ROW2 {
        let mut row = MIB_IPFORWARD_ROW2::default();
        unsafe { InitializeIpForwardEntry(&mut row) };
        row.InterfaceLuid = luid;
        row.DestinationPrefix.Prefix = sockaddr_v6(net.network());
        row.DestinationPrefix.PrefixLength = net.prefix_len();
        row.NextHop = next_hop;
        row.Metric = metric;
        row
    }

    fn add_forward_entry(row: &MIB_IPFORWARD_ROW2) -> Result<bool, String> {
        let err = unsafe { CreateIpForwardEntry2(row) };
        if err == ERROR_SUCCESS {
            Ok(true)
        } else if err == ERROR_OBJECT_ALREADY_EXISTS {
            Ok(false)
        } else {
            Err(format_win32_error("CreateIpForwardEntry2", err))
        }
    }

    fn delete_forward_entry(row: &MIB_IPFORWARD_ROW2) -> Result<(), String> {
        let err = unsafe { DeleteIpForwardEntry2(row) };
        if err == ERROR_SUCCESS || err == ERROR_NOT_FOUND || err == ERROR_INVALID_PARAMETER {
            Ok(())
        } else {
            Err(format_win32_error("DeleteIpForwardEntry2", err))
        }
    }

    /// Dynamically resolves `SetInterfaceDnsSettings` from `iphlpapi.dll` (Windows 10 2004+)
    /// so the binary still starts cleanly on Windows 10 1809/1909.
    fn set_interface_dns(guid: GUID, ipv6: bool, servers: &str) -> Result<(), String> {
        let dll_name: Vec<u16> = "iphlpapi.dll\0".encode_utf16().collect();
        let func: SetInterfaceDnsSettingsFn = unsafe {
            let module = GetModuleHandleW(PCWSTR(dll_name.as_ptr()))
                .map_err(|e| format!("iphlpapi.dll not loaded: {e}"))?;
            let proc = GetProcAddress(module, PCSTR(c"SetInterfaceDnsSettings".as_ptr().cast()))
                .ok_or_else(|| {
                    "SetInterfaceDnsSettings unavailable on this Windows build".to_owned()
                })?;
            mem::transmute(proc)
        };

        let mut wide_ns: Vec<u16> = servers.encode_utf16().chain(std::iter::once(0)).collect();
        let mut flags = u64::from(DNS_SETTING_NAMESERVER);
        if ipv6 {
            flags |= u64::from(DNS_SETTING_IPV6);
        }
        let settings = DNS_INTERFACE_SETTINGS {
            Version: DNS_INTERFACE_SETTINGS_VERSION1,
            Flags: flags,
            NameServer: PWSTR(wide_ns.as_mut_ptr()),
            ..Default::default()
        };
        let err = unsafe { func(guid, &settings) };
        if err == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format_win32_error("SetInterfaceDnsSettings", err))
        }
    }

    fn format_win32_error(api: &str, err: WIN32_ERROR) -> String {
        if err == ERROR_ACCESS_DENIED {
            format!("{api} failed: Access is denied (ERROR_ACCESS_DENIED)")
        } else {
            format!("{api} failed with Win32 error {}", err.0)
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{ffi::CString, process::Command, thread, time::Duration};

    use ipnet::{Ipv4Net, Ipv6Net};

    use super::{
        TunRoutingPlan, TunRoutingStatus, parse_macos_dns_servers_output,
        parse_macos_route_get_output, parse_macos_service_for_device, tun_dns_peer_v4,
        tun_dns_peer_v6,
    };

    #[derive(Debug, Clone)]
    enum RouteTarget {
        Interface(String),
        Gateway(String),
    }

    #[derive(Debug, Clone)]
    struct InstalledRoute {
        v6: bool,
        host: bool,
        destination: String,
        target: RouteTarget,
    }

    #[derive(Debug, Clone)]
    struct SavedDnsConfig {
        service: String,
        servers: Vec<String>,
    }

    fn interface_exists(name: &str) -> bool {
        let Ok(c_name) = CString::new(name) else {
            return false;
        };
        unsafe { libc::if_nametoindex(c_name.as_ptr()) != 0 }
    }

    /// Selects the first unused `utun<N>` interface name starting at `start_unit`.
    pub fn pick_available_utun_name(start_unit: u32) -> String {
        for offset in 0..64u32 {
            let candidate = format!("utun{}", start_unit.saturating_add(offset));
            if !interface_exists(&candidate) {
                return candidate;
            }
        }
        format!("utun{start_unit}")
    }

    fn query_default_route(v6: bool, exclude_device: &str) -> (Option<String>, Option<String>) {
        let mut cmd = Command::new("/sbin/route");
        cmd.arg("-n").arg("get");
        if v6 {
            cmd.arg("-inet6");
        }
        cmd.arg("default");
        let Ok(out) = cmd.output() else {
            return (None, None);
        };
        if !out.status.success() {
            return (None, None);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let (iface, gw) = parse_macos_route_get_output(&text);
        if iface
            .as_deref()
            .is_some_and(|i| i == exclude_device || i == "lo0")
        {
            return (None, None);
        }
        (iface, gw)
    }

    /// Detects the primary physical egress interface (e.g. `"en0"`) from macOS's default route,
    /// excluding `exclude_device` (the utun device itself).
    pub fn detect_default_egress_interface(exclude_device: &str) -> Option<String> {
        query_default_route(false, exclude_device)
            .0
            .or_else(|| query_default_route(true, exclude_device).0)
    }

    fn wait_for_interface(device: &str) -> Result<(), String> {
        for _ in 0..50 {
            if interface_exists(device) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
        Err(format!(
            "macOS utun interface '{device}' was not found in the network stack"
        ))
    }

    fn run_route_cmd(action: &str, route: &InstalledRoute) -> Result<(), String> {
        let mut cmd = Command::new("/sbin/route");
        cmd.arg("-n").arg(action);
        if route.v6 {
            cmd.arg("-inet6");
        }
        if route.host {
            cmd.arg("-host");
        } else {
            cmd.arg("-net");
        }
        cmd.arg(&route.destination);
        match &route.target {
            RouteTarget::Interface(dev) => {
                cmd.arg("-interface").arg(dev);
            }
            RouteTarget::Gateway(gw) => {
                cmd.arg(gw);
            }
        }
        let out = cmd
            .output()
            .map_err(|e| format!("Failed executing /sbin/route {action}: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(format!(
            "route {action} {} failed: {detail}",
            route.destination
        ))
    }

    fn route_v4(net: Ipv4Net, target: RouteTarget) -> InstalledRoute {
        if net.prefix_len() >= 32 {
            InstalledRoute {
                v6: false,
                host: true,
                destination: net.addr().to_string(),
                target,
            }
        } else {
            InstalledRoute {
                v6: false,
                host: false,
                destination: format!("{}/{}", net.network(), net.prefix_len()),
                target,
            }
        }
    }

    fn route_v6(net: Ipv6Net, target: RouteTarget) -> InstalledRoute {
        if net.prefix_len() >= 128 {
            InstalledRoute {
                v6: true,
                host: true,
                destination: net.addr().to_string(),
                target,
            }
        } else {
            InstalledRoute {
                v6: true,
                host: false,
                destination: format!("{}/{}", net.network(), net.prefix_len()),
                target,
            }
        }
    }

    fn find_network_service_for_device(device: &str) -> Option<String> {
        let out = Command::new("/usr/sbin/networksetup")
            .arg("-listnetworkserviceorder")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        parse_macos_service_for_device(&text, device)
    }

    fn get_service_dns_servers(service: &str) -> Result<Vec<String>, String> {
        let out = Command::new("/usr/sbin/networksetup")
            .args(["-getdnsservers", service])
            .output()
            .map_err(|e| format!("Failed running networksetup -getdnsservers: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(format!(
                "networksetup -getdnsservers '{service}' failed: {err}"
            ));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(parse_macos_dns_servers_output(&text))
    }

    fn set_service_dns_servers(service: &str, servers: &[String]) -> Result<(), String> {
        let mut cmd = Command::new("/usr/sbin/networksetup");
        cmd.arg("-setdnsservers").arg(service);
        if servers.is_empty() {
            cmd.arg("Empty");
        } else {
            cmd.args(servers);
        }
        let out = cmd
            .output()
            .map_err(|e| format!("Failed running networksetup -setdnsservers: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            Err(format!(
                "networksetup -setdnsservers '{service}' failed: {detail}"
            ))
        }
    }

    fn flush_dns_cache() {
        let _ = Command::new("/usr/bin/dscacheutil")
            .arg("-flushcache")
            .status();
    }

    pub struct PlatformRouteGuard {
        installed_routes: Vec<InstalledRoute>,
        saved_dns: Option<SavedDnsConfig>,
        device: String,
        cleaned: bool,
    }

    impl Drop for PlatformRouteGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    impl PlatformRouteGuard {
        fn add_route(&mut self, route: InstalledRoute) -> Result<bool, String> {
            match run_route_cmd("add", &route) {
                Ok(()) => {
                    self.installed_routes.push(route);
                    Ok(true)
                }
                Err(err) if err.to_lowercase().contains("file exists") => Ok(false),
                Err(err) => Err(err),
            }
        }

        pub fn install(plan: &TunRoutingPlan) -> Result<(Self, TunRoutingStatus), String> {
            wait_for_interface(&plan.device)?;

            // Discover physical default gateways BEFORE adding split-default TUN routes.
            let (phys_v4_iface, phys_v4_gw) = query_default_route(false, &plan.device);
            let (phys_v6_iface, phys_v6_gw) = query_default_route(true, &plan.device);
            let primary_iface = plan
                .bind_interface
                .clone()
                .or_else(|| phys_v4_iface.clone())
                .or_else(|| phys_v6_iface.clone());

            let mut guard = Self {
                installed_routes: Vec::new(),
                saved_dns: None,
                device: plan.device.clone(),
                cleaned: false,
            };

            let mut warnings: Vec<String> = Vec::new();
            let mut ipv4_active = false;
            let mut ipv6_active = false;
            let tun_target = RouteTarget::Interface(plan.device.clone());

            // 1. Install IPv4 routes
            if plan.ipv4_enabled {
                let mut v4_routes = vec![route_v4(plan.tun_ipv4, tun_target.clone())];
                if plan.is_full_tunnel_v4() {
                    v4_routes.push(route_v4("0.0.0.0/1".parse().unwrap(), tun_target.clone()));
                    v4_routes.push(route_v4("128.0.0.0/1".parse().unwrap(), tun_target.clone()));
                    if let Some(fake) = plan.fake_ip_v4 {
                        v4_routes.push(route_v4(fake, tun_target.clone()));
                    }
                    let phys_target = phys_v4_gw
                        .as_ref()
                        .map(|gw| RouteTarget::Gateway(gw.clone()))
                        .or_else(|| {
                            phys_v4_iface
                                .as_ref()
                                .map(|i| RouteTarget::Interface(i.clone()))
                        });
                    if let Some(target) = phys_target {
                        for net in &plan.user_exclude_v4 {
                            v4_routes.push(route_v4(*net, target.clone()));
                        }
                    } else if !plan.user_exclude_v4.is_empty() {
                        warnings.push(
                            "Skipped IPv4 exclude-routes (no physical default IPv4 gateway found)"
                                .to_owned(),
                        );
                    }
                } else {
                    for net in &plan.include_v4 {
                        v4_routes.push(route_v4(*net, tun_target.clone()));
                    }
                    if let Some(fake) = plan.fake_ip_v4 {
                        v4_routes.push(route_v4(fake, tun_target.clone()));
                    }
                }

                for r in v4_routes {
                    if let Err(err) = guard.add_route(r) {
                        guard.cleanup();
                        return Err(err);
                    }
                }
                ipv4_active = true;
            }

            // 2. Install IPv6 routes (non-fatal if IPv4 succeeded and host has no IPv6 stack)
            if plan.ipv6_enabled
                && let Some(tun_v6) = plan.tun_ipv6
            {
                let mut v6_routes = vec![route_v6(tun_v6, tun_target.clone())];
                let mut wants_v6_routes = false;
                if plan.is_full_tunnel_v6() {
                    wants_v6_routes = true;
                    v6_routes.push(route_v6("::/1".parse().unwrap(), tun_target.clone()));
                    v6_routes.push(route_v6("8000::/1".parse().unwrap(), tun_target.clone()));
                    if let Some(fake) = plan.fake_ip_v6 {
                        v6_routes.push(route_v6(fake, tun_target.clone()));
                    }
                    let phys_target = phys_v6_gw
                        .as_ref()
                        .map(|gw| {
                            if gw.starts_with("fe80:")
                                && !gw.contains('%')
                                && let Some(ref iface) = phys_v6_iface
                            {
                                RouteTarget::Gateway(format!("{gw}%{iface}"))
                            } else {
                                RouteTarget::Gateway(gw.clone())
                            }
                        })
                        .or_else(|| {
                            phys_v6_iface
                                .as_ref()
                                .map(|i| RouteTarget::Interface(i.clone()))
                        });
                    if let Some(target) = phys_target {
                        for net in &plan.user_exclude_v6 {
                            v6_routes.push(route_v6(*net, target.clone()));
                        }
                    } else if !plan.user_exclude_v6.is_empty() {
                        warnings.push(
                            "Skipped IPv6 exclude-routes (no physical default IPv6 gateway found)"
                                .to_owned(),
                        );
                    }
                } else if !plan.include_v6.is_empty() || plan.fake_ip_v6.is_some() {
                    wants_v6_routes = true;
                    for net in &plan.include_v6 {
                        v6_routes.push(route_v6(*net, tun_target.clone()));
                    }
                    if let Some(fake) = plan.fake_ip_v6 {
                        v6_routes.push(route_v6(fake, tun_target.clone()));
                    }
                }

                if wants_v6_routes {
                    let v6_start = guard.installed_routes.len();
                    let mut v6_err = None;
                    for r in v6_routes {
                        if let Err(err) = guard.add_route(r) {
                            v6_err = Some(err);
                            break;
                        }
                    }
                    if let Some(err) = v6_err {
                        if !ipv4_active {
                            guard.cleanup();
                            return Err(err);
                        }
                        for route in guard.installed_routes.drain(v6_start..).rev() {
                            let _ = run_route_cmd("delete", &route);
                        }
                        warnings.push(format!("IPv6 routing skipped ({err})"));
                    } else {
                        ipv6_active = true;
                    }
                }
            }

            // 3. Configure DNS on the primary macOS network service so OS DNS queries enter utun.
            if plan.intercept_dns {
                if let Some(ref iface) = primary_iface {
                    if let Some(service) = find_network_service_for_device(iface) {
                        match get_service_dns_servers(&service) {
                            Ok(prev_servers) => {
                                let mut next_dns = vec![tun_dns_peer_v4(plan.tun_ipv4).to_string()];
                                if ipv6_active && let Some(v6) = plan.tun_ipv6 {
                                    next_dns.push(tun_dns_peer_v6(v6).to_string());
                                }
                                match set_service_dns_servers(&service, &next_dns) {
                                    Ok(()) => {
                                        guard.saved_dns = Some(SavedDnsConfig {
                                            service,
                                            servers: prev_servers,
                                        });
                                        flush_dns_cache();
                                    }
                                    Err(err) => warnings
                                        .push(format!("Skipped macOS DNS configuration ({err})")),
                                }
                            }
                            Err(err) => {
                                warnings.push(format!("Skipped macOS DNS configuration ({err})"))
                            }
                        }
                    } else {
                        warnings.push(format!(
                            "No macOS network service matched interface '{iface}' for automatic DNS"
                        ));
                    }
                } else {
                    warnings.push(
                        "No primary egress interface found for automatic macOS DNS configuration"
                            .to_owned(),
                    );
                }
            }

            let rules_installed = guard.installed_routes.len();
            let status = TunRoutingStatus {
                active: ipv4_active || ipv6_active,
                inbound_tag: plan.inbound_tag.clone(),
                device: plan.device.clone(),
                table: plan.table,
                fw_mark: plan.fw_mark,
                bind_interface: primary_iface,
                ipv4_active,
                ipv6_active,
                intercept_dns: plan.intercept_dns,
                full_tunnel: plan.is_full_tunnel(),
                rules_installed,
                warning: (!warnings.is_empty()).then(|| warnings.join("; ")),
            };

            tracing::info!(
                target: "squirrel::tun_route",
                device = %plan.device,
                bind_interface = ?status.bind_interface,
                routes = rules_installed,
                ipv4 = ipv4_active,
                ipv6 = ipv6_active,
                dns = plan.intercept_dns,
                "Installed macOS utun routing"
            );

            Ok((guard, status))
        }

        pub fn cleanup(&mut self) {
            if self.cleaned {
                return;
            }
            self.cleaned = true;

            if let Some(saved) = self.saved_dns.take() {
                if let Err(err) = set_service_dns_servers(&saved.service, &saved.servers) {
                    tracing::warn!(
                        target: "squirrel::tun_route",
                        service = %saved.service,
                        %err,
                        "Failed restoring macOS DNS servers during teardown"
                    );
                } else {
                    flush_dns_cache();
                }
            }

            let mut removed_routes = 0usize;
            for route in self.installed_routes.drain(..).rev() {
                if run_route_cmd("delete", &route).is_ok() {
                    removed_routes += 1;
                }
            }

            tracing::info!(
                target: "squirrel::tun_route",
                device = %self.device,
                removed_routes,
                "Tore down macOS utun routing"
            );
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod platform {
    use super::{TunRoutingPlan, TunRoutingStatus};

    pub struct PlatformRouteGuard;

    impl PlatformRouteGuard {
        pub fn install(_plan: &TunRoutingPlan) -> Result<(Self, TunRoutingStatus), String> {
            Err(
                "Automatic OS TUN routing is currently implemented on Linux, macOS, and Windows."
                    .to_owned(),
            )
        }

        pub fn cleanup(&mut self) {}
    }
}

use platform::PlatformRouteGuard;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{TEMPLATE_MIXED_CN, TEMPLATE_TUN_CN, parse_yaml_value};

    #[test]
    fn tun_template_generates_full_dual_stack_policy_plan_and_injects_fw_mark() {
        let mut doc = parse_yaml_value(TEMPLATE_TUN_CN).expect("parse tun template");
        let root = doc.as_object_mut().unwrap();
        let tun_cfg = extract_tun_routing_config(root).expect("default tun routing cfg");
        let plan = apply_tun_routing_to_doc(root, &tun_cfg, true)
            .expect("apply tun routing")
            .expect("tun plan present");

        assert_eq!(plan.inbound_tag, "tun-in");
        #[cfg(target_os = "macos")]
        assert!(
            is_valid_macos_utun_name(&plan.device),
            "expected valid utunN device on macOS, got {}",
            plan.device
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(plan.device, DEFAULT_TUN_DEVICE_NAME);
        assert_eq!(plan.table, DEFAULT_TUN_ROUTE_TABLE);
        assert_eq!(plan.fw_mark, DEFAULT_TUN_FW_MARK);
        assert_eq!(plan.bypass_fw_marks, vec![DEFAULT_TUN_FW_MARK]);
        assert!(plan.ipv4_enabled);
        assert!(plan.ipv6_enabled);
        assert!(plan.intercept_dns);
        assert!(plan.is_full_tunnel_v4());
        assert!(plan.is_full_tunnel_v6());
        assert_eq!(plan.fake_ip_v4, Some("198.18.0.0/15".parse().unwrap()));
        assert_eq!(plan.fake_ip_v6, Some("2001:2::/48".parse().unwrap()));

        // Verify fw-mark was injected into `proxy` and `direct`, but NOT `select`.
        let outbounds = root.get("outbounds").unwrap().as_array().unwrap();
        for ob in outbounds {
            let kind = ob.get("type").unwrap().as_str().unwrap();
            match kind {
                "shadowquic" | "direct" => {
                    assert_eq!(
                        ob.get("fw-mark").and_then(Value::as_u64),
                        Some(u64::from(DEFAULT_TUN_FW_MARK)),
                        "expected fw-mark injected on {kind}"
                    );
                }
                "selector" => {
                    assert!(ob.get("fw-mark").is_none());
                }
                _ => {}
            }
        }

        // Verify rule ordering & contents.
        let rules = plan.build_rule_specs();
        let v4_rules: Vec<_> = rules
            .iter()
            .filter(|r| r.family == AddrFamily::V4)
            .collect();
        let v6_rules: Vec<_> = rules
            .iter()
            .filter(|r| r.family == AddrFamily::V6)
            .collect();
        assert!(!v4_rules.is_empty());
        assert!(!v6_rules.is_empty());

        // First rule per family must be fwmark bypass -> main.
        assert_eq!(v4_rules[0].priority, PRIO_FWMARK_BYPASS);
        assert_eq!(v4_rules[0].fw_mark, Some(DEFAULT_TUN_FW_MARK));
        assert_eq!(v4_rules[0].table, RT_TABLE_MAIN);

        // Must include DNS port-53 intercept, fake-IP, multicast bypass, suppress_prefixlength 0, and default TUN rule.
        assert!(
            v4_rules
                .iter()
                .any(|r| r.priority == PRIO_DNS_INTERCEPT && r.dport == Some(53))
        );
        assert!(
            v4_rules
                .iter()
                .any(|r| r.priority == PRIO_FAKEIP_TUN && r.table == plan.table)
        );
        assert!(
            v4_rules
                .iter()
                .any(|r| r.priority == PRIO_EXCLUDE_CIDR && r.table == RT_TABLE_MAIN)
        );
        assert!(
            v4_rules
                .iter()
                .any(|r| r.priority == PRIO_SUPPRESS_MAIN && r.suppress_prefixlen == Some(0))
        );
        assert!(v4_rules.iter().any(|r| r.priority == PRIO_TUN_DEFAULT
            && r.destination.is_none()
            && r.table == plan.table));
    }

    #[test]
    fn non_tun_profile_produces_no_plan_and_no_fw_mark_injection() {
        let mut doc = parse_yaml_value(TEMPLATE_MIXED_CN).expect("parse mixed template");
        let root = doc.as_object_mut().unwrap();
        let tun_cfg = extract_tun_routing_config(root).expect("default cfg");
        let plan = apply_tun_routing_to_doc(root, &tun_cfg, true).expect("apply");
        assert!(plan.is_none());
        let outbounds = root.get("outbounds").unwrap().as_array().unwrap();
        for ob in outbounds {
            assert!(ob.get("fw-mark").is_none());
        }
    }

    #[test]
    fn preserves_custom_outbound_fw_mark_assigns_missing_tun_name_and_handles_scoped_routes() {
        let yaml = r#"inbounds:
  - type: tun
    tag: my-tun
    ipv4: 172.19.0.1/30
    ipv6: null

outbounds:
  - tag: direct
    type: direct
    fw-mark: 777
  - tag: proxy
    type: socks
    addr: "127.0.0.1:1080"

tun-routing:
  table: 6000
  fw-mark: 888
  intercept-dns: false
  exclude-routes:
    - "10.20.0.0/16"
  include-routes:
    - "198.18.0.0/15"
"#;
        let mut doc = parse_yaml_value(yaml).unwrap();
        let root = doc.as_object_mut().unwrap();
        let tun_cfg = extract_tun_routing_config(root).unwrap();
        assert!(root.get("tun-routing").is_none());

        let plan = apply_tun_routing_to_doc(root, &tun_cfg, true)
            .unwrap()
            .expect("tun plan");

        #[cfg(target_os = "macos")]
        assert!(
            is_valid_macos_utun_name(&plan.device),
            "expected valid utunN device on macOS, got {}",
            plan.device
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(plan.device, DEFAULT_TUN_DEVICE_NAME);
        assert_eq!(
            root["inbounds"][0]["name"].as_str(),
            Some(plan.device.as_str())
        );
        assert!(!plan.ipv6_enabled);
        assert!(!plan.intercept_dns);
        assert_eq!(plan.table, 6000);
        assert_eq!(plan.fw_mark, 888);
        assert_eq!(plan.bypass_fw_marks, vec![777, 888]);
        assert!(!plan.is_full_tunnel_v4());

        // Custom mark 777 preserved on `direct`, 888 injected on `proxy`.
        assert_eq!(root["outbounds"][0]["fw-mark"].as_u64(), Some(777));
        assert_eq!(root["outbounds"][1]["fw-mark"].as_u64(), Some(888));

        let rules = plan.build_rule_specs();
        assert!(rules.iter().all(|r| r.family == AddrFamily::V4));
        assert!(!rules.iter().any(|r| r.priority == PRIO_SUPPRESS_MAIN));
        assert!(!rules.iter().any(|r| r.priority == PRIO_DNS_INTERCEPT));
        assert!(rules.iter().any(|r| r.fw_mark == Some(777)));
        assert!(rules.iter().any(|r| r.fw_mark == Some(888)));
        assert!(rules.iter().any(|r| {
            r.priority == PRIO_TUN_DEFAULT
                && r.destination == Some(("198.18.0.0".parse().unwrap(), 15))
                && r.table == 6000
        }));
    }

    #[test]
    fn scoped_ipv4_include_routes_does_not_hijack_ipv6_default_route() {
        let yaml = r#"inbounds:
  - type: tun
    tag: tun-in
    name: sq-tun0
    ipv4: 172.19.0.1/30
    ipv6: fdfe:dcba:9876::1/126

outbounds:
  - tag: direct
    type: direct

tun-routing:
  include-routes:
    - "198.18.0.0/15"
"#;
        let mut doc = parse_yaml_value(yaml).unwrap();
        let root = doc.as_object_mut().unwrap();
        let tun_cfg = extract_tun_routing_config(root).unwrap();
        let plan = apply_tun_routing_to_doc(root, &tun_cfg, true)
            .unwrap()
            .expect("plan");

        assert!(plan.scoped_mode);
        assert!(!plan.is_full_tunnel_v4());
        assert!(!plan.is_full_tunnel_v6());
        assert!(!plan.is_full_tunnel());

        // IPv6 has no include-routes, no fake-ip, and no DNS intercept -> no IPv6 route/rules.
        let routes = plan.build_route_specs(7);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].family, AddrFamily::V4);
        let rules = plan.build_rule_specs();
        assert!(rules.iter().all(|r| r.family == AddrFamily::V4));
    }

    #[test]
    fn prepared_tun_profile_deserializes_and_validates_shadowquic_config() {
        let dir = tempfile::tempdir().unwrap();
        let prepared =
            crate::profiles::prepare_runtime_config_with_tun(TEMPLATE_TUN_CN, dir.path(), true)
                .expect("prepare tun template");

        let plan = prepared.tun_plan.expect("tun routing plan");
        #[cfg(target_os = "macos")]
        assert!(
            is_valid_macos_utun_name(&plan.device),
            "expected valid utunN device on macOS, got {}",
            plan.device
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(plan.device, DEFAULT_TUN_DEVICE_NAME);
        assert_eq!(plan.fw_mark, DEFAULT_TUN_FW_MARK);

        // Verify shadowquic outbounds received the injected fw_mark.
        for ob in &prepared.config.outbounds {
            match ob {
                shadowquic::config::OutboundCfg::Direct(c) => {
                    assert_eq!(c.socket_opt.fw_mark, Some(DEFAULT_TUN_FW_MARK));
                }
                shadowquic::config::OutboundCfg::ShadowQuic(c) => {
                    assert_eq!(c.socket_opt.fw_mark, Some(DEFAULT_TUN_FW_MARK));
                }
                shadowquic::config::OutboundCfg::Selector(_) => {}
                _ => {}
            }
        }
    }

    #[test]
    fn rejects_reserved_tables_zero_mark_and_invalid_cidrs() {
        for bad_yaml in [
            "tun-routing:\n  table: 254\n",
            "tun-routing:\n  table: 0\n",
            "tun-routing:\n  fw-mark: 0\n",
            "tun-routing:\n  exclude-routes:\n    - not-a-cidr\n",
            "tun-routing:\n  include-routes:\n    - 999.999.999.999/24\n",
            "tun-routing:\n  unknown-option: true\n",
        ] {
            let mut doc = parse_yaml_value(bad_yaml).unwrap();
            let res = extract_tun_routing_config(doc.as_object_mut().unwrap());
            assert!(res.is_err(), "expected validation failure for:\n{bad_yaml}");
        }
    }

    #[test]
    fn computes_distinct_tun_dns_peer_addresses() {
        assert_eq!(
            tun_dns_peer_v4("172.19.0.1/30".parse().unwrap()),
            Ipv4Addr::new(172, 19, 0, 2)
        );
        assert_eq!(
            tun_dns_peer_v4("172.19.0.2/30".parse().unwrap()),
            Ipv4Addr::new(172, 19, 0, 1)
        );
        assert_eq!(
            tun_dns_peer_v4("10.0.0.1/32".parse().unwrap()),
            Ipv4Addr::new(1, 1, 1, 1)
        );
        assert_eq!(
            tun_dns_peer_v6("fdfe:dcba:9876::1/126".parse().unwrap()),
            "fdfe:dcba:9876::2".parse::<Ipv6Addr>().unwrap()
        );
        assert_eq!(
            tun_dns_peer_v6("fdfe:dcba:9876::2/126".parse().unwrap()),
            "fdfe:dcba:9876::3".parse::<Ipv6Addr>().unwrap()
        );
    }

    #[test]
    fn preserves_explicit_outbound_bind_interface_and_tracks_user_exclusions() {
        let yaml = r#"inbounds:
  - type: tun
    tag: tun-in
    ipv4: 172.20.0.1/30
    ipv6: fdfe:dcba:9876::1/126

outbounds:
  - tag: direct
    type: direct
    bind-interface: "Ethernet"

tun-routing:
  exclude-routes:
    - "10.99.0.0/16"
    - "fd00:1234::/32"
"#;
        let mut doc = parse_yaml_value(yaml).unwrap();
        let root = doc.as_object_mut().unwrap();
        let tun_cfg = extract_tun_routing_config(root).unwrap();
        let plan = apply_tun_routing_to_doc(root, &tun_cfg, true)
            .unwrap()
            .expect("tun plan");

        assert_eq!(plan.tun_ipv4, "172.20.0.1/30".parse::<Ipv4Net>().unwrap());
        assert_eq!(
            plan.tun_ipv6,
            Some("fdfe:dcba:9876::1/126".parse::<Ipv6Net>().unwrap())
        );
        assert_eq!(
            plan.user_exclude_v4,
            vec!["10.99.0.0/16".parse::<Ipv4Net>().unwrap()]
        );
        assert_eq!(
            plan.user_exclude_v6,
            vec!["fd00:1234::/32".parse::<Ipv6Net>().unwrap()]
        );
        assert_eq!(
            root["outbounds"][0]["bind-interface"].as_str(),
            Some("Ethernet")
        );
    }

    #[test]
    fn macos_utun_name_and_system_output_parsers_work() {
        assert!(is_valid_macos_utun_name("utun0"));
        assert!(is_valid_macos_utun_name("utun8"));
        assert!(is_valid_macos_utun_name("utun123"));
        assert!(!is_valid_macos_utun_name("sq-tun0"));
        assert!(!is_valid_macos_utun_name("utun"));
        assert!(!is_valid_macos_utun_name("utun-1"));
        assert!(!is_valid_macos_utun_name("tun0"));

        let route_v4 = "\
   route to: default
destination: default
       mask: default
    gateway: 192.168.1.1
  interface: en0
      flags: <UP,GATEWAY,DONE,STATIC,PRCLONING,GLOBAL>
";
        assert_eq!(
            parse_macos_route_get_output(route_v4),
            (Some("en0".to_owned()), Some("192.168.1.1".to_owned()))
        );

        let route_v6 = "\
   route to: default
destination: default
       mask: default
    gateway: fe80::1%en0
  interface: en0
";
        assert_eq!(
            parse_macos_route_get_output(route_v6),
            (Some("en0".to_owned()), Some("fe80::1%en0".to_owned()))
        );

        let order = "\
An asterisk (*) denotes that a network service is disabled.
(1) Wi-Fi
(Hardware Port: Wi-Fi, Device: en0)

(*) Disabled Ethernet
(Hardware Port: Ethernet, Device: en3)

(2) USB 10/100/1000 LAN
(Hardware Port: USB 10/100/1000 LAN, Device: en5)
";
        assert_eq!(
            parse_macos_service_for_device(order, "en0"),
            Some("Wi-Fi".to_owned())
        );
        assert_eq!(parse_macos_service_for_device(order, "en3"), None);
        assert_eq!(
            parse_macos_service_for_device(order, "en5"),
            Some("USB 10/100/1000 LAN".to_owned())
        );

        assert_eq!(
            parse_macos_dns_servers_output("There aren't any DNS Servers set on Wi-Fi.\n"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_macos_dns_servers_output("1.1.1.1\n2606:4700:4700::1111\n"),
            vec!["1.1.1.1".to_owned(), "2606:4700:4700::1111".to_owned()]
        );
    }
}

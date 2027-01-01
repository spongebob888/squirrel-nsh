use std::{
    fs,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Component, Path, PathBuf},
};

use serde_json::{Value, json};
use shadowquic::config::Config;

use crate::{
    models::{
        AdminOutboundCandidate, AppearanceMode, BackendMode, DatabaseSummary, DnsSummary,
        InboundSummary, OutboundSummary, ParsedProfileSummary, ProfileIndex, ProfileMeta,
    },
    sys_proxy::{
        SystemProxyPlan, build_system_proxy_plan, extract_system_proxy_config,
        summarize_system_proxy,
    },
    tun_route::{
        TunRoutingPlan, apply_tun_routing_to_doc, extract_tun_routing_config, summarize_tun_routing,
    },
};

pub const DEFAULT_PROBE_URL: &str = "http://cp.cloudflare.com/generate_204";

pub const TEMPLATE_MIXED_CN: &str = r#"inbounds:
  - type: mixed
    tag: mixed-in
    bind-addr: "127.0.0.1:1089"

outbounds:
  - tag: select
    type: selector
    outbounds:
      - proxy
      - direct
    selected: proxy
  - tag: proxy
    type: shadowquic
    addr: "YOUR_SERVER_HOST:443"
    username: "YOUR_USERNAME"
    password: "YOUR_PASSWORD"
    server-name: "cdn.shopify.com"
    alpn:
      - h3
    initial-mtu: 1300
    min-mtu: 1280
    mtu-discovery: true
    congestion-control: bbr
    zero-rtt: true
    over-stream: false
  - tag: direct
    type: direct

restful-api:
  tag: restful-api
  bind-addr: "127.0.0.1:9090"

router:
  database:
    - tag: local-rules
      type: custom
      path: data/custom-rules.redb
      list:
        - name: direct
          rules:
            - "domain:localhost"
            - "ip:127.0.0.0/8"
            - "ip:10.0.0.0/8"
            - "ip:192.168.0.0/16"
        - name: reject
          rules:
            - "domain:ads.example.invalid"
  src: |
    return function(ctx)
      if ctx.dst_domain then
        if ctx.dst_domain:sub(-4) == ".lan" or ctx.dst_domain:sub(-6) == ".local" then
          return "direct"
        end
        local ok_rej, rej = pcall(find_domain, "local-rules", "reject", ctx.dst_domain)
        if ok_rej and rej then return nil, "blocked by custom reject list" end
        local ok_dir, dir = pcall(find_domain, "local-rules", "direct", ctx.dst_domain)
        if ok_dir and dir then return "direct" end
      end
      if ctx.dst_ip_v4 then
        local ok_ip, dir_ip = pcall(find_ip_v4, "local-rules", "direct", ctx.dst_ip_v4)
        if ok_ip and dir_ip then return "direct" end
      end
      return "select"
    end

log-level: "info"
"#;

pub const TEMPLATE_TUN_CN: &str = r#"inbounds:
- type: socks
  tag: socks-in
  bind-addr: "[::]:1089"
- type: tun
  tag: tun-in
dns:
- type: dns-tls
  tag: tls-dns
  bind-addr: "[::]:5553"
  upstream: "223.5.5.5:853"
  server-name: "dns.alidns.com"
- type: dns-udp
  tag: lan-dns
  bind-addr: "[::]:0"
  upstream: "192.168.1.1:53"
- type: dns-udp
  tag: hijack-dns
  bypass-cache: true
  bind-addr: "[::]:0"
  upstream: "192.168.1.1:53"
- type: dns-fakeip
  tag: fake-dns
  bind-addr: "[::]:0"
outbounds:
- tag: select
  type: selector
  outbounds: ["proxy", "direct"]
- tag: proxy
  type: shadowquic
  addr: "example.com:443"
  username: "87654321"
  password: "12345678"
  server-name: "cdn.shopify.com" # must be the same as jls_upstream in server
  alpn: ["h3"]
  congestion-control: bbr
  #bind-interface: eth1
  zero-rtt: true
  gso: true # Enable Quinn Generic Segmentation Offload (GSO)
  over-stream: false  # true for udp over stream, false for udp over datagram
  addr-resolver: tls-dns # resovle shadowquic server domain
- tag: direct
  type: direct
  dns: tls-dns
restful-api:
  bind-addr: 127.0.0.1:9090
router:
  database:
    # GeoLite2 Country (MMDB) for CN IP ranges. Downloaded on first start.
    - tag: geoip-db
      type: country
      path: data/geolite2-country.mmdb
    # v2fly domain-list-community for CN domains. Downloaded on first start.
    - tag: geosite-db
      type: geosite
      list-include: ["cn", "geolocation-cn"]
      path: data/geosite.redb

  src: |
    return function(ctx)
      -- The database download inbounds are ordinary TCP connections. Route them
      -- directly so the databases can bootstrap themselves.
      if ctx.inbound_tag == "geoip-db" or ctx.inbound_tag == "geosite-db" then
        return "select"
      end

      if ctx.inbound_tag == "tls-dns" or ctx.inbound_tag == "lan-dns" then
        return "direct"
      end

      if ctx.inbound_tag == "tun-in" and ctx.dst_port == 53 then
        return "hijack-dns"
      end

      if ctx.inbound_tag == "hijack-dns" then
        if #ctx.dns_query > 0 and ctx.dns_query[1].name:sub(-4) == ".lan" then
          return "lan-dns"
        end
        if #ctx.dns_query > 0 and find_domain("geosite-db", "cn", ctx.dns_query[1].name) then
          return "tls-dns"
        end
        return "fake-dns"
      end

      -- CN domain names.
      if ctx.dst_domain then
        local ok, cn = pcall(find_domain, "geosite-db", "cn", ctx.dst_domain)
        if ok and cn then return "direct" end
      end

      -- CN IP ranges from the country database (the primary path for tproxy).
      if ctx.dst_ip_v4 then
        local ok, cn = pcall(find_ip_v4, "geoip-db", "CN", ctx.dst_ip_v4)
        if ok and cn then return "direct" end
      end
      if ctx.dst_ip_v6 then
        local ok, cn = pcall(find_ip_v6, "geoip-db", "CN", ctx.dst_ip_v6)
        if ok and cn then return "direct" end
      end

      -- Everything else (non-CN public traffic) goes through shadowquic.
      return "select"
    end

log-level: "trace"
"#;

pub const TEMPLATE_DIRECT_TEST: &str = r#"inbounds:
  - type: mixed
    tag: mixed-in
    bind-addr: "127.0.0.1:1089"

outbounds:
  - tag: select
    type: selector
    outbounds:
      - direct
    selected: direct
  - tag: direct
    type: direct

restful-api:
  tag: restful-api
  bind-addr: "127.0.0.1:9090"

router:
  database:
    - tag: local-rules
      type: custom
      path: data/direct-custom.redb
      list:
        - name: direct
          rules:
            - "domain:example.com"
            - "ip:127.0.0.0/8"
  src: |
    return function(ctx)
      return "select"
    end

log-level: "info"
"#;

/// Manages profiles on disk under the app's private data directory.
#[derive(Debug, Clone)]
pub struct ProfileStorage {
    root: PathBuf,
}

impl ProfileStorage {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn default_root() -> PathBuf {
        if let Some(dir) = nsh_core::data_dir() {
            return dir;
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(home) = std::env::var("HOME")
                && !home.is_empty()
            {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("dev.squirrel.nsh");
            }
        }
        #[cfg(target_os = "windows")]
        {
            if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
                && !local_app_data.is_empty()
            {
                return PathBuf::from(local_app_data).join("dev.squirrel.nsh");
            }
            if let Ok(app_data) = std::env::var("APPDATA")
                && !app_data.is_empty()
            {
                return PathBuf::from(app_data).join("dev.squirrel.nsh");
            }
            if let Ok(profile) = std::env::var("USERPROFILE")
                && !profile.is_empty()
            {
                return PathBuf::from(profile)
                    .join("AppData")
                    .join("Local")
                    .join("dev.squirrel.nsh");
            }
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("dev.squirrel.nsh");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join(".local/share/dev.squirrel.nsh");
        }
        std::env::temp_dir().join("dev.squirrel.nsh")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn configs_dir(&self) -> PathBuf {
        self.root.join("configs")
    }

    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("profiles.json")
    }

    pub fn profile_yaml_path(&self, id: &str) -> PathBuf {
        self.configs_dir().join(format!("{id}.yaml"))
    }

    /// Loads existing profiles or seeds the three default Surge-ready templates.
    pub fn load_or_init(&self) -> (ProfileIndex, String) {
        let _ = fs::create_dir_all(self.configs_dir());
        let _ = fs::create_dir_all(self.data_dir());

        let mut index = fs::read_to_string(self.index_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<ProfileIndex>(&raw).ok())
            .filter(|idx| !idx.profiles.is_empty())
            .unwrap_or_else(|| self.seed_defaults());

        if !index.profiles.iter().any(|p| p.id == index.selected_id)
            && let Some(first) = index.profiles.first()
        {
            index.selected_id = first.id.clone();
        }

        let yaml = self
            .read_yaml(&index.selected_id)
            .unwrap_or_else(|_| TEMPLATE_MIXED_CN.to_owned());
        (index, yaml)
    }

    fn seed_defaults(&self) -> ProfileIndex {
        let defaults = [
            ("p1", "SOCKS / Mixed + Rules", TEMPLATE_MIXED_CN),
            ("p2", "Proxy (TUN + FakeIP)", TEMPLATE_TUN_CN),
            ("p3", "Direct Local Test", TEMPLATE_DIRECT_TEST),
        ];
        for (id, _, content) in defaults {
            let path = self.profile_yaml_path(id);
            if !path.exists() {
                let _ = fs::write(path, content);
            }
        }
        let index = ProfileIndex {
            selected_id: "p1".to_owned(),
            profiles: defaults
                .into_iter()
                .map(|(id, name, _)| ProfileMeta {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    source_url: String::new(),
                })
                .collect(),
            next_id: 4,
            probe_url: Some(DEFAULT_PROBE_URL.to_owned()),
            backend_mode: Some(BackendMode::Embedded),
            external_api_url: Some("http://127.0.0.1:9090".to_owned()),
            appearance: Some(AppearanceMode::System),
            tun_auto_route: Some(true),
            system_proxy_auto: Some(false),
        };
        let _ = self.save_index(&index);
        index
    }

    pub fn save_index(&self, index: &ProfileIndex) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(index).map_err(|e| e.to_string())?;
        fs::write(self.index_path(), text).map_err(|e| e.to_string())
    }

    pub fn read_yaml(&self, id: &str) -> Result<String, String> {
        fs::read_to_string(self.profile_yaml_path(id)).map_err(|e| e.to_string())
    }

    pub fn write_yaml(&self, id: &str, yaml: &str) -> Result<(), String> {
        if yaml.len() > 1024 * 1024 {
            return Err("Configuration exceeds 1 MiB limit".to_owned());
        }
        fs::create_dir_all(self.configs_dir()).map_err(|e| e.to_string())?;
        fs::write(self.profile_yaml_path(id), yaml).map_err(|e| e.to_string())
    }

    pub fn delete_yaml(&self, id: &str) {
        let _ = fs::remove_file(self.profile_yaml_path(id));
    }

    /// Removes cached router databases (`*.mmdb`, `*.redb`) under `data/`.
    pub fn clear_cached_databases(&self) -> Result<usize, String> {
        let dir = self.data_dir();
        if !dir.exists() {
            return Ok(0);
        }
        let mut removed = 0usize;
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let meta = entry.file_type().map_err(|e| e.to_string())?;
            if meta.is_symlink() || !meta.is_file() {
                continue;
            }
            let path = entry.path();
            if let Some(ext) = path.extension().and_then(|e| e.to_str())
                && matches!(ext, "mmdb" | "redb" | "db" | "html")
            {
                fs::remove_file(&path).map_err(|e| e.to_string())?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Parses a YAML string into a JSON document value for structural inspection and normalization.
pub fn parse_yaml_value(text: &str) -> Result<Value, String> {
    if text.len() > 1024 * 1024 {
        return Err("Configuration exceeds 1 MiB".to_owned());
    }
    let doc: Value = serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
    if !doc.is_object() {
        return Err("Configuration root must be a YAML mapping".to_owned());
    }
    Ok(doc)
}

/// Validated runtime ShadowQUIC configuration plus optional REST API, TUN routing,
/// and OS system-proxy plans.
#[derive(Debug, Clone)]
pub struct PreparedRuntimeConfig {
    pub config: Config,
    pub api_endpoint: Option<(String, String)>,
    pub tun_plan: Option<TunRoutingPlan>,
    pub sys_proxy_plan: Option<SystemProxyPlan>,
    pub sys_proxy_profile_enabled: bool,
}

/// Prepares a runtime `shadowquic::config::Config` from YAML without applying TUN routing overrides.
pub fn prepare_runtime_config(
    text: &str,
    private_root: &Path,
) -> Result<(Config, Option<(String, String)>), String> {
    let prepared = prepare_runtime_config_with_tun(text, private_root, false)?;
    Ok((prepared.config, prepared.api_endpoint))
}

/// Prepares a runtime `shadowquic::config::Config` from YAML:
/// - Strips Squirrel-specific `android` and `tun-routing` blocks (validating `tun-routing`)
/// - When `enable_tun_routing` is true and a `type: tun` inbound exists, assigns a deterministic
///   TUN device name if omitted, injects outbound `fw-mark` for loop prevention, and builds a `TunRoutingPlan`
/// - Normalizes relative `router.database[*].path` and `router.path` under `private_root`
/// - Ensures parent directories of database files exist
/// - Injects a loopback `restful-api` listener if omitted so Squirrel's telemetry & selector controls work
/// - Validates the configuration with `Config::validate()`
pub fn prepare_runtime_config_with_tun(
    text: &str,
    private_root: &Path,
    enable_tun_routing: bool,
) -> Result<PreparedRuntimeConfig, String> {
    let mut doc = parse_yaml_value(text)?;
    let root = doc
        .as_object_mut()
        .ok_or_else(|| "Configuration must be a YAML mapping".to_owned())?;

    // Strip Android-only block if user imported a Squirrel Android profile.
    root.remove("android");

    // Extract & validate optional Squirrel-only `tun-routing` and `system-proxy` blocks
    // before ShadowQUIC deserialization.
    let tun_cfg = extract_tun_routing_config(root)?;
    let tun_plan = apply_tun_routing_to_doc(root, &tun_cfg, enable_tun_routing)?;
    let sys_proxy_cfg = extract_system_proxy_config(root)?;
    let sys_proxy_profile_enabled = sys_proxy_cfg.enable;
    let sys_proxy_plan = build_system_proxy_plan(&Value::Object(root.clone()), &sys_proxy_cfg);

    if !root.contains_key("restful-api") {
        root.insert(
            "restful-api".to_owned(),
            json!({
                "tag": "restful-api",
                "bind-addr": "127.0.0.1:9090"
            }),
        );
    }

    if let Some(databases) = root
        .get_mut("router")
        .and_then(Value::as_object_mut)
        .and_then(|r| r.get_mut("database"))
        .and_then(Value::as_array_mut)
    {
        for db in databases {
            if let Some(raw_path) = db.get("path").and_then(Value::as_str)
                && !raw_path.is_empty()
            {
                let resolved = resolve_app_path(raw_path, private_root)?;
                if let Some(parent) = resolved.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                db["path"] = json!(resolved);
            }
        }
    }

    if let Some(router_obj) = root.get_mut("router").and_then(Value::as_object_mut)
        && let Some(script_path) = router_obj.get("path").and_then(Value::as_str)
        && !script_path.is_empty()
    {
        let resolved = resolve_app_path(script_path, private_root)?;
        router_obj.insert("path".to_owned(), json!(resolved));
    }

    let cfg: Config = serde_json::from_value(doc).map_err(|e| e.to_string())?;
    cfg.validate().map_err(|e| e.to_string())?;

    let api_endpoint = cfg.restful_api.as_ref().map(|api| {
        let addr = loopback_client_addr(api.bind_addr);
        let base_url = format!("http://{addr}");
        let secret = api.secret.clone().unwrap_or_default();
        (base_url, secret)
    });

    Ok(PreparedRuntimeConfig {
        config: cfg,
        api_endpoint,
        tun_plan,
        sys_proxy_plan,
        sys_proxy_profile_enabled,
    })
}

pub fn resolve_app_path(raw_path: &str, private_root: &Path) -> Result<PathBuf, String> {
    let p = Path::new(raw_path);
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    let mut rel = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir if rel.pop() => {}
            _ => {
                return Err(format!(
                    "Relative path '{raw_path}' escapes the profile data directory"
                ));
            }
        }
    }
    if rel.as_os_str().is_empty() {
        return Err("Path must reference a file".to_owned());
    }
    Ok(private_root.join(rel))
}

pub fn loopback_client_addr(mut address: SocketAddr) -> SocketAddr {
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    address
}

/// Inspects a YAML configuration and builds a rich UI summary (even when stopped or partially edited).
pub fn summarize_yaml(text: &str, private_root: &Path) -> ParsedProfileSummary {
    let mut summary = ParsedProfileSummary {
        log_level: "info".to_owned(),
        default_outbound: "default".to_owned(),
        ..ParsedProfileSummary::default()
    };

    let doc = match parse_yaml_value(text) {
        Ok(d) => d,
        Err(err) => {
            summary.valid = false;
            summary.error = Some(err);
            return summary;
        }
    };

    if let Some(level) = doc.get("log-level").and_then(Value::as_str) {
        summary.log_level = level.to_owned();
    }

    // Inbounds (plural or legacy singular)
    let inbound_items: Vec<&Value> =
        if let Some(arr) = doc.get("inbounds").and_then(Value::as_array) {
            arr.iter().collect()
        } else if let Some(single) = doc.get("inbound") {
            vec![single]
        } else {
            Vec::new()
        };

    for item in inbound_items {
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let tag = item
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("inbound")
            .to_owned();
        if kind == "tun" {
            summary.has_tun = true;
        }
        let bind_or_detail = if let Some(bind) = item.get("bind-addr").and_then(Value::as_str) {
            bind.to_owned()
        } else if kind == "tun" {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(crate::tun_route::DEFAULT_TUN_DEVICE_NAME);
            let ipv4 = item
                .get("ipv4")
                .and_then(Value::as_str)
                .unwrap_or("172.19.0.1/30");
            format!("{name} · {ipv4}")
        } else {
            "—".to_owned()
        };
        summary.inbounds.push(InboundSummary {
            tag,
            kind,
            bind_or_detail,
        });
    }

    // Outbounds (plural or legacy singular)
    let outbound_items: Vec<&Value> =
        if let Some(arr) = doc.get("outbounds").and_then(Value::as_array) {
            arr.iter().collect()
        } else if let Some(single) = doc.get("outbound") {
            vec![single]
        } else {
            Vec::new()
        };

    for item in outbound_items {
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let tag = item
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("outbound")
            .to_owned();
        let endpoint = item
            .get("addr")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| match kind.as_str() {
                "direct" => "Local network stack".to_owned(),
                "selector" => "Dynamic policy group".to_owned(),
                _ => "—".to_owned(),
            });
        let sni = item
            .get("server-name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let zero_rtt = item.get("zero-rtt").and_then(Value::as_bool);
        let congestion = item
            .get("congestion-control")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let fec_enabled = item
            .get("fec")
            .and_then(|v| serde_json::from_value::<shadowquic::config::FecCfg>(v.clone()).ok())
            .is_some_and(|cfg| {
                cfg.tx.is_some_and(|d| d.is_enabled()) || cfg.rx.is_some_and(|d| d.is_enabled())
            });
        let members: Vec<String> = item
            .get("outbounds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let selected = item
            .get("selected")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| members.first().cloned());
        let username = item
            .get("username")
            .and_then(Value::as_str)
            .map(str::to_owned);

        summary.outbounds.push(OutboundSummary {
            tag,
            kind,
            endpoint,
            sni,
            zero_rtt,
            congestion,
            fec_enabled,
            members,
            selected,
            username,
        });
    }

    // DNS servers
    if let Some(dns_arr) = doc.get("dns").and_then(Value::as_array) {
        for d in dns_arr {
            let tag = d
                .get("tag")
                .and_then(Value::as_str)
                .unwrap_or("dns")
                .to_owned();
            let kind = d
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("dns")
                .to_owned();
            let bind_addr = d
                .get("bind-addr")
                .and_then(Value::as_str)
                .unwrap_or("127.0.0.1:0")
                .to_owned();
            let detail = if let Some(up) = d.get("upstream").and_then(Value::as_str) {
                if let Some(sni) = d.get("server-name").and_then(Value::as_str) {
                    format!("{up} (SNI: {sni})")
                } else {
                    up.to_owned()
                }
            } else if kind == "dns-fakeip" {
                let v4 = d
                    .get("ipv4-range")
                    .and_then(Value::as_str)
                    .unwrap_or("198.18.0.0/15");
                format!("Fake-IP {v4}")
            } else {
                "System resolver".to_owned()
            };
            summary.dns_servers.push(DnsSummary {
                tag,
                kind,
                bind_addr,
                detail,
            });
        }
    }

    // Router
    if let Some(router) = doc.get("router").and_then(Value::as_object) {
        if let Some(def) = router.get("default-outbound").and_then(Value::as_str) {
            summary.default_outbound = def.to_owned();
        } else if let Some(first) = summary.outbounds.first() {
            summary.default_outbound = first.tag.clone();
        }
        summary.router_lua = router.get("src").and_then(Value::as_str).map(str::to_owned);
        summary.router_path = router
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);

        if let Some(dbs) = router.get("database").and_then(Value::as_array) {
            for db in dbs {
                summary.databases.push(DatabaseSummary {
                    tag: db
                        .get("tag")
                        .and_then(Value::as_str)
                        .unwrap_or("db")
                        .to_owned(),
                    kind: db
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("custom")
                        .to_owned(),
                    path: db
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                });
            }
        }
    } else if let Some(first) = summary.outbounds.first() {
        summary.default_outbound = first.tag.clone();
    }

    // REST API
    if let Some(api) = doc.get("restful-api").and_then(Value::as_object) {
        summary.rest_api_addr = api
            .get("bind-addr")
            .and_then(Value::as_str)
            .map(str::to_owned);
        summary.rest_api_secret = api
            .get("secret")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
    }

    summary.tun_routing = summarize_tun_routing(&doc);
    summary.system_proxy = summarize_system_proxy(&doc);

    match prepare_runtime_config_with_tun(text, private_root, true) {
        Ok(_) => {
            summary.valid = true;
            summary.error = None;
        }
        Err(err) => {
            summary.valid = false;
            summary.error = Some(err);
        }
    }

    summary
}

/// Extracts candidate ShadowQUIC/SunnyQUIC outbounds for remote server user administration.
pub fn extract_admin_candidates(summary: &ParsedProfileSummary) -> Vec<AdminOutboundCandidate> {
    summary
        .outbounds
        .iter()
        .filter(|o| matches!(o.kind.as_str(), "shadowquic" | "sunnyquic"))
        .map(|o| {
            let username = o.username.clone().unwrap_or_default();
            let is_admin = username.starts_with("admin");
            AdminOutboundCandidate {
                tag: o.tag.clone(),
                protocol: o.kind.clone(),
                username,
                is_admin,
            }
        })
        .collect()
}

/// Updates the `selected:` line for a given selector tag in YAML text while preserving comments/formatting when possible.
pub fn update_selector_in_yaml(yaml: &str, selector_tag: &str, new_member: &str) -> Option<String> {
    let mut lines: Vec<String> = yaml.lines().map(str::to_owned).collect();
    let mut in_target_selector = false;
    let mut selector_indent = 0usize;

    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if let Some(after_dash) = trimmed.strip_prefix("- ") {
            if in_target_selector && indent <= selector_indent {
                break;
            }
            if let Some(rest) = after_dash.strip_prefix("tag:")
                && rest.trim().trim_matches('"').trim_matches('\'') == selector_tag
            {
                in_target_selector = true;
                selector_indent = indent;
                continue;
            }
        } else if in_target_selector && indent <= selector_indent {
            break;
        }

        if in_target_selector && trimmed.starts_with("selected:") {
            let prefix = &line[..indent];
            *line = format!("{prefix}selected: {new_member}");
            let mut out = lines.join("\n");
            if yaml.ends_with('\n') {
                out.push('\n');
            }
            return Some(out);
        }
    }
    None
}

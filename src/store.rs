use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use nsh_core::{
    file_dialog::{FileFilter, OpenDialog, SaveDialog},
    prelude::*,
};
use tokio::sync::{mpsc, watch};

use crate::{
    admin::{AdminResponse, run_admin_operation},
    api::{
        TrafficBaseline, add_custom_database_rule, fetch_custom_database_rules, normalize_api_base,
        poll_runtime_snapshot, probe_outbound, remove_custom_database_rule, select_outbound_member,
        stream_live_logs,
    },
    engine::{
        check_embedded_health, set_embedded_system_proxy, start_embedded_core_with_options,
        stop_embedded_core,
    },
    models::{
        AppearanceMode, BackendMode, CustomRuleList, EnginePhase, LogRecord, NavTab, OutboundMode,
        ParsedProfileSummary, ProbeResult, ProfileIndex, ProfileMeta, RemoteUserStatRow,
        RuntimeSnapshot, SpeedSample,
    },
    profiles::{
        DEFAULT_PROBE_URL, ProfileStorage, TEMPLATE_DIRECT_TEST, TEMPLATE_MIXED_CN,
        TEMPLATE_TUN_CN, resolve_app_path, summarize_yaml, update_selector_in_yaml,
    },
    sys_proxy::SystemProxyStatus,
    tun_route::TunRoutingStatus,
};

pub const HISTORY_LEN: usize = 60;
pub const MAX_LOGS: usize = 1200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    Info,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeBanner {
    pub tone: NoticeTone,
    pub message: String,
}

/// Runs blocking ShadowQUIC `Runtime` lifecycle operations on a fresh OS thread
/// outside NSH's Tokio context so nested `Runtime::block_on` / `Drop` never conflict.
async fn run_on_os_thread<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> Result<R, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("squirrel-core-ctl".to_owned())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            let _ = tx.send(outcome);
        })
        .map_err(|e| format!("Failed spawning lifecycle thread: {e}"))?;
    match rx.await {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(_)) => Err("Core lifecycle worker panicked".to_owned()),
        Err(_) => Err("Core lifecycle channel closed".to_owned()),
    }
}

/// Central reactive application store provided through NSH context.
#[derive(Clone, Copy)]
pub struct AppStore {
    pub active_tab: Signal<NavTab>,
    pub outbound_mode: Signal<OutboundMode>,
    pub backend_mode: Signal<BackendMode>,
    pub appearance: Signal<AppearanceMode>,
    pub phase: Signal<EnginePhase>,

    pub storage_root: Signal<PathBuf>,
    pub profile_index: Signal<ProfileIndex>,
    pub yaml_saved: Signal<String>,
    pub yaml_draft: Signal<SharedString>,
    pub yaml_dirty: Signal<bool>,
    pub parsed_summary: Signal<ParsedProfileSummary>,

    pub router_script_resolved_path: Signal<Option<PathBuf>>,
    pub router_script_saved: Signal<String>,
    pub router_script_draft: Signal<SharedString>,
    pub router_script_dirty: Signal<bool>,
    pub router_script_error: Signal<Option<String>>,

    pub active_api_base: Signal<String>,
    pub active_api_secret: Signal<String>,
    pub external_api_url: Signal<String>,
    pub external_api_secret: Signal<String>,
    pub probe_url: Signal<String>,
    pub poll_interval_ms: Signal<u64>,
    pub tun_auto_route: Signal<bool>,
    pub active_tun_routing: Signal<Option<TunRoutingStatus>>,
    pub system_proxy_auto: Signal<bool>,
    pub active_sys_proxy: Signal<Option<SystemProxyStatus>>,

    pub snapshot: Signal<RuntimeSnapshot>,
    pub history: Signal<Vec<SpeedSample>>,
    pub probing_tags: Signal<Vec<String>>,
    pub local_probe_cache: Signal<BTreeMap<String, ProbeResult>>,
    pub local_selector_cache: Signal<BTreeMap<String, String>>,

    pub selected_connection_id: Signal<Option<String>>,
    pub conn_filter_query: Signal<String>,
    pub conn_filter_proto: Signal<String>,

    pub logs: Signal<Vec<LogRecord>>,
    pub paused_logs_snapshot: Signal<Option<Vec<LogRecord>>>,
    pub log_filter_query: Signal<String>,
    pub log_filter_level: Signal<String>,
    pub selected_log_seq: Signal<Option<u64>>,
    pub log_seq_counter: Signal<u64>,

    pub custom_db_rules: Signal<BTreeMap<String, Vec<CustomRuleList>>>,
    pub admin_users: Signal<Vec<String>>,
    pub admin_stats: Signal<Vec<RemoteUserStatRow>>,
    pub admin_busy: Signal<bool>,

    pub notice: Signal<Option<NoticeBanner>>,
    session_epoch: Signal<u64>,
    root_owner: Owner,
}

/// Retrieves the active `AppStore` from NSH component context.
pub fn use_store() -> AppStore {
    use_context::<AppStore>().expect("AppStore must be provided at root")
}

impl AppStore {
    /// Initializes store state from `ProfileStorage` on disk (or a test root).
    pub fn new(custom_root: Option<PathBuf>) -> Self {
        let root = custom_root.unwrap_or_else(ProfileStorage::default_root);
        let storage = ProfileStorage::new(root.clone());
        let (index, initial_yaml) = storage.load_or_init();
        let summary = summarize_yaml(&initial_yaml, &root);

        let initial_probe = index
            .probe_url
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_PROBE_URL.to_owned());
        let initial_backend = index.backend_mode.unwrap_or(BackendMode::Embedded);
        let initial_ext_url = index
            .external_api_url
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:9090".to_owned());
        let initial_appearance = index.appearance.unwrap_or(AppearanceMode::System);
        let initial_tun_auto_route = index.tun_auto_route.unwrap_or(true);
        let initial_system_proxy_auto = index.system_proxy_auto.unwrap_or(false);

        let mut selector_cache = BTreeMap::new();
        for ob in &summary.outbounds {
            if ob.kind == "selector"
                && let Some(sel) = &ob.selected
            {
                selector_cache.insert(ob.tag.clone(), sel.clone());
            }
        }

        let store = Self {
            active_tab: signal(NavTab::Activity),
            outbound_mode: signal(OutboundMode::Proxy),
            backend_mode: signal(initial_backend),
            appearance: signal(initial_appearance),
            phase: signal(EnginePhase::Stopped),

            storage_root: signal(root),
            profile_index: signal(index),
            yaml_saved: signal(initial_yaml.clone()),
            yaml_draft: signal(SharedString::from(initial_yaml)),
            yaml_dirty: signal(false),
            parsed_summary: signal(summary.clone()),

            router_script_resolved_path: signal(None),
            router_script_saved: signal(String::new()),
            router_script_draft: signal(SharedString::default()),
            router_script_dirty: signal(false),
            router_script_error: signal(None),

            active_api_base: signal(String::new()),
            active_api_secret: signal(String::new()),
            external_api_url: signal(initial_ext_url),
            external_api_secret: signal(String::new()),
            probe_url: signal(initial_probe),
            poll_interval_ms: signal(1000),
            tun_auto_route: signal(initial_tun_auto_route),
            active_tun_routing: signal(None),
            system_proxy_auto: signal(initial_system_proxy_auto),
            active_sys_proxy: signal(None),

            snapshot: signal(RuntimeSnapshot::default()),
            history: signal(vec![SpeedSample::default(); HISTORY_LEN]),
            probing_tags: signal(Vec::new()),
            local_probe_cache: signal(BTreeMap::new()),
            local_selector_cache: signal(selector_cache),

            selected_connection_id: signal(None),
            conn_filter_query: signal(String::new()),
            conn_filter_proto: signal("all".to_owned()),

            logs: signal(Vec::new()),
            paused_logs_snapshot: signal(None),
            log_filter_query: signal(String::new()),
            log_filter_level: signal("ALL".to_owned()),
            selected_log_seq: signal(None),
            log_seq_counter: signal(1),

            custom_db_rules: signal(BTreeMap::new()),
            admin_users: signal(Vec::new()),
            admin_stats: signal(Vec::new()),
            admin_busy: signal(false),

            notice: signal(None),
            session_epoch: signal(0),
            root_owner: Owner::current(),
        };

        store.sync_router_script_from_summary(&summary, true);
        store.apply_appearance(initial_appearance, false);
        store.push_local_log(
            "INFO",
            "squirrel::boot",
            "Squirrel initialized — ready to start ShadowQUIC or attach to REST API",
        );
        store
    }

    fn storage(&self) -> ProfileStorage {
        ProfileStorage::new(self.storage_root.get_untracked())
    }

    /// Spawns an async task owned by the root `AppStore` owner so unmounting
    /// a temporary button, tab, or `dynamic` region never cancels store operations.
    fn spawn_task(&self, future: impl std::future::Future<Output = ()> + 'static) {
        let owner = self.root_owner;
        owner.run(|| {
            drop(spawn(future));
        });
    }

    pub fn notify(&self, tone: NoticeTone, msg: impl Into<String>) {
        self.notice.set(Some(NoticeBanner {
            tone,
            message: msg.into(),
        }));
    }

    pub fn dismiss_notice(&self) {
        self.notice.set(None);
    }

    pub fn push_local_log(&self, level: &str, target: &str, msg: impl Into<String>) {
        let seq = self.log_seq_counter.get_untracked();
        self.log_seq_counter.set(seq + 1);
        let secs = (nsh_core::time::unix_ms() / 1000.0) as u64;
        let hh = (secs / 3600) % 24;
        let mm = (secs / 60) % 60;
        let ss = secs % 60;
        let rec = LogRecord {
            seq,
            timestamp: format!("{hh:02}:{mm:02}:{ss:02}"),
            level: level.to_owned(),
            target: target.to_owned(),
            event: "squirrel:lifecycle".to_owned(),
            message: msg.into(),
            req_id: None,
            raw_fields: "{}".to_owned(),
            spans_summary: "app".to_owned(),
        };
        self.logs.update(|list| {
            list.push(rec);
            if list.len() > MAX_LOGS {
                let excess = list.len() - MAX_LOGS;
                list.drain(0..excess);
            }
        });
    }

    pub fn apply_appearance(&self, mode: AppearanceMode, persist: bool) {
        self.appearance.set(mode);
        let platform_mode = match mode {
            AppearanceMode::System => Appearance::System,
            AppearanceMode::Light => Appearance::Light,
            AppearanceMode::Dark => Appearance::Dark,
        };
        set_color_scheme(platform_mode);
        if persist {
            self.persist_preferences();
        }
    }

    pub fn cycle_appearance(&self) {
        let next = self.appearance.get_untracked().next();
        self.apply_appearance(next, true);
    }

    pub fn persist_preferences(&self) {
        let mut idx = self.profile_index.get_untracked();
        idx.probe_url = Some(self.probe_url.get_untracked());
        idx.backend_mode = Some(self.backend_mode.get_untracked());
        idx.external_api_url = Some(self.external_api_url.get_untracked());
        idx.appearance = Some(self.appearance.get_untracked());
        idx.tun_auto_route = Some(self.tun_auto_route.get_untracked());
        idx.system_proxy_auto = Some(self.system_proxy_auto.get_untracked());
        self.profile_index.set(idx.clone());
        let _ = self.storage().save_index(&idx);
    }

    pub fn set_tun_auto_route(&self, enabled: bool) {
        self.tun_auto_route.set(enabled);
        self.persist_preferences();
        if self.phase.get_untracked().is_running()
            && self.backend_mode.get_untracked() == BackendMode::Embedded
            && self.parsed_summary.get_untracked().has_tun
        {
            self.notify(
                NoticeTone::Info,
                "Updated TUN auto-route setting — click Reload Core to apply.",
            );
        }
    }

    pub fn set_system_proxy_auto(&self, enabled: bool) {
        self.system_proxy_auto.set(enabled);
        self.persist_preferences();
        if self.phase.get_untracked().is_running()
            && self.backend_mode.get_untracked() == BackendMode::Embedded
        {
            let store = *self;
            let epoch = self.session_epoch.get_untracked();
            self.spawn_task(async move {
                let res = run_on_os_thread(move || set_embedded_system_proxy(enabled)).await;
                if store.session_epoch.get_untracked() != epoch {
                    return;
                }
                match res {
                    Ok(Ok(Some(status))) => {
                        let summary = status.summary_line();
                        let warn = status.warning.clone();
                        store.active_sys_proxy.set(Some(status));
                        if let Some(w) = warn {
                            store.push_local_log("WARN", "squirrel::sys_proxy", w.clone());
                            store.notify(NoticeTone::Warning, w);
                        } else {
                            store.push_local_log(
                                "INFO",
                                "squirrel::sys_proxy",
                                format!("System proxy active: {summary}"),
                            );
                            store.notify(
                                NoticeTone::Success,
                                format!("System proxy enabled ({summary})."),
                            );
                        }
                    }
                    Ok(Ok(None)) => {
                        store.active_sys_proxy.set(None);
                        if enabled {
                            store.notify(
                                NoticeTone::Info,
                                "System proxy enabled (no mixed/socks inbound in active profile).",
                            );
                        } else {
                            store.push_local_log(
                                "INFO",
                                "squirrel::sys_proxy",
                                "System proxy restored",
                            );
                            store.notify(NoticeTone::Info, "System proxy disabled.");
                        }
                    }
                    Ok(Err(err)) => {
                        store.active_sys_proxy.set(None);
                        store.push_local_log("WARN", "squirrel::sys_proxy", err.clone());
                        store.notify(
                            NoticeTone::Warning,
                            format!("System proxy update failed: {err}"),
                        );
                    }
                    Err(err) => {
                        store.notify(
                            NoticeTone::Warning,
                            format!("System proxy worker failed: {err}"),
                        );
                    }
                }
            });
        }
    }

    pub fn active_profile(&self) -> ProfileMeta {
        let idx = self.profile_index.get();
        idx.profiles
            .iter()
            .find(|p| p.id == idx.selected_id)
            .cloned()
            .or_else(|| idx.profiles.first().cloned())
            .unwrap_or(ProfileMeta {
                id: "p1".to_owned(),
                name: "Default".to_owned(),
                source_url: String::new(),
            })
    }

    /// Selects a saved profile by ID and loads its YAML into the editor & topology summary.
    pub fn select_profile(&self, profile_id: &str) {
        let mut idx = self.profile_index.get_untracked();
        if idx.selected_id == profile_id {
            return;
        }
        let storage = self.storage();
        let yaml = match storage.read_yaml(profile_id) {
            Ok(y) => y,
            Err(e) => {
                self.notify(NoticeTone::Danger, format!("Cannot read profile: {e}"));
                return;
            }
        };
        idx.selected_id = profile_id.to_owned();
        let _ = storage.save_index(&idx);
        self.profile_index.set(idx);
        self.set_loaded_yaml(yaml);
        if self.phase.get_untracked().is_running()
            && self.backend_mode.get_untracked() == BackendMode::Embedded
        {
            self.notify(
                NoticeTone::Info,
                "Switched profile — click Reload Core to apply the new configuration to the running engine.",
            );
        }
    }

    fn set_loaded_yaml(&self, yaml: String) {
        let root = self.storage_root.get_untracked();
        let summary = summarize_yaml(&yaml, &root);
        let mut sel_map = BTreeMap::new();
        for ob in &summary.outbounds {
            if ob.kind == "selector"
                && let Some(sel) = &ob.selected
            {
                sel_map.insert(ob.tag.clone(), sel.clone());
            }
        }
        self.local_selector_cache.set(sel_map);
        self.yaml_saved.set(yaml.clone());
        self.yaml_draft.set(SharedString::from(yaml));
        self.yaml_dirty.set(false);
        self.sync_router_script_from_summary(&summary, true);
        self.parsed_summary.set(summary);
    }

    /// Updates the YAML editor draft and re-computes static summary.
    pub fn update_yaml_draft(&self, next: SharedString) {
        let dirty = next.as_str() != self.yaml_saved.get_untracked();
        let summary = summarize_yaml(next.as_str(), &self.storage_root.get_untracked());
        self.yaml_draft.set(next);
        self.yaml_dirty.set(dirty);
        self.sync_router_script_from_summary(&summary, false);
        self.parsed_summary.set(summary);
    }

    /// Synchronizes the external Lua router script editor state whenever the active profile
    /// or its `router.path` setting changes.
    fn sync_router_script_from_summary(&self, summary: &ParsedProfileSummary, force_reload: bool) {
        if summary.router_lua.is_some() {
            self.clear_router_script_state();
            return;
        }
        let Some(raw_path) = summary
            .router_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        else {
            self.clear_router_script_state();
            return;
        };

        let root = self.storage_root.get_untracked();
        match resolve_app_path(raw_path, &root) {
            Ok(resolved) => {
                let same_path =
                    self.router_script_resolved_path.get_untracked().as_ref() == Some(&resolved);
                if !force_reload && same_path {
                    return;
                }
                self.router_script_resolved_path.set(Some(resolved.clone()));
                self.load_router_script_from_disk(&resolved);
            }
            Err(err) => {
                self.router_script_resolved_path.set(None);
                self.router_script_saved.set(String::new());
                self.router_script_draft.set(SharedString::default());
                self.router_script_dirty.set(false);
                self.router_script_error.set(Some(err));
            }
        }
    }

    fn clear_router_script_state(&self) {
        self.router_script_resolved_path.set(None);
        self.router_script_saved.set(String::new());
        self.router_script_draft.set(SharedString::default());
        self.router_script_dirty.set(false);
        self.router_script_error.set(None);
    }

    fn load_router_script_from_disk(&self, path: &std::path::Path) {
        match std::fs::read_to_string(path) {
            Ok(content) => {
                if content.len() > 1024 * 1024 {
                    let msg = format!("Router script '{}' exceeds 1 MiB limit.", path.display());
                    self.router_script_resolved_path.set(None);
                    self.router_script_saved.set(String::new());
                    self.router_script_draft.set(SharedString::default());
                    self.router_script_dirty.set(false);
                    self.router_script_error.set(Some(msg));
                    return;
                }
                self.router_script_saved.set(content.clone());
                self.router_script_draft.set(SharedString::from(content));
                self.router_script_dirty.set(false);
                self.router_script_error.set(None);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.router_script_saved.set(String::new());
                self.router_script_draft.set(SharedString::default());
                self.router_script_dirty.set(false);
                self.router_script_error.set(Some(format!(
                    "File does not exist yet at {} — edit below and click Save Script to create it.",
                    path.display()
                )));
            }
            Err(err) => {
                let msg = format!("Cannot read router script '{}': {err}", path.display());
                self.router_script_resolved_path.set(None);
                self.router_script_saved.set(String::new());
                self.router_script_draft.set(SharedString::default());
                self.router_script_dirty.set(false);
                self.router_script_error.set(Some(msg));
            }
        }
    }

    /// Updates the in-memory draft for the external `router.path` Lua file.
    pub fn update_router_script_draft(&self, next: SharedString) {
        if self.router_script_resolved_path.get_untracked().is_none() {
            return;
        }
        let dirty = next.as_str() != self.router_script_saved.get_untracked();
        self.router_script_draft.set(next);
        self.router_script_dirty.set(dirty);
    }

    /// Reloads the external `router.path` Lua file from disk, discarding unsaved edits.
    pub fn reload_router_script(&self) {
        let summary = self.parsed_summary.get_untracked();
        self.sync_router_script_from_summary(&summary, true);
        if let Some(path) = self.router_script_resolved_path.get_untracked() {
            self.notify(
                NoticeTone::Info,
                format!("Reloaded router script from {}.", path.display()),
            );
        } else if let Some(err) = self.router_script_error.get_untracked() {
            self.notify(NoticeTone::Danger, err);
        }
    }

    /// Saves the edited external `router.path` Lua script to disk.
    pub fn save_router_script(&self) -> bool {
        let Some(path) = self.router_script_resolved_path.get_untracked() else {
            self.notify(
                NoticeTone::Warning,
                "No external router script path is configured in the active profile.",
            );
            return false;
        };
        let text = self.router_script_draft.get_untracked();
        if text.len() > 1024 * 1024 {
            let msg = "Router script exceeds 1 MiB limit.".to_owned();
            self.router_script_error.set(Some(msg.clone()));
            self.notify(NoticeTone::Danger, msg);
            return false;
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            let msg = format!("Failed to create directory for '{}': {e}", path.display());
            self.router_script_error.set(Some(msg.clone()));
            self.notify(NoticeTone::Danger, msg);
            return false;
        }
        if let Err(e) = std::fs::write(&path, text.as_str()) {
            let msg = format!("Failed to write '{}': {e}", path.display());
            self.router_script_error.set(Some(msg.clone()));
            self.notify(NoticeTone::Danger, msg);
            return false;
        }

        self.router_script_saved.set(text.to_string());
        self.router_script_dirty.set(false);
        self.router_script_error.set(None);

        if self.phase.get_untracked().is_running()
            && self.backend_mode.get_untracked() == BackendMode::Embedded
        {
            self.notify(
                NoticeTone::Success,
                format!(
                    "Saved {} — ShadowQUIC watches this file and reloads it automatically.",
                    path.display()
                ),
            );
        } else {
            self.notify(
                NoticeTone::Success,
                format!("Saved router script to {}.", path.display()),
            );
        }
        true
    }

    /// Validates the current YAML draft and shows an immediate diagnostic notice.
    pub fn validate_draft(&self) -> bool {
        let text = self.yaml_draft.get_untracked();
        let summary = summarize_yaml(text.as_str(), &self.storage_root.get_untracked());
        let ok = summary.valid;
        let err = summary.error.clone();
        self.parsed_summary.set(summary);
        if ok {
            self.notify(
                NoticeTone::Success,
                "Configuration is valid ShadowQUIC YAML.",
            );
        } else if let Some(e) = err {
            self.notify(NoticeTone::Danger, format!("Validation error: {e}"));
        }
        ok
    }

    /// Saves the current editor draft to the selected profile on disk.
    pub fn save_draft(&self) -> bool {
        let text = self.yaml_draft.get_untracked();
        let root = self.storage_root.get_untracked();
        let summary = summarize_yaml(text.as_str(), &root);
        if !summary.valid {
            let msg = summary
                .error
                .clone()
                .unwrap_or_else(|| "Invalid YAML configuration".to_owned());
            self.parsed_summary.set(summary);
            self.notify(
                NoticeTone::Danger,
                format!("Cannot save invalid YAML: {msg}"),
            );
            return false;
        }

        let id = self.profile_index.get_untracked().selected_id;
        if let Err(e) = self.storage().write_yaml(&id, text.as_str()) {
            self.notify(NoticeTone::Danger, format!("Failed to write profile: {e}"));
            return false;
        }

        self.yaml_saved.set(text.to_string());
        self.yaml_dirty.set(false);
        self.parsed_summary.set(summary);
        self.notify(NoticeTone::Success, "Saved profile configuration.");
        true
    }

    /// Creates a new profile from one of the Surge-ready templates.
    pub fn create_profile(&self, name: &str, template_kind: &str) {
        let template = match template_kind {
            "tun" => TEMPLATE_TUN_CN,
            "direct" => TEMPLATE_DIRECT_TEST,
            _ => TEMPLATE_MIXED_CN,
        };
        let mut idx = self.profile_index.get_untracked();
        let id = format!("p{}", idx.next_id);
        idx.next_id += 1;
        let clean_name = if name.trim().is_empty() {
            format!("Profile {}", idx.profiles.len() + 1)
        } else {
            name.trim().to_owned()
        };
        let storage = self.storage();
        if let Err(e) = storage.write_yaml(&id, template) {
            self.notify(NoticeTone::Danger, format!("Cannot create profile: {e}"));
            return;
        }
        idx.profiles.push(ProfileMeta {
            id: id.clone(),
            name: clean_name.clone(),
            source_url: String::new(),
        });
        idx.selected_id = id;
        let _ = storage.save_index(&idx);
        self.profile_index.set(idx);
        self.set_loaded_yaml(template.to_owned());
        self.notify(
            NoticeTone::Success,
            format!("Created profile '{clean_name}'."),
        );
    }

    /// Duplicates the currently selected profile.
    pub fn duplicate_active_profile(&self) {
        let current = self.active_profile();
        let content = self.yaml_draft.get_untracked().to_string();
        let mut idx = self.profile_index.get_untracked();
        let id = format!("p{}", idx.next_id);
        idx.next_id += 1;
        let copy_name = format!("{} Copy", current.name);
        let storage = self.storage();
        if let Err(e) = storage.write_yaml(&id, &content) {
            self.notify(NoticeTone::Danger, format!("Duplicate failed: {e}"));
            return;
        }
        idx.profiles.push(ProfileMeta {
            id: id.clone(),
            name: copy_name.clone(),
            source_url: current.source_url,
        });
        idx.selected_id = id;
        let _ = storage.save_index(&idx);
        self.profile_index.set(idx);
        self.set_loaded_yaml(content);
        self.notify(NoticeTone::Success, format!("Duplicated as '{copy_name}'."));
    }

    /// Renames the active profile.
    pub fn rename_active_profile(&self, next_name: &str) {
        let trimmed = next_name.trim();
        if trimmed.is_empty() {
            self.notify(NoticeTone::Warning, "Profile name cannot be empty.");
            return;
        }
        let mut idx = self.profile_index.get_untracked();
        if let Some(p) = idx.profiles.iter_mut().find(|p| p.id == idx.selected_id) {
            p.name = trimmed.to_owned();
        }
        let _ = self.storage().save_index(&idx);
        self.profile_index.set(idx);
        self.notify(NoticeTone::Success, "Renamed profile.");
    }

    /// Deletes the active profile (at least one profile always remains).
    pub fn delete_active_profile(&self) {
        let mut idx = self.profile_index.get_untracked();
        if idx.profiles.len() <= 1 {
            self.notify(NoticeTone::Warning, "At least one profile must remain.");
            return;
        }
        let deleted_id = idx.selected_id.clone();
        idx.profiles.retain(|p| p.id != deleted_id);
        self.storage().delete_yaml(&deleted_id);
        let next_id = idx.profiles[0].id.clone();
        idx.selected_id = next_id.clone();
        let _ = self.storage().save_index(&idx);
        self.profile_index.set(idx);
        if let Ok(yaml) = self.storage().read_yaml(&next_id) {
            self.set_loaded_yaml(yaml);
        }
        self.notify(NoticeTone::Info, "Deleted profile.");
    }

    /// Downloads a remote HTTP/HTTPS YAML subscription into the editor draft for review.
    pub fn download_profile_url(&self, url: String) {
        let trimmed = url.trim().to_owned();
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            self.notify(
                NoticeTone::Warning,
                "Enter an http:// or https:// YAML profile URL.",
            );
            return;
        }

        // Persist source_url on the selected profile immediately (matches Squirrel product spec).
        let mut idx = self.profile_index.get_untracked();
        if let Some(p) = idx.profiles.iter_mut().find(|p| p.id == idx.selected_id) {
            p.source_url = trimmed.clone();
        }
        let _ = self.storage().save_index(&idx);
        self.profile_index.set(idx);

        let store = *self;
        self.spawn_task(async move {
            store.notify(NoticeTone::Info, format!("Downloading {trimmed}…"));
            match fetch(trimmed.clone()).await {
                Ok(resp) => {
                    if !(200..300).contains(&resp.status()) {
                        store.notify(
                            NoticeTone::Danger,
                            format!("Download failed with HTTP {}", resp.status()),
                        );
                        return;
                    }
                    let body = resp.text().to_owned();
                    if body.len() > 1024 * 1024 {
                        store.notify(NoticeTone::Danger, "Downloaded YAML exceeds 1 MiB limit.");
                        return;
                    }
                    store.update_yaml_draft(SharedString::from(body));
                    store.notify(
                        NoticeTone::Success,
                        "Downloaded YAML into editor — review and click Save.",
                    );
                }
                Err(err) => {
                    store.notify(NoticeTone::Danger, format!("Download failed: {err}"));
                }
            }
        });
    }

    /// Opens native desktop file picker to import a local `.yaml` / `.yml` file into the editor.
    pub fn import_yaml_file(&self) {
        let store = *self;
        let picked = pick_paths(
            OpenDialog::files()
                .multiple(false)
                .filter(FileFilter::new("YAML Configuration", ["yaml", "yml"]))
                .button_label("Import YAML"),
        );
        self.spawn_task(async move {
            match picked.await {
                Ok(Some(paths)) => {
                    if let Some(path) = paths.into_iter().next() {
                        match std::fs::read_to_string(&path) {
                            Ok(content) if content.len() <= 1024 * 1024 => {
                                store.update_yaml_draft(SharedString::from(content));
                                store.notify(
                                    NoticeTone::Success,
                                    format!("Imported {} into editor.", path.display()),
                                );
                            }
                            Ok(_) => {
                                store.notify(NoticeTone::Danger, "File exceeds 1 MiB limit.");
                            }
                            Err(e) => {
                                store.notify(NoticeTone::Danger, format!("Read error: {e}"));
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    store.notify(NoticeTone::Warning, format!("File dialog unavailable: {e}"))
                }
            }
        });
    }

    /// Exports the current YAML profile via native save dialog.
    pub fn export_yaml_file(&self) {
        let store = *self;
        let content = self.yaml_draft.get_untracked().to_string();
        let suggested = format!(
            "{}.yaml",
            self.active_profile().name.to_lowercase().replace(' ', "-")
        );
        let save = pick_save_path(
            SaveDialog::new()
                .file_name(suggested)
                .filter(FileFilter::new("YAML Configuration", ["yaml", "yml"]))
                .button_label("Export YAML"),
        );
        self.spawn_task(async move {
            match save.await {
                Ok(Some(path)) => match std::fs::write(&path, content) {
                    Ok(()) => store.notify(
                        NoticeTone::Success,
                        format!(
                            "Exported profile (including credentials) to {}.",
                            path.display()
                        ),
                    ),
                    Err(e) => store.notify(NoticeTone::Danger, format!("Export failed: {e}")),
                },
                Ok(None) => {}
                Err(e) => {
                    store.notify(NoticeTone::Warning, format!("Save dialog unavailable: {e}"))
                }
            }
        });
    }

    /// Exports all retained structured logs as JSONL.
    pub fn export_logs_jsonl(&self) {
        let store = *self;
        let records = self.logs.get_untracked();
        if records.is_empty() {
            self.notify(NoticeTone::Info, "No retained log records to export.");
            return;
        }
        let payload = records
            .iter()
            .map(LogRecord::to_jsonl)
            .collect::<Vec<_>>()
            .join("\n");
        let save = pick_save_path(
            SaveDialog::new()
                .file_name("shadowquic-capture.jsonl")
                .filter(FileFilter::new("JSON Lines", ["jsonl", "ndjson"]))
                .button_label("Export Logs"),
        );
        self.spawn_task(async move {
            match save.await {
                Ok(Some(path)) => match std::fs::write(&path, payload) {
                    Ok(()) => store.notify(
                        NoticeTone::Success,
                        format!(
                            "Exported {} log records to {}.",
                            records.len(),
                            path.display()
                        ),
                    ),
                    Err(e) => store.notify(NoticeTone::Danger, format!("Log export failed: {e}")),
                },
                Ok(None) => {}
                Err(e) => {
                    store.notify(NoticeTone::Warning, format!("Save dialog unavailable: {e}"))
                }
            }
        });
    }

    /// Starts or stops the active backend (Embedded ShadowQUIC Core or External REST API).
    pub fn toggle_engine(&self) {
        match self.phase.get_untracked() {
            EnginePhase::Running => self.stop_engine(),
            EnginePhase::Starting | EnginePhase::Stopping => {}
            EnginePhase::Stopped | EnginePhase::Error(_) => self.start_engine(),
        }
    }

    pub fn reload_engine(&self) {
        let store = *self;
        if self.yaml_dirty.get_untracked() && !self.save_draft() {
            return;
        }
        if self.router_script_dirty.get_untracked() && !self.save_router_script() {
            return;
        }
        self.spawn_task(async move {
            store.phase.set(EnginePhase::Stopping);
            let next_epoch = store.session_epoch.get_untracked() + 1;
            store.session_epoch.set(next_epoch);
            let _ = run_on_os_thread(stop_embedded_core).await;
            store.active_tun_routing.set(None);
            store.active_sys_proxy.set(None);
            store.phase.set(EnginePhase::Stopped);
            store.start_engine();
        });
    }

    pub fn start_engine(&self) {
        if self.phase.get_untracked().is_busy() || self.phase.get_untracked().is_running() {
            return;
        }

        let mode = self.backend_mode.get_untracked();
        if mode == BackendMode::Embedded && self.yaml_dirty.get_untracked() && !self.save_draft() {
            return;
        }
        if mode == BackendMode::Embedded
            && self.router_script_dirty.get_untracked()
            && !self.save_router_script()
        {
            return;
        }

        let epoch = self.session_epoch.get_untracked() + 1;
        self.session_epoch.set(epoch);
        self.phase.set(EnginePhase::Starting);

        let store = *self;
        match mode {
            BackendMode::Embedded => {
                let yaml = self.yaml_draft.get_untracked().to_string();
                let root = self.storage_root.get_untracked();
                let enable_tun_routing = self.tun_auto_route.get_untracked();
                let enable_system_proxy = self.system_proxy_auto.get_untracked();
                self.spawn_task(async move {
                    let start_res = run_on_os_thread(move || {
                        start_embedded_core_with_options(
                            &yaml,
                            &root,
                            enable_tun_routing,
                            enable_system_proxy,
                        )
                    })
                    .await;
                    if store.session_epoch.get_untracked() != epoch {
                        return;
                    }
                    match start_res {
                        Ok(Ok(info)) => {
                            let api_url = info.api_base_url.clone().unwrap_or_default();
                            store.active_api_base.set(api_url.clone());
                            store.active_api_secret.set(info.api_secret.clone());
                            store.active_tun_routing.set(info.tun_routing.clone());
                            store.active_sys_proxy.set(info.sys_proxy.clone());
                            store.phase.set(EnginePhase::Running);
                            store.push_local_log(
                                "INFO",
                                "shadowquic::core",
                                if api_url.is_empty() {
                                    "ShadowQUIC core started (REST API disabled in profile)"
                                        .to_owned()
                                } else {
                                    format!(
                                        "ShadowQUIC core started — telemetry bound at {api_url}"
                                    )
                                },
                            );
                            if let Some(ref sp) = info.sys_proxy {
                                if sp.active {
                                    store.push_local_log(
                                        "INFO",
                                        "squirrel::sys_proxy",
                                        format!("System proxy active: {}", sp.summary_line()),
                                    );
                                }
                                if let Some(ref warn) = sp.warning {
                                    store.push_local_log(
                                        "WARN",
                                        "squirrel::sys_proxy",
                                        warn.clone(),
                                    );
                                }
                            }
                            if let Some(ref tun) = info.tun_routing {
                                store.push_local_log(
                                    "INFO",
                                    "squirrel::tun",
                                    format!(
                                        "TUN policy routing active: {} ({} rules)",
                                        tun.summary_line(),
                                        tun.rules_installed
                                    ),
                                );
                                if let Some(ref warn) = tun.warning {
                                    store.push_local_log("WARN", "squirrel::tun", warn.clone());
                                    store.notify(
                                        NoticeTone::Warning,
                                        format!("ShadowQUIC active with TUN warning: {warn}"),
                                    );
                                } else {
                                    store.notify(
                                        NoticeTone::Success,
                                        format!(
                                            "ShadowQUIC engine is active (TUN routed via {}).",
                                            tun.device
                                        ),
                                    );
                                }
                            } else if let Some(ref sp) = info.sys_proxy {
                                if let Some(ref warn) = sp.warning {
                                    store.notify(
                                        NoticeTone::Warning,
                                        format!(
                                            "ShadowQUIC active with system proxy warning: {warn}"
                                        ),
                                    );
                                } else {
                                    store.notify(
                                        NoticeTone::Success,
                                        format!(
                                            "ShadowQUIC engine is active (System proxy: {}).",
                                            sp.summary_line()
                                        ),
                                    );
                                }
                            } else {
                                store.notify(NoticeTone::Success, "ShadowQUIC engine is active.");
                            }
                            if !api_url.is_empty() {
                                store.launch_telemetry_workers(
                                    epoch,
                                    api_url,
                                    info.api_secret,
                                    true,
                                );
                            }
                        }
                        Ok(Err(err)) => {
                            store.active_tun_routing.set(None);
                            store.active_sys_proxy.set(None);
                            store.phase.set(EnginePhase::Error(err.clone()));
                            store.push_local_log("ERROR", "shadowquic::core", err.clone());
                            store.notify(NoticeTone::Danger, err);
                        }
                        Err(join_err) => {
                            store.active_tun_routing.set(None);
                            store.active_sys_proxy.set(None);
                            let msg = format!("Startup worker failed: {join_err}");
                            store.phase.set(EnginePhase::Error(msg.clone()));
                            store.notify(NoticeTone::Danger, msg);
                        }
                    }
                });
            }
            BackendMode::ExternalApi => {
                let raw_url = self.external_api_url.get_untracked();
                let secret = self.external_api_secret.get_untracked();
                let normalized = match normalize_api_base(&raw_url) {
                    Ok(u) => u,
                    Err(e) => {
                        self.phase.set(EnginePhase::Error(e.clone()));
                        self.notify(NoticeTone::Danger, e);
                        return;
                    }
                };
                self.persist_preferences();
                self.spawn_task(async move {
                    let check_url = normalized.clone();
                    let check_secret = secret.clone();
                    let initial = background(async move {
                        let mut baseline = None;
                        poll_runtime_snapshot(&check_url, &check_secret, &mut baseline).await
                    })
                    .await;
                    if store.session_epoch.get_untracked() != epoch {
                        return;
                    }
                    match initial {
                        Ok(Ok(snap)) => {
                            store.active_api_base.set(normalized.clone());
                            store.active_api_secret.set(secret.clone());
                            store.snapshot.set(snap);
                            store.phase.set(EnginePhase::Running);
                            store.push_local_log(
                                "INFO",
                                "squirrel::api",
                                format!("Attached to external ShadowQUIC API at {normalized}"),
                            );
                            store.notify(
                                NoticeTone::Success,
                                format!("Connected to ShadowQUIC API ({normalized})."),
                            );
                            store.launch_telemetry_workers(epoch, normalized, secret, false);
                        }
                        Ok(Err(err)) => {
                            let msg = format!("Cannot reach {normalized}: {err}");
                            store.phase.set(EnginePhase::Error(msg.clone()));
                            store.notify(NoticeTone::Danger, msg);
                        }
                        Err(e) => {
                            let msg = format!("API connection task failed: {e}");
                            store.phase.set(EnginePhase::Error(msg.clone()));
                            store.notify(NoticeTone::Danger, msg);
                        }
                    }
                });
            }
        }
    }

    pub fn stop_engine(&self) {
        if self.phase.get_untracked().is_busy() {
            return;
        }
        let next_epoch = self.session_epoch.get_untracked() + 1;
        self.session_epoch.set(next_epoch);
        let mode = self.backend_mode.get_untracked();
        self.phase.set(EnginePhase::Stopping);

        let store = *self;
        self.spawn_task(async move {
            if mode == BackendMode::Embedded {
                let _ = run_on_os_thread(stop_embedded_core).await;
            }
            store.phase.set(EnginePhase::Stopped);
            store.active_api_base.set(String::new());
            store.active_tun_routing.set(None);
            store.active_sys_proxy.set(None);
            store.snapshot.update(|s| {
                s.connected = false;
                s.upload_bps = 0.0;
                s.download_bps = 0.0;
            });
            store.history.update(|h| {
                h.push(SpeedSample::default());
                if h.len() > HISTORY_LEN {
                    h.remove(0);
                }
            });
            store.push_local_log("INFO", "shadowquic::core", "ShadowQUIC session stopped");
        });
    }

    /// Starts the recurring REST telemetry polling loop and the live `/api/v1/logs` WebSocket bridge.
    fn launch_telemetry_workers(
        &self,
        epoch: u64,
        api_base: String,
        secret: String,
        embedded: bool,
    ) {
        // 1. Live WebSocket log stream task
        let (stop_ws_tx, stop_ws_rx) = watch::channel(false);
        let (log_tx, mut log_rx) = mpsc::unbounded_channel::<LogRecord>();
        let ws_base = api_base.clone();
        let ws_secret = secret.clone();

        tokio::spawn(async move {
            stream_live_logs(ws_base, ws_secret, stop_ws_rx, move |rec| {
                let _ = log_tx.send(rec);
            })
            .await;
        });

        let log_store = *self;
        self.spawn_task(async move {
            while let Some(mut rec) = log_rx.recv().await {
                if log_store.session_epoch.get_untracked() != epoch {
                    let _ = stop_ws_tx.send(true);
                    break;
                }
                let seq = log_store.log_seq_counter.get_untracked();
                log_store.log_seq_counter.set(seq + 1);
                rec.seq = seq;
                log_store.logs.update(|list| {
                    list.push(rec);
                    if list.len() > MAX_LOGS {
                        let drop_n = list.len() - MAX_LOGS;
                        list.drain(0..drop_n);
                    }
                });
            }
            let _ = stop_ws_tx.send(true);
        });

        // 2. Periodic REST snapshot polling loop
        let poll_store = *self;
        self.spawn_task(async move {
            let mut baseline: Option<TrafficBaseline> = None;
            loop {
                if poll_store.session_epoch.get_untracked() != epoch {
                    break;
                }

                if embedded {
                    match run_on_os_thread(check_embedded_health).await {
                        Ok(Err(crash_err)) => {
                            if poll_store.session_epoch.get_untracked() == epoch {
                                poll_store.active_tun_routing.set(None);
                                poll_store.active_sys_proxy.set(None);
                                poll_store.phase.set(EnginePhase::Error(crash_err.clone()));
                                poll_store.push_local_log(
                                    "ERROR",
                                    "shadowquic::core",
                                    crash_err.clone(),
                                );
                                poll_store.notify(NoticeTone::Danger, crash_err);
                            }
                            break;
                        }
                        Ok(Ok(None)) => {
                            if poll_store.session_epoch.get_untracked() == epoch {
                                poll_store.active_tun_routing.set(None);
                                poll_store.active_sys_proxy.set(None);
                                poll_store.phase.set(EnginePhase::Stopped);
                            }
                            break;
                        }
                        _ => {}
                    }
                }

                let b_in = baseline.clone();
                let url = api_base.clone();
                let sec = secret.clone();
                let polled = background(async move {
                    let mut b = b_in;
                    let res = poll_runtime_snapshot(&url, &sec, &mut b).await;
                    (res, b)
                })
                .await;

                if poll_store.session_epoch.get_untracked() != epoch {
                    break;
                }

                match polled {
                    Ok((Ok(snap), next_baseline)) => {
                        baseline = next_baseline;
                        let sample = SpeedSample {
                            upload_bps: snap.upload_bps,
                            download_bps: snap.download_bps,
                        };
                        // Sync live selector states and probes into local caches
                        poll_store.local_selector_cache.update(|map| {
                            for ob in &snap.outbounds {
                                if let Some(sel) = &ob.selector {
                                    map.insert(ob.tag.clone(), sel.selected.clone());
                                }
                            }
                        });
                        poll_store.local_probe_cache.update(|map| {
                            for ob in &snap.outbounds {
                                if let Some(q) = &ob.quality
                                    && let Some(p) = &q.probe
                                {
                                    map.insert(ob.tag.clone(), p.clone());
                                }
                            }
                        });
                        poll_store.snapshot.set(snap);
                        poll_store.history.update(|hist| {
                            hist.push(sample);
                            if hist.len() > HISTORY_LEN {
                                hist.remove(0);
                            }
                        });
                    }
                    Ok((Err(err), _)) => {
                        poll_store.snapshot.update(|prev| {
                            prev.stale = true;
                            prev.last_error = Some(err);
                        });
                    }
                    Err(_) => {}
                }

                let wait_ms = poll_store.poll_interval_ms.get_untracked().max(500);
                timer(Duration::from_millis(wait_ms)).await;
            }
        });
    }

    /// Switches the 2-way Outbound Mode (`Direct` / `Proxy`).
    pub fn set_outbound_mode(&self, mode: OutboundMode) {
        self.outbound_mode.set(mode);
        let summary = self.parsed_summary.get_untracked();

        // Locate primary selector outbound if configured
        let primary_selector = summary
            .outbounds
            .iter()
            .find(|o| o.kind == "selector" && o.tag == summary.default_outbound)
            .or_else(|| summary.outbounds.iter().find(|o| o.kind == "selector"));

        let Some(sel) = primary_selector else {
            self.notify(
                NoticeTone::Info,
                format!(
                    "Outbound mode set to {} (configure a 'selector' outbound for live policy switching).",
                    mode.label()
                ),
            );
            return;
        };

        let target_member = match mode {
            OutboundMode::Direct => sel
                .members
                .iter()
                .find(|m| {
                    summary
                        .outbounds
                        .iter()
                        .any(|o| &o.tag == *m && o.kind == "direct")
                })
                .or_else(|| {
                    sel.members
                        .iter()
                        .find(|m| m.eq_ignore_ascii_case("direct"))
                })
                .cloned(),
            OutboundMode::Proxy => sel
                .members
                .iter()
                .find(|m| {
                    summary.outbounds.iter().any(|o| {
                        &o.tag == *m
                            && matches!(o.kind.as_str(), "shadowquic" | "sunnyquic" | "socks")
                    })
                })
                .cloned()
                .or_else(|| sel.selected.clone()),
        };

        if let Some(member) = target_member {
            self.select_policy_member(sel.tag.clone(), member);
        }
    }

    /// Selects a member inside a `selector` policy group (live via REST API when running + persisted in YAML).
    pub fn select_policy_member(&self, selector_tag: String, member_tag: String) {
        self.local_selector_cache.update(|m| {
            m.insert(selector_tag.clone(), member_tag.clone());
        });

        // Update YAML draft/saved if stopped or clean so profile remembers choice
        let current_yaml = self.yaml_draft.get_untracked();
        if let Some(updated) =
            update_selector_in_yaml(current_yaml.as_str(), &selector_tag, &member_tag)
        {
            let was_clean = !self.yaml_dirty.get_untracked();
            self.update_yaml_draft(SharedString::from(updated.clone()));
            if was_clean {
                let id = self.profile_index.get_untracked().selected_id;
                if self.storage().write_yaml(&id, &updated).is_ok() {
                    self.yaml_saved.set(updated);
                    self.yaml_dirty.set(false);
                }
            }
        }

        if !self.phase.get_untracked().is_running() {
            self.notify(
                NoticeTone::Success,
                format!("Policy '{selector_tag}' set to '{member_tag}' for next start."),
            );
            return;
        }

        let api_base = self.active_api_base.get_untracked();
        let secret = self.active_api_secret.get_untracked();
        if api_base.is_empty() {
            return;
        }

        let store = *self;
        self.spawn_task(async move {
            let s_tag = selector_tag.clone();
            let m_tag = member_tag.clone();
            let res = background(async move {
                select_outbound_member(&api_base, &secret, &s_tag, &m_tag).await
            })
            .await;

            match res {
                Ok(Ok(())) => {
                    store.push_local_log(
                        "INFO",
                        "squirrel::policy",
                        format!("Switched selector '{selector_tag}' → '{member_tag}'"),
                    );
                }
                Ok(Err(err)) => {
                    store.notify(
                        NoticeTone::Danger,
                        format!("Failed switching '{selector_tag}': {err}"),
                    );
                }
                Err(e) => {
                    store.notify(NoticeTone::Danger, format!("Selector worker error: {e}"));
                }
            }
        });
    }

    /// Triggers an HTTP latency probe for one outbound tag via `/api/v1/outbounds/{tag}/probe`.
    pub fn probe_single(&self, outbound_tag: String) {
        if !self.phase.get_untracked().is_running() {
            self.notify(
                NoticeTone::Warning,
                "Start ShadowQUIC first to measure live outbound HTTP latency.",
            );
            return;
        }
        let api_base = self.active_api_base.get_untracked();
        if api_base.is_empty() {
            self.notify(NoticeTone::Warning, "REST API is disabled in this profile.");
            return;
        }
        if self
            .probing_tags
            .get_untracked()
            .iter()
            .any(|t| t == &outbound_tag)
        {
            return;
        }

        let secret = self.active_api_secret.get_untracked();
        let url = self.probe_url.get_untracked();
        self.probing_tags.update(|v| v.push(outbound_tag.clone()));

        let store = *self;
        self.spawn_task(async move {
            let tag_clone = outbound_tag.clone();
            let res = background(async move {
                probe_outbound(&api_base, &secret, &tag_clone, &url, 8000).await
            })
            .await;

            store
                .probing_tags
                .update(|v| v.retain(|t| t != &outbound_tag));

            match res {
                Ok(Ok(probe_res)) => {
                    store.local_probe_cache.update(|m| {
                        m.insert(outbound_tag.clone(), probe_res);
                    });
                }
                Ok(Err(err)) => {
                    store.notify(
                        NoticeTone::Warning,
                        format!("Probe '{outbound_tag}': {err}"),
                    );
                }
                Err(_) => {}
            }
        });
    }

    /// Probes all TCP-capable outbounds in parallel.
    pub fn probe_all_outbounds(&self) {
        if !self.phase.get_untracked().is_running() {
            self.notify(
                NoticeTone::Warning,
                "Start ShadowQUIC first to run latency benchmarks.",
            );
            return;
        }
        let tags: Vec<String> = self
            .parsed_summary
            .get_untracked()
            .outbounds
            .into_iter()
            .map(|o| o.tag)
            .collect();
        for tag in tags {
            self.probe_single(tag);
        }
    }

    /// Toggles pause/resume on the Requests & Trace viewer while keeping background log capture active.
    pub fn toggle_logs_pause(&self) {
        if self.paused_logs_snapshot.get_untracked().is_some() {
            self.paused_logs_snapshot.set(None);
        } else {
            self.paused_logs_snapshot
                .set(Some(self.logs.get_untracked()));
        }
    }

    pub fn clear_logs(&self) {
        self.logs.set(Vec::new());
        self.paused_logs_snapshot.set(None);
        self.selected_log_seq.set(None);
    }

    /// Loads live rule lists from `/api/v1/databases/{tag}/rules` for a `type: custom` router DB.
    pub fn refresh_custom_db(&self, db_tag: String) {
        if !self.phase.get_untracked().is_running() {
            self.notify(
                NoticeTone::Info,
                "Start ShadowQUIC to query and mutate custom router database lists live.",
            );
            return;
        }
        let api_base = self.active_api_base.get_untracked();
        let secret = self.active_api_secret.get_untracked();
        let store = *self;
        self.spawn_task(async move {
            let t = db_tag.clone();
            let res =
                background(
                    async move { fetch_custom_database_rules(&api_base, &secret, &t).await },
                )
                .await;
            match res {
                Ok(Ok(lists)) => {
                    store.custom_db_rules.update(|m| {
                        m.insert(db_tag, lists);
                    });
                }
                Ok(Err(e)) => {
                    store.notify(NoticeTone::Danger, format!("Database query failed: {e}"))
                }
                Err(_) => {}
            }
        });
    }

    pub fn add_custom_rule(&self, db_tag: String, list_name: String, rule: String) {
        let trimmed_list = list_name.trim().to_lowercase();
        let trimmed_rule = rule.trim().to_owned();
        if trimmed_list.is_empty() || trimmed_rule.is_empty() {
            self.notify(
                NoticeTone::Warning,
                "Specify both a list name (e.g. direct) and a rule (e.g. domain:example.org or ip:10.0.0.0/8).",
            );
            return;
        }
        if !self.phase.get_untracked().is_running() {
            self.notify(
                NoticeTone::Warning,
                "Start ShadowQUIC first to edit live database rules.",
            );
            return;
        }
        let exists = self
            .custom_db_rules
            .get_untracked()
            .get(&db_tag)
            .is_some_and(|lists| {
                lists
                    .iter()
                    .any(|l| l.name.eq_ignore_ascii_case(&trimmed_list))
            });

        let api_base = self.active_api_base.get_untracked();
        let secret = self.active_api_secret.get_untracked();
        let store = *self;
        self.spawn_task(async move {
            let db = db_tag.clone();
            let ln = trimmed_list.clone();
            let rl = trimmed_rule.clone();
            let res = background(async move {
                add_custom_database_rule(&api_base, &secret, &db, &ln, &rl, exists).await
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    store.notify(
                        NoticeTone::Success,
                        format!("Added '{trimmed_rule}' to {db_tag}/{trimmed_list}."),
                    );
                    store.refresh_custom_db(db_tag);
                }
                Ok(Err(e)) => store.notify(NoticeTone::Danger, format!("Rule rejected: {e}")),
                Err(_) => {}
            }
        });
    }

    pub fn delete_custom_rule(&self, db_tag: String, list_name: String, rule: String) {
        if !self.phase.get_untracked().is_running() {
            return;
        }
        let api_base = self.active_api_base.get_untracked();
        let secret = self.active_api_secret.get_untracked();
        let store = *self;
        self.spawn_task(async move {
            let db = db_tag.clone();
            let ln = list_name.clone();
            let rl = rule.clone();
            let res = background(async move {
                remove_custom_database_rule(&api_base, &secret, &db, &ln, &rl).await
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    store.refresh_custom_db(db_tag);
                }
                Ok(Err(e)) => store.notify(NoticeTone::Danger, format!("Delete failed: {e}")),
                Err(_) => {}
            }
        });
    }

    /// Runs a remote ShadowQUIC/SunnyQUIC server admin operation without touching the local engine.
    pub fn run_remote_admin(
        &self,
        outbound_tag: String,
        operation: String,
        username: String,
        password: String,
    ) {
        if self.admin_busy.get_untracked() {
            return;
        }
        if outbound_tag.trim().is_empty() {
            self.notify(
                NoticeTone::Warning,
                "Choose a ShadowQUIC or SunnyQUIC admin outbound first.",
            );
            return;
        }
        self.admin_busy.set(true);
        let yaml = self.yaml_draft.get_untracked().to_string();
        let root = self.storage_root.get_untracked();
        let store = *self;

        self.spawn_task(async move {
            let res = background(async move {
                run_admin_operation(
                    &yaml,
                    &root,
                    &outbound_tag,
                    &operation,
                    &username,
                    &password,
                )
                .await
            })
            .await;
            store.admin_busy.set(false);
            match res {
                Ok(Ok(AdminResponse::Users(users))) => {
                    let count = users.len();
                    store.admin_users.set(users);
                    store.notify(
                        NoticeTone::Success,
                        format!("Fetched {count} user(s) from remote server."),
                    );
                }
                Ok(Ok(AdminResponse::Stats(rows))) => {
                    let count = rows.len();
                    store.admin_stats.set(rows);
                    store.notify(
                        NoticeTone::Success,
                        format!("Fetched traffic statistics for {count} account(s)."),
                    );
                }
                Ok(Ok(AdminResponse::Mutated(msg))) => {
                    store.notify(NoticeTone::Success, msg);
                }
                Ok(Err(err)) => {
                    store.notify(NoticeTone::Danger, err);
                }
                Err(e) => {
                    store.notify(NoticeTone::Danger, format!("Admin worker failed: {e}"));
                }
            }
        });
    }

    /// Clears private cached router databases (`*.mmdb`, `*.redb`) when engine is stopped.
    pub fn clear_router_databases(&self) {
        if self.phase.get_untracked().is_running() {
            self.notify(
                NoticeTone::Warning,
                "Stop ShadowQUIC before clearing cached router databases.",
            );
            return;
        }
        match self.storage().clear_cached_databases() {
            Ok(n) => {
                self.custom_db_rules.set(BTreeMap::new());
                self.notify(
                    NoticeTone::Success,
                    format!("Cleared {n} cached database/UI file(s)."),
                );
            }
            Err(e) => self.notify(NoticeTone::Danger, format!("Cleanup failed: {e}")),
        }
    }
}

use std::net::TcpListener;

use nsh_core::geometry::{px, size};
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use squirrel_nsh::{
    THEME_JSON,
    api::{
        add_custom_database_rule, fetch_custom_database_rules, poll_runtime_snapshot,
        remove_custom_database_rule, select_outbound_member,
    },
    app_root, app_shell_with_init,
    engine::{start_embedded_core, stop_embedded_core},
    models::{
        ConnectionItem, EnginePhase, OutboundQuality, OutboundRuntime, ProbeResult, ProfileIndex,
        ProfileMeta, QuicConnStats, QuicDirectionStats, RuntimeSnapshot,
    },
    profiles::ProfileStorage,
};

fn pick_unused_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind ephemeral port")
        .local_addr()
        .expect("local addr")
        .port()
}

#[test]
fn surge_ui_navigation_policy_and_profiles_work_headless() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = EngineConfig::new(app_root());
    cfg.viewport = size(px(1160.0), px(760.0));
    cfg.data_dir = Some(dir.path().to_path_buf());

    let mut app = Headless::start(cfg).expect("start headless NSH engine");

    // 1. Surge Sidebar + Activity Dashboard
    app.wait_for("Squirrel").unwrap();
    app.wait_for("Traffic").unwrap();
    app.wait_for("INBOUNDS").unwrap();
    app.wait_for("SOCKS / Mixed + Rules").unwrap();

    // 2. Navigate to Proxy & switch active selector member
    app.press("id:nav-proxy").unwrap();
    app.wait_for("→ proxy").unwrap();
    app.wait_for("OUTBOUNDS").unwrap();
    app.press("direct").unwrap();
    app.wait_for("→ direct").unwrap();

    // 3. Navigate to Sessions
    app.press("Sessions").unwrap();
    app.wait_for("HOST").unwrap();

    // 4. Navigate to Logs
    app.press("Logs").unwrap();
    app.wait_for("EVENTS").unwrap();

    // 5. Navigate to Rules
    app.press("Rules").unwrap();
    app.wait_for("Router").unwrap();
    app.wait_for("return function(ctx)").unwrap();
    let lua_editor = app
        .screen()
        .layout("id:rules-lua-editor")
        .unwrap()
        .expect("rules Lua editor visible");
    assert!(
        lua_editor.bounds.size.width.0 > 100.0 && lua_editor.bounds.size.height.0 >= 200.0,
        "rules Lua editor should fill its container, got {:?}",
        lua_editor.bounds
    );
    app.wait_for("DATABASES").unwrap();

    // 6. Navigate to Profiles, validate YAML, create new profile
    app.press("Profiles").unwrap();
    app.wait_for("YAML").unwrap();
    app.wait_for("VALID").unwrap();
    app.wait_for("text:inbounds:").unwrap();
    let yaml_editor = app
        .screen()
        .layout("id:profile-yaml-editor")
        .unwrap()
        .expect("profile YAML editor visible");
    assert!(
        yaml_editor.bounds.size.width.0 > 100.0 && yaml_editor.bounds.size.height.0 >= 400.0,
        "profile YAML editor should fill its container, got {:?}",
        yaml_editor.bounds
    );
    app.press("id:create-direct-profile").unwrap();
    app.wait_for("Created profile 'Direct Test'.").unwrap();

    // 7. Navigate to Tools and switch Light/Dark appearance
    app.press("Tools").unwrap();
    app.wait_for("BACKEND").unwrap();
    app.wait_for("ADMIN").unwrap();
    app.press("Dark").unwrap();
    app.press("Light").unwrap();
}

#[test]
fn embedded_shadowquic_core_and_ui_telemetry_e2e() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mixed_port = pick_unused_port();
    let api_port = pick_unused_port();

    let yaml = format!(
        r#"inbounds:
  - type: mixed
    tag: mixed-in
    bind-addr: "127.0.0.1:{mixed_port}"

outbounds:
  - tag: select
    type: selector
    outbounds:
      - direct
      - alt-direct
    selected: direct
  - tag: direct
    type: direct
  - tag: alt-direct
    type: direct

restful-api:
  tag: restful-api
  bind-addr: "127.0.0.1:{api_port}"
  secret: "test-secret-token"

router:
  database:
    - tag: local-rules
      type: custom
      path: data/e2e-custom.redb
      list:
        - name: direct
          rules:
            - "domain:example.org"
  src: |
    return function(ctx)
      return "select"
    end

log-level: "info"
"#
    );

    // Pre-seed storage in tempdir so UI loads this exact ephemeral-port profile
    let storage = ProfileStorage::new(dir.path().to_path_buf());
    storage.write_yaml("p1", &yaml).unwrap();
    storage
        .save_index(&ProfileIndex {
            selected_id: "p1".to_owned(),
            profiles: vec![ProfileMeta {
                id: "p1".to_owned(),
                name: "E2E Direct".to_owned(),
                source_url: String::new(),
            }],
            next_id: 2,
            probe_url: None,
            backend_mode: None,
            external_api_url: None,
            appearance: None,
            tun_auto_route: None,
            system_proxy_auto: None,
        })
        .unwrap();

    // Verify direct API & embedded core lifecycle first
    let info = start_embedded_core(&yaml, dir.path()).expect("start embedded core");
    let base_url = info.api_base_url.expect("api base url");
    assert_eq!(info.api_secret, "test-secret-token");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut baseline = None;
        let snap = poll_runtime_snapshot(&base_url, &info.api_secret, &mut baseline)
            .await
            .expect("poll runtime snapshot");
        assert!(snap.connected);
        assert!(snap.tokio.is_some());
        assert!(snap.outbounds.iter().any(|o| o.tag == "select"));

        // Switch selector live
        select_outbound_member(&base_url, &info.api_secret, "select", "alt-direct")
            .await
            .expect("switch selector");
        let snap2 = poll_runtime_snapshot(&base_url, &info.api_secret, &mut baseline)
            .await
            .expect("poll after switch");
        let sel = snap2
            .outbounds
            .iter()
            .find(|o| o.tag == "select")
            .and_then(|o| o.selector.as_ref())
            .expect("selector state");
        assert_eq!(sel.selected, "alt-direct");

        // Mutate custom router database live
        let lists = fetch_custom_database_rules(&base_url, &info.api_secret, "local-rules")
            .await
            .expect("fetch custom db");
        assert_eq!(lists.len(), 1);
        add_custom_database_rule(
            &base_url,
            &info.api_secret,
            "local-rules",
            "direct",
            "ip:10.0.0.0/8",
            true,
        )
        .await
        .expect("add custom rule");
        let lists2 = fetch_custom_database_rules(&base_url, &info.api_secret, "local-rules")
            .await
            .expect("fetch updated custom db");
        assert!(lists2[0].rules.iter().any(|r| r.contains("10.0.0.0/8")));

        remove_custom_database_rule(
            &base_url,
            &info.api_secret,
            "local-rules",
            "direct",
            "ip:10.0.0.0/8",
        )
        .await
        .expect("remove custom rule");
    });
    stop_embedded_core().expect("stop embedded core");

    // Now drive engine Start -> Live Telemetry -> Stop directly through the Surge NSH UI!
    let mut cfg = EngineConfig::new(app_root());
    cfg.viewport = size(px(1160.0), px(760.0));
    cfg.data_dir = Some(dir.path().to_path_buf());

    let mut app = Headless::start(cfg).expect("start headless NSH engine");
    app.wait_for("STOPPED").unwrap();
    app.press("id:engine-start").unwrap();
    app.wait_for("ACTIVE").unwrap();

    // Stop cleanly from the UI
    app.press("id:engine-stop").unwrap();
    app.wait_for("STOPPED").unwrap();
}

#[test]
fn external_router_script_path_can_be_edited_saved_and_reloaded() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Component-wise join so `display()` matches the app's `resolve_app_path`
    // normalization on Windows (backslash separators).
    let script_path = dir.path().join("scripts").join("route.lua");
    std::fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    std::fs::write(
        &script_path,
        "-- initial router script\nreturn function(ctx)\n  return \"direct\"\nend\n",
    )
    .unwrap();

    let yaml = r#"inbounds:
  - type: mixed
    tag: mixed-in
    bind-addr: "127.0.0.1:1089"

outbounds:
  - tag: direct
    type: direct

router:
  path: scripts/route.lua

log-level: "info"
"#;

    let storage = ProfileStorage::new(dir.path().to_path_buf());
    storage.write_yaml("p1", yaml).unwrap();
    storage
        .save_index(&ProfileIndex {
            selected_id: "p1".to_owned(),
            profiles: vec![ProfileMeta {
                id: "p1".to_owned(),
                name: "External Router Script".to_owned(),
                source_url: String::new(),
            }],
            next_id: 2,
            probe_url: None,
            backend_mode: None,
            external_api_url: None,
            appearance: None,
            tun_auto_route: None,
            system_proxy_auto: None,
        })
        .unwrap();

    let mut cfg = EngineConfig::new(app_root());
    cfg.viewport = size(px(1160.0), px(760.0));
    cfg.data_dir = Some(dir.path().to_path_buf());

    let mut app = Headless::start(cfg).expect("start headless NSH engine");
    app.wait_for("Squirrel").unwrap();
    app.press("Rules").unwrap();
    app.wait_for("FILE").unwrap();
    app.wait_for("-- initial router script").unwrap();

    let lua_editor = app
        .screen()
        .layout("id:rules-lua-editor")
        .unwrap()
        .expect("rules Lua editor visible");
    assert!(
        lua_editor.bounds.size.width.0 > 100.0 && lua_editor.bounds.size.height.0 >= 300.0,
        "editable Lua editor should fill its container, got {:?}",
        lua_editor.bounds
    );

    // Edit content directly in the Rules & DNS editor and save to disk
    app.clear("id:rules-lua-editor").unwrap();
    app.type_text(
        "id:rules-lua-editor",
        "-- edited in ui\nreturn function(ctx)\n  return \"direct\"\nend",
    )
    .unwrap();
    app.wait_for("UNSAVED").unwrap();
    app.press("label:Save Script").unwrap();
    app.wait_for(&format!(
        "Saved router script to {}.",
        script_path.display()
    ))
    .unwrap();

    let saved = std::fs::read_to_string(&script_path).unwrap();
    assert!(
        saved.contains("-- edited in ui") && saved.contains("return \"direct\""),
        "expected saved script on disk to reflect UI edits, got:\n{saved}"
    );

    // Modify file externally on disk and reload from UI
    std::fs::write(
        &script_path,
        "-- updated externally\nreturn function(ctx)\n  return \"direct\"\nend\n",
    )
    .unwrap();
    app.press("label:Reload File").unwrap();
    app.wait_for("-- updated externally").unwrap();
}

#[test]
fn tun_profile_displays_routing_summary_and_settings_toggle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = EngineConfig::new(app_root());
    cfg.viewport = size(px(1160.0), px(760.0));
    cfg.data_dir = Some(dir.path().to_path_buf());

    let mut app = Headless::start(cfg).expect("start headless NSH engine");
    app.wait_for("Squirrel").unwrap();

    // Switch to the seeded TUN + FakeIP profile
    app.press("Profiles").unwrap();
    app.wait_for("Proxy (TUN + FakeIP)").unwrap();
    app.press("Proxy (TUN + FakeIP)").unwrap();
    app.wait_for("VALID").unwrap();

    // Activity page shows TUN inbound with AUTO-ROUTE badge & routing table metadata
    app.press("Activity").unwrap();
    app.wait_for("tun-in").unwrap();
    app.wait_for("AUTO-ROUTE").unwrap();
    let routing_summary = if cfg!(target_os = "windows") {
        "sq-tun0 · 172.19.0.1/30 · Wintun auto-route"
    } else if cfg!(target_os = "macos") {
        "utun8 · 172.19.0.1/30 · utun auto-route"
    } else {
        "sq-tun0 · 172.19.0.1/30 · table 5351 · mark 0x5351"
    };
    app.wait_for(routing_summary).unwrap();

    // Tools page exposes the TUN Route toggle (`Auto` / `Off`)
    app.press("Tools").unwrap();
    app.wait_for("TUN Route").unwrap();
    app.press("Off").unwrap();

    // Back on Activity, TUN inbound now shows MANUAL
    app.press("Activity").unwrap();
    app.wait_for("MANUAL").unwrap();
}

#[component]
fn HoverStatsTestApp() -> impl IntoElement {
    nsh_core::element::desktop::window()
        .id("main")
        .title("Squirrel — Hover Stats Test".to_owned())
        .default_size(size(px(1160.0), px(760.0)))
        .content(|| {
            app_shell_with_init(None, |store| {
                store.phase.set(EnginePhase::Running);
                store.snapshot.set(RuntimeSnapshot {
                    connected: true,
                    outbounds: vec![
                        OutboundRuntime {
                            tag: "hk-sq".to_owned(),
                            selector: None,
                            quality: Some(OutboundQuality {
                                sq_conn_stats: Some(QuicConnStats {
                                    uplink: Some(QuicDirectionStats {
                                        lost_packets: 2,
                                        sent_packets: 1000,
                                        rtt: 24.5,
                                        current_mtu: 1360,
                                    }),
                                    downlink: Some(QuicDirectionStats {
                                        lost_packets: 1,
                                        sent_packets: 2000,
                                        rtt: 26.2,
                                        current_mtu: 1360,
                                    }),
                                    sample_age_ms: Some(150),
                                    duration_ms: Some(90_000),
                                }),
                                probe: Some(ProbeResult {
                                    url: Some("http://cp.cloudflare.com/generate_204".to_owned()),
                                    status: "ok".to_owned(),
                                    latency_ms: Some(31),
                                    measured_at: None,
                                    error: None,
                                }),
                            }),
                        },
                        OutboundRuntime {
                            tag: "us-sunny".to_owned(),
                            selector: None,
                            quality: Some(OutboundQuality {
                                sq_conn_stats: Some(QuicConnStats {
                                    uplink: Some(QuicDirectionStats {
                                        lost_packets: 5,
                                        sent_packets: 500,
                                        rtt: 148.0,
                                        current_mtu: 1280,
                                    }),
                                    downlink: Some(QuicDirectionStats {
                                        lost_packets: 4,
                                        sent_packets: 800,
                                        rtt: 152.0,
                                        current_mtu: 1280,
                                    }),
                                    sample_age_ms: Some(420),
                                    duration_ms: Some(300_000),
                                }),
                                probe: Some(ProbeResult {
                                    url: Some("http://cp.cloudflare.com/generate_204".to_owned()),
                                    status: "ok".to_owned(),
                                    latency_ms: Some(165),
                                    measured_at: None,
                                    error: None,
                                }),
                            }),
                        },
                    ],
                    connections: vec![
                        ConnectionItem {
                            id: serde_json::json!("c1"),
                            protocol: "tcp".to_owned(),
                            inbound: Some("mixed-in".to_owned()),
                            outbound: Some("hk-sq".to_owned()),
                            upload_bytes: Some(2048),
                            download_bytes: Some(8192),
                            ..ConnectionItem::default()
                        },
                        ConnectionItem {
                            id: serde_json::json!("c2"),
                            protocol: "udp".to_owned(),
                            inbound: Some("mixed-in".to_owned()),
                            outbound: Some("us-sunny".to_owned()),
                            upload_bytes: Some(1024),
                            download_bytes: Some(4096),
                            ..ConnectionItem::default()
                        },
                    ],
                    ..RuntimeSnapshot::default()
                });
            })
        })
}

#[test]
fn hovering_shadowquic_and_sunnyquic_outbounds_shows_live_stats() {
    let dir = tempfile::tempdir().expect("tempdir");
    let yaml = r#"inbounds:
  - type: mixed
    tag: mixed-in
    bind-addr: "127.0.0.1:1089"

outbounds:
  - tag: select
    type: selector
    outbounds:
      - hk-sq
      - us-sunny
      - direct
    selected: hk-sq
  - tag: hk-sq
    type: shadowquic
    addr: "203.0.113.10:443"
    username: "user"
    password: "secret"
    server-name: "cdn.shopify.com"
    zero-rtt: true
    congestion-control: bbr
  - tag: us-sunny
    type: sunnyquic
    addr: "198.51.100.20:443"
    username: "user"
    password: "secret"
    server-name: "edge.microsoft.com"
    zero-rtt: true
    congestion-control: cubic
  - tag: direct
    type: direct

log-level: "info"
"#;

    let storage = ProfileStorage::new(dir.path().to_path_buf());
    storage.write_yaml("p1", yaml).unwrap();
    storage
        .save_index(&ProfileIndex {
            selected_id: "p1".to_owned(),
            profiles: vec![ProfileMeta {
                id: "p1".to_owned(),
                name: "QUIC Hover Test".to_owned(),
                source_url: String::new(),
            }],
            next_id: 2,
            probe_url: None,
            backend_mode: None,
            external_api_url: None,
            appearance: None,
            tun_auto_route: None,
            system_proxy_auto: None,
        })
        .unwrap();

    let tokens = nsh_base::tokens_of(Some(THEME_JSON)).expect("valid theme.json");
    let root = nsh_engine::Root::of::<HoverStatsTestApp>()
        .app_id("dev.squirrel.nsh.hover_test")
        .tokens(tokens);
    let mut cfg = EngineConfig::new(root);
    cfg.viewport = size(px(1160.0), px(760.0));
    cfg.data_dir = Some(dir.path().to_path_buf());
    cfg.environment.os = nsh_core::platform::Os::Linux;

    let mut app = Headless::start(cfg).expect("start headless NSH engine");
    app.wait_for("hk-sq").unwrap();
    app.wait_for("us-sunny").unwrap();

    // Hover shadowquic outbound on Activity page
    app.hover("id:activity-outbound-hk-sq").unwrap();
    app.wait_for("CONNECTED").unwrap();
    app.wait_for("Uplink").unwrap();
    app.wait_for("Downlink").unwrap();
    app.wait_for("24.5 ms · 0.20% · MTU 1360").unwrap();
    app.wait_for("26.2 ms · 0.05% · MTU 1360").unwrap();
    app.wait_for("Uptime 1m 30s · Sampled 150 ms ago").unwrap();
    app.wait_for("31 ms").unwrap();

    // Navigate to Proxy page and hover sunnyquic outbound card
    app.press("id:nav-proxy").unwrap();
    app.wait_for("us-sunny").unwrap();
    app.hover("id:policy-outbound-us-sunny").unwrap();
    app.wait_for("CONNECTED").unwrap();
    app.wait_for("148 ms · 1.00% · MTU 1280").unwrap();
    app.wait_for("152 ms · 0.50% · MTU 1280").unwrap();
    app.wait_for("Uptime 5m 00s · Sampled 420 ms ago").unwrap();
}

#[test]
fn system_proxy_toggle_updates_activity_badge_and_persists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = EngineConfig::new(app_root());
    cfg.viewport = size(px(1160.0), px(760.0));
    cfg.data_dir = Some(dir.path().to_path_buf());

    let mut app = Headless::start(cfg).expect("start headless NSH engine");
    app.wait_for("Squirrel").unwrap();
    app.wait_for("mixed-in").unwrap();

    // Off by default: Tools shows System Proxy switch and Off subtitle
    app.press("Tools").unwrap();
    app.wait_for("System Proxy").unwrap();
    app.wait_for("Off · HTTP/SOCKS 127.0.0.1:1089").unwrap();

    // Enable System Proxy auto-setting
    app.press("id:system-proxy-toggle").unwrap();
    app.wait_for("Auto on start · HTTP/SOCKS 127.0.0.1:1089")
        .unwrap();

    // Activity inbound row now shows AUTO-PROXY badge and preview
    app.press("Activity").unwrap();
    app.wait_for("AUTO-PROXY").unwrap();
    app.wait_for("127.0.0.1:1089 · auto system proxy").unwrap();

    // Verify preference persisted to profiles.json
    let (reloaded, _) = ProfileStorage::new(dir.path().to_path_buf()).load_or_init();
    assert_eq!(reloaded.system_proxy_auto, Some(true));
}

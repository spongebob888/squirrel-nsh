use std::net::TcpListener;

use nsh_core::geometry::{px, size};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use squirrel_nsh::{
    api::{
        add_custom_database_rule, fetch_custom_database_rules, poll_runtime_snapshot,
        remove_custom_database_rule, select_outbound_member,
    },
    app_root,
    engine::{start_embedded_core, stop_embedded_core},
    models::{ProfileIndex, ProfileMeta},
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
    app.wait_for("Real-Time Network Traffic").unwrap();
    app.wait_for("INBOUND LISTENERS & TRAFFIC").unwrap();
    app.wait_for("SOCKS / Mixed + Rules").unwrap();

    // 2. Navigate to Policy Groups & switch active selector member
    app.press("Policy Groups").unwrap();
    app.wait_for("SELECT GROUP").unwrap();
    app.wait_for("OUTBOUND ENDPOINTS & 0-RTT QUIC TELEMETRY")
        .unwrap();
    app.press("Direct Outbound").unwrap();
    app.wait_for("Current: direct · 2 member(s)").unwrap();

    // 3. Navigate to Clients & Sessions
    app.press("Clients & Sessions").unwrap();
    app.wait_for("DESTINATION / SNIFFED HOST").unwrap();

    // 4. Navigate to Requests & Trace
    app.press("Requests & Trace").unwrap();
    app.wait_for("TIME / LEVEL / REQ · EVENT STREAM").unwrap();

    // 5. Navigate to Rules & DNS
    app.press("Rules & DNS").unwrap();
    app.wait_for("Lua Request Router").unwrap();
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
    app.wait_for("ROUTER DATABASES & LIVE CUSTOM LISTS").unwrap();

    // 6. Navigate to Profiles, validate YAML, create new profile
    app.press("Profiles").unwrap();
    app.wait_for("ShadowQUIC YAML Editor").unwrap();
    app.wait_for("VALID YAML").unwrap();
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
    app.press("+ Direct Test").unwrap();
    app.wait_for("Created profile 'Direct Test'.").unwrap();

    // 7. Navigate to Tools & Admin and switch Light/Dark appearance
    app.press("Tools & Admin").unwrap();
    app.wait_for("ENGINE BACKEND & EXTERNAL API CONTROLLER")
        .unwrap();
    app.wait_for("REMOTE SERVER USER ADMINISTRATION (SHADOWQUIC / SUNNYQUIC)")
        .unwrap();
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
    app.press("Start Engine").unwrap();
    app.wait_for("ENGINE ACTIVE").unwrap();

    // Stop cleanly from the UI
    app.press("Stop Engine").unwrap();
    app.wait_for("STOPPED").unwrap();
}

#[test]
fn external_router_script_path_can_be_edited_saved_and_reloaded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script_path = dir.path().join("scripts/route.lua");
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
        })
        .unwrap();

    let mut cfg = EngineConfig::new(app_root());
    cfg.viewport = size(px(1160.0), px(760.0));
    cfg.data_dir = Some(dir.path().to_path_buf());

    let mut app = Headless::start(cfg).expect("start headless NSH engine");
    app.wait_for("Squirrel").unwrap();
    app.press("Rules & DNS").unwrap();
    app.wait_for("EXTERNAL FILE").unwrap();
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
    app.press("Save Script").unwrap();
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
    app.press("Reload File").unwrap();
    app.wait_for("-- updated externally").unwrap();
}

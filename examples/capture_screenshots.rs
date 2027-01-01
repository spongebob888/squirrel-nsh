//! Captures native GTK 4 screenshots of every Surge screen in Squirrel NSH (Light & Dark).

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("capture_screenshots currently supports Linux (GTK 4) only.");
}

#[cfg(target_os = "linux")]
mod linux_capture {
    use std::{
        collections::BTreeMap,
        path::PathBuf,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use nsh_core::prelude::*;
    use nsh_platform_linux::{
        AppOptions, AppView, Appearance, Limits, Root,
        gtk4::{self as gtk, gdk, glib, prelude::*},
        set_ui_sets,
    };
    use serde_json::json;
    use squirrel_nsh::{
        THEME_JSON, app_shell_with_init,
        models::{
            AppearanceMode, ConnectionItem, CustomRuleList, EnginePhase, InboundTraffic, LogRecord,
            MemoryMetrics, NavTab, OutboundQuality, OutboundRuntime, ProbeResult, QuicConnStats,
            QuicDirectionStats, RuntimeSnapshot, SelectorState, SnifferInfo, SpeedSample,
            TokioMetrics,
        },
        profiles::ProfileStorage,
        store::{AppStore, HISTORY_LEN},
    };

    const DEMO_YAML: &str = r#"inbounds:
  - type: mixed
    tag: mixed-in
    bind-addr: "127.0.0.1:1089"
  - type: tun
    tag: tun-in
    name: sq-tun0
    ipv4: 172.19.0.1/30
    mtu: 1500

dns:
  - type: dns-tls
    tag: alidns-tls
    bind-addr: "127.0.0.1:5553"
    upstream: "223.5.5.5:853"
    server-name: "dns.alidns.com"
  - type: dns-fakeip
    tag: fake-ip
    bind-addr: "127.0.0.1:0"
    ipv4-range: 198.18.0.0/15

outbounds:
  - tag: Proxy
    type: selector
    outbounds:
      - HK-Equinix-0RTT
      - JP-Tokyo-JLS
      - SG-Changi-QUIC
      - US-LAX-Sunny
      - direct
    selected: HK-Equinix-0RTT
  - tag: Streaming
    type: selector
    outbounds:
      - JP-Tokyo-JLS
      - SG-Changi-QUIC
      - HK-Equinix-0RTT
    selected: JP-Tokyo-JLS
  - tag: HK-Equinix-0RTT
    type: shadowquic
    addr: "203.0.113.18:443"
    username: "admin_liu"
    password: "••••••••••••"
    server-name: "cdn.shopify.com"
    congestion-control: bbr
    zero-rtt: true
  - tag: JP-Tokyo-JLS
    type: shadowquic
    addr: "198.51.100.42:443"
    username: "sq_user"
    password: "••••••••••••"
    server-name: "assets.github.com"
    congestion-control: bbr
    zero-rtt: true
  - tag: SG-Changi-QUIC
    type: shadowquic
    addr: "198.51.100.89:8443"
    username: "sq_user"
    password: "••••••••••••"
    server-name: "dl.cloudflare.com"
    congestion-control: bbr
    zero-rtt: true
  - tag: US-LAX-Sunny
    type: sunnyquic
    addr: "192.0.2.77:443"
    username: "sq_user"
    password: "••••••••••••"
    server-name: "edge.microsoft.com"
    congestion-control: cubic
    zero-rtt: true
  - tag: direct
    type: direct

restful-api:
  tag: restful-api
  bind-addr: "127.0.0.1:9090"

router:
  default-outbound: Proxy
  database:
    - tag: local-rules
      type: custom
      path: data/custom-rules.redb
      list:
        - name: direct
          rules:
            - "domain:apple.com"
            - "domain:icloud.com"
            - "ip:192.168.0.0/16"
            - "ip:10.0.0.0/8"
        - name: reject
          rules:
            - "domain:telemetry.ads.invalid"
            - "keyword:adservice:@ads"
    - tag: geoip-cn
      type: country
      path: data/geolite2-country.mmdb
  src: |
    return function(ctx)
      if ctx.dst_domain then
        local ok_rej, rej = pcall(find_domain, "local-rules", "reject", ctx.dst_domain)
        if ok_rej and rej then return nil, "rejected by custom rule" end
        local ok_dir, dir = pcall(find_domain, "local-rules", "direct", ctx.dst_domain)
        if ok_dir and dir then return "direct" end
      end
      return "Proxy"
    end

log-level: "info"
"#;

    #[derive(Clone)]
    enum TourCommand {
        ShowTab(NavTab, AppearanceMode),
    }

    static TOUR_RX: Mutex<Option<std::sync::mpsc::Receiver<TourCommand>>> = Mutex::new(None);
    static DATA_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);

    #[component]
    fn DemoApp() -> impl IntoElement {
        let root = DATA_ROOT.lock().unwrap().clone();
        app_shell_with_init(root, |store| {
            seed_showcase_telemetry(store);
            let rx_opt = TOUR_RX.lock().unwrap().take();
            if let Some(rx) = rx_opt {
                spawn(async move {
                    loop {
                        if let Ok(cmd) = rx.try_recv() {
                            match cmd {
                                TourCommand::ShowTab(tab, mode) => {
                                    store.apply_appearance(mode, false);
                                    store.active_tab.set(tab);
                                }
                            }
                        }
                        timer(Duration::from_millis(40)).await;
                    }
                });
            }
        })
    }

    fn seed_showcase_telemetry(store: AppStore) {
        store.phase.set(EnginePhase::Running);
        store
            .active_api_base
            .set("http://127.0.0.1:9090/api/v1".to_owned());

        // Realistic rolling 60-sample download & upload wave
        let mut hist = Vec::with_capacity(HISTORY_LEN);
        for i in 0..HISTORY_LEN {
            let t = i as f64 * 0.22;
            let burst = if (34..48).contains(&i) { 4.2 } else { 1.0 };
            let dl = (1_850_000.0 + (t.sin() * 920_000.0) + ((t * 2.3).cos() * 410_000.0)) * burst;
            let ul =
                (420_000.0 + ((t * 1.4).sin() * 210_000.0)).max(48_000.0) * (0.7 + 0.3 * burst);
            hist.push(SpeedSample {
                upload_bps: ul.max(35_000.0),
                download_bps: dl.max(180_000.0),
            });
        }
        let last = *hist.last().unwrap();
        store.history.set(hist);

        let mk_probe = |ms: u64| ProbeResult {
            url: Some("http://cp.cloudflare.com/generate_204".to_owned()),
            status: "ok".to_owned(),
            latency_ms: Some(ms),
            measured_at: Some("2026-12-19T06:25:00Z".to_owned()),
            error: None,
        };

        let mut probe_map = BTreeMap::new();
        probe_map.insert("HK-Equinix-0RTT".to_owned(), mk_probe(26));
        probe_map.insert("JP-Tokyo-JLS".to_owned(), mk_probe(44));
        probe_map.insert("SG-Changi-QUIC".to_owned(), mk_probe(68));
        probe_map.insert("US-LAX-Sunny".to_owned(), mk_probe(174));
        probe_map.insert("direct".to_owned(), mk_probe(5));
        store.local_probe_cache.set(probe_map);

        let mut sel_map = BTreeMap::new();
        sel_map.insert("Proxy".to_owned(), "HK-Equinix-0RTT".to_owned());
        sel_map.insert("Streaming".to_owned(), "JP-Tokyo-JLS".to_owned());
        store.local_selector_cache.set(sel_map);

        let connections = vec![
            ConnectionItem {
                id: json!("sess-9041"),
                protocol: "tcp".to_owned(),
                inbound: Some("tun-in".to_owned()),
                outbound: Some("HK-Equinix-0RTT".to_owned()),
                src: Some("172.19.0.2:54312".to_owned()),
                dst_ip: Some("140.82.114.4".to_owned()),
                dst_domain: Some("api.github.com".to_owned()),
                dst_port: Some(443),
                upload_bytes: Some(428_900),
                download_bytes: Some(18_640_200),
                duration_ms: Some(42_500),
                first_response_ms: Some(28),
                half_closed: false,
                sniffer: Some(SnifferInfo {
                    domain: Some("api.github.com".to_owned()),
                    protocol: Some("tls".to_owned()),
                    version: Some("1.3".to_owned()),
                }),
            },
            ConnectionItem {
                id: json!("sess-9042"),
                protocol: "udp".to_owned(),
                inbound: Some("tun-in".to_owned()),
                outbound: Some("JP-Tokyo-JLS".to_owned()),
                src: Some("172.19.0.2:60918".to_owned()),
                dst_ip: Some("142.250.196.142".to_owned()),
                dst_domain: Some("rr3---sn-ogueln7z.googlevideo.com".to_owned()),
                dst_port: Some(443),
                upload_bytes: Some(184_120),
                download_bytes: Some(64_210_880),
                duration_ms: Some(118_200),
                first_response_ms: Some(45),
                half_closed: false,
                sniffer: Some(SnifferInfo {
                    domain: Some("googlevideo.com".to_owned()),
                    protocol: Some("quic".to_owned()),
                    version: Some("1".to_owned()),
                }),
            },
            ConnectionItem {
                id: json!("sess-9043"),
                protocol: "tcp".to_owned(),
                inbound: Some("mixed-in".to_owned()),
                outbound: Some("HK-Equinix-0RTT".to_owned()),
                src: Some("127.0.0.1:49822".to_owned()),
                dst_ip: Some("104.18.32.7".to_owned()),
                dst_domain: Some("crates.io".to_owned()),
                dst_port: Some(443),
                upload_bytes: Some(92_400),
                download_bytes: Some(5_412_000),
                duration_ms: Some(15_800),
                first_response_ms: Some(26),
                half_closed: false,
                sniffer: Some(SnifferInfo {
                    domain: Some("crates.io".to_owned()),
                    protocol: Some("tls".to_owned()),
                    version: Some("1.3".to_owned()),
                }),
            },
            ConnectionItem {
                id: json!("sess-9044"),
                protocol: "tcp".to_owned(),
                inbound: Some("tun-in".to_owned()),
                outbound: Some("direct".to_owned()),
                src: Some("172.19.0.2:54399".to_owned()),
                dst_ip: Some("17.253.144.10".to_owned()),
                dst_domain: Some("icloud.com".to_owned()),
                dst_port: Some(443),
                upload_bytes: Some(64_100),
                download_bytes: Some(912_400),
                duration_ms: Some(89_000),
                first_response_ms: Some(7),
                half_closed: false,
                sniffer: Some(SnifferInfo {
                    domain: Some("icloud.com".to_owned()),
                    protocol: Some("tls".to_owned()),
                    version: Some("1.3".to_owned()),
                }),
            },
        ];

        store
            .selected_connection_id
            .set(Some("sess-9041".to_owned()));

        store.snapshot.set(RuntimeSnapshot {
            connected: true,
            stale: false,
            last_error: None,
            upload_bps: last.upload_bps,
            download_bps: last.download_bps,
            total_tcp_up: 48_920_100,
            total_tcp_down: 642_180_400,
            total_udp_up: 14_220_000,
            total_udp_down: 318_540_900,
            active_tcp_sessions: 14,
            active_udp_sessions: 6,
            inbounds: vec![
                InboundTraffic {
                    inbound: "mixed-in".to_owned(),
                    tcp_upload_bytes: 18_420_000,
                    tcp_download_bytes: 214_800_000,
                    udp_upload_bytes: 1_120_000,
                    udp_download_bytes: 19_400_000,
                    tcp_conns: 5,
                    udp_conns: 1,
                },
                InboundTraffic {
                    inbound: "tun-in".to_owned(),
                    tcp_upload_bytes: 30_500_100,
                    tcp_download_bytes: 427_380_400,
                    udp_upload_bytes: 13_100_000,
                    udp_download_bytes: 299_140_900,
                    tcp_conns: 9,
                    udp_conns: 5,
                },
            ],
            outbounds: vec![
                OutboundRuntime {
                    tag: "Proxy".to_owned(),
                    selector: Some(SelectorState {
                        selected: "HK-Equinix-0RTT".to_owned(),
                        outbounds: vec![
                            "HK-Equinix-0RTT".to_owned(),
                            "JP-Tokyo-JLS".to_owned(),
                            "SG-Changi-QUIC".to_owned(),
                            "US-LAX-Sunny".to_owned(),
                            "direct".to_owned(),
                        ],
                    }),
                    quality: Some(OutboundQuality {
                        sq_conn_stats: None,
                        probe: Some(mk_probe(26)),
                    }),
                },
                OutboundRuntime {
                    tag: "HK-Equinix-0RTT".to_owned(),
                    selector: None,
                    quality: Some(OutboundQuality {
                        sq_conn_stats: Some(QuicConnStats {
                            uplink: Some(QuicDirectionStats {
                                lost_packets: 2,
                                sent_packets: 18_450,
                                rtt: 24.0,
                                current_mtu: 1360,
                            }),
                            downlink: Some(QuicDirectionStats {
                                lost_packets: 3,
                                sent_packets: 42_910,
                                rtt: 25.0,
                                current_mtu: 1360,
                            }),
                            sample_age_ms: Some(220),
                            duration_ms: Some(940_000),
                            ..QuicConnStats::default()
                        }),
                        probe: Some(mk_probe(26)),
                    }),
                },
                OutboundRuntime {
                    tag: "JP-Tokyo-JLS".to_owned(),
                    selector: None,
                    quality: Some(OutboundQuality {
                        sq_conn_stats: Some(QuicConnStats {
                            uplink: Some(QuicDirectionStats {
                                lost_packets: 5,
                                sent_packets: 9_820,
                                rtt: 41.0,
                                current_mtu: 1340,
                            }),
                            downlink: None,
                            sample_age_ms: Some(310),
                            duration_ms: Some(610_000),
                            ..QuicConnStats::default()
                        }),
                        probe: Some(mk_probe(44)),
                    }),
                },
                OutboundRuntime {
                    tag: "SG-Changi-QUIC".to_owned(),
                    selector: None,
                    quality: Some(OutboundQuality {
                        sq_conn_stats: Some(QuicConnStats {
                            uplink: Some(QuicDirectionStats {
                                lost_packets: 4,
                                sent_packets: 4_120,
                                rtt: 65.0,
                                current_mtu: 1300,
                            }),
                            downlink: None,
                            sample_age_ms: Some(500),
                            duration_ms: Some(420_000),
                            ..QuicConnStats::default()
                        }),
                        probe: Some(mk_probe(68)),
                    }),
                },
                OutboundRuntime {
                    tag: "US-LAX-Sunny".to_owned(),
                    selector: None,
                    quality: Some(OutboundQuality {
                        sq_conn_stats: Some(QuicConnStats {
                            uplink: Some(QuicDirectionStats {
                                lost_packets: 19,
                                sent_packets: 2_310,
                                rtt: 169.0,
                                current_mtu: 1280,
                            }),
                            downlink: None,
                            sample_age_ms: Some(640),
                            duration_ms: Some(310_000),
                            ..QuicConnStats::default()
                        }),
                        probe: Some(mk_probe(174)),
                    }),
                },
            ],
            connections,
            tokio: Some(TokioMetrics {
                num_workers: 4,
                num_alive_tasks: 38,
                global_queue_depth: 0,
            }),
            memory: Some(MemoryMetrics {
                allocator: "jemalloc".to_owned(),
                allocated_bytes: 18_432_000,
                active_bytes: 21_626_880,
                resident_bytes: 28_311_552,
            }),
        });

        let logs = vec![
        LogRecord {
            seq: 101,
            timestamp: "14:24:08.114".to_owned(),
            level: "INFO".to_owned(),
            target: "shadowquic::tun::inbound".to_owned(),
            event: "tun:tcp_session_accepted".to_owned(),
            message: "accepted TCP stream  [dst=api.github.com:443 outbound=HK-Equinix-0RTT]".to_owned(),
            req_id: Some("9041".to_owned()),
            raw_fields: "{\n  \"dst\": \"api.github.com:443\",\n  \"inbound\": \"tun-in\",\n  \"outbound\": \"HK-Equinix-0RTT\",\n  \"zero_rtt\": true\n}".to_owned(),
            spans_summary: "inbound{\"tag\":\"tun-in\",\"req_id\":9041} → router{\"matched\":\"Proxy\"} → quic_stream{\"rtt_ms\":24}".to_owned(),
        },
        LogRecord {
            seq: 102,
            timestamp: "14:24:08.492".to_owned(),
            level: "INFO".to_owned(),
            target: "shadowquic::quic::outbound".to_owned(),
            event: "squic:udp_datagram_flow".to_owned(),
            message: "0-RTT QUIC datagram association established  [dst=googlevideo.com:443 outbound=JP-Tokyo-JLS]".to_owned(),
            req_id: Some("9042".to_owned()),
            raw_fields: "{\n  \"dst\": \"rr3---sn-ogueln7z.googlevideo.com:443\",\n  \"mtu\": 1340,\n  \"outbound\": \"JP-Tokyo-JLS\"\n}".to_owned(),
            spans_summary: "inbound{\"tag\":\"tun-in\",\"req_id\":9042} → sniffer{\"proto\":\"quic\"}".to_owned(),
        },
        LogRecord {
            seq: 103,
            timestamp: "14:24:09.015".to_owned(),
            level: "WARN".to_owned(),
            target: "shadowquic::router::lua".to_owned(),
            event: "router:request_rejected".to_owned(),
            message: "request blocked by custom rule list 'reject'  [dst=telemetry.ads.invalid:443]".to_owned(),
            req_id: Some("9045".to_owned()),
            raw_fields: "{\n  \"dst\": \"telemetry.ads.invalid:443\",\n  \"list\": \"local-rules/reject\"\n}".to_owned(),
            spans_summary: "inbound{\"tag\":\"mixed-in\",\"req_id\":9045} → router".to_owned(),
        },
        LogRecord {
            seq: 104,
            timestamp: "14:24:09.640".to_owned(),
            level: "INFO".to_owned(),
            target: "shadowquic::api::probe".to_owned(),
            event: "api:probe_completed".to_owned(),
            message: "HTTP latency benchmark completed  [outbound=HK-Equinix-0RTT latency_ms=26]".to_owned(),
            req_id: None,
            raw_fields: "{\n  \"latency_ms\": 26,\n  \"outbound\": \"HK-Equinix-0RTT\",\n  \"status\": 204\n}".to_owned(),
            spans_summary: "api_probe{\"tag\":\"HK-Equinix-0RTT\"}".to_owned(),
        },
    ];
        store.logs.set(logs);
        store.selected_log_seq.set(Some(101));

        let mut db_map = BTreeMap::new();
        db_map.insert(
            "local-rules".to_owned(),
            vec![
                CustomRuleList {
                    name: "direct".to_owned(),
                    rules: vec![
                        "domain:apple.com".to_owned(),
                        "domain:icloud.com".to_owned(),
                        "ip:192.168.0.0/16".to_owned(),
                        "ip:10.0.0.0/8".to_owned(),
                    ],
                },
                CustomRuleList {
                    name: "reject".to_owned(),
                    rules: vec![
                        "domain:telemetry.ads.invalid".to_owned(),
                        "keyword:adservice:@ads".to_owned(),
                    ],
                },
            ],
        );
        store.custom_db_rules.set(db_map);
    }

    fn capture_gtk_window_png(window: &gtk::ApplicationWindow) -> Result<Vec<u8>, String> {
        let child = window.child().ok_or("window has no child")?;
        window.allocate(window.width(), window.height(), -1, None);
        let (w, h) = (child.width(), child.height());
        let scale = f64::from(window.scale_factor().max(1));
        let snapshot = gtk::Snapshot::new();
        snapshot.scale(scale as f32, scale as f32);
        let origin = child
            .compute_point(window, &gtk::graphene::Point::zero())
            .unwrap_or_else(gtk::graphene::Point::zero);
        snapshot.translate(&gtk::graphene::Point::new(-origin.x(), -origin.y()));
        window.snapshot_child(&child, &snapshot);
        let (pw, ph) = ((f64::from(w) * scale) as f32, (f64::from(h) * scale) as f32);
        let node = snapshot.to_node().unwrap_or_else(|| {
            gtk::gsk::ColorNode::new(
                &gdk::RGBA::WHITE,
                &gtk::graphene::Rect::new(0.0, 0.0, pw, ph),
            )
            .upcast()
        });
        let renderer = window.renderer().ok_or("window has no GSK renderer")?;
        let bounds = gtk::graphene::Rect::new(0.0, 0.0, pw, ph);
        let texture = renderer.render_texture(&node, Some(&bounds));
        Ok(texture.save_to_png_bytes().to_vec())
    }

    pub fn run() {
        let out_dir = PathBuf::from(
            std::env::args()
                .nth(1)
                .unwrap_or_else(|| "screenshots".to_owned()),
        );
        std::fs::create_dir_all(&out_dir).expect("create output dir");

        let temp_dir = tempfile::tempdir().expect("tempdir");
        let storage = ProfileStorage::new(temp_dir.path().to_path_buf());
        let (mut idx, _) = storage.load_or_init();
        idx.profiles[0].name = "Hong Kong 0-RTT + CN".to_owned();
        storage.save_index(&idx).unwrap();
        storage.write_yaml(&idx.selected_id, DEMO_YAML).unwrap();

        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        *TOUR_RX.lock().unwrap() = Some(cmd_rx);
        *DATA_ROOT.lock().unwrap() = Some(temp_dir.path().to_path_buf());

        set_ui_sets(vec![nsh_base::registry(), squirrel_nsh::registry()]);
        let tokens = nsh_base::tokens_of(Some(THEME_JSON)).expect("valid theme.json");
        let root = Root::of::<DemoApp>()
            .app_id("dev.squirrel.nsh.tour")
            .tokens(tokens);

        let app = gtk::Application::builder()
            .application_id("dev.squirrel.nsh.tour")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();

        let out_dir = Arc::new(out_dir);
        let temp_path = temp_dir.path().to_path_buf();

        app.connect_activate(move |app| {
            let options = AppOptions {
                app_id: "dev.squirrel.nsh.tour".to_owned(),
                title: "Squirrel — ShadowQUIC".to_owned(),
                size: (1160, 760),
                appearance: Appearance::Light,
                limits: Limits::standalone(),
                data_dir: Some(temp_path.clone()),
                ..AppOptions::default()
            };
            let view = AppView::new(options);
            view.load(nsh_platform_linux::App::Rust(root.clone()));

            let window = gtk::ApplicationWindow::builder()
                .application(app)
                .title("Squirrel — ShadowQUIC")
                .default_width(1160)
                .default_height(760)
                .child(&view.widget())
                .build();
            window.present();

            let steps: Vec<(NavTab, AppearanceMode, &'static str)> = vec![
                (
                    NavTab::Activity,
                    AppearanceMode::Light,
                    "01_activity_light.png",
                ),
                (NavTab::Policy, AppearanceMode::Light, "02_policy_light.png"),
                (
                    NavTab::Connections,
                    AppearanceMode::Light,
                    "03_connections_light.png",
                ),
                (
                    NavTab::Requests,
                    AppearanceMode::Light,
                    "04_requests_light.png",
                ),
                (NavTab::Rules, AppearanceMode::Light, "05_rules_light.png"),
                (
                    NavTab::Profiles,
                    AppearanceMode::Light,
                    "06_profiles_light.png",
                ),
                (
                    NavTab::Activity,
                    AppearanceMode::Dark,
                    "07_activity_dark.png",
                ),
                (NavTab::Policy, AppearanceMode::Dark, "08_policy_dark.png"),
            ];

            let tx = cmd_tx.clone();
            let win = window.clone();
            let app_clone = app.clone();
            let dir = out_dir.clone();

            // Keep AppView alive for the duration of the tour
            glib::MainContext::default().spawn_local(async move {
                let _keep_view = view;
                // Allow initial mount + canvas layout pass
                glib::timeout_future(Duration::from_millis(900)).await;

                for (tab, mode, filename) in steps {
                    let _ = tx.send(TourCommand::ShowTab(tab, mode));
                    glib::timeout_future(Duration::from_millis(450)).await;
                    if let Some(child) = win.child() {
                        child.queue_draw();
                    }
                    glib::timeout_future(Duration::from_millis(200)).await;

                    match capture_gtk_window_png(&win) {
                        Ok(bytes) => {
                            let path = dir.join(filename);
                            std::fs::write(&path, bytes).expect("write png");
                            println!("Captured {}", path.display());
                        }
                        Err(e) => eprintln!("Capture failed for {filename}: {e}"),
                    }
                }
                app_clone.quit();
            });
        });

        app.run_with_args::<&str>(&[]);
    }
}

#[cfg(target_os = "linux")]
fn main() {
    linux_capture::run();
}

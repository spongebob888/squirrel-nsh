use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    models::{
        BackendMode, EnginePhase, NavTab, format_bytes, format_rate, format_rtt_ms,
        is_quic_outbound_kind,
    },
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, action_btn, charts::throughput_canvas, icon_btn, icons,
        latency_pill, mono_family, pill_badge, quic_outbound_stats_tooltip, section_heading_icon,
        surface_card, token_color,
    },
};

/// Surge Activity dashboard: Engine hero banner, 4 real-time KPI cards,
/// dual-series throughput canvas chart, Inbound traffic breakdown, and Outbound link quality.
pub fn activity_page() -> impl IntoElement {
    let store = use_store();

    view()
        .flex_col()
        .gap(px(16.0))
        // 1. Hero Engine Control Banner
        .child(
            surface_card()
                .p(px(16.0))
                .gap(px(12.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(12.0))
                                .child(
                                    view()
                                        .size(px(40.0))
                                        .rounded_xl()
                                        .items_center()
                                        .justify_center()
                                        .bg(move || match store.phase.get() {
                                            EnginePhase::Running => token_color("success-soft"),
                                            EnginePhase::Error(_) => token_color("danger-soft"),
                                            _ => theme().secondary,
                                        })
                                        .child(icons::icon(icons::ICON_SHIELD, 20.0).text_color(
                                            move || match store.phase.get() {
                                                EnginePhase::Running => token_color("success"),
                                                EnginePhase::Error(_) => token_color("danger"),
                                                _ => theme().muted_foreground,
                                            },
                                        )),
                                )
                                .child(
                                    view()
                                        .flex_col()
                                        .gap(px(3.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    text(move || {
                                                        SharedString::from(
                                                            store.active_profile().name,
                                                        )
                                                    })
                                                    .text_size(px(15.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(move || theme().foreground),
                                                )
                                                .child(dynamic(move || match store.phase.get() {
                                                    EnginePhase::Running => pill_badge(
                                                        SharedString::from("ACTIVE"),
                                                        BadgeTone::Success,
                                                    ),
                                                    EnginePhase::Starting => pill_badge(
                                                        SharedString::from("STARTING"),
                                                        BadgeTone::Warning,
                                                    ),
                                                    EnginePhase::Stopping => pill_badge(
                                                        SharedString::from("STOPPING"),
                                                        BadgeTone::Warning,
                                                    ),
                                                    EnginePhase::Error(_) => pill_badge(
                                                        SharedString::from("ERROR"),
                                                        BadgeTone::Danger,
                                                    ),
                                                    EnginePhase::Stopped => pill_badge(
                                                        SharedString::from("STOPPED"),
                                                        BadgeTone::Neutral,
                                                    ),
                                                })),
                                        )
                                        .child(
                                            text(move || {
                                                let api = store.active_api_base.get();
                                                if store.phase.get().is_running() && !api.is_empty()
                                                {
                                                    let stale = if store.snapshot.get().stale {
                                                        " · stale"
                                                    } else {
                                                        ""
                                                    };
                                                    SharedString::from(format!("{api}{stale}"))
                                                } else {
                                                    let sum = store.parsed_summary.get();
                                                    SharedString::from(format!(
                                                        "{} in · {} out",
                                                        sum.inbounds.len(),
                                                        sum.outbounds.len(),
                                                    ))
                                                }
                                            })
                                            .text_size(px(11.5))
                                            .font_family(mono_family)
                                            .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(icon_btn(
                                    icons::ICON_BOLT,
                                    "Benchmark",
                                    BtnVariant::Outline,
                                    false,
                                    move || store.probe_all_outbounds(),
                                ))
                                .child(when(
                                    move || {
                                        store.phase.get().is_running()
                                            && store.backend_mode.get() == BackendMode::Embedded
                                    },
                                    move || {
                                        icon_btn(
                                            icons::ICON_REFRESH,
                                            "Reload Core",
                                            BtnVariant::Secondary,
                                            false,
                                            move || store.reload_engine(),
                                        )
                                    },
                                ))
                                .child(
                                    when(
                                        move || store.phase.get().is_running(),
                                        move || {
                                            action_btn(
                                                SharedString::from("Stop"),
                                                Some(icons::ICON_STOP),
                                                BtnVariant::Destructive,
                                                false,
                                                move || store.stop_engine(),
                                            )
                                            .test_id("engine-stop")
                                        },
                                    )
                                    .otherwise(move || {
                                        action_btn(
                                            SharedString::from("Start"),
                                            Some(icons::ICON_PLAY),
                                            BtnVariant::Primary,
                                            false,
                                            move || store.start_engine(),
                                        )
                                        .test_id("engine-start")
                                    }),
                                ),
                        ),
                )
                .child(dynamic(move || match store.phase.get() {
                    EnginePhase::Error(err) => Some(
                        view()
                            .p(px(10.0))
                            .rounded_lg()
                            .bg(move || token_color("danger-soft"))
                            .child(
                                text(SharedString::from(err))
                                    .text_size(px(12.0))
                                    .text_color(move || token_color("danger")),
                            ),
                    ),
                    _ => store
                        .active_tun_routing
                        .get()
                        .and_then(|t| t.warning)
                        .or_else(|| store.active_sys_proxy.get().and_then(|s| s.warning))
                        .map(|warn| {
                            view()
                                .p(px(10.0))
                                .rounded_lg()
                                .bg(move || token_color("warning-soft"))
                                .child(
                                    text(SharedString::from(warn))
                                        .text_size(px(12.0))
                                        .text_color(move || token_color("warning")),
                                )
                        }),
                })),
        )
        // 2. Four Surge Metric Cards
        .child(
            view()
                .flex_row()
                .gap(px(12.0))
                .child(metric_card(
                    icons::ICON_ARROW_DOWN,
                    "DOWN",
                    move || SharedString::from(format_rate(store.snapshot.get().download_bps)),
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(format!(
                            "∑ {}",
                            format_bytes(s.total_tcp_down.saturating_add(s.total_udp_down)),
                        ))
                    },
                    move || token_color("download"),
                ))
                .child(metric_card(
                    icons::ICON_ARROW_UP,
                    "UP",
                    move || SharedString::from(format_rate(store.snapshot.get().upload_bps)),
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(format!(
                            "∑ {}",
                            format_bytes(s.total_tcp_up.saturating_add(s.total_udp_up)),
                        ))
                    },
                    move || token_color("upload"),
                ))
                .child(metric_card(
                    icons::ICON_CONNECTIONS,
                    "SESSIONS",
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(
                            (s.active_tcp_sessions + s.active_udp_sessions).to_string(),
                        )
                    },
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(format!(
                            "{} TCP · {} UDP",
                            s.active_tcp_sessions, s.active_udp_sessions
                        ))
                    },
                    move || theme().foreground,
                ))
                .child(metric_card(
                    icons::ICON_CPU,
                    "RUNTIME",
                    move || match store.snapshot.get().tokio {
                        Some(tok) => SharedString::from(format!("{} tasks", tok.num_alive_tasks)),
                        None => SharedString::from("—"),
                    },
                    move || {
                        let snap = store.snapshot.get();
                        let tok_part = snap
                            .tokio
                            .map(|t| format!("{}w · q={}", t.num_workers, t.global_queue_depth))
                            .unwrap_or_else(|| "Idle".to_owned());
                        let mem_part = snap
                            .memory
                            .map(|m| format!(" · {}", format_bytes(m.allocated_bytes)))
                            .unwrap_or_default();
                        SharedString::from(format!("{tok_part}{mem_part}"))
                    },
                    move || theme().foreground,
                )),
        )
        // 3. Real-Time Dual-Series Throughput Chart Card
        .child(
            surface_card()
                .p(px(16.0))
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(7.0))
                                .child(
                                    icons::icon(icons::ICON_ACTIVITY, 14.0)
                                        .text_color(move || theme().primary),
                                )
                                .child(
                                    text("Traffic")
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(12.0))
                                .child(legend_dot("Down", "download"))
                                .child(legend_dot("Up", "upload"))
                                .child(
                                    text(move || {
                                        let peak =
                                            store.history.get().iter().fold(0.0_f64, |m, s| {
                                                m.max(s.download_bps).max(s.upload_bps)
                                            });
                                        SharedString::from(format!("↑ {}", format_rate(peak)))
                                    })
                                    .text_size(px(11.0))
                                    .font_family(mono_family)
                                    .tabular_nums()
                                    .text_color(move || theme().muted_foreground),
                                ),
                        ),
                )
                .child(throughput_canvas(store.history, 152.0, true)),
        )
        // 4. Bottom Two-Column Split: Inbound Listeners & Outbound Quality
        .child(
            view()
                .flex_row()
                .items_start()
                .gap(px(14.0))
                // Left: Inbound Listeners
                .child(
                    view()
                        .flex_1()
                        .flex_col()
                        .gap(px(8.0))
                        .child(section_heading_icon(
                            Some(icons::ICON_SERVER),
                            "INBOUNDS",
                            None,
                        ))
                        .child(
                            surface_card()
                                .p(px(12.0))
                                .gap(px(8.0))
                                .child(dynamic(move || {
                                    let sum = store.parsed_summary.get();
                                    let snap = store.snapshot.get();
                                    let active_tun = store.active_tun_routing.get();
                                    let auto_route = store.tun_auto_route.get();
                                    let active_proxy = store.active_sys_proxy.get();
                                    let auto_proxy = store.system_proxy_auto.get();
                                    if sum.inbounds.is_empty() {
                                        return vec![
                                            text("None")
                                                .text_size(px(12.0))
                                                .text_color(move || theme().muted_foreground)
                                                .into_element(),
                                        ];
                                    }
                                    let tun_summary = sum.tun_routing.clone();
                                    let proxy_summary = sum.system_proxy.clone();
                                    sum.inbounds
                                        .into_iter()
                                        .map(|ib| {
                                            let live = snap
                                                .inbounds
                                                .iter()
                                                .find(|t| t.inbound == ib.tag)
                                                .cloned()
                                                .unwrap_or_default();
                                            let up = live
                                                .tcp_upload_bytes
                                                .saturating_add(live.udp_upload_bytes);
                                            let down = live
                                                .tcp_download_bytes
                                                .saturating_add(live.udp_download_bytes);

                                            let (route_badge, detail_line) = if ib.kind == "tun" {
                                                if let Some(rt) = active_tun
                                                    .as_ref()
                                                    .filter(|r| r.active && r.inbound_tag == ib.tag)
                                                {
                                                    (
                                                        Some(("ROUTED", BadgeTone::Success)),
                                                        rt.summary_line(),
                                                    )
                                                } else if let Some(cfg) = tun_summary
                                                    .as_ref()
                                                    .filter(|c| c.inbound_tag == ib.tag)
                                                {
                                                    if auto_route && cfg.enabled {
                                                        let preview = if cfg!(target_os = "windows")
                                                        {
                                                            format!(
                                                                "{} · Wintun auto-route",
                                                                ib.bind_or_detail
                                                            )
                                                        } else if cfg!(target_os = "macos") {
                                                            format!(
                                                                "{} · utun auto-route",
                                                                ib.bind_or_detail
                                                            )
                                                        } else {
                                                            format!(
                                                                "{} · table {} · mark {:#x}",
                                                                ib.bind_or_detail,
                                                                cfg.table,
                                                                cfg.fw_mark
                                                            )
                                                        };
                                                        (
                                                            Some((
                                                                "AUTO-ROUTE",
                                                                BadgeTone::Neutral,
                                                            )),
                                                            preview,
                                                        )
                                                    } else {
                                                        (
                                                            Some(("MANUAL", BadgeTone::Neutral)),
                                                            ib.bind_or_detail,
                                                        )
                                                    }
                                                } else {
                                                    (None, ib.bind_or_detail)
                                                }
                                            } else if matches!(ib.kind.as_str(), "mixed" | "socks")
                                            {
                                                if let Some(sp) = active_proxy
                                                    .as_ref()
                                                    .filter(|s| s.active && s.inbound_tag == ib.tag)
                                                {
                                                    (
                                                        Some(("SYS PROXY", BadgeTone::Success)),
                                                        sp.summary_line(),
                                                    )
                                                } else if auto_proxy
                                                    && proxy_summary.as_ref().is_some_and(|p| {
                                                        p.enabled && p.inbound_tag == ib.tag
                                                    })
                                                {
                                                    (
                                                        Some(("AUTO-PROXY", BadgeTone::Neutral)),
                                                        format!(
                                                            "{} · auto system proxy",
                                                            ib.bind_or_detail
                                                        ),
                                                    )
                                                } else {
                                                    (None, ib.bind_or_detail)
                                                }
                                            } else {
                                                (None, ib.bind_or_detail)
                                            };

                                            view()
                                                .flex_row()
                                                .items_center()
                                                .justify_between()
                                                .p(px(9.0))
                                                .rounded_lg()
                                                .bg(move || token_color("surface-subtle"))
                                                .child(
                                                    view()
                                                        .flex_col()
                                                        .gap(px(2.0))
                                                        .child(
                                                            view()
                                                                .flex_row()
                                                                .items_center()
                                                                .gap(px(7.0))
                                                                .child(
                                                                    text(SharedString::from(
                                                                        ib.tag.clone(),
                                                                    ))
                                                                    .text_size(px(12.5))
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(move || {
                                                                        theme().foreground
                                                                    }),
                                                                )
                                                                .child(pill_badge(
                                                                    SharedString::from(
                                                                        ib.kind.to_uppercase(),
                                                                    ),
                                                                    BadgeTone::Primary,
                                                                ))
                                                                .when_some(
                                                                    route_badge,
                                                                    |row, (label, tone)| {
                                                                        row.child(pill_badge(
                                                                            SharedString::from(
                                                                                label,
                                                                            ),
                                                                            tone,
                                                                        ))
                                                                    },
                                                                ),
                                                        )
                                                        .child(
                                                            text(SharedString::from(detail_line))
                                                                .text_size(px(11.5))
                                                                .font_family(mono_family)
                                                                .text_color(move || {
                                                                    theme().muted_foreground
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    view()
                                                        .flex_col()
                                                        .items_end()
                                                        .gap(px(2.0))
                                                        .child(
                                                            text(SharedString::from(format!(
                                                                "▼ {}  ▲ {}",
                                                                format_bytes(down),
                                                                format_bytes(up)
                                                            )))
                                                            .text_size(px(11.5))
                                                            .font_family(mono_family)
                                                            .tabular_nums()
                                                            .text_color(move || theme().foreground),
                                                        )
                                                        .child(
                                                            text(SharedString::from(format!(
                                                                "{}T · {}U",
                                                                live.tcp_conns, live.udp_conns
                                                            )))
                                                            .text_size(px(10.5))
                                                            .text_color(move || {
                                                                theme().muted_foreground
                                                            }),
                                                        ),
                                                )
                                                .into_element()
                                        })
                                        .collect::<Vec<_>>()
                                })),
                        ),
                )
                // Right: Outbound Link Quality
                .child(
                    view()
                        .flex_1()
                        .flex_col()
                        .gap(px(8.0))
                        .child(section_heading_icon(
                            Some(icons::ICON_POLICY),
                            "OUTBOUNDS",
                            Some(
                                icon_btn(
                                    icons::ICON_ARROW_RIGHT,
                                    "Open Proxy",
                                    BtnVariant::Ghost,
                                    true,
                                    move || store.active_tab.set(NavTab::Policy),
                                )
                                .into_element(),
                            ),
                        ))
                        .child(
                            surface_card()
                                .p(px(12.0))
                                .gap(px(8.0))
                                .child(dynamic(move || {
                                    let sum = store.parsed_summary.get();

                                    sum.outbounds
                                        .into_iter()
                                        .map(|ob| {
                                            let is_quic = is_quic_outbound_kind(&ob.kind);
                                            let ob_for_tip = ob.clone();
                                            let tag_for_detail = ob.tag.clone();
                                            let kind_for_detail = ob.kind.clone();
                                            let endpoint_for_detail = ob.endpoint.clone();
                                            let sni_for_detail = ob.sni.clone();
                                            let selected_for_detail = ob.selected.clone();
                                            let tag_for_probe = ob.tag.clone();
                                            let row_test_id =
                                                format!("activity-outbound-{}", ob.tag);

                                            let row = view()
                                                .test_id(&row_test_id)
                                                .flex_row()
                                                .items_center()
                                                .justify_between()
                                                .p(px(9.0))
                                                .rounded_lg()
                                                .bg(move || token_color("surface-subtle"))
                                                .hover(|s| s.bg(move || theme().muted))
                                                .child(
                                                    view()
                                                        .flex_1()
                                                        .flex_col()
                                                        .overflow_hidden()
                                                        .gap(px(2.0))
                                                        .child(
                                                            view()
                                                                .flex_row()
                                                                .items_center()
                                                                .gap(px(7.0))
                                                                .child(
                                                                    text(SharedString::from(
                                                                        ob.tag.clone(),
                                                                    ))
                                                                    .text_size(px(12.5))
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(move || {
                                                                        theme().foreground
                                                                    }),
                                                                )
                                                                .child(pill_badge(
                                                                    SharedString::from(
                                                                        ob.kind.to_uppercase(),
                                                                    ),
                                                                    BadgeTone::Neutral,
                                                                )),
                                                        )
                                                        .child(
                                                            text(move || {
                                                                if kind_for_detail == "selector" {
                                                                    let cur = store
                                                                        .local_selector_cache
                                                                        .get()
                                                                        .get(&tag_for_detail)
                                                                        .cloned()
                                                                        .or_else(|| {
                                                                            selected_for_detail
                                                                                .clone()
                                                                        })
                                                                        .unwrap_or_else(|| {
                                                                            "—".to_owned()
                                                                        });
                                                                    return SharedString::from(
                                                                        format!("→ {cur}"),
                                                                    );
                                                                }
                                                                let snap = store.snapshot.get();
                                                                let rt =
                                                                    snap.outbounds.iter().find(
                                                                        |r| r.tag == tag_for_detail,
                                                                    );
                                                                if let Some(quic) = rt
                                                                    .and_then(|r| {
                                                                        r.quality.as_ref()
                                                                    })
                                                                    .and_then(|q| {
                                                                        q.sq_conn_stats.as_ref()
                                                                    })
                                                                    .and_then(|sq| {
                                                                        sq.uplink.as_ref()
                                                                    })
                                                                {
                                                                    SharedString::from(format!(
                                                                        "{} · {} · {:.1}%",
                                                                        endpoint_for_detail,
                                                                        format_rtt_ms(quic.rtt),
                                                                        quic.loss_percent()
                                                                    ))
                                                                } else if let Some(sni) =
                                                                    &sni_for_detail
                                                                {
                                                                    SharedString::from(format!(
                                                                        "{} · {}",
                                                                        endpoint_for_detail, sni
                                                                    ))
                                                                } else {
                                                                    SharedString::from(
                                                                        endpoint_for_detail.clone(),
                                                                    )
                                                                }
                                                            })
                                                            .text_size(px(11.5))
                                                            .truncate()
                                                            .font_family(mono_family)
                                                            .text_color(move || {
                                                                theme().muted_foreground
                                                            }),
                                                        ),
                                                )
                                                .child(dynamic(move || {
                                                    let probes = store.local_probe_cache.get();
                                                    let probing = store.probing_tags.get();
                                                    let snap = store.snapshot.get();
                                                    let rt = snap
                                                        .outbounds
                                                        .iter()
                                                        .find(|r| r.tag == tag_for_probe);
                                                    let probe =
                                                        probes.get(&tag_for_probe).or_else(|| {
                                                            rt.and_then(|r| r.quality.as_ref())
                                                                .and_then(|q| q.probe.as_ref())
                                                        });
                                                    let is_probing =
                                                        probing.iter().any(|t| t == &tag_for_probe);
                                                    latency_pill(probe, is_probing)
                                                }));

                                            if is_quic {
                                                row.tooltip(quic_outbound_stats_tooltip(
                                                    store, ob_for_tip,
                                                ))
                                                .into_element()
                                            } else {
                                                row.into_element()
                                            }
                                        })
                                        .collect::<Vec<_>>()
                                })),
                        ),
                ),
        )
}

fn metric_card(
    icon_markup: &'static str,
    title: &'static str,
    value_fn: impl Fn() -> SharedString + 'static,
    sub_fn: impl Fn() -> SharedString + 'static,
    accent_fn: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> View {
    surface_card()
        .flex_1()
        .p(px(14.0))
        .gap(px(5.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .child(icons::icon(icon_markup, 12.5).text_color(accent_fn))
                .child(
                    text(title)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::BOLD)
                        .letter_spacing(px(0.6))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            text(value_fn)
                .text_size(px(21.0))
                .font_weight(FontWeight::BOLD)
                .font_family(mono_family)
                .tabular_nums()
                .text_color(accent_fn),
        )
        .child(
            text(sub_fn)
                .text_size(px(11.0))
                .truncate()
                .text_color(move || theme().muted_foreground),
        )
}

fn legend_dot(label: &'static str, color_token: &'static str) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(
            view()
                .size(px(8.0))
                .rounded_full()
                .bg(move || token_color(color_token)),
        )
        .child(
            text(label)
                .text_size(px(11.5))
                .text_color(move || theme().muted_foreground),
        )
}

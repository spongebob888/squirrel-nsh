use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    models::{BackendMode, EnginePhase, NavTab, format_bytes, format_rate},
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, action_btn, charts::throughput_canvas, icons, latency_pill,
        mono_family, pill_badge, section_heading, surface_card, token_color,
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
                                                        SharedString::from(format!(
                                                            "{} · {}",
                                                            store.active_profile().name,
                                                            store.backend_mode.get().label()
                                                        ))
                                                    })
                                                    .text_size(px(15.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(move || theme().foreground),
                                                )
                                                .child(dynamic(move || match store.phase.get() {
                                                    EnginePhase::Running => pill_badge(
                                                        SharedString::from("ENGINE ACTIVE"),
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
                                                        SharedString::from("FAULT"),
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
                                                    let stale_note = if store.snapshot.get().stale {
                                                        " (stale snapshot — retrying)"
                                                    } else {
                                                        ""
                                                    };
                                                    SharedString::from(format!(
                                                        "REST telemetry: {api} · Mode: {}{stale_note}",
                                                        store.outbound_mode.get().label()
                                                    ))
                                                } else {
                                                    let sum = store.parsed_summary.get();
                                                    SharedString::from(format!(
                                                        "{} inbound(s), {} outbound(s), default route → '{}'",
                                                        sum.inbounds.len(),
                                                        sum.outbounds.len(),
                                                        sum.default_outbound
                                                    ))
                                                }
                                            })
                                            .text_size(px(12.0))
                                            .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(action_btn(
                                    SharedString::from("Benchmark"),
                                    Some(icons::ICON_BOLT),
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
                                        action_btn(
                                            SharedString::from("Reload Core"),
                                            Some(icons::ICON_REFRESH),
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
                                                SharedString::from("Stop Engine"),
                                                Some(icons::ICON_STOP),
                                                BtnVariant::Destructive,
                                                false,
                                                move || store.stop_engine(),
                                            )
                                        },
                                    )
                                    .otherwise(move || {
                                        action_btn(
                                            SharedString::from("Start Engine"),
                                            Some(icons::ICON_PLAY),
                                            BtnVariant::Primary,
                                            false,
                                            move || store.start_engine(),
                                        )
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
                    _ => None,
                })),
        )
        // 2. Four Surge Metric Cards
        .child(
            view()
                .flex_row()
                .gap(px(12.0))
                .child(metric_card(
                    "DOWNLOAD",
                    move || SharedString::from(format_rate(store.snapshot.get().download_bps)),
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(format!(
                            "Total {}  (TCP {} · UDP {})",
                            format_bytes(s.total_tcp_down.saturating_add(s.total_udp_down)),
                            format_bytes(s.total_tcp_down),
                            format_bytes(s.total_udp_down),
                        ))
                    },
                    move || token_color("download"),
                ))
                .child(metric_card(
                    "UPLOAD",
                    move || SharedString::from(format_rate(store.snapshot.get().upload_bps)),
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(format!(
                            "Total {}  (TCP {} · UDP {})",
                            format_bytes(s.total_tcp_up.saturating_add(s.total_udp_up)),
                            format_bytes(s.total_tcp_up),
                            format_bytes(s.total_udp_up),
                        ))
                    },
                    move || token_color("upload"),
                ))
                .child(metric_card(
                    "ACTIVE SESSIONS",
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(
                            (s.active_tcp_sessions + s.active_udp_sessions).to_string(),
                        )
                    },
                    move || {
                        let s = store.snapshot.get();
                        SharedString::from(format!(
                            "{} TCP sessions · {} UDP associations",
                            s.active_tcp_sessions, s.active_udp_sessions
                        ))
                    },
                    move || theme().foreground,
                ))
                .child(metric_card(
                    "TOKIO & MEMORY",
                    move || match store.snapshot.get().tokio {
                        Some(tok) => SharedString::from(format!("{} tasks", tok.num_alive_tasks)),
                        None => SharedString::from("—"),
                    },
                    move || {
                        let snap = store.snapshot.get();
                        let tok_part = snap
                            .tokio
                            .map(|t| format!("{} workers · q={}", t.num_workers, t.global_queue_depth))
                            .unwrap_or_else(|| "Runtime idle".to_owned());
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
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    text("Real-Time Network Traffic")
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(
                                    text("Rolling 60-sample payload rate computed from monotonic inbound deltas")
                                        .text_size(px(11.5))
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(14.0))
                                .child(legend_dot("Download", "download"))
                                .child(legend_dot("Upload", "upload"))
                                .child(
                                    text(move || {
                                        let peak = store.history.get().iter().fold(0.0_f64, |m, s| {
                                            m.max(s.download_bps).max(s.upload_bps)
                                        });
                                        SharedString::from(format!("Peak {}", format_rate(peak)))
                                    })
                                    .text_size(px(11.5))
                                    .font_family(move || mono_family())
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
                        .child(section_heading("INBOUND LISTENERS & TRAFFIC", None))
                        .child(
                            surface_card()
                                .p(px(12.0))
                                .gap(px(8.0))
                                .child(dynamic(move || {
                                    let sum = store.parsed_summary.get();
                                    let snap = store.snapshot.get();
                                    if sum.inbounds.is_empty() {
                                        return vec![
                                            text("No inbound listeners configured in this profile.")
                                                .text_size(px(12.0))
                                                .text_color(move || theme().muted_foreground)
                                                .into_element(),
                                        ];
                                    }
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
                                                                )),
                                                        )
                                                        .child(
                                                            text(SharedString::from(
                                                                ib.bind_or_detail,
                                                            ))
                                                            .text_size(px(11.5))
                                                            .font_family(move || mono_family())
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
                                                            .font_family(move || mono_family())
                                                            .tabular_nums()
                                                            .text_color(move || {
                                                                theme().foreground
                                                            }),
                                                        )
                                                        .child(
                                                            text(SharedString::from(format!(
                                                                "{} TCP · {} UDP active",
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
                        .child(section_heading(
                            "OUTBOUND ROUTES & QUIC LINK",
                            Some(
                                action_btn(
                                    SharedString::from("Open Policy"),
                                    None,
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
                                    let snap = store.snapshot.get();
                                    let probes = store.local_probe_cache.get();
                                    let probing = store.probing_tags.get();
                                    let selectors = store.local_selector_cache.get();

                                    sum.outbounds
                                        .into_iter()
                                        .map(|ob| {
                                            let rt =
                                                snap.outbounds.iter().find(|r| r.tag == ob.tag);
                                            let probe = probes.get(&ob.tag).or_else(|| {
                                                rt.and_then(|r| r.quality.as_ref())
                                                    .and_then(|q| q.probe.as_ref())
                                            });
                                            let is_probing = probing.iter().any(|t| t == &ob.tag);

                                            let detail = if ob.kind == "selector" {
                                                let cur = selectors
                                                    .get(&ob.tag)
                                                    .cloned()
                                                    .or(ob.selected.clone())
                                                    .unwrap_or_else(|| "—".to_owned());
                                                format!("Selected → {cur}")
                                            } else if let Some(quic) = rt
                                                .and_then(|r| r.quality.as_ref())
                                                .and_then(|q| q.sq_conn_stats.as_ref())
                                                .and_then(|sq| sq.uplink.as_ref())
                                            {
                                                format!(
                                                    "{} · QUIC RTT {} ms · MTU {} · Loss {:.1}%",
                                                    ob.endpoint,
                                                    quic.rtt,
                                                    quic.current_mtu,
                                                    quic.loss_percent()
                                                )
                                            } else if let Some(sni) = &ob.sni {
                                                format!("{} · SNI {}", ob.endpoint, sni)
                                            } else {
                                                ob.endpoint.clone()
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
                                                            text(SharedString::from(detail))
                                                                .text_size(px(11.5))
                                                                .truncate()
                                                                .font_family(move || mono_family())
                                                                .text_color(move || {
                                                                    theme().muted_foreground
                                                                }),
                                                        ),
                                                )
                                                .child(latency_pill(probe, is_probing))
                                                .into_element()
                                        })
                                        .collect::<Vec<_>>()
                                })),
                        ),
                ),
        )
}

fn metric_card(
    title: &'static str,
    value_fn: impl Fn() -> SharedString + 'static,
    sub_fn: impl Fn() -> SharedString + 'static,
    accent_fn: impl Fn() -> AdaptiveColor + 'static,
) -> View {
    surface_card()
        .flex_1()
        .p(px(14.0))
        .gap(px(5.0))
        .child(
            text(title)
                .text_size(px(10.5))
                .font_weight(FontWeight::BOLD)
                .letter_spacing(px(0.6))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            text(value_fn)
                .text_size(px(21.0))
                .font_weight(FontWeight::BOLD)
                .font_family(move || mono_family())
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

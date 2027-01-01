pub mod charts;
pub mod icons;

use nsh_base::{ButtonElement, TooltipElement, button, input, theme, tooltip};
use nsh_core::prelude::*;

use crate::{
    models::{
        FecDirectionSummary, OutboundSummary, ProbeResult, QuicDirectionStats, format_bytes,
        format_duration_ms, format_rtt_ms,
    },
    store::AppStore,
};

/// Reads a custom semantic color token defined in `theme.json` (`success`, `warning`, `danger`, etc.).
pub fn token_color(name: &'static str) -> AdaptiveColor {
    nsh_core::element::tokens()
        .color(name)
        .unwrap_or_else(|| theme().primary)
}

/// Monospace font family resolver respecting `theme.json`.
pub fn mono_family() -> SharedString {
    theme()
        .font_mono
        .clone()
        .unwrap_or_else(|| SharedString::from("monospace"))
}

/// Semantic badge tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Primary,
    Success,
    Warning,
    Danger,
    Tcp,
    Udp,
}

/// Surge-style compact status / metadata pill badge.
pub fn pill_badge(label: impl IntoReactive<SharedString>, tone: BadgeTone) -> View {
    view()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .px(px(7.0))
        .py(px(2.0))
        .rounded_full()
        .bg(move || match tone {
            BadgeTone::Neutral => theme().secondary,
            BadgeTone::Primary => token_color("info-soft"),
            BadgeTone::Success => token_color("success-soft"),
            BadgeTone::Warning => token_color("warning-soft"),
            BadgeTone::Danger => token_color("danger-soft"),
            BadgeTone::Tcp => token_color("badge-tcp-soft"),
            BadgeTone::Udp => token_color("badge-udp-soft"),
        })
        .child(
            text(label)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .tabular_nums()
                .text_color(move || match tone {
                    BadgeTone::Neutral => theme().muted_foreground,
                    BadgeTone::Primary => token_color("info"),
                    BadgeTone::Success => token_color("success"),
                    BadgeTone::Warning => token_color("warning"),
                    BadgeTone::Danger => token_color("danger"),
                    BadgeTone::Tcp => token_color("badge-tcp"),
                    BadgeTone::Udp => token_color("badge-udp"),
                }),
        )
}

/// Surge color-coded latency badge (`34 ms` green, `210 ms` amber, `520 ms` / `Timeout` red).
pub fn latency_pill(probe: Option<&ProbeResult>, is_probing: bool) -> View {
    if is_probing {
        return pill_badge(SharedString::from("…"), BadgeTone::Primary);
    }
    match probe {
        Some(p) if p.status == "ok" => {
            let ms = p.latency_ms.unwrap_or(0);
            let tone = if ms < 160 {
                BadgeTone::Success
            } else if ms < 420 {
                BadgeTone::Warning
            } else {
                BadgeTone::Danger
            };
            pill_badge(SharedString::from(format!("{ms} ms")), tone)
        }
        Some(p) if p.status == "timeout" => {
            pill_badge(SharedString::from("Timeout"), BadgeTone::Danger)
        }
        Some(p) if !p.status.is_empty() => pill_badge(SharedString::from("Err"), BadgeTone::Danger),
        _ => pill_badge(SharedString::from("—"), BadgeTone::Neutral),
    }
}

/// Surge-style card container (`card` surface, `1px` hairline `border`, `12px` corners, subtle shadow).
pub fn surface_card() -> View {
    view()
        .flex_col()
        .bg(move || theme().card)
        .border_1()
        .border_color(move || theme().border)
        .rounded_xl()
        .shadow_2xs()
}

/// Compact hover tooltip chip for icon-only buttons.
pub fn tooltip_chip(label: &'static str) -> View {
    view()
        .px(px(8.0))
        .py(px(4.0))
        .rounded_md()
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_xs()
        .child(
            text(label)
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .text_color(move || theme().popover_foreground),
        )
}

/// Rich live hover stats popover for `shadowquic` and `sunnyquic` outbounds.
/// Reads live telemetry reactively so hovering updates in place without closing on poll ticks.
pub fn quic_outbound_stats_tooltip(store: AppStore, outbound: OutboundSummary) -> TooltipElement {
    let tag = outbound.tag.clone();
    let kind_label = outbound.kind.to_uppercase();
    let endpoint_line = match &outbound.sni {
        Some(sni) => format!("{} · {}", outbound.endpoint, sni),
        None => outbound.endpoint.clone(),
    };
    let fec_enabled = outbound.fec_enabled;
    let mut transport_parts = Vec::new();
    if outbound.zero_rtt == Some(true) {
        transport_parts.push("0-RTT".to_owned());
    }
    if let Some(cc) = &outbound.congestion {
        transport_parts.push(cc.to_uppercase());
    }
    if fec_enabled {
        transport_parts.push("FEC".to_owned());
    }
    let transport_line = transport_parts.join(" · ");

    tooltip()
        .delay(180.0)
        .placement(Placement::Top)
        .offset(px(6.0))
        .margin(px(8.0))
        .child(
            view()
                .w(px(292.0))
                .flex_col()
                .p(px(11.0))
                .gap(px(8.0))
                .rounded_xl()
                .bg(move || theme().popover)
                .border_1()
                .border_color(move || theme().border)
                .shadow_md()
                .child(dynamic(move || {
                    let running = store.phase.get().is_running();
                    let snap = store.snapshot.get();
                    let probes = store.local_probe_cache.get();
                    let rt = snap.outbounds.iter().find(|r| r.tag == tag);
                    let sq_stats = rt
                        .and_then(|r| r.quality.as_ref())
                        .and_then(|q| q.sq_conn_stats.as_ref());
                    let probe = probes.get(&tag).or_else(|| {
                        rt.and_then(|r| r.quality.as_ref())
                            .and_then(|q| q.probe.as_ref())
                    });

                    // Aggregate active sessions & traffic routed through this outbound
                    let mut tcp_conns = 0u64;
                    let mut udp_conns = 0u64;
                    let mut up_bytes = 0u64;
                    let mut down_bytes = 0u64;
                    for conn in &snap.connections {
                        if conn.outbound.as_deref() == Some(tag.as_str()) {
                            if conn.protocol.eq_ignore_ascii_case("udp") {
                                udp_conns += 1;
                            } else {
                                tcp_conns += 1;
                            }
                            up_bytes = up_bytes.saturating_add(conn.upload_bytes.unwrap_or(0));
                            down_bytes =
                                down_bytes.saturating_add(conn.download_bytes.unwrap_or(0));
                        }
                    }

                    let (status_label, status_tone) = if sq_stats.is_some() {
                        ("CONNECTED", BadgeTone::Success)
                    } else if running {
                        ("IDLE", BadgeTone::Neutral)
                    } else {
                        ("STOPPED", BadgeTone::Neutral)
                    };

                    let mut children: Vec<AnyElement> = Vec::new();

                    // 1. Header: Tag + Protocol + Link State
                    children.push(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                view()
                                    .flex_1()
                                    .flex_row()
                                    .items_center()
                                    .overflow_hidden()
                                    .gap(px(6.0))
                                    .child(
                                        text(SharedString::from(tag.clone()))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::BOLD)
                                            .truncate()
                                            .text_color(move || theme().popover_foreground),
                                    )
                                    .child(pill_badge(
                                        SharedString::from(kind_label.clone()),
                                        BadgeTone::Primary,
                                    )),
                            )
                            .child(pill_badge(SharedString::from(status_label), status_tone))
                            .into_element(),
                    );

                    // 2. Endpoint & Transport flags
                    let meta_line = if transport_line.is_empty() {
                        endpoint_line.clone()
                    } else {
                        format!("{endpoint_line} · {transport_line}")
                    };
                    children.push(
                        text(SharedString::from(meta_line))
                            .text_size(px(10.5))
                            .font_family(mono_family)
                            .truncate()
                            .text_color(move || theme().muted_foreground)
                            .into_element(),
                    );

                    // 3. QUIC Uplink / Downlink telemetry block
                    if let Some(sq) = sq_stats {
                        let mut stats_box = view()
                            .flex_col()
                            .p(px(8.0))
                            .gap(px(6.0))
                            .rounded_lg()
                            .bg(move || token_color("surface-subtle"));

                        if let Some(up) = &sq.uplink {
                            stats_box = stats_box.child(quic_dir_row("Uplink", "↑", "upload", up));
                        }
                        if let Some(down) = &sq.downlink {
                            stats_box =
                                stats_box.child(quic_dir_row("Downlink", "↓", "download", down));
                        }

                        let fec_up = sq.uplink_fec();
                        let fec_down = sq.downlink_fec();
                        if fec_up.is_some() || fec_down.is_some() || fec_enabled {
                            let mut fec_box = view()
                                .flex_col()
                                .gap(px(5.0))
                                .pt(px(5.0))
                                .border_t_1()
                                .border_t_color(move || theme().border)
                                .child(
                                    text("FEC")
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::BOLD)
                                        .letter_spacing(px(0.5))
                                        .text_color(move || theme().muted_foreground),
                                );
                            if let Some(up) = &fec_up {
                                fec_box = fec_box.child(fec_dir_row("Uplink", "↑", "upload", up));
                            }
                            if let Some(down) = &fec_down {
                                fec_box =
                                    fec_box.child(fec_dir_row("Downlink", "↓", "download", down));
                            }
                            if fec_up.is_none() && fec_down.is_none() {
                                fec_box = fec_box.child(
                                    text("No FEC symbols yet")
                                        .text_size(px(10.5))
                                        .text_color(move || theme().muted_foreground),
                                );
                            }
                            stats_box = stats_box.child(fec_box);
                        }

                        let mut timing_parts = Vec::new();
                        if let Some(dur) = sq.duration_ms {
                            timing_parts.push(format!("Uptime {}", format_duration_ms(dur)));
                        }
                        if let Some(age) = sq.sample_age_ms {
                            timing_parts.push(format!("Sampled {} ago", format_duration_ms(age)));
                        }
                        if !timing_parts.is_empty() {
                            stats_box = stats_box.child(
                                view()
                                    .pt(px(4.0))
                                    .border_t_1()
                                    .border_t_color(move || theme().border)
                                    .child(
                                        text(SharedString::from(timing_parts.join(" · ")))
                                            .text_size(px(10.5))
                                            .font_family(mono_family)
                                            .tabular_nums()
                                            .text_color(move || theme().muted_foreground),
                                    ),
                            );
                        }
                        children.push(stats_box.into_element());
                    } else {
                        let empty_msg = if running {
                            "No active QUIC connection stats yet"
                        } else {
                            "Start engine to collect QUIC stats"
                        };
                        children.push(
                            view()
                                .p(px(8.0))
                                .rounded_lg()
                                .bg(move || token_color("surface-subtle"))
                                .child(
                                    text(empty_msg)
                                        .text_size(px(11.0))
                                        .text_color(move || theme().muted_foreground),
                                )
                                .into_element(),
                        );
                    }

                    // 4. Probe & Active Sessions Footer
                    let total_conns = tcp_conns + udp_conns;
                    if probe.is_some() || total_conns > 0 {
                        let mut footer = view()
                            .flex_col()
                            .gap(px(4.0))
                            .pt(px(6.0))
                            .border_t_1()
                            .border_t_color(move || theme().border);

                        if let Some(p) = probe {
                            let probe_text = if p.status == "ok" {
                                p.latency_ms
                                    .map(|ms| format!("{ms} ms"))
                                    .unwrap_or_else(|| "ok".to_owned())
                            } else if let Some(err) = &p.error {
                                format!("{} ({err})", p.status)
                            } else {
                                p.status.clone()
                            };
                            footer = footer.child(tooltip_kv_row("HTTP Probe", probe_text));
                        }

                        if total_conns > 0 {
                            footer = footer.child(tooltip_kv_row(
                                "Active",
                                format!(
                                    "{total_conns} ({tcp_conns}T·{udp_conns}U)  ▼{} ▲{}",
                                    format_bytes(down_bytes),
                                    format_bytes(up_bytes)
                                ),
                            ));
                        }
                        children.push(footer.into_element());
                    }

                    children
                })),
        )
}

fn quic_dir_row(
    label: &'static str,
    arrow: &'static str,
    accent_token: &'static str,
    stats: &QuicDirectionStats,
) -> View {
    let loss = stats.loss_percent();
    let pkts = format!("{}/{} lost", stats.lost_packets, stats.sent_packets);
    let summary = format!(
        "{} · {:.2}% · MTU {}",
        format_rtt_ms(stats.rtt),
        loss,
        stats.current_mtu
    );

    view()
        .flex_col()
        .gap(px(1.5))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            text(arrow)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || token_color(accent_token)),
                        )
                        .child(
                            text(label)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().popover_foreground),
                        ),
                )
                .child(
                    text(SharedString::from(summary))
                        .text_size(px(11.0))
                        .font_family(mono_family)
                        .tabular_nums()
                        .text_color(move || theme().popover_foreground),
                ),
        )
        .child(
            view().flex_row().justify_end().child(
                text(SharedString::from(pkts))
                    .text_size(px(10.0))
                    .font_family(mono_family)
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
            ),
        )
}

fn fec_dir_row(
    label: &'static str,
    arrow: &'static str,
    accent_token: &'static str,
    stats: &FecDirectionSummary,
) -> View {
    let summary = match (stats.recovery_percent, stats.redundancy_percent) {
        (Some(rec), Some(red)) => format!("{rec:.2}% rec · {red:.1}% red"),
        (Some(rec), None) => format!("{rec:.2}% rec"),
        (None, Some(red)) => format!("{red:.1}% red"),
        (None, None) => "—".to_owned(),
    };
    let symbols = match stats.recovered_symbols {
        Some(rec) => format!(
            "{rec} rec · {} rep / {} src",
            stats.repair_symbols, stats.source_symbols
        ),
        None => format!(
            "{} rep / {} src tx",
            stats.repair_symbols, stats.source_symbols
        ),
    };

    view()
        .flex_col()
        .gap(px(1.5))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            text(arrow)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || token_color(accent_token)),
                        )
                        .child(
                            text(label)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().popover_foreground),
                        ),
                )
                .child(
                    text(SharedString::from(summary))
                        .text_size(px(11.0))
                        .font_family(mono_family)
                        .tabular_nums()
                        .text_color(move || theme().popover_foreground),
                ),
        )
        .child(
            view().flex_row().justify_end().child(
                text(SharedString::from(symbols))
                    .text_size(px(10.0))
                    .font_family(mono_family)
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
            ),
        )
}

fn tooltip_kv_row(label: &'static str, value: String) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            text(label)
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
        .child(
            text(SharedString::from(value))
                .flex_1()
                .text_right()
                .text_size(px(10.5))
                .font_family(mono_family)
                .tabular_nums()
                .truncate()
                .text_color(move || theme().popover_foreground),
        )
}

/// Section title heading above grouped Surge cards, with an optional leading icon.
pub fn section_heading(title: &'static str, right: Option<AnyElement>) -> View {
    section_heading_icon(None, title, right)
}

pub fn section_heading_icon(
    icon_markup: Option<&'static str>,
    title: &'static str,
    right: Option<AnyElement>,
) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .when_some(icon_markup, |v, svg_str| {
                    v.child(icons::icon(svg_str, 13.0).text_color(move || theme().muted_foreground))
                })
                .child(
                    text(title)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .uppercase()
                        .letter_spacing(px(0.6))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .when_some(right, |v, el| v.child(el))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnVariant {
    Primary,
    Secondary,
    Outline,
    Ghost,
    Destructive,
}

/// Compact icon-only button with hover tooltip and accessibility label.
pub fn icon_btn(
    icon_markup: &'static str,
    aria_label: &'static str,
    variant: BtnVariant,
    compact: bool,
    on_click: impl Fn() + 'static,
) -> ButtonElement {
    let (pad, icon_sz) = if compact { (6.0, 14.0) } else { (7.5, 15.0) };

    button()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .p(px(pad))
        .rounded_lg()
        .cursor_pointer()
        .accessibility_label(aria_label)
        .tooltip(tooltip_chip(aria_label))
        .bg(move || match variant {
            BtnVariant::Primary => theme().primary,
            BtnVariant::Secondary => theme().secondary,
            BtnVariant::Outline => theme().card,
            BtnVariant::Ghost => AdaptiveColor::TRANSPARENT,
            BtnVariant::Destructive => token_color("danger-soft"),
        })
        .when(matches!(variant, BtnVariant::Outline), |b| {
            b.border_1().border_color(move || theme().border)
        })
        .hover(move |s| {
            s.bg(move || match variant {
                BtnVariant::Primary => theme().primary.opacity(0.90),
                BtnVariant::Secondary => theme().accent,
                BtnVariant::Outline => theme().muted,
                BtnVariant::Ghost => theme().secondary,
                BtnVariant::Destructive => token_color("danger").opacity(0.18),
            })
        })
        .active(move |s| {
            s.bg(move || match variant {
                BtnVariant::Primary => theme().primary.opacity(0.82),
                BtnVariant::Secondary => theme().accent.opacity(0.85),
                BtnVariant::Outline => theme().accent,
                BtnVariant::Ghost => theme().accent,
                BtnVariant::Destructive => token_color("danger").opacity(0.26),
            })
        })
        .on_press(on_click)
        .child(
            icons::icon(icon_markup, icon_sz).text_color(move || match variant {
                BtnVariant::Primary => theme().primary_foreground,
                BtnVariant::Secondary => theme().secondary_foreground,
                BtnVariant::Outline | BtnVariant::Ghost => theme().foreground,
                BtnVariant::Destructive => token_color("danger"),
            }),
        )
}

/// App-owned styled button built on `nsh_base::button()`.
pub fn action_btn(
    label: impl IntoReactive<SharedString>,
    icon_markup: Option<&'static str>,
    variant: BtnVariant,
    compact: bool,
    on_click: impl Fn() + 'static,
) -> ButtonElement {
    let (px_val, py_val, font_sz) = if compact {
        (10.0, 5.0, 12.0)
    } else {
        (13.0, 7.0, 12.5)
    };

    button()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .px(px(px_val))
        .py(px(py_val))
        .rounded_lg()
        .cursor_pointer()
        .bg(move || match variant {
            BtnVariant::Primary => theme().primary,
            BtnVariant::Secondary => theme().secondary,
            BtnVariant::Outline => theme().card,
            BtnVariant::Ghost => AdaptiveColor::TRANSPARENT,
            BtnVariant::Destructive => token_color("danger-soft"),
        })
        .when(matches!(variant, BtnVariant::Outline), |b| {
            b.border_1().border_color(move || theme().border)
        })
        .hover(move |s| {
            s.bg(move || match variant {
                BtnVariant::Primary => theme().primary.opacity(0.90),
                BtnVariant::Secondary => theme().accent,
                BtnVariant::Outline => theme().muted,
                BtnVariant::Ghost => theme().secondary,
                BtnVariant::Destructive => token_color("danger").opacity(0.18),
            })
        })
        .active(move |s| {
            s.bg(move || match variant {
                BtnVariant::Primary => theme().primary.opacity(0.82),
                BtnVariant::Secondary => theme().accent.opacity(0.85),
                BtnVariant::Outline => theme().accent,
                BtnVariant::Ghost => theme().accent,
                BtnVariant::Destructive => token_color("danger").opacity(0.26),
            })
        })
        .on_press(on_click)
        .when_some(icon_markup, |b, svg_str| {
            b.child(
                icons::icon(svg_str, if compact { 13.0 } else { 14.0 }).text_color(move || {
                    match variant {
                        BtnVariant::Primary => theme().primary_foreground,
                        BtnVariant::Secondary => theme().secondary_foreground,
                        BtnVariant::Outline | BtnVariant::Ghost => theme().foreground,
                        BtnVariant::Destructive => token_color("danger"),
                    }
                }),
            )
        })
        .child(
            text(label)
                .text_size(px(font_sz))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .text_color(move || match variant {
                    BtnVariant::Primary => theme().primary_foreground,
                    BtnVariant::Secondary => theme().secondary_foreground,
                    BtnVariant::Outline | BtnVariant::Ghost => theme().foreground,
                    BtnVariant::Destructive => token_color("danger"),
                }),
        )
}

/// Surge macOS capsule toggle switch (`38x22pt`).
pub fn surge_switch(
    checked: impl Fn() -> bool + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    aria_label: &'static str,
    on_toggle: impl Fn() + 'static,
) -> ButtonElement {
    button()
        .w(px(38.0))
        .h(px(22.0))
        .p(px(2.0))
        .flex_row()
        .items_center()
        .rounded_full()
        .cursor_pointer()
        .accessibility_label(aria_label)
        .disabled(disabled)
        .justify_start()
        .bg(move || {
            if checked() {
                theme().primary
            } else {
                token_color("switch-off")
            }
        })
        .opacity(move || if disabled() { 0.55_f32 } else { 1.0_f32 })
        .on_press(move || {
            if !disabled() {
                on_toggle();
            }
        })
        .child(
            view()
                .size(px(18.0))
                .rounded_full()
                .bg(move || theme().primary_foreground)
                .shadow_xs()
                .ml(move || if checked() { px(16.0) } else { px(0.0) }),
        )
}

/// Surge-style recessed segmented pill selector.
pub fn segmented_pills<T: Copy + PartialEq + 'static>(
    options: Vec<(T, &'static str)>,
    current: impl Fn() -> T + Copy + 'static,
    on_pick: impl Fn(T) + Copy + 'static,
) -> View {
    view()
        .flex_row()
        .items_center()
        .p(px(3.0))
        .gap(px(2.0))
        .rounded_lg()
        .bg(move || theme().secondary)
        .border_1()
        .border_color(move || theme().border)
        .children(options.into_iter().map(move |(val, label)| {
            button()
                .flex_1()
                .px(px(10.0))
                .py(px(4.5))
                .rounded_md()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(move || {
                    if current() == val {
                        theme().card
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .on_press(move || on_pick(val))
                .child(
                    text(label)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .text_color(move || {
                            if current() == val {
                                theme().foreground
                            } else {
                                theme().muted_foreground
                            }
                        }),
                )
        }))
}

/// Clean styled single-line text input wrapper.
pub fn styled_input(
    value_sig: Signal<String>,
    placeholder_str: &'static str,
    masked_input: bool,
    monospace: bool,
) -> Input {
    let mut field = input()
        .value(move || value_sig.get())
        .placeholder(placeholder_str.to_owned())
        .placeholder_color(move || color(theme().muted_foreground))
        .caret_color(move || color(theme().primary))
        .selection_color(move || color(theme().primary.opacity(0.25)))
        .masked(masked_input)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .px(px(10.0))
        .py(px(6.5))
        .rounded_lg()
        .bg(move || theme().card)
        .border_1()
        .border_color(move || theme().input)
        .text_size(px(12.5))
        .text_color(move || theme().foreground)
        .on_change(move |txt: &str| value_sig.set(txt.to_owned()));

    if monospace {
        field = field.font_family(mono_family);
    }
    field
}

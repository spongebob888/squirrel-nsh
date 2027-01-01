use nsh_base::{button, theme};
use nsh_core::prelude::*;

use crate::{
    models::{OutboundMode, OutboundSummary, format_rtt_ms, is_quic_outbound_kind},
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, icon_btn, icons, latency_pill, mono_family, pill_badge,
        quic_outbound_stats_tooltip, section_heading_icon, segmented_pills, styled_input,
        surface_card, token_color,
    },
};

/// Surge Proxy Groups & Outbound Nodes screen:
/// - Outbound Mode selector (`Direct / Proxy`)
/// - HTTP probe URL bar & bulk `Test All Latencies`
/// - Interactive card grids for every `selector` Policy Group
/// - Detailed 0-RTT QUIC / SunnyQUIC / SOCKS / Direct node telemetry cards
pub fn policy_page() -> impl IntoElement {
    let store = use_store();

    view()
        .flex_col()
        .gap(px(16.0))
        // 1. Top Outbound Mode + HTTP Probe Toolbar
        .child(
            surface_card()
                .test_id("policy-toolbar")
                .p(px(12.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(view().w(px(170.0)).flex_shrink_0().child(segmented_pills(
                    vec![
                        (OutboundMode::Direct, "Direct"),
                        (OutboundMode::Proxy, "Proxy"),
                    ],
                    move || store.outbound_mode.get(),
                    move |m| store.set_outbound_mode(m),
                )))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(px(6.0))
                        .child(
                            icons::icon(icons::ICON_LINK, 14.0)
                                .flex_shrink_0()
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            styled_input(
                                store.probe_url,
                                "http://cp.cloudflare.com/generate_204",
                                false,
                                true,
                            )
                            .flex_1()
                            .min_w(px(0.0))
                            .max_w(px(280.0)),
                        )
                        .child(
                            icon_btn(
                                icons::ICON_BOLT,
                                "Test All",
                                BtnVariant::Primary,
                                false,
                                move || {
                                    store.persist_preferences();
                                    store.probe_all_outbounds();
                                },
                            )
                            .test_id("policy-test-all"),
                        ),
                ),
        )
        // 2. Policy Groups (`type: selector`)
        .child(dynamic(move || {
            let sum = store.parsed_summary.get();
            let selectors: Vec<OutboundSummary> = sum
                .outbounds
                .iter()
                .filter(|o| o.kind == "selector")
                .cloned()
                .collect();

            if selectors.is_empty() {
                return vec![
                    surface_card()
                        .p(px(14.0))
                        .child(
                            text("No selector groups")
                                .text_size(px(12.5))
                                .text_color(move || theme().muted_foreground),
                        )
                        .into_element(),
                ];
            }

            let all_outbounds = sum.outbounds.clone();

            selectors
                .into_iter()
                .map(|group| {
                    let group_tag = group.tag.clone();
                    let group_tag_for_badge = group.tag.clone();
                    let default_selected = group.selected.clone();
                    let members_for_probe = group.members.clone();
                    let group_card_test_id = format!("policy-group-{}", group.tag);
                    let test_group_test_id = format!("policy-test-group-{}", group.tag);

                    surface_card()
                        .test_id(&group_card_test_id)
                        .p(px(14.0))
                        .gap(px(10.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            icons::icon(icons::ICON_POLICY, 14.0)
                                                .flex_shrink_0()
                                                .text_color(move || theme().primary),
                                        )
                                        .child(
                                            text(SharedString::from(group_tag.clone()))
                                                .text_size(px(14.5))
                                                .font_weight(FontWeight::BOLD)
                                                .truncate()
                                                .text_color(move || theme().foreground),
                                        )
                                        .child(pill_badge(
                                            move || {
                                                let cur = store
                                                    .local_selector_cache
                                                    .get()
                                                    .get(&group_tag_for_badge)
                                                    .cloned()
                                                    .or_else(|| default_selected.clone())
                                                    .unwrap_or_default();
                                                SharedString::from(format!("→ {cur}"))
                                            },
                                            BadgeTone::Primary,
                                        ))
                                        .child(pill_badge(
                                            SharedString::from(group.members.len().to_string()),
                                            BadgeTone::Neutral,
                                        )),
                                )
                                .child(
                                    icon_btn(
                                        icons::ICON_BOLT,
                                        "Test Group",
                                        BtnVariant::Secondary,
                                        true,
                                        move || {
                                            for m in &members_for_probe {
                                                store.probe_single(m.clone());
                                            }
                                        },
                                    )
                                    .test_id(&test_group_test_id),
                                ),
                        )
                        // Surge Policy Card Grid
                        .child(view().flex_row().flex_wrap().gap(px(10.0)).children(
                            group.members.into_iter().map(|member_tag| {
                                let meta =
                                    all_outbounds.iter().find(|o| o.tag == member_tag).cloned();
                                let kind_label = meta
                                    .as_ref()
                                    .map(|m| m.kind.to_uppercase())
                                    .unwrap_or_else(|| "NODE".to_owned());
                                let subtitle = meta
                                    .as_ref()
                                    .map(|m| m.endpoint.clone())
                                    .unwrap_or_else(|| "Member route".to_owned());
                                let switch_test_id =
                                    format!("policy-switch-{}-{}", group_tag, member_tag);

                                let g_tag = group_tag.clone();
                                let m_tag = member_tag.clone();
                                let g_tag_sel = group_tag.clone();
                                let m_tag_sel = member_tag.clone();
                                let fallback_sel = group.selected.clone();
                                let g_tag_bg = g_tag_sel.clone();
                                let m_tag_bg = m_tag_sel.clone();
                                let fb_bg = fallback_sel.clone();
                                let g_tag_bd = g_tag_sel.clone();
                                let m_tag_bd = m_tag_sel.clone();
                                let fb_bd = fallback_sel.clone();
                                let g_tag_hv = g_tag_sel.clone();
                                let m_tag_hv = m_tag_sel.clone();
                                let fb_hv = fallback_sel.clone();
                                let g_tag_dot = g_tag_sel.clone();
                                let m_tag_dot = m_tag_sel.clone();
                                let fb_dot = fallback_sel.clone();
                                let probe_tag = member_tag.clone();

                                fn is_member_selected(
                                    store: crate::store::AppStore,
                                    g: &str,
                                    m: &str,
                                    fb: &Option<String>,
                                ) -> bool {
                                    store
                                        .local_selector_cache
                                        .get()
                                        .get(g)
                                        .cloned()
                                        .or_else(|| fb.clone())
                                        .as_deref()
                                        == Some(m)
                                }

                                let card = button()
                                    .test_id(&switch_test_id)
                                    .w(px(252.0))
                                    .flex_col()
                                    .overflow_hidden()
                                    .p(px(12.0))
                                    .gap(px(8.0))
                                    .rounded_xl()
                                    .cursor_pointer()
                                    .bg(move || {
                                        if is_member_selected(store, &g_tag_bg, &m_tag_bg, &fb_bg) {
                                            token_color("info-soft")
                                        } else {
                                            token_color("surface-subtle")
                                        }
                                    })
                                    .border_2()
                                    .border_color(move || {
                                        if is_member_selected(store, &g_tag_bd, &m_tag_bd, &fb_bd) {
                                            theme().primary
                                        } else {
                                            theme().border
                                        }
                                    })
                                    .hover(move |s| {
                                        s.border_color(move || {
                                            if is_member_selected(
                                                store, &g_tag_hv, &m_tag_hv, &fb_hv,
                                            ) {
                                                theme().primary
                                            } else {
                                                theme().ring.opacity(0.55)
                                            }
                                        })
                                    })
                                    .on_press(move || {
                                        store.select_policy_member(g_tag.clone(), m_tag.clone());
                                    })
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .child(
                                                view()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .overflow_hidden()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(7.0))
                                                    .child(
                                                        view()
                                                            .size(px(8.0))
                                                            .flex_shrink_0()
                                                            .rounded_full()
                                                            .bg(move || {
                                                                if is_member_selected(
                                                                    store, &g_tag_dot, &m_tag_dot,
                                                                    &fb_dot,
                                                                ) {
                                                                    theme().primary
                                                                } else {
                                                                    theme()
                                                                        .muted_foreground
                                                                        .opacity(0.4)
                                                                }
                                                            }),
                                                    )
                                                    .child(
                                                        text(SharedString::from(
                                                            member_tag.clone(),
                                                        ))
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .truncate()
                                                        .text_size(px(13.5))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(move || theme().foreground),
                                                    ),
                                            )
                                            .child(view().flex_shrink_0().child(dynamic(
                                                move || {
                                                    let probes = store.local_probe_cache.get();
                                                    let probing = store.probing_tags.get();
                                                    let snap = store.snapshot.get();
                                                    let rt = snap
                                                        .outbounds
                                                        .iter()
                                                        .find(|r| r.tag == probe_tag);
                                                    let probe =
                                                        probes.get(&probe_tag).or_else(|| {
                                                            rt.and_then(|r| r.quality.as_ref())
                                                                .and_then(|q| q.probe.as_ref())
                                                        });
                                                    let is_probing =
                                                        probing.iter().any(|t| t == &probe_tag);
                                                    latency_pill(probe, is_probing)
                                                },
                                            ))),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                text(SharedString::from(subtitle))
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .text_size(px(11.0))
                                                    .truncate()
                                                    .font_family(mono_family)
                                                    .text_color(move || theme().muted_foreground),
                                            )
                                            .child(pill_badge(
                                                SharedString::from(kind_label),
                                                BadgeTone::Neutral,
                                            )),
                                    );

                                if let Some(ob_meta) =
                                    meta.filter(|m| is_quic_outbound_kind(&m.kind))
                                {
                                    card.tooltip(quic_outbound_stats_tooltip(store, ob_meta))
                                        .into_element()
                                } else {
                                    card.into_element()
                                }
                            }),
                        ))
                        .into_element()
                })
                .collect::<Vec<_>>()
        }))
        // 3. All Outbound Proxies & Transport Diagnostics
        .child(section_heading_icon(
            Some(icons::ICON_SERVER),
            "OUTBOUNDS",
            None,
        ))
        .child(dynamic(move || {
            let sum = store.parsed_summary.get();

            let endpoints: Vec<OutboundSummary> = sum
                .outbounds
                .into_iter()
                .filter(|o| o.kind != "selector")
                .collect();

            view()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .children(endpoints.into_iter().map(|ob| {
                    let is_quic = is_quic_outbound_kind(&ob.kind);
                    let ob_for_tip = ob.clone();
                    let mut feature_tags = Vec::new();
                    if ob.zero_rtt == Some(true) {
                        feature_tags.push("0-RTT");
                    }
                    if let Some(cc) = &ob.congestion {
                        feature_tags.push(match cc.as_str() {
                            "bbr" => "BBR",
                            "cubic" => "CUBIC",
                            _ => "CC",
                        });
                    }

                    let probe_tag = ob.tag.clone();
                    let probe_pill_tag = ob.tag.clone();
                    let telemetry_tag = ob.tag.clone();
                    let card_test_id = format!("policy-outbound-{}", ob.tag);
                    let probe_btn_test_id = format!("policy-probe-{}", ob.tag);

                    let card = surface_card()
                        .test_id(&card_test_id)
                        .w(px(390.0))
                        .overflow_hidden()
                        .p(px(13.0))
                        .gap(px(6.0))
                        .hover(|s| s.border_color(move || theme().ring.opacity(0.55)))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    text(SharedString::from(ob.tag.clone()))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .flex_shrink_0()
                                        .gap(px(6.0))
                                        .child(dynamic(move || {
                                            let probes = store.local_probe_cache.get();
                                            let probing = store.probing_tags.get();
                                            let snap = store.snapshot.get();
                                            let rt = snap
                                                .outbounds
                                                .iter()
                                                .find(|r| r.tag == probe_pill_tag);
                                            let probe = probes.get(&probe_pill_tag).or_else(|| {
                                                rt.and_then(|r| r.quality.as_ref())
                                                    .and_then(|q| q.probe.as_ref())
                                            });
                                            let is_probing =
                                                probing.iter().any(|t| t == &probe_pill_tag);
                                            latency_pill(probe, is_probing)
                                        }))
                                        .child(
                                            icon_btn(
                                                icons::ICON_BOLT,
                                                "Probe",
                                                BtnVariant::Outline,
                                                true,
                                                move || store.probe_single(probe_tag.clone()),
                                            )
                                            .test_id(&probe_btn_test_id),
                                        ),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.0))
                                .child(pill_badge(
                                    SharedString::from(ob.kind.to_uppercase()),
                                    BadgeTone::Primary,
                                ))
                                .children(feature_tags.into_iter().map(|ft| {
                                    pill_badge(SharedString::from(ft), BadgeTone::Neutral)
                                })),
                        )
                        .child(
                            text(SharedString::from(ob.endpoint.clone()))
                                .text_size(px(11.5))
                                .font_family(mono_family)
                                .truncate()
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(dynamic(move || {
                            let snap = store.snapshot.get();
                            let probes = store.local_probe_cache.get();
                            let rt = snap.outbounds.iter().find(|r| r.tag == telemetry_tag);
                            let probe = probes.get(&telemetry_tag).or_else(|| {
                                rt.and_then(|r| r.quality.as_ref())
                                    .and_then(|q| q.probe.as_ref())
                            });
                            let quic_stats = rt
                                .and_then(|r| r.quality.as_ref())
                                .and_then(|q| q.sq_conn_stats.as_ref());

                            let line = if let Some(sq) = quic_stats
                                && let Some(up) = &sq.uplink
                            {
                                Some(format!(
                                    "RTT {} · MTU {} · {:.1}% loss",
                                    format_rtt_ms(up.rtt),
                                    up.current_mtu,
                                    up.loss_percent()
                                ))
                            } else {
                                probe.and_then(|p| p.error.as_deref()).map(str::to_owned)
                            };

                            line.map(|l| {
                                text(SharedString::from(l))
                                    .text_size(px(11.0))
                                    .font_family(mono_family)
                                    .truncate()
                                    .text_color(move || theme().muted_foreground)
                            })
                        }));

                    if is_quic {
                        card.tooltip(quic_outbound_stats_tooltip(store, ob_for_tip))
                            .into_element()
                    } else {
                        card.into_element()
                    }
                }))
        }))
}

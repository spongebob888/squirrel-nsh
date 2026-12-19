use nsh_base::{button, theme};
use nsh_core::prelude::*;

use crate::{
    models::{OutboundMode, OutboundSummary},
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, action_btn, icons, latency_pill, mono_family, pill_badge,
        section_heading, segmented_pills, styled_input, surface_card, token_color,
    },
};

/// Surge Policy Groups & Outbound Nodes screen:
/// - Outbound Mode selector (`Direct / Global Proxy / Rule-Based`)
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
                .p(px(14.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .child(
                    view()
                        .w(px(300.0))
                        .child(segmented_pills(
                            vec![
                                (OutboundMode::Direct, "Direct Outbound"),
                                (OutboundMode::GlobalProxy, "Global Proxy"),
                                (OutboundMode::RuleBased, "Rule-Based"),
                            ],
                            move || store.outbound_mode.get(),
                            move |m| store.set_outbound_mode(m),
                        )),
                )
                .child(
                    view()
                        .flex_1()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            text("Probe URL:")
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            styled_input(
                                store.probe_url,
                                "http://cp.cloudflare.com/generate_204",
                                false,
                                true,
                            )
                            .w(px(280.0)),
                        )
                        .child(action_btn(
                            SharedString::from("Test All"),
                            Some(icons::ICON_BOLT),
                            BtnVariant::Primary,
                            false,
                            move || {
                                store.persist_preferences();
                                store.probe_all_outbounds();
                            },
                        )),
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
                        .p(px(16.0))
                        .child(
                            text("No 'type: selector' policy groups in this profile. Add a selector outbound in Profiles to switch routes dynamically.")
                                .text_size(px(12.5))
                                .text_color(move || theme().muted_foreground),
                        )
                        .into_element(),
                ];
            }

            let all_outbounds = sum.outbounds.clone();
            let sel_cache = store.local_selector_cache.get();
            let probe_cache = store.local_probe_cache.get();
            let probing = store.probing_tags.get();

            selectors
                .into_iter()
                .map(|group| {
                    let group_tag = group.tag.clone();
                    let active_member = sel_cache
                        .get(&group_tag)
                        .cloned()
                        .or_else(|| group.selected.clone())
                        .unwrap_or_default();
                    let members_for_probe = group.members.clone();

                    surface_card()
                        .p(px(16.0))
                        .gap(px(12.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(10.0))
                                        .child(
                                            text(SharedString::from(group_tag.clone()))
                                                .text_size(px(15.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(move || theme().foreground),
                                        )
                                        .child(pill_badge(
                                            SharedString::from("SELECT GROUP"),
                                            BadgeTone::Primary,
                                        ))
                                        .child(
                                            text(SharedString::from(format!(
                                                "Current: {active_member} · {} member(s)",
                                                group.members.len()
                                            )))
                                            .text_size(px(12.0))
                                            .text_color(move || theme().muted_foreground),
                                        ),
                                )
                                .child(action_btn(
                                    SharedString::from("Test Group"),
                                    Some(icons::ICON_BOLT),
                                    BtnVariant::Secondary,
                                    true,
                                    move || {
                                        for m in &members_for_probe {
                                            store.probe_single(m.clone());
                                        }
                                    },
                                )),
                        )
                        // Surge Policy Card Grid
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .gap(px(10.0))
                                .children(group.members.into_iter().map(|member_tag| {
                                    let is_selected = member_tag == active_member;
                                    let meta =
                                        all_outbounds.iter().find(|o| o.tag == member_tag);
                                    let kind_label = meta
                                        .map(|m| m.kind.to_uppercase())
                                        .unwrap_or_else(|| "NODE".to_owned());
                                    let subtitle = meta
                                        .map(|m| {
                                            if let Some(sni) = &m.sni {
                                                format!("{} · {}", m.endpoint, sni)
                                            } else {
                                                m.endpoint.clone()
                                            }
                                        })
                                        .unwrap_or_else(|| "Member route".to_owned());

                                    let probe = probe_cache.get(&member_tag);
                                    let is_probing = probing.iter().any(|t| t == &member_tag);
                                    let g_tag = group_tag.clone();
                                    let m_tag = member_tag.clone();

                                    button()
                                        .w(px(252.0))
                                        .flex_col()
                                        .p(px(12.0))
                                        .gap(px(8.0))
                                        .rounded_xl()
                                        .cursor_pointer()
                                        .bg(move || {
                                            if is_selected {
                                                token_color("info-soft")
                                            } else {
                                                token_color("surface-subtle")
                                            }
                                        })
                                        .border_2()
                                        .border_color(move || {
                                            if is_selected {
                                                theme().primary
                                            } else {
                                                theme().border
                                            }
                                        })
                                        .hover(move |s| {
                                            s.border_color(move || {
                                                if is_selected {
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
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(7.0))
                                                        .child(
                                                            view()
                                                                .size(px(8.0))
                                                                .rounded_full()
                                                                .bg(move || {
                                                                    if is_selected {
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
                                                            .text_size(px(13.5))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(move || theme().foreground),
                                                        ),
                                                )
                                                .child(latency_pill(probe, is_probing)),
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
                                                        .text_size(px(11.0))
                                                        .truncate()
                                                        .font_family(move || mono_family())
                                                        .text_color(move || {
                                                            theme().muted_foreground
                                                        }),
                                                )
                                                .child(pill_badge(
                                                    SharedString::from(kind_label),
                                                    BadgeTone::Neutral,
                                                )),
                                        )
                                })),
                        )
                        .into_element()
                })
                .collect::<Vec<_>>()
        }))
        // 3. All Outbound Proxies & Transport Diagnostics
        .child(section_heading(
            "OUTBOUND ENDPOINTS & 0-RTT QUIC TELEMETRY",
            None,
        ))
        .child(dynamic(move || {
            let sum = store.parsed_summary.get();
            let snap = store.snapshot.get();
            let probes = store.local_probe_cache.get();
            let probing = store.probing_tags.get();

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
                    let rt = snap.outbounds.iter().find(|r| r.tag == ob.tag);
                    let probe = probes.get(&ob.tag).or_else(|| {
                        rt.and_then(|r| r.quality.as_ref())
                            .and_then(|q| q.probe.as_ref())
                    });
                    let is_probing = probing.iter().any(|t| t == &ob.tag);
                    let quic_stats = rt
                        .and_then(|r| r.quality.as_ref())
                        .and_then(|q| q.sq_conn_stats.as_ref());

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
                    if ob.sni.is_some() {
                        feature_tags.push("JLS SNI");
                    }

                    let quic_line = if let Some(sq) = quic_stats
                        && let Some(up) = &sq.uplink
                    {
                        format!(
                            "QUIC RTT {} ms · MTU {} B · Sent {} / Lost {} ({:.1}%)",
                            up.rtt,
                            up.current_mtu,
                            up.sent_packets,
                            up.lost_packets,
                            up.loss_percent()
                        )
                    } else if let Some(err) = probe.and_then(|p| p.error.as_deref()) {
                        format!("Last probe error: {err}")
                    } else {
                        "QUIC link telemetry populates once traffic flows".to_owned()
                    };

                    let probe_tag = ob.tag.clone();

                    surface_card()
                        .w(px(410.0))
                        .p(px(14.0))
                        .gap(px(8.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            text(SharedString::from(ob.tag.clone()))
                                                .text_size(px(14.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(move || theme().foreground),
                                        )
                                        .child(pill_badge(
                                            SharedString::from(ob.kind.to_uppercase()),
                                            BadgeTone::Primary,
                                        ))
                                        .children(feature_tags.into_iter().map(|ft| {
                                            pill_badge(SharedString::from(ft), BadgeTone::Neutral)
                                        })),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(latency_pill(probe, is_probing))
                                        .child(action_btn(
                                            SharedString::from("Probe"),
                                            None,
                                            BtnVariant::Outline,
                                            true,
                                            move || store.probe_single(probe_tag.clone()),
                                        )),
                                ),
                        )
                        .child(
                            text(SharedString::from(match &ob.sni {
                                Some(sni) => format!("Endpoint: {}   SNI: {}", ob.endpoint, sni),
                                None => format!("Endpoint: {}", ob.endpoint),
                            }))
                            .text_size(px(11.5))
                            .font_family(move || mono_family())
                            .truncate()
                            .text_color(move || theme().foreground),
                        )
                        .child(
                            text(SharedString::from(quic_line))
                                .text_size(px(11.0))
                                .truncate()
                                .text_color(move || theme().muted_foreground),
                        )
                }))
        }))
}

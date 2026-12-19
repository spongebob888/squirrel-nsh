use nsh_base::{button, theme};
use nsh_core::prelude::*;

use crate::{
    models::{ConnectionItem, format_bytes, format_duration_ms},
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, icon_btn, icons, mono_family, pill_badge, segmented_pills,
        styled_input, surface_card, token_color,
    },
};

/// Surge Clients & Active Sessions viewer (`/api/v1/connections`):
/// search filter, TCP/UDP filter, master table, and detailed Session Inspector drawer.
pub fn connections_page() -> impl IntoElement {
    let store = use_store();

    view()
        .flex_col()
        .gap(px(14.0))
        // 1. Filter & Summary Bar
        .child(
            surface_card()
                .p(px(12.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    icons::icon(icons::ICON_SEARCH, 14.0)
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(
                                    styled_input(
                                        store.conn_filter_query,
                                        "Filter…",
                                        false,
                                        false,
                                    )
                                    .w(px(280.0)),
                                ),
                        )
                        .child(
                            view().w(px(180.0)).child(segmented_pills(
                                vec![("all", "All"), ("tcp", "TCP"), ("udp", "UDP")],
                                move || match store.conn_filter_proto.get().as_str() {
                                    "tcp" => "tcp",
                                    "udp" => "udp",
                                    _ => "all",
                                },
                                move |p| store.conn_filter_proto.set(p.to_owned()),
                            )),
                        ),
                )
                .child(
                    text(move || {
                        let s = store.snapshot.get();
                        SharedString::from(format!(
                            "{} ({}T · {}U)",
                            s.connections.len(),
                            s.active_tcp_sessions,
                            s.active_udp_sessions
                        ))
                    })
                    .text_size(px(12.0))
                    .font_family(move || mono_family())
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                ),
        )
        // 2. Master-Detail Table + Session Inspector
        .child(
            view()
                .flex_row()
                .items_start()
                .gap(px(14.0))
                // Connections Table
                .child(
                    surface_card()
                        .flex_1()
                        .overflow_hidden()
                        .child(
                            // Table Header
                            view()
                                .flex_row()
                                .items_center()
                                .px(px(14.0))
                                .py(px(9.0))
                                .bg(move || token_color("surface-subtle"))
                                .border_b_1()
                                .border_b_color(move || theme().border)
                                .child(col_header("PROTO", 64.0))
                                .child(col_header_flex("HOST"))
                                .child(col_header("ROUTE", 160.0))
                                .child(col_header("TTFB", 76.0))
                                .child(col_header("TRAFFIC", 136.0))
                                .child(col_header("AGE", 74.0)),
                        )
                        .child(dynamic(move || {
                            let query = store.conn_filter_query.get().to_lowercase();
                            let proto_filter = store.conn_filter_proto.get();
                            let selected_id = store.selected_connection_id.get();

                            let mut filtered: Vec<ConnectionItem> = store
                                .snapshot
                                .get()
                                .connections
                                .into_iter()
                                .filter(|c| {
                                    if proto_filter != "all"
                                        && !c.protocol.eq_ignore_ascii_case(&proto_filter)
                                    {
                                        return false;
                                    }
                                    if query.is_empty() {
                                        return true;
                                    }
                                    let hay = format!(
                                        "{} {} {} {} {}",
                                        c.display_destination(),
                                        c.src.as_deref().unwrap_or(""),
                                        c.inbound.as_deref().unwrap_or(""),
                                        c.outbound.as_deref().unwrap_or(""),
                                        c.sniffer
                                            .as_ref()
                                            .and_then(|s| s.protocol.as_deref())
                                            .unwrap_or("")
                                    )
                                    .to_lowercase();
                                    hay.contains(&query)
                                })
                                .collect();

                            filtered.sort_by(|a, b| b.total_bytes().cmp(&a.total_bytes()));

                            if filtered.is_empty() {
                                return vec![
                                    view()
                                        .p(px(28.0))
                                        .flex_row()
                                        .gap(px(8.0))
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            icons::icon(icons::ICON_CONNECTIONS, 15.0)
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .child(
                                            text(if store.phase.get().is_running() {
                                                "No sessions"
                                            } else {
                                                "Stopped"
                                            })
                                            .text_size(px(12.5))
                                            .text_color(move || theme().muted_foreground),
                                        )
                                        .into_element(),
                                ];
                            }

                            filtered
                                .into_iter()
                                .take(120)
                                .map(|conn| {
                                    let id_key = conn.id_key();
                                    let is_sel = selected_id.as_deref() == Some(id_key.as_str());
                                    let is_udp = conn.protocol.eq_ignore_ascii_case("udp");
                                    let dst = conn.display_destination();
                                    let sniff_proto = conn
                                        .sniffer
                                        .as_ref()
                                        .and_then(|s| s.protocol.clone());
                                    let route = format!(
                                        "{} → {}",
                                        conn.inbound.as_deref().unwrap_or("?"),
                                        conn.outbound.as_deref().unwrap_or("?")
                                    );
                                    let first_resp = conn
                                        .first_response_ms
                                        .map(|ms| format!("{ms} ms"))
                                        .unwrap_or_else(|| "—".to_owned());
                                    let traffic = format!(
                                        "▼{} ▲{}",
                                        format_bytes(conn.download_bytes.unwrap_or(0)),
                                        format_bytes(conn.upload_bytes.unwrap_or(0))
                                    );
                                    let age = conn
                                        .duration_ms
                                        .map(format_duration_ms)
                                        .unwrap_or_else(|| "—".to_owned());
                                    let click_id = id_key.clone();

                                    button()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .px(px(14.0))
                                        .py(px(8.5))
                                        .cursor_pointer()
                                        .border_b_1()
                                        .border_b_color(move || theme().border)
                                        .bg(move || {
                                            if is_sel {
                                                token_color("info-soft")
                                            } else {
                                                theme().card
                                            }
                                        })
                                        .hover(move |s| {
                                            s.bg(move || {
                                                if is_sel {
                                                    token_color("info-soft")
                                                } else {
                                                    theme().muted
                                                }
                                            })
                                        })
                                        .on_press(move || {
                                            store
                                                .selected_connection_id
                                                .set(Some(click_id.clone()));
                                        })
                                        .child(view().w(px(64.0)).child(pill_badge(
                                            SharedString::from(conn.protocol.to_uppercase()),
                                            if is_udp {
                                                BadgeTone::Udp
                                            } else {
                                                BadgeTone::Tcp
                                            },
                                        )))
                                        .child(
                                            view()
                                                .flex_1()
                                                .flex_row()
                                                .items_center()
                                                .overflow_hidden()
                                                .pr(px(8.0))
                                                .gap(px(6.0))
                                                .child(
                                                    text(SharedString::from(dst))
                                                        .text_size(px(12.0))
                                                        .font_family(move || mono_family())
                                                        .truncate()
                                                        .text_color(move || theme().foreground),
                                                )
                                                .when_some(sniff_proto, |v, sp| {
                                                    v.child(pill_badge(
                                                        SharedString::from(sp.to_uppercase()),
                                                        BadgeTone::Neutral,
                                                    ))
                                                })
                                                .when(conn.half_closed, |v| {
                                                    v.child(pill_badge(
                                                        SharedString::from("HALF"),
                                                        BadgeTone::Warning,
                                                    ))
                                                }),
                                        )
                                        .child(
                                            text(SharedString::from(route))
                                                .w(px(160.0))
                                                .text_size(px(11.5))
                                                .truncate()
                                                .font_family(move || mono_family())
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .child(
                                            text(SharedString::from(first_resp))
                                                .w(px(76.0))
                                                .text_size(px(11.5))
                                                .font_family(move || mono_family())
                                                .tabular_nums()
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .child(
                                            text(SharedString::from(traffic))
                                                .w(px(136.0))
                                                .text_size(px(11.5))
                                                .font_family(move || mono_family())
                                                .tabular_nums()
                                                .text_color(move || theme().foreground),
                                        )
                                        .child(
                                            text(SharedString::from(age))
                                                .w(px(74.0))
                                                .text_size(px(11.5))
                                                .font_family(move || mono_family())
                                                .tabular_nums()
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .into_element()
                                })
                                .collect::<Vec<_>>()
                        })),
                )
                // Right Inspector Panel
                .child(dynamic(move || {
                    let sel_id = store.selected_connection_id.get()?;
                    let conn = store
                        .snapshot
                        .get()
                        .connections
                        .into_iter()
                        .find(|c| c.id_key() == sel_id)?;

                    let sniff_summary = match &conn.sniffer {
                        Some(s) => format!(
                            "{} {} ({})",
                            s.protocol.as_deref().unwrap_or("?"),
                            s.version.as_deref().unwrap_or(""),
                            s.domain.as_deref().unwrap_or("—")
                        ),
                        None => "—".to_owned(),
                    };

                    Some(
                        surface_card()
                            .w(px(280.0))
                            .p(px(14.0))
                            .gap(px(8.0))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        text("Session")
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(move || theme().foreground),
                                    )
                                    .child(icon_btn(
                                        icons::ICON_X,
                                        "Close",
                                        BtnVariant::Ghost,
                                        true,
                                        move || store.selected_connection_id.set(None),
                                    )),
                            )
                            .child(kv_row("ID", conn.id_key()))
                            .child(kv_row("Proto", conn.protocol.to_uppercase()))
                            .child(kv_row(
                                "Source",
                                conn.src.clone().unwrap_or_else(|| "—".to_owned()),
                            ))
                            .child(kv_row(
                                "Domain",
                                conn.dst_domain.clone().unwrap_or_else(|| "—".to_owned()),
                            ))
                            .child(kv_row(
                                "IP:Port",
                                format!(
                                    "{}:{}",
                                    conn.dst_ip.as_deref().unwrap_or("—"),
                                    conn.dst_port
                                        .map(|p| p.to_string())
                                        .unwrap_or_else(|| "—".to_owned())
                                ),
                            ))
                            .child(kv_row(
                                "Route",
                                format!(
                                    "{} → {}",
                                    conn.inbound.as_deref().unwrap_or("—"),
                                    conn.outbound.as_deref().unwrap_or("—")
                                ),
                            ))
                            .child(kv_row("Sniffer", sniff_summary))
                            .child(kv_row(
                                "TTFB",
                                conn.first_response_ms
                                    .map(|m| format!("{m} ms"))
                                    .unwrap_or_else(|| "—".to_owned()),
                            ))
                            .child(kv_row(
                                "Traffic",
                                format!(
                                    "▼{} ▲{}",
                                    format_bytes(conn.download_bytes.unwrap_or(0)),
                                    format_bytes(conn.upload_bytes.unwrap_or(0))
                                ),
                            ))
                            .child(kv_row(
                                "Half-Closed",
                                if conn.half_closed { "Yes" } else { "No" }.to_owned(),
                            )),
                    )
                })),
        )
}

fn col_header(title: &'static str, width: f32) -> Text {
    text(title)
        .w(px(width))
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .letter_spacing(px(0.5))
        .text_color(move || theme().muted_foreground)
}

fn col_header_flex(title: &'static str) -> Text {
    text(title)
        .flex_1()
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .letter_spacing(px(0.5))
        .text_color(move || theme().muted_foreground)
}

fn kv_row(k: &'static str, v: String) -> View {
    view()
        .flex_col()
        .gap(px(2.0))
        .pb(px(6.0))
        .border_b_1()
        .border_b_color(move || theme().border)
        .child(
            text(k)
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().muted_foreground),
        )
        .child(
            text(SharedString::from(v))
                .text_size(px(11.5))
                .font_family(move || mono_family())
                .selectable(true)
                .text_color(move || theme().foreground),
        )
}

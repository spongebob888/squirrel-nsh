use nsh_base::{button, theme};
use nsh_core::prelude::*;

use crate::{
    models::{AppearanceMode, BackendMode, format_bytes},
    profiles::extract_admin_candidates,
    store::{NoticeTone, use_store},
    ui::{
        BadgeTone, BtnVariant, action_btn, icons, mono_family, pill_badge, section_heading,
        segmented_pills, styled_input, surface_card, token_color,
    },
};

/// Surge Tools, Backend Controller Mode, Remote Server Admin (`UserManager`), and Preferences.
pub fn tools_page() -> impl IntoElement {
    let store = use_store();
    let admin_outbound = signal(String::new());
    let admin_user = signal(String::new());
    let admin_pass = signal(String::new());

    // Auto-select first candidate admin outbound if none selected
    effect(move || {
        let candidates = extract_admin_candidates(&store.parsed_summary.get());
        let cur = admin_outbound.get_untracked();
        if (cur.is_empty() || !candidates.iter().any(|c| c.tag == cur))
            && let Some(best) = candidates
                .iter()
                .find(|c| c.is_admin)
                .or_else(|| candidates.first())
        {
            admin_outbound.set(best.tag.clone());
        }
    });

    view()
        .flex_col()
        .gap(px(16.0))
        // 1. Backend Connection Mode (`Embedded Core` vs `External REST API`)
        .child(section_heading("ENGINE BACKEND & EXTERNAL API CONTROLLER", None))
        .child(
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
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    text("Connection Architecture")
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(
                                    text("Run ShadowQUIC in-process or attach to an external daemon / router REST API")
                                        .text_size(px(11.5))
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(
                            view().w(px(280.0)).child(segmented_pills(
                                vec![
                                    (BackendMode::Embedded, "Embedded Core"),
                                    (BackendMode::ExternalApi, "External API"),
                                ],
                                move || store.backend_mode.get(),
                                move |next_mode| {
                                    if store.phase.get_untracked().is_running() {
                                        store.notify(
                                            NoticeTone::Warning,
                                            "Stop the active session before switching backend architecture.",
                                        );
                                        return;
                                    }
                                    store.backend_mode.set(next_mode);
                                    store.persist_preferences();
                                },
                            )),
                        ),
                )
                .child(when(
                    move || store.backend_mode.get() == BackendMode::ExternalApi,
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .pt(px(4.0))
                            .child(
                                styled_input(
                                    store.external_api_url,
                                    "http://127.0.0.1:9090",
                                    false,
                                    true,
                                )
                                .flex_1(),
                            )
                            .child(
                                styled_input(
                                    store.external_api_secret,
                                    "Bearer secret (optional)",
                                    true,
                                    true,
                                )
                                .w(px(220.0)),
                            )
                            .child(action_btn(
                                SharedString::from("Connect API"),
                                Some(icons::ICON_PLAY),
                                BtnVariant::Primary,
                                false,
                                move || store.start_engine(),
                            ))
                    },
                )),
        )
        // 2. Remote ShadowQUIC / SunnyQUIC Server Administration
        .child(section_heading(
            "REMOTE SERVER USER ADMINISTRATION (SHADOWQUIC / SUNNYQUIC)",
            None,
        ))
        .child(
            surface_card()
                .p(px(16.0))
                .gap(px(12.0))
                .child(
                    text("Administer remote server accounts over QUIC using an outbound whose username starts with 'admin'. Does not require starting the local proxy.")
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
                // Outbound candidate pills
                .child(dynamic(move || {
                    let candidates = extract_admin_candidates(&store.parsed_summary.get());
                    if candidates.is_empty() {
                        return text("No ShadowQUIC or SunnyQUIC outbounds found in active profile.")
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground)
                            .into_element();
                    }
                    let cur = admin_outbound.get();
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .children(candidates.into_iter().map(|c| {
                            let is_sel = c.tag == cur;
                            let tag_click = c.tag.clone();
                            button()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded_lg()
                                .cursor_pointer()
                                .bg(move || {
                                    if is_sel {
                                        token_color("info-soft")
                                    } else {
                                        token_color("surface-subtle")
                                    }
                                })
                                .border_1()
                                .border_color(move || {
                                    if is_sel {
                                        theme().primary
                                    } else {
                                        theme().border
                                    }
                                })
                                .on_press(move || admin_outbound.set(tag_click.clone()))
                                .child(
                                    text(SharedString::from(format!(
                                        "{} ({})",
                                        c.tag, c.protocol
                                    )))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().foreground),
                                )
                                .child(pill_badge(
                                    SharedString::from(if c.is_admin {
                                        "ADMIN"
                                    } else {
                                        "NON-ADMIN"
                                    }),
                                    if c.is_admin {
                                        BadgeTone::Success
                                    } else {
                                        BadgeTone::Warning
                                    },
                                ))
                        }))
                        .into_element()
                }))
                // Target user + password inputs
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            styled_input(
                                admin_user,
                                "Target username (leave empty for all-user stats)",
                                false,
                                true,
                            )
                            .flex_1(),
                        )
                        .child(
                            styled_input(
                                admin_pass,
                                "Password (for Add / Update User)",
                                true,
                                true,
                            )
                            .w(px(240.0)),
                        ),
                )
                // Admin Operation Buttons
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(action_btn(
                            SharedString::from("List Users"),
                            None,
                            BtnVariant::Secondary,
                            true,
                            move || {
                                store.run_remote_admin(
                                    admin_outbound.get_untracked(),
                                    "list-users".to_owned(),
                                    String::new(),
                                    String::new(),
                                );
                            },
                        ))
                        .child(action_btn(
                            SharedString::from("Query Stats"),
                            None,
                            BtnVariant::Secondary,
                            true,
                            move || {
                                store.run_remote_admin(
                                    admin_outbound.get_untracked(),
                                    "get-stats".to_owned(),
                                    admin_user.get_untracked(),
                                    String::new(),
                                );
                            },
                        ))
                        .child(action_btn(
                            SharedString::from("Add / Update User"),
                            Some(icons::ICON_PLUS),
                            BtnVariant::Primary,
                            true,
                            move || {
                                let pw = admin_pass.get_untracked();
                                admin_pass.set(String::new());
                                store.run_remote_admin(
                                    admin_outbound.get_untracked(),
                                    "add-user".to_owned(),
                                    admin_user.get_untracked(),
                                    pw,
                                );
                            },
                        ))
                        .child(action_btn(
                            SharedString::from("Kill User Conns"),
                            None,
                            BtnVariant::Outline,
                            true,
                            move || {
                                store.run_remote_admin(
                                    admin_outbound.get_untracked(),
                                    "kill-conn".to_owned(),
                                    admin_user.get_untracked(),
                                    String::new(),
                                );
                            },
                        ))
                        .child(action_btn(
                            SharedString::from("Reset Counters"),
                            None,
                            BtnVariant::Outline,
                            true,
                            move || {
                                store.run_remote_admin(
                                    admin_outbound.get_untracked(),
                                    "clear-stats".to_owned(),
                                    admin_user.get_untracked(),
                                    String::new(),
                                );
                            },
                        ))
                        .child(action_btn(
                            SharedString::from("Remove User"),
                            None,
                            BtnVariant::Destructive,
                            true,
                            move || {
                                store.run_remote_admin(
                                    admin_outbound.get_untracked(),
                                    "remove-user".to_owned(),
                                    admin_user.get_untracked(),
                                    String::new(),
                                );
                            },
                        )),
                )
                // Returned users / stats display
                .child(dynamic(move || {
                    let users = store.admin_users.get();
                    let stats = store.admin_stats.get();
                    let mut items = Vec::new();
                    if !users.is_empty() {
                        items.push(
                            view()
                                .p(px(10.0))
                                .rounded_lg()
                                .bg(move || token_color("surface-subtle"))
                                .child(
                                    text(SharedString::from(format!(
                                        "Server users ({}): {}",
                                        users.len(),
                                        users.join(", ")
                                    )))
                                    .text_size(px(12.0))
                                    .font_family(move || mono_family())
                                    .text_color(move || theme().foreground),
                                )
                                .into_element(),
                        );
                    }
                    for s in stats {
                        items.push(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .p(px(9.0))
                                .rounded_lg()
                                .bg(move || token_color("surface-subtle"))
                                .child(
                                    text(SharedString::from(format!(
                                        "{}  ({} conns: {} TCP / {} UDP)",
                                        s.username, s.conn_num, s.tcp_conns, s.udp_conns
                                    )))
                                    .text_size(px(12.0))
                                    .font_family(move || mono_family())
                                    .text_color(move || theme().foreground),
                                )
                                .child(
                                    text(SharedString::from(format!(
                                        "TCP ↑{} ↓{} · UDP ↑{} ↓{}",
                                        format_bytes(s.tcp_sent),
                                        format_bytes(s.tcp_recv),
                                        format_bytes(s.udp_sent),
                                        format_bytes(s.udp_recv)
                                    )))
                                    .text_size(px(11.5))
                                    .font_family(move || mono_family())
                                    .tabular_nums()
                                    .text_color(move || theme().muted_foreground),
                                )
                                .into_element(),
                        );
                    }
                    items
                })),
        )
        // 3. Preferences & Storage Maintenance
        .child(section_heading("PREFERENCES & STORAGE MAINTENANCE", None))
        .child(
            surface_card()
                .p(px(16.0))
                .gap(px(12.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text("Appearance Theme")
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            view().w(px(240.0)).child(segmented_pills(
                                vec![
                                    (AppearanceMode::System, "System"),
                                    (AppearanceMode::Light, "Light"),
                                    (AppearanceMode::Dark, "Dark"),
                                ],
                                move || store.appearance.get(),
                                move |mode| store.apply_appearance(mode, true),
                            )),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text("Telemetry Poll Interval")
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            view().w(px(240.0)).child(segmented_pills(
                                vec![(1000_u64, "1.0 s"), (2000_u64, "2.0 s"), (5000_u64, "5.0 s")],
                                move || store.poll_interval_ms.get(),
                                move |ms| store.poll_interval_ms.set(ms),
                            )),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .pt(px(4.0))
                        .border_t_1()
                        .border_t_color(move || theme().border)
                        .child(
                            view()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    text("Clear Private Router Databases")
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(
                                    text(move || {
                                        SharedString::from(format!(
                                            "Data directory: {}",
                                            store.storage_root.get().display()
                                        ))
                                    })
                                    .text_size(px(11.0))
                                    .font_family(move || mono_family())
                                    .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(action_btn(
                            SharedString::from("Clear Databases"),
                            None,
                            BtnVariant::Destructive,
                            true,
                            move || store.clear_router_databases(),
                        )),
                ),
        )
}

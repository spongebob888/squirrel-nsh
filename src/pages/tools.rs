use nsh_base::{button, theme};
use nsh_core::prelude::*;

use crate::{
    models::{AppearanceMode, BackendMode, format_bytes},
    profiles::extract_admin_candidates,
    store::{NoticeTone, use_store},
    ui::{
        BadgeTone, BtnVariant, action_btn, icon_btn, icons, mono_family, pill_badge,
        section_heading_icon, segmented_pills, styled_input, surface_card, surge_switch,
        token_color,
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
        // 1. Backend Connection Mode (`Embedded` vs `External`)
        .child(section_heading_icon(
            Some(icons::ICON_SERVER),
            "BACKEND",
            None,
        ))
        .child(
            surface_card()
                .p(px(14.0))
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text("Mode")
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(view().w(px(220.0)).child(segmented_pills(
                            vec![
                                (BackendMode::Embedded, "Embedded"),
                                (BackendMode::ExternalApi, "External"),
                            ],
                            move || store.backend_mode.get(),
                            move |next_mode| {
                                if store.phase.get_untracked().is_running() {
                                    store.notify(
                                        NoticeTone::Warning,
                                        "Stop the active session before switching backend.",
                                    );
                                    return;
                                }
                                store.backend_mode.set(next_mode);
                                store.persist_preferences();
                            },
                        ))),
                )
                .child(when(
                    move || store.backend_mode.get() == BackendMode::ExternalApi,
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .pt(px(4.0))
                            .child(
                                icons::icon(icons::ICON_LINK, 14.0)
                                    .text_color(move || theme().muted_foreground),
                            )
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
                                styled_input(store.external_api_secret, "Secret", true, true)
                                    .w(px(200.0)),
                            )
                            .child(icon_btn(
                                icons::ICON_PLAY,
                                "Connect API",
                                BtnVariant::Primary,
                                false,
                                move || store.start_engine(),
                            ))
                    },
                )),
        )
        // 2. Remote ShadowQUIC / SunnyQUIC Server Administration
        .child(section_heading_icon(Some(icons::ICON_USERS), "ADMIN", None))
        .child(
            surface_card()
                .p(px(14.0))
                .gap(px(10.0))
                // Outbound candidate pills
                .child(dynamic(move || {
                    let candidates = extract_admin_candidates(&store.parsed_summary.get());
                    if candidates.is_empty() {
                        return text("No QUIC outbounds")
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
                                    text(SharedString::from(c.tag))
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(pill_badge(
                                    SharedString::from(if c.is_admin { "ADMIN" } else { "USER" }),
                                    if c.is_admin {
                                        BadgeTone::Success
                                    } else {
                                        BadgeTone::Neutral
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
                        .gap(px(8.0))
                        .child(styled_input(admin_user, "Username", false, true).flex_1())
                        .child(styled_input(admin_pass, "Password", true, true).w(px(220.0))),
                )
                // Admin Operation Buttons
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(action_btn(
                            SharedString::from("Users"),
                            Some(icons::ICON_USERS),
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
                            SharedString::from("Stats"),
                            Some(icons::ICON_ACTIVITY),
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
                            SharedString::from("Add"),
                            Some(icons::ICON_USER_PLUS),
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
                            SharedString::from("Kick"),
                            Some(icons::ICON_ZAP_OFF),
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
                            SharedString::from("Reset"),
                            Some(icons::ICON_REFRESH),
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
                            SharedString::from("Remove"),
                            Some(icons::ICON_USER_MINUS),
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
                                    .font_family(mono_family)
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
                                    .font_family(mono_family)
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
                                    .font_family(mono_family)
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
        .child(section_heading_icon(
            Some(icons::ICON_TOOLS),
            "SETTINGS",
            None,
        ))
        .child(
            surface_card()
                .p(px(14.0))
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
                                    icons::icon(icons::ICON_SUN_MOON, 14.0)
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(
                                    text("Theme")
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(view().w(px(220.0)).child(segmented_pills(
                            vec![
                                (AppearanceMode::System, "Auto"),
                                (AppearanceMode::Light, "Light"),
                                (AppearanceMode::Dark, "Dark"),
                            ],
                            move || store.appearance.get(),
                            move |mode| store.apply_appearance(mode, true),
                        ))),
                )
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
                                    icons::icon(icons::ICON_CLOCK, 14.0)
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(
                                    text("Poll")
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(view().w(px(220.0)).child(segmented_pills(
                            vec![(1000_u64, "1s"), (2000_u64, "2s"), (5000_u64, "5s")],
                            move || store.poll_interval_ms.get(),
                            move |ms| store.poll_interval_ms.set(ms),
                        ))),
                )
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
                                    icons::icon(icons::ICON_SHIELD, 14.0)
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(
                                    text("TUN Route")
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(view().w(px(220.0)).child(segmented_pills(
                            vec![(true, "Auto"), (false, "Off")],
                            move || store.tun_auto_route.get(),
                            move |enabled| store.set_tun_auto_route(enabled),
                        ))),
                )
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
                                    icons::icon(icons::ICON_CONNECTIONS, 14.0)
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(
                                    view()
                                        .flex_col()
                                        .gap(px(1.5))
                                        .child(
                                            text("System Proxy")
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || theme().foreground),
                                        )
                                        .child(
                                            text(move || {
                                                if let Some(sp) = store.active_sys_proxy.get() {
                                                    if sp.active {
                                                        return SharedString::from(
                                                            sp.summary_line(),
                                                        );
                                                    }
                                                    if let Some(warn) = sp.warning {
                                                        return SharedString::from(warn);
                                                    }
                                                }
                                                let enabled = store.system_proxy_auto.get();
                                                let target = store
                                                    .parsed_summary
                                                    .get()
                                                    .system_proxy
                                                    .map(|s| s.endpoint_label());
                                                match (enabled, target) {
                                                    (true, Some(ep)) => SharedString::from(
                                                        format!("Auto on start · {ep}"),
                                                    ),
                                                    (true, None) => SharedString::from(
                                                        "Auto on start (no mixed/socks inbound)",
                                                    ),
                                                    (false, Some(ep)) => {
                                                        SharedString::from(format!("Off · {ep}"))
                                                    }
                                                    (false, None) => SharedString::from("Off"),
                                                }
                                            })
                                            .text_size(px(10.5))
                                            .font_family(mono_family)
                                            .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        )
                        .child(
                            surge_switch(
                                move || store.system_proxy_auto.get(),
                                move || false,
                                "Toggle System Proxy Auto-Setting",
                                move || {
                                    let next = !store.system_proxy_auto.get_untracked();
                                    store.set_system_proxy_auto(next);
                                },
                            )
                            .test_id("system-proxy-toggle"),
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
                                .flex_row()
                                .items_center()
                                .gap(px(7.0))
                                .child(
                                    icons::icon(icons::ICON_DATABASE, 14.0)
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(
                                    view()
                                        .flex_col()
                                        .gap(px(1.5))
                                        .child(
                                            text("Cache")
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || theme().foreground),
                                        )
                                        .child(
                                            text(move || {
                                                SharedString::from(
                                                    store.storage_root.get().display().to_string(),
                                                )
                                            })
                                            .text_size(px(10.5))
                                            .font_family(mono_family)
                                            .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        )
                        .child(icon_btn(
                            icons::ICON_TRASH,
                            "Clear Databases",
                            BtnVariant::Destructive,
                            true,
                            move || store.clear_router_databases(),
                        )),
                ),
        )
}

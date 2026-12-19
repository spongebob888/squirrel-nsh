use nsh_base::{button, editor, theme};
use nsh_core::prelude::*;

use crate::{
    models::NavTab,
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, action_btn, icons, mono_family, pill_badge, section_heading,
        styled_input, surface_card, token_color,
    },
};

/// Surge Rules, Custom Router Databases & DNS Servers screen:
/// - Router overview + syntax-highlighted Lua routing script viewer / external file editor
/// - Live `type: custom` router database list editor (`/api/v1/databases/{tag}/rules`)
/// - GeoIP / GeoSite database inventory & DNS upstreams
pub fn rules_page() -> impl IntoElement {
    let store = use_store();
    let new_list_name = signal("direct".to_owned());
    let new_rule_expr = signal(String::new());

    view()
        .flex_col()
        .gap(px(16.0))
        // 1. Router Script & Default Outbound Card
        .child(
            surface_card()
                .p(px(16.0))
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    text("Lua Request Router")
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(pill_badge(
                                    move || {
                                        SharedString::from(format!(
                                            "Fallback → {}",
                                            store.parsed_summary.get().default_outbound
                                        ))
                                    },
                                    BadgeTone::Primary,
                                ))
                                .child(when(
                                    move || store.router_script_resolved_path.get().is_some(),
                                    move || {
                                        pill_badge(
                                            SharedString::from("EXTERNAL FILE"),
                                            BadgeTone::Success,
                                        )
                                    },
                                ))
                                .child(when(
                                    move || store.router_script_dirty.get(),
                                    move || {
                                        pill_badge(
                                            SharedString::from("UNSAVED"),
                                            BadgeTone::Warning,
                                        )
                                    },
                                )),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(when(
                                    move || {
                                        let sum = store.parsed_summary.get();
                                        sum.router_lua.is_none() && sum.router_path.is_some()
                                    },
                                    move || {
                                        action_btn(
                                            SharedString::from("Reload File"),
                                            Some(icons::ICON_REFRESH),
                                            BtnVariant::Outline,
                                            true,
                                            move || store.reload_router_script(),
                                        )
                                    },
                                ))
                                .child(when(
                                    move || store.router_script_resolved_path.get().is_some(),
                                    move || {
                                        action_btn(
                                            SharedString::from("Save Script"),
                                            Some(icons::ICON_CHECK),
                                            BtnVariant::Primary,
                                            true,
                                            move || {
                                                store.save_router_script();
                                            },
                                        )
                                    },
                                ))
                                .child(action_btn(
                                    SharedString::from("Edit in Profile YAML"),
                                    None,
                                    BtnVariant::Outline,
                                    true,
                                    move || store.active_tab.set(NavTab::Profiles),
                                )),
                        ),
                )
                .child(dynamic(move || {
                    store.router_script_resolved_path.get().map(|path| {
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded_lg()
                            .bg(move || token_color("surface-subtle"))
                            .child(
                                text(SharedString::from(path.display().to_string()))
                                    .text_size(px(11.5))
                                    .font_family(move || mono_family())
                                    .truncate()
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                text("Auto-reloads on save while running")
                                    .text_size(px(11.0))
                                    .whitespace_nowrap()
                                    .text_color(move || theme().muted_foreground),
                            )
                    })
                }))
                .child(dynamic(move || {
                    let is_warning = store.router_script_resolved_path.get().is_some();
                    store.router_script_error.get().map(|err| {
                        view()
                            .p(px(9.0))
                            .rounded_lg()
                            .bg(move || {
                                if is_warning {
                                    token_color("warning-soft")
                                } else {
                                    token_color("danger-soft")
                                }
                            })
                            .child(
                                text(SharedString::from(err))
                                    .text_size(px(11.5))
                                    .font_family(move || mono_family())
                                    .text_color(move || {
                                        if is_warning {
                                            token_color("warning")
                                        } else {
                                            token_color("danger")
                                        }
                                    }),
                            )
                    })
                }))
                .child(
                    view()
                        .w_full()
                        .h(move || {
                            if store.router_script_resolved_path.get().is_some() {
                                Length::from(px(320.0))
                            } else {
                                Length::from(px(210.0))
                            }
                        })
                        .rounded_lg()
                        .overflow_hidden()
                        .border_1()
                        .border_color(move || theme().border)
                        .child(
                            editor()
                                .test_id("rules-lua-editor")
                                .size_full()
                                .value(move || {
                                    if store.router_script_resolved_path.get().is_some() {
                                        return Some(store.router_script_draft.get());
                                    }
                                    let sum = store.parsed_summary.get();
                                    Some(SharedString::from(
                                        sum.router_lua
                                            .or_else(|| {
                                                sum.router_path
                                                    .map(|p| format!("-- External Lua file: {p}"))
                                            })
                                            .unwrap_or_else(|| {
                                                format!(
                                                    "-- No inline Lua script configured.\n-- All requests route through default-outbound: \"{}\"",
                                                    sum.default_outbound
                                                )
                                            }),
                                    ))
                                })
                                .placeholder(move || {
                                    if store.router_script_resolved_path.get().is_some() {
                                        Some(SharedString::from(
                                            "return function(ctx)\n  return \"select\"\nend",
                                        ))
                                    } else {
                                        None
                                    }
                                })
                                .language(Some(SharedString::from("lua")))
                                .read_only(move || {
                                    store.router_script_resolved_path.get().is_none()
                                })
                                .line_numbers(true)
                                .folding(true)
                                .font_size(px(12.5))
                                .line_height(px(19.0))
                                .on_change(move |next: &SharedString| {
                                    store.update_router_script_draft(next.clone());
                                }),
                        ),
                ),
        )
        // 2. Router Databases (`custom` live rule lists + `country` / `geosite`)
        .child(section_heading("ROUTER DATABASES & LIVE CUSTOM LISTS", None))
        .child(dynamic(move || {
            let dbs = store.parsed_summary.get().databases;
            let live_rules = store.custom_db_rules.get();

            if dbs.is_empty() {
                return vec![
                    surface_card()
                        .p(px(14.0))
                        .child(
                            text("No router databases (GeoIP / GeoSite / Custom) configured in this profile.")
                                .text_size(px(12.5))
                                .text_color(move || theme().muted_foreground),
                        )
                        .into_element(),
                ];
            }

            dbs.into_iter()
                .map(|db| {
                    let is_custom = db.kind == "custom";
                    let db_tag = db.tag.clone();
                    let db_tag_refresh = db.tag.clone();
                    let db_tag_add = db.tag.clone();
                    let lists = live_rules.get(&db_tag).cloned().unwrap_or_default();

                    surface_card()
                        .p(px(15.0))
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
                                        .gap(px(8.0))
                                        .child(
                                            text(SharedString::from(db.tag.clone()))
                                                .text_size(px(14.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(move || theme().foreground),
                                        )
                                        .child(pill_badge(
                                            SharedString::from(db.kind.to_uppercase()),
                                            if is_custom {
                                                BadgeTone::Success
                                            } else {
                                                BadgeTone::Neutral
                                            },
                                        ))
                                        .child(
                                            text(SharedString::from(db.path))
                                                .text_size(px(11.5))
                                                .font_family(move || mono_family())
                                                .text_color(move || theme().muted_foreground),
                                        ),
                                )
                                .when(is_custom, |v| {
                                    v.child(action_btn(
                                        SharedString::from("Load Live Rules"),
                                        Some(icons::ICON_REFRESH),
                                        BtnVariant::Secondary,
                                        true,
                                        move || store.refresh_custom_db(db_tag_refresh.clone()),
                                    ))
                                }),
                        )
                        .when(is_custom, |card| {
                            card.child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        styled_input(new_list_name, "List (e.g. direct)", false, true)
                                            .w(px(150.0)),
                                    )
                                    .child(
                                        styled_input(
                                            new_rule_expr,
                                            "domain:example.org or ip:192.0.2.0/24",
                                            false,
                                            true,
                                        )
                                        .flex_1(),
                                    )
                                    .child(action_btn(
                                        SharedString::from("Add Rule"),
                                        Some(icons::ICON_PLUS),
                                        BtnVariant::Primary,
                                        true,
                                        move || {
                                            let rule_val = new_rule_expr.get_untracked();
                                            store.add_custom_rule(
                                                db_tag_add.clone(),
                                                new_list_name.get_untracked(),
                                                rule_val,
                                            );
                                            new_rule_expr.set(String::new());
                                        },
                                    )),
                            )
                            .children(lists.into_iter().map(|lst| {
                                let list_name = lst.name.clone();
                                let db_for_list = db_tag.clone();
                                view()
                                    .flex_col()
                                    .p(px(10.0))
                                    .gap(px(6.0))
                                    .rounded_lg()
                                    .bg(move || token_color("surface-subtle"))
                                    .child(
                                        text(SharedString::from(format!(
                                            "List '{}' ({} rules)",
                                            lst.name,
                                            lst.rules.len()
                                        )))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().foreground),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .flex_wrap()
                                            .gap(px(6.0))
                                            .children(lst.rules.into_iter().map(|r| {
                                                let d_tag = db_for_list.clone();
                                                let l_name = list_name.clone();
                                                let r_str = r.clone();
                                                button()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .px(px(8.0))
                                                    .py(px(3.5))
                                                    .rounded_md()
                                                    .cursor_pointer()
                                                    .bg(move || theme().card)
                                                    .border_1()
                                                    .border_color(move || theme().border)
                                                    .hover(|s| {
                                                        s.bg(move || token_color("danger-soft"))
                                                    })
                                                    .on_press(move || {
                                                        store.delete_custom_rule(
                                                            d_tag.clone(),
                                                            l_name.clone(),
                                                            r_str.clone(),
                                                        );
                                                    })
                                                    .child(
                                                        text(SharedString::from(format!("{r}  ×")))
                                                            .text_size(px(11.0))
                                                            .font_family(move || mono_family())
                                                            .text_color(move || theme().foreground),
                                                    )
                                            })),
                                    )
                            }))
                        })
                        .into_element()
                })
                .collect::<Vec<_>>()
        }))
        // 3. DNS Servers
        .child(section_heading("DNS SERVERS & FAKE-IP RESOLVERS", None))
        .child(dynamic(move || {
            let dns_list = store.parsed_summary.get().dns_servers;
            if dns_list.is_empty() {
                return surface_card()
                    .p(px(14.0))
                    .child(
                        text("Using default system DNS (no explicit 'dns:' resolvers configured).")
                            .text_size(px(12.5))
                            .text_color(move || theme().muted_foreground),
                    )
                    .into_element();
            }

            view()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .children(dns_list.into_iter().map(|d| {
                    surface_card()
                        .w(px(280.0))
                        .p(px(13.0))
                        .gap(px(5.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    text(SharedString::from(d.tag))
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(pill_badge(
                                    SharedString::from(d.kind.to_uppercase()),
                                    BadgeTone::Primary,
                                )),
                        )
                        .child(
                            text(SharedString::from(d.detail))
                                .text_size(px(11.5))
                                .font_family(move || mono_family())
                                .truncate()
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            text(SharedString::from(format!("Bind: {}", d.bind_addr)))
                                .text_size(px(11.0))
                                .font_family(move || mono_family())
                                .text_color(move || theme().muted_foreground),
                        )
                }))
                .into_element()
        }))
}

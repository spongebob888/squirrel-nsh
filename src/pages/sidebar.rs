use nsh_base::{button, theme};
use nsh_core::prelude::*;

use crate::{
    models::{EnginePhase, NavTab, OutboundMode, format_rate},
    store::use_store,
    ui::{
        BadgeTone, charts::throughput_canvas, icons, mono_family, pill_badge, segmented_pills,
        surge_switch, token_color,
    },
};

/// Surge-style left sidebar: profile badge, live throughput sparkline, 3-way outbound mode,
/// quick switches, grouped navigation items with live counts, and theme/version footer.
pub fn surge_sidebar() -> impl IntoElement {
    let store = use_store();

    view()
        .w(px(244.0))
        .h_full()
        .flex_shrink_0()
        .flex_col()
        .bg(move || theme().sidebar)
        .border_r_1()
        .border_r_color(move || theme().sidebar_border)
        .p(px(12.0))
        .gap(px(10.0))
        // 1. Top Brand + Active Profile Card
        .child(
            button()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .p(px(9.0))
                .rounded_xl()
                .cursor_pointer()
                .bg(move || theme().card)
                .border_1()
                .border_color(move || theme().sidebar_border)
                .hover(|s| s.bg(move || theme().sidebar_accent))
                .on_press(move || store.active_tab.set(NavTab::Profiles))
                .child(
                    view()
                        .size(px(32.0))
                        .rounded_lg()
                        .items_center()
                        .justify_center()
                        .bg(move || theme().primary)
                        .child(
                            icons::icon(icons::ICON_SHIELD, 17.0)
                                .text_color(move || theme().primary_foreground),
                        ),
                )
                .child(
                    view()
                        .flex_1()
                        .flex_col()
                        .overflow_hidden()
                        .gap(px(1.5))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    text("Squirrel")
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().sidebar_foreground),
                                )
                                .child(
                                    view()
                                        .size(px(7.0))
                                        .rounded_full()
                                        .bg(move || match store.phase.get() {
                                            EnginePhase::Running => token_color("success"),
                                            EnginePhase::Starting | EnginePhase::Stopping => {
                                                token_color("warning")
                                            }
                                            EnginePhase::Error(_) => token_color("danger"),
                                            EnginePhase::Stopped => theme().muted_foreground,
                                        }),
                                ),
                        )
                        .child(
                            text(move || {
                                let p = store.active_profile();
                                if store.yaml_dirty.get() {
                                    SharedString::from(format!("{} *", p.name))
                                } else {
                                    SharedString::from(p.name)
                                }
                            })
                            .text_size(px(11.5))
                            .truncate()
                            .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        // 2. Surge Live Throughput Monitor + Sparkline
        .child(
            view()
                .flex_col()
                .p(px(10.0))
                .gap(px(6.0))
                .rounded_xl()
                .bg(move || theme().card)
                .border_1()
                .border_color(move || theme().sidebar_border)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    view()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .bg(move || token_color("upload")),
                                )
                                .child(
                                    text("UPLOAD")
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .letter_spacing(px(0.4))
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(
                            text(move || {
                                SharedString::from(format_rate(store.snapshot.get().upload_bps))
                            })
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_family(move || mono_family())
                            .tabular_nums()
                            .text_color(move || theme().foreground),
                        ),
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
                                .gap(px(5.0))
                                .child(
                                    view()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .bg(move || token_color("download")),
                                )
                                .child(
                                    text("DOWNLOAD")
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .letter_spacing(px(0.4))
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(
                            text(move || {
                                SharedString::from(format_rate(store.snapshot.get().download_bps))
                            })
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_family(move || mono_family())
                            .tabular_nums()
                            .text_color(move || token_color("download")),
                        ),
                )
                .child(throughput_canvas(store.history, 42.0, false)),
        )
        // 3. Surge 3-Way Outbound Mode Segmented Bar
        .child(segmented_pills(
            vec![
                (OutboundMode::Direct, "Direct"),
                (OutboundMode::GlobalProxy, "Proxy"),
                (OutboundMode::RuleBased, "Rule"),
            ],
            move || store.outbound_mode.get(),
            move |mode| store.set_outbound_mode(mode),
        ))
        // 4. Surge Quick Engine & Port Card
        .child(
            view()
                .flex_col()
                .px(px(11.0))
                .py(px(9.0))
                .gap(px(7.0))
                .rounded_xl()
                .bg(move || theme().card)
                .border_1()
                .border_color(move || theme().sidebar_border)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            view()
                                .flex_col()
                                .child(
                                    text(move || {
                                        SharedString::from(store.backend_mode.get().label())
                                    })
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().foreground),
                                )
                                .child(
                                    text(move || store.phase.get().status_text())
                                        .text_size(px(10.5))
                                        .text_color(move || match store.phase.get() {
                                            EnginePhase::Running => token_color("success"),
                                            EnginePhase::Error(_) => token_color("danger"),
                                            _ => theme().muted_foreground,
                                        }),
                                ),
                        )
                        .child(surge_switch(
                            move || store.phase.get().is_running(),
                            move || store.phase.get().is_busy(),
                            "Toggle ShadowQUIC Engine",
                            move || store.toggle_engine(),
                        )),
                )
                .child(
                    view()
                        .h(px(1.0))
                        .w_full()
                        .bg(move || theme().border),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(move || {
                                let sum = store.parsed_summary.get();
                                if let Some(first) = sum.inbounds.first() {
                                    SharedString::from(format!(
                                        "{}: {}",
                                        first.kind.to_uppercase(),
                                        first.bind_or_detail
                                    ))
                                } else {
                                    SharedString::from("No inbound listener")
                                }
                            })
                            .text_size(px(10.5))
                            .font_family(move || mono_family())
                            .truncate()
                            .text_color(move || theme().muted_foreground),
                        )
                        .child(when(
                            move || store.parsed_summary.get().has_tun,
                            move || pill_badge(SharedString::from("TUN"), BadgeTone::Primary),
                        )),
                ),
        )
        // 5. Scrollable Categorized Navigation
        .child(
            scroll()
                .flex_1()
                .child(
                    view()
                        .flex_col()
                        .gap(px(2.5))
                        .child(nav_group_label("MAIN"))
                        .child(nav_row_plain(NavTab::Activity, icons::ICON_ACTIVITY))
                        .child(nav_row(
                            NavTab::Connections,
                            icons::ICON_CONNECTIONS,
                            Some(move || {
                                let n = store.snapshot.get().connections.len();
                                if n > 0 {
                                    Some(SharedString::from(n.to_string()))
                                } else {
                                    None
                                }
                            }),
                        ))
                        .child(nav_row(
                            NavTab::Requests,
                            icons::ICON_REQUESTS,
                            Some(move || {
                                let n = store.logs.get().len();
                                if n > 0 {
                                    Some(SharedString::from(n.to_string()))
                                } else {
                                    None
                                }
                            }),
                        ))
                        .child(nav_group_label("CONFIGURATION"))
                        .child(nav_row_plain(NavTab::Policy, icons::ICON_POLICY))
                        .child(nav_row_plain(NavTab::Rules, icons::ICON_RULES))
                        .child(nav_row_plain(NavTab::Profiles, icons::ICON_PROFILES))
                        .child(nav_group_label("SYSTEM"))
                        .child(nav_row_plain(NavTab::Tools, icons::ICON_TOOLS)),
                ),
        )
        // 6. Footer Bar: Appearance Cycle + Core Version
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .pt(px(6.0))
                .border_t_1()
                .border_t_color(move || theme().sidebar_border)
                .child(
                    text("ShadowQUIC 0.4.16")
                        .text_size(px(11.0))
                        .font_family(move || mono_family())
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    button()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded_md()
                        .cursor_pointer()
                        .bg(move || theme().card)
                        .border_1()
                        .border_color(move || theme().sidebar_border)
                        .hover(|s| s.bg(move || theme().sidebar_accent))
                        .on_press(move || store.cycle_appearance())
                        .child(
                            icons::icon(icons::ICON_SUN_MOON, 12.5)
                                .text_color(move || theme().sidebar_foreground),
                        )
                        .child(
                            text(move || SharedString::from(store.appearance.get().label()))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().sidebar_foreground),
                        ),
                ),
        )
}

fn nav_group_label(label: &'static str) -> View {
    view()
        .px(px(8.0))
        .pt(px(8.0))
        .pb(px(3.0))
        .child(
            text(label)
                .text_size(px(10.0))
                .font_weight(FontWeight::BOLD)
                .letter_spacing(px(0.7))
                .text_color(move || theme().muted_foreground),
        )
}

fn nav_row_plain(tab: NavTab, svg_icon: &'static str) -> impl IntoElement {
    nav_row(tab, svg_icon, None::<fn() -> Option<SharedString>>)
}

fn nav_row(
    tab: NavTab,
    svg_icon: &'static str,
    badge_fn: Option<impl Fn() -> Option<SharedString> + Copy + 'static>,
) -> impl IntoElement {
    let store = use_store();
    let is_active = move || store.active_tab.get() == tab;

    button()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(10.0))
        .py(px(7.0))
        .rounded_lg()
        .cursor_pointer()
        .bg(move || {
            if is_active() {
                theme().sidebar_accent
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(move |s| {
            s.bg(move || {
                if is_active() {
                    theme().sidebar_accent
                } else {
                    theme().card.opacity(0.65)
                }
            })
        })
        .on_press(move || store.active_tab.set(tab))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .child(icons::icon(svg_icon, 15.0).text_color(move || {
                    if is_active() {
                        theme().primary
                    } else {
                        theme().muted_foreground
                    }
                }))
                .child(
                    text(tab.title())
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            if is_active() {
                                theme().sidebar_accent_foreground
                            } else {
                                theme().sidebar_foreground
                            }
                        }),
                ),
        )
        .when_some(badge_fn, |b, f| {
            b.child(dynamic(move || {
                f().map(|count| pill_badge(count, BadgeTone::Neutral))
            }))
        })
}

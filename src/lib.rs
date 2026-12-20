pub mod admin;
pub mod api;
pub mod engine;
pub mod models;
pub mod pages;
pub mod profiles;
pub mod store;
pub mod tun_route;
pub mod ui;
pub mod wintun_bundle;

use std::path::PathBuf;

use nsh_base::theme;
use nsh_core::element::desktop::window;
use nsh_core::prelude::*;

use crate::{
    models::NavTab,
    pages::{
        activity::activity_page, connections::connections_page, policy::policy_page,
        profiles::profiles_page, requests::requests_page, rules::rules_page, sidebar::surge_sidebar,
        tools::tools_page,
    },
    store::{AppStore, NoticeTone, use_store},
    ui::{BtnVariant, action_btn, icon_btn, icons, token_color},
};

/// Embedded Surge-inspired design tokens (`theme.json`).
pub const THEME_JSON: &str = include_str!("../theme.json");

/// Exports root component for NSH hosts and CLI runners.
#[native_module("app/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// Root component of Squirrel NSH (declares the main desktop `<Window>` on macOS/Windows/Linux,
/// and mounts directly on mobile, web, TUI, and headless test surfaces).
#[component]
pub fn App() -> impl IntoElement {
    // Ensure embedded ShadowQUIC and installed OS TUN routes are torn down when the
    // desktop window closes (important on Windows where `nsh_platform_windows::run_app`
    // terminates via `std::process::exit` right after stopping the NSH engine).
    cleanup(|| {
        let _ = std::thread::Builder::new()
            .name("squirrel-exit-cleanup".to_owned())
            .spawn(|| {
                let _ = crate::engine::stop_embedded_core();
            })
            .and_then(|handle| handle.join().map_err(|_| std::io::Error::other("join")));
    });

    window()
        .id("main")
        .title("Squirrel — ShadowQUIC".to_owned())
        .default_size(size(px(1160.0), px(760.0)))
        .content(|| app_shell(None))
}

/// Builds the Surge-style application shell (accepts an optional storage root for isolated tests).
pub fn app_shell(custom_storage_root: Option<PathBuf>) -> impl IntoElement {
    app_shell_with_init(custom_storage_root, |_| {})
}

/// Builds the Surge-style application shell and invokes `on_init` with the created `AppStore`.
pub fn app_shell_with_init(
    custom_storage_root: Option<PathBuf>,
    on_init: impl FnOnce(AppStore),
) -> impl IntoElement {
    let store = AppStore::new(custom_storage_root);
    on_init(store);
    provide_context(store);

    view()
        .size_full()
        .flex_row()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        // Left Surge Sidebar
        .child(surge_sidebar())
        // Right Content Workspace
        .child(
            view()
                .flex_1()
                .h_full()
                .flex_col()
                .overflow_hidden()
                .child(top_workspace_header())
                .child(notice_strip())
                .child(
                    scroll().flex_1().child(
                        view()
                            .w_full()
                            .p(px(20.0))
                            .child(dynamic(move || match store.active_tab.get() {
                                NavTab::Activity => activity_page().into_element(),
                                NavTab::Connections => connections_page().into_element(),
                                NavTab::Requests => requests_page().into_element(),
                                NavTab::Policy => policy_page().into_element(),
                                NavTab::Rules => rules_page().into_element(),
                                NavTab::Profiles => profiles_page().into_element(),
                                NavTab::Tools => tools_page().into_element(),
                            })),
                    ),
                ),
        )
}

/// Surge-style top workspace toolbar showing current section icon/title and quick actions.
fn top_workspace_header() -> impl IntoElement {
    let store = use_store();

    view()
        .w_full()
        .px(px(20.0))
        .py(px(11.0))
        .flex_row()
        .items_center()
        .justify_between()
        .bg(move || theme().card)
        .border_b_1()
        .border_b_color(move || theme().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .child(dynamic(move || {
                    let svg_str = match store.active_tab.get() {
                        NavTab::Activity => icons::ICON_ACTIVITY,
                        NavTab::Connections => icons::ICON_CONNECTIONS,
                        NavTab::Requests => icons::ICON_REQUESTS,
                        NavTab::Policy => icons::ICON_POLICY,
                        NavTab::Rules => icons::ICON_RULES,
                        NavTab::Profiles => icons::ICON_PROFILES,
                        NavTab::Tools => icons::ICON_TOOLS,
                    };
                    icons::icon(svg_str, 16.0).text_color(move || theme().primary)
                }))
                .child(
                    text(move || SharedString::from(store.active_tab.get().title()))
                        .text_size(px(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().foreground),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(icon_btn(
                    icons::ICON_BOLT,
                    "Latency Test",
                    BtnVariant::Secondary,
                    true,
                    move || store.probe_all_outbounds(),
                ))
                .child(
                    when(
                        move || store.phase.get().is_running(),
                        move || {
                            action_btn(
                                SharedString::from("Stop"),
                                Some(icons::ICON_STOP),
                                BtnVariant::Destructive,
                                true,
                                move || store.toggle_engine(),
                            )
                        },
                    )
                    .otherwise(move || {
                        action_btn(
                            SharedString::from("Start"),
                            Some(icons::ICON_PLAY),
                            BtnVariant::Primary,
                            true,
                            move || store.toggle_engine(),
                        )
                    }),
                ),
        )
}

/// Dismissible Surge status banner shown under the header when an operation reports feedback.
fn notice_strip() -> impl IntoElement {
    let store = use_store();

    dynamic(move || {
        let banner = store.notice.get()?;
        let tone = banner.tone;

        Some(
            view()
                .w_full()
                .px(px(20.0))
                .py(px(7.0))
                .flex_row()
                .items_center()
                .justify_between()
                .bg(move || match tone {
                    NoticeTone::Info => token_color("info-soft"),
                    NoticeTone::Success => token_color("success-soft"),
                    NoticeTone::Warning => token_color("warning-soft"),
                    NoticeTone::Danger => token_color("danger-soft"),
                })
                .border_b_1()
                .border_b_color(move || theme().border)
                .child(
                    text(SharedString::from(banner.message))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || match tone {
                            NoticeTone::Info => token_color("info"),
                            NoticeTone::Success => token_color("success"),
                            NoticeTone::Warning => token_color("warning"),
                            NoticeTone::Danger => token_color("danger"),
                        }),
                )
                .child(icon_btn(
                    icons::ICON_X,
                    "Dismiss",
                    BtnVariant::Ghost,
                    true,
                    move || store.dismiss_notice(),
                )),
        )
    })
}

/// Builds the standalone NSH `Root` configured with Squirrel's Surge theme tokens.
pub fn app_root() -> nsh_engine::Root {
    let tokens = nsh_base::tokens_of(Some(THEME_JSON)).expect("valid theme.json");
    nsh_engine::Root::of::<App>()
        .app_id("dev.squirrel.nsh")
        .tokens(tokens)
}

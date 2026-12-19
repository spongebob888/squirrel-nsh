use nsh_base::{button, editor, theme};
use nsh_core::prelude::*;

use crate::{
    models::BackendMode,
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, action_btn, icon_btn, icons, mono_family, pill_badge, styled_input,
        surface_card, token_color,
    },
};

/// Surge Profiles & Built-In Syntax-Highlighted YAML Editor:
/// - Profile switcher rail with template creation (`Mixed`, `TUN`, `Direct`), Duplicate, Import, Export, Delete
/// - Rename & HTTP/HTTPS Subscription URL sync
/// - Syntax-highlighted `nsh_base::editor` YAML code editor with live validation status, `Validate`, `Save`, and `Save & Reload`
pub fn profiles_page() -> impl IntoElement {
    let store = use_store();
    let initial = store.active_profile();
    let rename_input = signal(initial.name);
    let sub_url_input = signal(initial.source_url);

    // Keep rename & subscription URL inputs synchronized whenever selected profile changes
    effect(move || {
        let p = store.active_profile();
        rename_input.set(p.name);
        sub_url_input.set(p.source_url);
    });

    view()
        .flex_col()
        .gap(px(14.0))
        // 1. Saved Profiles Switcher + Template Creation Toolbar
        .child(
            surface_card()
                .p(px(14.0))
                .gap(px(12.0))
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
                                .gap(px(7.0))
                                .child(
                                    icons::icon(icons::ICON_PROFILES, 14.5)
                                        .text_color(move || theme().primary),
                                )
                                .child(
                                    text("Profiles")
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(action_btn(
                                    SharedString::from("Mixed"),
                                    Some(icons::ICON_PLUS),
                                    BtnVariant::Secondary,
                                    true,
                                    move || store.create_profile("Mixed + Rules", "mixed"),
                                ))
                                .child(action_btn(
                                    SharedString::from("TUN"),
                                    Some(icons::ICON_PLUS),
                                    BtnVariant::Secondary,
                                    true,
                                    move || store.create_profile("TUN + FakeIP", "tun"),
                                ))
                                .child(
                                    action_btn(
                                        SharedString::from("Direct"),
                                        Some(icons::ICON_PLUS),
                                        BtnVariant::Secondary,
                                        true,
                                        move || store.create_profile("Direct Test", "direct"),
                                    )
                                    .test_id("create-direct-profile"),
                                )
                                .child(icon_btn(
                                    icons::ICON_COPY,
                                    "Duplicate",
                                    BtnVariant::Outline,
                                    true,
                                    move || store.duplicate_active_profile(),
                                ))
                                .child(icon_btn(
                                    icons::ICON_UPLOAD,
                                    "Import File",
                                    BtnVariant::Outline,
                                    true,
                                    move || store.import_yaml_file(),
                                ))
                                .child(icon_btn(
                                    icons::ICON_DOWNLOAD,
                                    "Export",
                                    BtnVariant::Outline,
                                    true,
                                    move || store.export_yaml_file(),
                                ))
                                .child(icon_btn(
                                    icons::ICON_TRASH,
                                    "Delete",
                                    BtnVariant::Destructive,
                                    true,
                                    move || store.delete_active_profile(),
                                )),
                        ),
                )
                // Profile Pill Cards
                .child(dynamic(move || {
                    let idx = store.profile_index.get();
                    let selected_id = idx.selected_id.clone();

                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .children(idx.profiles.into_iter().map(|prof| {
                            let is_sel = prof.id == selected_id;
                            let pid = prof.id.clone();

                            button()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(12.0))
                                .py(px(8.0))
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
                                .on_press(move || store.select_profile(&pid))
                                .child(
                                    view()
                                        .size(px(7.0))
                                        .rounded_full()
                                        .bg(move || {
                                            if is_sel {
                                                theme().primary
                                            } else {
                                                theme().muted_foreground.opacity(0.4)
                                            }
                                        }),
                                )
                                .child(
                                    text(SharedString::from(prof.name))
                                        .text_size(px(12.5))
                                        .font_weight(if is_sel {
                                            FontWeight::BOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(move || theme().foreground),
                                )
                        }))
                })),
        )
        // 2. Rename & Remote Subscription URL Card
        .child(
            surface_card()
                .p(px(12.0))
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            icons::icon(icons::ICON_PENCIL, 14.0)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            styled_input(rename_input, "Name", false, false).w(px(190.0)),
                        )
                        .child(icon_btn(
                            icons::ICON_CHECK,
                            "Rename",
                            BtnVariant::Outline,
                            true,
                            move || store.rename_active_profile(&rename_input.get_untracked()),
                        )),
                )
                .child(
                    view()
                        .flex_1()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            icons::icon(icons::ICON_LINK, 14.0)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            styled_input(
                                sub_url_input,
                                "https://…/profile.yaml",
                                false,
                                true,
                            )
                            .flex_1(),
                        )
                        .child(icon_btn(
                            icons::ICON_DOWNLOAD,
                            "Download YAML",
                            BtnVariant::Secondary,
                            true,
                            move || store.download_profile_url(sub_url_input.get_untracked()),
                        )),
                ),
        )
        // 3. Syntax-Highlighted YAML Editor Card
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
                                .gap(px(8.0))
                                .child(
                                    icons::icon(icons::ICON_CODE, 14.5)
                                        .text_color(move || theme().primary),
                                )
                                .child(
                                    text("YAML")
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(dynamic(move || {
                                    if store.parsed_summary.get().valid {
                                        pill_badge(
                                            SharedString::from("VALID"),
                                            BadgeTone::Success,
                                        )
                                    } else {
                                        pill_badge(
                                            SharedString::from("INVALID"),
                                            BadgeTone::Danger,
                                        )
                                    }
                                }))
                                .child(when(
                                    move || store.yaml_dirty.get(),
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
                                .gap(px(6.0))
                                .child(icon_btn(
                                    icons::ICON_CHECK,
                                    "Validate",
                                    BtnVariant::Outline,
                                    true,
                                    move || {
                                        store.validate_draft();
                                    },
                                ))
                                .child(icon_btn(
                                    icons::ICON_SAVE,
                                    "Save Profile",
                                    BtnVariant::Primary,
                                    true,
                                    move || {
                                        store.save_draft();
                                    },
                                ))
                                .child(when(
                                    move || {
                                        store.phase.get().is_running()
                                            && store.backend_mode.get() == BackendMode::Embedded
                                    },
                                    move || {
                                        icon_btn(
                                            icons::ICON_REFRESH,
                                            "Save & Reload Core",
                                            BtnVariant::Secondary,
                                            true,
                                            move || store.reload_engine(),
                                        )
                                    },
                                )),
                        ),
                )
                .child(dynamic(move || {
                    store.parsed_summary.get().error.map(|err| {
                        view()
                            .p(px(9.0))
                            .rounded_lg()
                            .bg(move || token_color("danger-soft"))
                            .child(
                                text(SharedString::from(err))
                                    .text_size(px(11.5))
                                    .font_family(move || mono_family())
                                    .text_color(move || token_color("danger")),
                            )
                    })
                }))
                .child(
                    view()
                        .w_full()
                        .h(px(410.0))
                        .rounded_lg()
                        .overflow_hidden()
                        .border_1()
                        .border_color(move || theme().border)
                        .child(
                            editor()
                                .test_id("profile-yaml-editor")
                                .size_full()
                                .value(move || Some(store.yaml_draft.get()))
                                .language(Some(SharedString::from("yaml")))
                                .line_numbers(true)
                                .folding(true)
                                .font_size(px(12.5))
                                .line_height(px(19.0))
                                .on_change(move |next: &SharedString| {
                                    store.update_yaml_draft(next.clone());
                                }),
                        ),
                ),
        )
}

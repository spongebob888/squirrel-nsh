use nsh_base::{button, theme};
use nsh_core::prelude::*;

use crate::{
    models::LogRecord,
    store::use_store,
    ui::{
        BadgeTone, BtnVariant, icon_btn, icons, mono_family, pill_badge, segmented_pills,
        styled_input, surface_card, token_color,
    },
};

/// Surge Requests & Structured Trace Stream (`/api/v1/logs` WebSocket):
/// level filter, text/req_id search, pause/resume snapshot, JSONL export, and event inspector.
pub fn requests_page() -> impl IntoElement {
    let store = use_store();

    view()
        .flex_col()
        .gap(px(14.0))
        // 1. Controls Toolbar
        .child(
            surface_card()
                .p(px(12.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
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
                                        store.log_filter_query,
                                        "Search…",
                                        false,
                                        false,
                                    )
                                    .w(px(240.0)),
                                ),
                        )
                        .child(
                            view().w(px(310.0)).child(segmented_pills(
                                vec![
                                    ("ALL", "All"),
                                    ("ERROR", "Err"),
                                    ("WARN", "Warn"),
                                    ("INFO", "Info"),
                                    ("DEBUG", "Dbg"),
                                    ("TRACE", "Trace"),
                                ],
                                move || match store.log_filter_level.get().as_str() {
                                    "ERROR" => "ERROR",
                                    "WARN" => "WARN",
                                    "INFO" => "INFO",
                                    "DEBUG" => "DEBUG",
                                    "TRACE" => "TRACE",
                                    _ => "ALL",
                                },
                                move |lvl| store.log_filter_level.set(lvl.to_owned()),
                            )),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(when(
                            move || store.paused_logs_snapshot.get().is_some(),
                            move || pill_badge(SharedString::from("PAUSED"), BadgeTone::Warning),
                        ))
                        .child(
                            when(
                                move || store.paused_logs_snapshot.get().is_some(),
                                move || {
                                    icon_btn(
                                        icons::ICON_PLAY,
                                        "Resume",
                                        BtnVariant::Secondary,
                                        true,
                                        move || store.toggle_logs_pause(),
                                    )
                                },
                            )
                            .otherwise(move || {
                                icon_btn(
                                    icons::ICON_PAUSE,
                                    "Pause",
                                    BtnVariant::Secondary,
                                    true,
                                    move || store.toggle_logs_pause(),
                                )
                            }),
                        )
                        .child(icon_btn(
                            icons::ICON_TRASH,
                            "Clear Logs",
                            BtnVariant::Outline,
                            true,
                            move || store.clear_logs(),
                        ))
                        .child(icon_btn(
                            icons::ICON_DOWNLOAD,
                            "Export JSONL",
                            BtnVariant::Outline,
                            true,
                            move || store.export_logs_jsonl(),
                        )),
                ),
        )
        // 2. Stream Rows + Inspector
        .child(
            view()
                .flex_row()
                .items_start()
                .gap(px(14.0))
                .child(
                    surface_card()
                        .flex_1()
                        .overflow_hidden()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(14.0))
                                .py(px(8.0))
                                .bg(move || token_color("surface-subtle"))
                                .border_b_1()
                                .border_b_color(move || theme().border)
                                .child(
                                    icons::icon(icons::ICON_REQUESTS, 12.5)
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(
                                    text("EVENTS")
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::BOLD)
                                        .letter_spacing(px(0.5))
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(dynamic(move || {
                            let source = store
                                .paused_logs_snapshot
                                .get()
                                .unwrap_or_else(|| store.logs.get());
                            let level_filter = store.log_filter_level.get();
                            let query = store.log_filter_query.get().to_lowercase();
                            let sel_seq = store.selected_log_seq.get();

                            let filtered: Vec<LogRecord> = source
                                .into_iter()
                                .rev()
                                .filter(|r| {
                                    if level_filter != "ALL"
                                        && !r.level.eq_ignore_ascii_case(&level_filter)
                                    {
                                        return false;
                                    }
                                    if query.is_empty() {
                                        return true;
                                    }
                                    let hay = format!(
                                        "{} {} {} {}",
                                        r.message,
                                        r.event,
                                        r.target,
                                        r.req_id.as_deref().unwrap_or("")
                                    )
                                    .to_lowercase();
                                    hay.contains(&query)
                                })
                                .take(150)
                                .collect();

                            if filtered.is_empty() {
                                return vec![
                                    view()
                                        .p(px(24.0))
                                        .items_center()
                                        .child(
                                            text("No events")
                                                .text_size(px(12.5))
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .into_element(),
                                ];
                            }

                            filtered
                                .into_iter()
                                .map(|rec| {
                                    let seq = rec.seq;
                                    let is_sel = sel_seq == Some(seq);
                                    let tone = match rec.level.as_str() {
                                        "ERROR" => BadgeTone::Danger,
                                        "WARN" => BadgeTone::Warning,
                                        "INFO" => BadgeTone::Primary,
                                        _ => BadgeTone::Neutral,
                                    };

                                    button()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .px(px(12.0))
                                        .py(px(7.0))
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
                                        .on_press(move || store.selected_log_seq.set(Some(seq)))
                                        .child(
                                            text(SharedString::from(rec.timestamp))
                                                .w(px(76.0))
                                                .text_size(px(11.0))
                                                .font_family(move || mono_family())
                                                .tabular_nums()
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .child(
                                            view()
                                                .w(px(54.0))
                                                .child(pill_badge(SharedString::from(rec.level), tone)),
                                        )
                                        .when_some(rec.req_id, |b, rid| {
                                            b.child(pill_badge(
                                                SharedString::from(format!("#{rid}")),
                                                BadgeTone::Udp,
                                            ))
                                        })
                                        .child(
                                            text(SharedString::from(rec.message))
                                                .flex_1()
                                                .text_size(px(11.5))
                                                .font_family(move || mono_family())
                                                .truncate()
                                                .text_color(move || theme().foreground),
                                        )
                                        .into_element()
                                })
                                .collect::<Vec<_>>()
                        })),
                )
                // Event & Span Inspector
                .child(dynamic(move || {
                    let seq = store.selected_log_seq.get()?;
                    let pool = store
                        .paused_logs_snapshot
                        .get()
                        .unwrap_or_else(|| store.logs.get());
                    let rec = pool.into_iter().find(|r| r.seq == seq)?;

                    Some(
                        surface_card()
                            .w(px(300.0))
                            .p(px(14.0))
                            .gap(px(8.0))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        text("Event")
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(move || theme().foreground),
                                    )
                                    .child(icon_btn(
                                        icons::ICON_X,
                                        "Close",
                                        BtnVariant::Ghost,
                                        true,
                                        move || store.selected_log_seq.set(None),
                                    )),
                            )
                            .child(
                                text(SharedString::from(format!(
                                    "{} · {}",
                                    rec.level, rec.target
                                )))
                                .text_size(px(11.5))
                                .font_family(move || mono_family())
                                .text_color(move || theme().primary),
                            )
                            .when(!rec.event.is_empty(), |v| {
                                v.child(
                                    text(SharedString::from(rec.event))
                                        .text_size(px(11.5))
                                        .font_family(move || mono_family())
                                        .text_color(move || theme().muted_foreground),
                                )
                            })
                            .when(!rec.spans_summary.is_empty(), |v| {
                                v.child(
                                    view()
                                        .flex_col()
                                        .gap(px(3.0))
                                        .child(
                                            text("SPANS")
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .child(
                                            text(SharedString::from(rec.spans_summary))
                                                .text_size(px(11.0))
                                                .font_family(move || mono_family())
                                                .selectable(true)
                                                .text_color(move || theme().foreground),
                                        ),
                                )
                            })
                            .child(
                                view()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .child(
                                        text("FIELDS")
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(move || theme().muted_foreground),
                                    )
                                    .child(
                                        view()
                                            .p(px(8.0))
                                            .rounded_lg()
                                            .bg(move || token_color("surface-subtle"))
                                            .child(
                                                text(SharedString::from(rec.raw_fields))
                                                    .text_size(px(11.0))
                                                    .font_family(move || mono_family())
                                                    .selectable(true)
                                                    .text_color(move || theme().foreground),
                                            ),
                                    ),
                            ),
                    )
                })),
        )
}

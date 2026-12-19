use nsh_base::theme;
use nsh_core::{
    canvas::{LineCap, LineJoin},
    prelude::*,
};

use crate::{models::SpeedSample, ui::token_color};

/// Renders Surge's dual-series real-time Upload & Download area/line canvas chart.
/// Responsive to container width via `on_layout` and adaptive to Light/Dark appearance.
pub fn throughput_canvas(
    samples: Signal<Vec<SpeedSample>>,
    height_pt: f32,
    show_grid: bool,
) -> impl IntoElement {
    let box_size = signal(size(px(480.0), px(height_pt)));

    canvas(move || {
        let sz = box_size.get();
        let w = sz.width.0.max(40.0);
        let h = sz.height.0.max(24.0);
        let data = samples.get();

        let t = theme();
        let grid_col = color(t.border);
        let dl_col = color(token_color("download"));
        let ul_col = color(token_color("upload"));

        let mut p = Painter::new();

        if show_grid {
            let mut grid_stroke = grid_col;
            grid_stroke.a *= 0.65;
            p = p.stroke_color(grid_stroke).line_width(1.0);
            for step in 1..4 {
                let y = (h * step as f32) / 4.0;
                p = p.begin_path().move_to(0.0, y).line_to(w, y).stroke();
            }
        }

        if data.len() < 2 {
            return p;
        }

        let max_rate = data
            .iter()
            .fold(1024.0_f64, |acc, s| acc.max(s.download_bps).max(s.upload_bps));
        let top_headroom = (max_rate * 1.15) as f32;
        let pad_top = 6.0_f32;
        let pad_bot = 4.0_f32;
        let usable_h = (h - pad_top - pad_bot).max(8.0);
        let step_x = w / ((data.len() - 1) as f32);

        let y_of = |rate: f64| -> f32 {
            let norm = ((rate as f32) / top_headroom).clamp(0.0, 1.0);
            pad_top + usable_h * (1.0 - norm)
        };

        // Helper to draw filled area + smooth stroke + latest live dot
        let draw_series = |mut painter: Painter,
                           extract: fn(&SpeedSample) -> f64,
                           base_col: Hsla,
                           fill_alpha: f32,
                           stroke_w: f32|
         -> Painter {
            let first_y = y_of(extract(&data[0]));

            // Area fill
            let mut fill_col = base_col;
            fill_col.a *= fill_alpha;
            painter = painter
                .fill_color(fill_col)
                .begin_path()
                .move_to(0.0, h - pad_bot)
                .line_to(0.0, first_y);

            for (i, item) in data.iter().enumerate().skip(1) {
                let x = (i as f32) * step_x;
                let y = y_of(extract(item));
                painter = painter.line_to(x, y);
            }
            painter = painter.line_to(w, h - pad_bot).close_path().fill();

            // Stroke curve
            painter = painter
                .stroke_color(base_col)
                .line_width(stroke_w)
                .line_cap(LineCap::Round)
                .line_join(LineJoin::Round)
                .begin_path()
                .move_to(0.0, first_y);

            for (i, item) in data.iter().enumerate().skip(1) {
                let x = (i as f32) * step_x;
                let y = y_of(extract(item));
                painter = painter.line_to(x, y);
            }
            painter = painter.stroke();

            // Live endpoint dot when active
            if let Some(last) = data.last() {
                let val = extract(last);
                if val > 1.0 {
                    let ly = y_of(val);
                    painter = painter
                        .fill_color(base_col)
                        .begin_path()
                        .arc(w - 2.5, ly, stroke_w * 1.35, 0.0, std::f32::consts::TAU)
                        .fill();
                }
            }
            painter
        };

        // Upload behind Download so Download curve sits crisp in front
        p = draw_series(
            p,
            |s| s.upload_bps,
            ul_col,
            if show_grid { 0.13 } else { 0.10 },
            if show_grid { 1.8 } else { 1.4 },
        );
        p = draw_series(
            p,
            |s| s.download_bps,
            dl_col,
            if show_grid { 0.18 } else { 0.14 },
            if show_grid { 2.1 } else { 1.6 },
        );

        p
    })
    .w_full()
    .h(px(height_pt))
    .on_layout(move |b: &Bounds<Points>| {
        if (b.size.width.0 - box_size.get_untracked().width.0).abs() > 1.0 {
            box_size.set(b.size);
        }
    })
}

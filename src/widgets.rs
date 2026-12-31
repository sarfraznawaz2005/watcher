use crate::theme::{self, Palette};
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{self, Align2, Color32, FontId, Painter, Rect, Response, Sense, Ui, Vec2, WidgetInfo, Role, pos2, vec2};
use std::time::{Duration, SystemTime};

/// Paints one line, shortened with an ellipsis if needed. Returns its width.
pub fn fit(painter: &Painter, x: f32, mid: f32, text: &str, font: FontId, color: Color32, max: f32) -> f32 {
    if max < 8.0 {
        return 0.0;
    }
    let mut job = LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max);
    let g = painter.layout_job(job);
    let w = g.size().x;
    painter.galley(pos2(x, mid - g.size().y / 2.0), g, color);
    w
}

/// Full-width clickable list row.
pub fn row(ui: &mut Ui, p: &Palette, h: f32, selected: bool, name: &str) -> (Rect, Response) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, name));
    if selected || r.hovered() {
        ui.painter().rect_filled(rect.shrink2(vec2(6.0, 1.0)), 6.0, if selected { p.select } else { p.hover });
    }
    (rect.shrink2(vec2(14.0, 0.0)), r)
}

pub fn segmented<T: Copy + PartialEq>(ui: &mut Ui, p: &Palette, cur: T, items: &[(T, &str, &str)]) -> Option<T> {
    segments(ui, p, cur, items, None)
}

/// Like `segmented`, but the buttons share the full width between them.
pub fn segmented_wide<T: Copy + PartialEq>(ui: &mut Ui, p: &Palette, cur: T, items: &[(T, &str, &str)]) -> Option<T> {
    let w = ui.available_width();
    segments(ui, p, cur, items, Some(w))
}

fn segments<T: Copy + PartialEq>(ui: &mut Ui, p: &Palette, cur: T, items: &[(T, &str, &str)], fill: Option<f32>) -> Option<T> {
    let mut out = None;
    let font = FontId::proportional(13.0);
    let mut widths: Vec<f32> = items.iter().map(|i| ui.painter().layout_no_wrap(i.1.into(), font.clone(), p.text).size().x).collect();
    // Every button gets the same room around its label.
    let pad = fill.map_or(20.0, |w| ((w - 4.0 - widths.iter().sum::<f32>()) / items.len() as f32).max(6.0));
    widths.iter_mut().for_each(|w| *w += pad);
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 4.0, 26.0), Sense::hover());
    ui.painter().rect_filled(rect, 7.0, p.raised);
    let mut x = rect.min.x + 2.0;
    for ((value, label, tip), w) in items.iter().zip(widths) {
        let cell = Rect::from_min_size(pos2(x, rect.min.y + 2.0), vec2(w, 22.0));
        let mut r = ui.interact(cell, ui.scope_id().with(("seg", *label)), Sense::click());
        r.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, *value == cur, *label));
        if !tip.is_empty() {
            r = r.on_hover_text(*tip);
        }
        if *value == cur {
            ui.painter().rect_filled(cell, 5.0, p.bg);
        }
        let color = if *value == cur || r.hovered() { p.text } else { p.dim };
        ui.painter().text(cell.center(), Align2::CENTER_CENTER, *label, font.clone(), color);
        if r.clicked() {
            out = Some(*value);
        }
        x += w;
    }
    out
}

pub fn icon_button(ui: &mut Ui, p: &Palette, glyph: &str, tip: &str, enabled: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(26.0), if enabled { Sense::click() } else { Sense::hover() });
    r.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, tip));
    if enabled && r.hovered() {
        ui.painter().rect_filled(rect, 6.0, p.raised);
    }
    let color = if !enabled { p.faint.gamma_multiply(0.5) } else if r.hovered() { p.text } else { p.dim };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, theme::icon(14.0), color);
    r.on_hover_text(tip)
}

/// A labelled on/off button.
pub fn pill(ui: &mut Ui, p: &Palette, label: &str, on: bool, tip: &str) -> Response {
    let font = FontId::proportional(13.0);
    let w = ui.painter().layout_no_wrap(label.into(), font.clone(), p.text).size().x;
    let (rect, r) = ui.allocate_exact_size(vec2(w + 34.0, 26.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, label));
    ui.painter().rect_filled(rect, 7.0, if on { p.select } else if r.hovered() { p.hover } else { p.raised });
    let dot = pos2(rect.min.x + 14.0, rect.center().y);
    if on {
        ui.painter().circle_filled(dot, 4.0, p.accent);
    } else {
        ui.painter().circle_stroke(dot, 3.5, egui::Stroke::new(1.3, p.dim));
    }
    ui.painter().text(pos2(rect.min.x + 25.0, rect.center().y), Align2::LEFT_CENTER, label, font, if on { p.text } else { p.dim });
    r.on_hover_text(tip)
}

pub fn checkbox(ui: &mut Ui, p: &Palette, on: &mut bool, label: &str) -> Response {
    let text = ui.painter().layout_no_wrap(label.into(), FontId::proportional(13.5), p.text);
    let (rect, mut r) = ui.allocate_exact_size(vec2(text.size().x + 26.0, 26.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, label));
    let (pt, mid) = (ui.painter(), rect.center().y);
    let square = Rect::from_center_size(pos2(rect.min.x + 9.0, mid), Vec2::splat(16.0));
    let hot = r.hovered() || r.has_focus();
    let edge = egui::Stroke::new(1.3, if *on || hot { p.accent } else { p.faint });
    pt.rect(square, 4.0, if *on { p.accent } else { p.bg }, edge, egui::StrokeKind::Inside);
    if *on {
        let at = |x: f32, y: f32| square.min + vec2(x, y);
        pt.line(vec![at(4.0, 8.4), at(6.9, 11.2), at(12.0, 5.2)], egui::Stroke::new(1.8, p.bg));
    }
    pt.galley(pos2(rect.min.x + 25.0, mid - text.size().y / 2.0), text, p.text);
    r
}

/// Where a renamed file came from, without repeating a shared folder.
pub fn came_from(orig: &str, path: &str) -> String {
    let ((from, name), (to, _)) = (split_path(orig), split_path(path));
    format!("from {}", if from == to { name } else { orig })
}

/// Right-aligned `+12 −3`. Returns the width used.
pub fn counts(painter: &Painter, p: &Palette, right: f32, mid: f32, adds: u32, dels: u32) -> f32 {
    let font = FontId::proportional(12.0);
    let mut x = right;
    for (n, sign, c) in [(dels, "−", p.del), (adds, "+", p.add)] {
        if n > 0 {
            x = painter.text(pos2(x, mid), Align2::RIGHT_CENTER, format!("{sign}{}", short(n)), font.clone(), c).min.x - 5.0;
        }
    }
    right - x
}

fn short(n: u32) -> String {
    if n < 10_000 { n.to_string() } else { format!("{}k", n / 1000) }
}

pub fn status_color(p: &Palette, s: char) -> Color32 {
    match s {
        'A' | '?' => p.add,
        'D' => p.del,
        'U' => p.warn,
        'R' | 'V' | 'S' => p.accent,
        _ => p.warn,
    }
}

pub fn status_word(s: char) -> &'static str {
    match s {
        'A' => "Added",
        '?' => "New, not yet tracked by git",
        'D' => "Deleted",
        'R' => "Renamed",
        'U' => "Merge conflict",
        'S' => "Submodule",
        'V' => "Reverted",
        _ => "Modified",
    }
}

pub fn age(t: SystemTime) -> Duration {
    SystemTime::now().duration_since(t).unwrap_or_default()
}

pub fn ago(d: Duration) -> String {
    match d.as_secs() {
        0..15 => "now".into(),
        // In steps, so that the window needn't be redrawn every second.
        s @ 15..60 => format!("{}s", s / 15 * 15),
        s @ 60..=3599 => format!("{}m", s / 60),
        s @ 3600..=86399 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// The same as part of a sentence.
pub fn since(d: Duration) -> String {
    if d.as_secs() < 15 { "just now".into() } else { format!("{} ago", ago(d)) }
}

/// How long until `ago` says something else.
pub fn ago_changes(d: Duration) -> Duration {
    let s = d.as_secs_f32();
    let step = if s < 60.0 { 15.0 } else { 60.0 };
    Duration::from_secs_f32(step - s % step + 0.05)
}

pub fn split_path(p: &str) -> (&str, &str) {
    p.rsplit_once('/').map_or(("", p), |(d, f)| (d, f))
}

//! The windows for notes to the agent, and the ones that ask before a file changes.

use crate::engine::Content;
use crate::review::Note;
use crate::theme::{self, Palette};
use crate::widgets::*;
use eframe::egui::{self, Context, FontId, Frame, Key, Margin, Modal, Modifiers, RichText, ScrollArea, TextEdit, pos2, vec2};

/// A note being written, and which one it replaces.
pub struct Draft {
    pub note: Note,
    pub at: Option<usize>,
    pub fresh: bool,
}

impl Draft {
    pub fn new(note: Note) -> Draft {
        Draft { note, at: None, fresh: true }
    }
}

/// A file about to be changed, once the user agrees.
pub struct Confirm {
    pub path: String,
    pub to: Content,
    pub title: String,
    pub text: String,
}

pub enum Done {
    Keep,
    Close,
    Save,
    Copy,
}

pub fn primary(ui: &mut egui::Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let on = if ui.ctx().theme() == egui::Theme::Dark { p.bg } else { egui::Color32::WHITE };
    ui.add_enabled(enabled, egui::Button::new(RichText::new(label).color(on)).fill(p.accent)).clicked()
}

pub fn write(ctx: &Context, p: &Palette, d: &mut Draft, frame: Frame) -> Done {
    let mut done = Done::Keep;
    let screen = ctx.content_rect().size();
    let r = Modal::new(egui::Id::unique("note")).frame(frame).show(ctx, |ui| {
        ui.set_width((screen.x - 90.0).clamp(260.0, 520.0));
        ui.heading("Note for the agent");
        ui.add_space(2.0);
        let place = d.note.place();
        let at = if place.is_empty() { d.note.path.clone() } else { format!("{}, {place}", d.note.path) };
        ui.add(egui::Label::new(RichText::new(at).color(p.dim)).truncate());
        if !d.note.code.is_empty() {
            ui.add_space(6.0);
            Frame::new().fill(p.raised).corner_radius(6).inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ScrollArea::both().id_salt("code").max_height((screen.y - 330.0).clamp(40.0, 150.0)).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(d.note.code.trim_end()).font(FontId::monospace(12.0))).extend());
                });
            });
        }
        ui.add_space(8.0);
        let e = ui.add(TextEdit::multiline(&mut d.note.text).hint_text("What should the agent change or explain?").desired_rows(4).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
        if std::mem::take(&mut d.fresh) {
            e.request_focus();
        }
        ui.add_space(8.0);
        let ready = !d.note.text.trim().is_empty();
        ui.horizontal(|ui| {
            if primary(ui, p, "Save note", ready) || ready && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                done = Done::Save;
            }
            if ui.add_enabled(ready, egui::Button::new("Copy now")).on_hover_text("Copy just this note, ready to paste into your AI tool").clicked() {
                done = Done::Copy;
            }
            if ui.button("Cancel").clicked() {
                done = Done::Close;
            }
        });
    });
    if r.should_close() && matches!(done, Done::Keep) {
        // A stray click or Esc must not throw away what was typed.
        done = if d.note.text.trim().is_empty() { Done::Close } else { Done::Save };
    }
    done
}

pub enum Act {
    Edit(usize),
    Remove(usize),
    Copy,
    Clear,
    Close,
}

pub fn list(ctx: &Context, p: &Palette, notes: &[Note], frame: Frame) -> Option<Act> {
    let mut act = None;
    let screen = ctx.content_rect().size();
    let r = Modal::new(egui::Id::unique("notes")).frame(frame).show(ctx, |ui| {
        ui.set_width((screen.x - 90.0).clamp(260.0, 520.0));
        ui.heading("Notes for the agent");
        ui.add(egui::Label::new(RichText::new("Copy them all at once and paste them into your AI tool. Each goes along with its file, lines and code.").color(p.dim)).wrap());
        ui.add_space(8.0);
        ScrollArea::vertical().max_height((screen.y - 260.0).clamp(80.0, 420.0)).show(ui, |ui| {
            for (i, n) in notes.iter().enumerate() {
                let (rect, resp) = row(ui, p, 46.0, false, &n.path);
                let pt = ui.painter();
                let max = rect.width() - 34.0;
                let place = n.place();
                let head = format!("{}{}", split_path(&n.path).1, if place.is_empty() { String::new() } else { format!(", {place}") });
                fit(pt, rect.min.x, rect.min.y + 15.0, n.text.lines().next().unwrap_or(""), theme::bold(13.0), p.text, max);
                fit(pt, rect.min.x, rect.min.y + 32.0, &head, FontId::proportional(12.0), p.dim, max);
                let x = egui::Rect::from_center_size(pos2(rect.max.x - 10.0, rect.center().y), vec2(26.0, 26.0));
                let mut spot = ui.new_child(egui::UiBuilder::new().max_rect(x).id_salt(i));
                if icon_button(&mut spot, p, "\u{E711}", "Remove this note", true).clicked() {
                    act = Some(Act::Remove(i));
                } else if resp.clicked() {
                    act = Some(Act::Edit(i));
                }
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if primary(ui, p, "Copy all for the agent", !notes.is_empty()) {
                act = Some(Act::Copy);
            }
            if ui.button("Remove all").clicked() {
                act = Some(Act::Clear);
            }
            if ui.button("Close").clicked() {
                act = Some(Act::Close);
            }
        });
    });
    if r.should_close() && act.is_none() {
        act = Some(Act::Close);
    }
    act
}

/// Some(true) to go ahead, Some(false) to drop it.
pub fn confirm(ctx: &Context, p: &Palette, c: &Confirm, frame: Frame) -> Option<bool> {
    let mut out = None;
    let r = Modal::new(egui::Id::unique("confirm")).frame(frame).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.heading(&c.title);
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(&c.path).color(p.text)).truncate());
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(&c.text).color(p.dim)).wrap());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if primary(ui, p, if c.to == Content::None { "Delete file" } else { "Restore" }, true) {
                out = Some(true);
            }
            if ui.button("Cancel").clicked() {
                out = Some(false);
            }
        });
    });
    if r.should_close() && out.is_none() {
        out = Some(false);
    }
    out
}

//! The diff canvas. Only visible rows are laid out, and scrolling uses f64, so
//! a million-line file behaves the same as a ten-line one.

use crate::diff::{self, Doc, Hunk, Inline, Mode, NONE, Row, RowKind};
use crate::loader::Loaded;
use crate::syntax::{self, Class};
use crate::theme::Palette;
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Color32, CursorIcon, FontId, Key, Painter, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const RULER: f32 = 14.0;
const FLASH: f32 = 2.5;
const BUCKETS: usize = 800;

#[derive(Clone, Copy, PartialEq)]
struct Selection {
    from: usize,
    to: usize,
    new_side: bool,
}

/// Lines that contain a text, in each version. Does not depend on the layout.
struct Found {
    query: String,
    old: Arc<Vec<u32>>,
    new: Arc<Vec<u32>>,
}

/// What the user asked for from inside the diff.
pub enum Ask {
    Open(u32),
    Note,
}

pub struct View {
    pub old: Arc<Doc>,
    pub new: Arc<Doc>,
    pub hunks: Vec<Hunk>,
    pub error: Option<String>,
    rows: Vec<Row>,
    /// First row of every block of changes.
    pub stops: Vec<usize>,
    ruler: Vec<u8>,
    mode: Mode,
    context: u32,
    expanded: HashSet<u32>,
    scroll: f64,
    target: Option<f64>,
    hscroll: f32,
    height: f64,
    line_h: f64,
    sel: Option<Selection>,
    menu_row: usize,
    fresh: Vec<Hunk>,
    fresh_at: Instant,
    inline: HashMap<(u32, u32), Rc<Inline>>,
    pub find: String,
    /// Matching lines in the whole file, folded or not, as (old, new).
    hits: Vec<(u32, u32)>,
    hit: usize,
    found: Option<Found>,
    /// A search of large files, still going on, and whether to jump after it.
    searching: Option<(String, bool, Receiver<Found>)>,
    /// A dialog is open on top, so leave the keyboard and mouse to it.
    pub covered: bool,
    /// The gap that find opened to show a match; closed again on moving on.
    peek: Option<u32>,
    /// Row to bring into view sideways once the layout is known.
    aside: Option<usize>,
    pub touched: Option<Instant>,
    /// Applied once the canvas size is known.
    jump: Option<usize>,
}

impl View {
    pub fn new(l: Loaded, mode: Mode, context: u32, jump_to_fresh: bool) -> View {
        let mut v = View {
            old: l.old,
            new: l.new,
            hunks: l.hunks,
            error: l.error,
            rows: vec![],
            stops: vec![],
            ruler: vec![],
            mode,
            context,
            expanded: HashSet::new(),
            scroll: 0.0,
            target: None,
            hscroll: 0.0,
            height: 600.0,
            line_h: 20.0,
            sel: None,
            menu_row: 0,
            fresh: l.fresh,
            fresh_at: Instant::now(),
            inline: HashMap::new(),
            find: String::new(),
            hits: vec![],
            hit: 0,
            found: None,
            searching: None,
            covered: false,
            peek: None,
            aside: None,
            touched: None,
            jump: None,
        };
        v.rebuild();
        v.jump = if jump_to_fresh { v.fresh_row() } else { None }.or(v.stops.first().copied());
        v
    }

    /// Swaps in a newer version of the same file without losing the reader's place.
    pub fn update(&mut self, l: Loaded, jump_to_fresh: bool) {
        let top = self.top_new_line();
        let offset = self.scroll - self.row_at_top() as f64 * self.line_h;
        if l.hunks.len() != self.hunks.len() {
            self.expanded.clear();
            self.peek = None;
        }
        let line = top.map(|t| diff::remap(&l.fresh, t));
        (self.old, self.new, self.hunks, self.error) = (l.old, l.new, l.hunks, l.error);
        (self.found, self.searching) = (None, None);
        if !l.fresh.is_empty() {
            (self.fresh, self.fresh_at) = (l.fresh, Instant::now());
        }
        self.sel = None;
        self.rebuild();
        if let Some(line) = line {
            self.scroll = self.row_of_new(line) as f64 * self.line_h + offset;
        }
        if jump_to_fresh && let Some(r) = self.fresh_row() {
            self.go_to(r);
        }
    }

    pub fn configure(&mut self, mode: Mode, context: u32) {
        if (mode, context) != (self.mode, self.context) {
            // Keep the change being looked at where it is on screen.
            let first = self.row_at_top();
            let last = (first + (self.height / self.line_h) as usize).min(self.rows.len());
            let seen = (first..last).find(|&i| !matches!(self.rows[i].kind, RowKind::Same | RowKind::Fold)).unwrap_or(first);
            let offset = seen as f64 * self.line_h - self.scroll;
            let line = self.rows.get(seen..).and_then(|r| r.iter().find(|r| r.new != NONE)).map(|r| r.new);
            if context != self.context {
                self.expanded.clear();
                self.peek = None;
            }
            (self.mode, self.context) = (mode, context);
            self.sel = None;
            self.rebuild();
            if let Some(l) = line {
                self.scroll = (self.row_of_new(l) as f64 * self.line_h - offset).max(0.0);
            }
            self.target = None;
        }
    }

    fn rebuild(&mut self) {
        self.layout();
        self.search(false);
    }

    fn layout(&mut self) {
        self.rows = diff::build_rows(&self.hunks, self.old.len(), self.new.len(), self.mode, self.context, &self.expanded);
        self.inline.clear();
        self.stops.clear();
        self.ruler = vec![0; BUCKETS];
        let n = self.rows.len().max(1);
        let mut prev = false;
        for (i, r) in self.rows.iter().enumerate() {
            let cut = self.mode == Mode::File && r.extra == 1;
            let bits = match r.kind {
                RowKind::Add => 1,
                RowKind::Del => 2,
                RowKind::Mod => 3,
                _ if cut => 2,
                _ => 0,
            };
            if bits != 0 {
                if !prev {
                    self.stops.push(i);
                }
                let (a, b) = (i * BUCKETS / n, ((i + 1) * BUCKETS / n).max(i * BUCKETS / n + 1));
                self.ruler[a..b.min(BUCKETS)].iter_mut().for_each(|x| *x |= bits);
            }
            prev = bits != 0 && r.kind != RowKind::Same;
        }
    }

    fn row_at_top(&self) -> usize {
        ((self.scroll / self.line_h).max(0.0) as usize).min(self.rows.len().saturating_sub(1))
    }

    fn top_new_line(&self) -> Option<u32> {
        self.rows.get(self.row_at_top()..)?.iter().find(|r| r.new != NONE).map(|r| r.new)
    }

    fn row_of_new(&self, line: u32) -> usize {
        // New line numbers only ever grow down the page; skip rows without one.
        let mut last = 0;
        for (i, r) in self.rows.iter().enumerate() {
            if r.new != NONE {
                if r.new > line {
                    break;
                }
                last = i;
            }
        }
        last
    }

    fn fresh_row(&self) -> Option<usize> {
        self.fresh.last().map(|h| self.row_of_new(h.new.start.min(self.new.len().saturating_sub(1))))
    }

    fn go_to(&mut self, row: usize) {
        self.target = Some(row as f64 * self.line_h - (self.height * 0.28).min(self.line_h * 8.0));
        self.aside = Some(row);
    }

    /// The gap between hunks that a fold stands for.
    fn gap_of(&self, fold: Row) -> u32 {
        // A fold belongs to the gap before the first hunk that follows it.
        self.hunks.partition_point(|h| h.new.start < fold.new + fold.extra || (h.new.start == fold.new + fold.extra && h.old.start < fold.old + fold.extra)) as u32
    }

    /// Goes to the current match, unfolding the lines around it if needed.
    fn show_hit(&mut self) {
        let Some(&(o, n)) = self.hits.get(self.hit) else { return };
        let at = |rows: &[Row]| rows.iter().position(|r| (r.old, r.new) == (o, n) && r.kind != RowKind::Fold);
        // A match already on show may be inside the gap opened last time.
        if at(&self.rows).is_none() {
            let fold = self.rows.iter().find(|r| r.kind == RowKind::Fold && (r.new..r.new + r.extra).contains(&n)).copied();
            let Some(fold) = fold else { return };
            let gap = self.gap_of(fold);
            let line = self.top_new_line();
            let offset = self.scroll - self.row_at_top() as f64 * self.line_h;
            if let Some(g) = self.peek.replace(gap) {
                self.expanded.remove(&g);
            }
            self.expanded.insert(gap);
            self.sel = None;
            self.layout();
            if let Some(l) = line {
                self.scroll = self.row_of_new(l) as f64 * self.line_h + offset;
            }
        }
        if let Some(r) = at(&self.rows) {
            self.go_to(r);
        }
    }

    /// First column worth seeing in the change or match at `row`.
    fn column_of(&mut self, row: usize) -> usize {
        let Some(&first) = self.rows.get(row) else { return 0 };
        if self.hits.get(self.hit) == Some(&(first.old, first.new)) {
            let q = self.find.to_ascii_lowercase();
            let col = |d: &Doc, l: u32| (l != NONE).then(|| d.line(l)).and_then(|t| Some(column(t, next_match(diff::clip(t), &q, 0)?)));
            return col(&self.new, first.new).or_else(|| col(&self.old, first.old)).unwrap_or(0);
        }
        let mut best = usize::MAX;
        for i in row..self.rows.len().min(row + 40) {
            let r = self.rows[i];
            let pair = match r.kind {
                RowKind::Same | RowKind::Fold => break,
                RowKind::Mod => Some((r.old, r.new)),
                RowKind::Del if r.extra != NONE => Some((r.old, r.extra)),
                RowKind::Add if self.mode == Mode::File => self.partner(r.new).map(|o| (o, r.new)),
                RowKind::Add if r.extra != NONE => Some((r.extra, r.new)),
                _ => None,
            };
            let Some((o, n)) = pair else { return 0 };
            let s = self.inline_for(o, n);
            let col = |d: &Doc, l: u32, m: &[std::ops::Range<usize>]| m.first().map(|m| column(&d.line(l)[s.skip..], m.start - s.skip));
            let c = [col(&self.old, o, &s.old), col(&self.new, n, &s.new)].into_iter().flatten().min();
            best = best.min(c.unwrap_or(0));
        }
        if best == usize::MAX { 0 } else { best }
    }

    /// The old line that a changed new line replaced.
    fn partner(&self, new: u32) -> Option<u32> {
        let h = self.hunks.get(self.hunks.partition_point(|h| h.new.end <= new))?;
        let o = h.old.start + new.checked_sub(h.new.start)?;
        (o < h.old.end).then_some(o)
    }

    /// Moves to the next or previous block of changes.
    pub fn step(&mut self, forward: bool) {
        let at = (self.target.unwrap_or(self.scroll) + (self.height * 0.28).min(self.line_h * 8.0)) / self.line_h;
        let here = at.round().max(0.0) as usize;
        let next = if forward { self.stops.iter().find(|s| **s > here) } else { self.stops.iter().rev().find(|s| **s < here) };
        if let Some(r) = next.copied() {
            self.go_to(r);
            self.touched = Some(Instant::now());
        }
    }

    /// Finds every matching line, including folded ones. Large files are searched
    /// in the background; `poll` picks up the result.
    pub fn search(&mut self, jump: bool) {
        /// Quick enough to do while the user is typing.
        const SMALL: usize = 1 << 20;
        if self.find.is_empty() {
            (self.found, self.searching, self.peek) = (None, None, None);
            self.hits.clear();
            self.hit = 0;
            return;
        }
        let q = self.find.to_ascii_lowercase();
        if self.found.as_ref().is_some_and(|f| f.query == q) {
            self.searching = None;
            self.place_hits(jump);
        } else if self.old.text.len() + self.new.text.len() <= SMALL {
            self.searching = None;
            self.found = Some(scan(&self.old, &self.new, q));
            self.place_hits(jump);
        } else if let Some((_, j, _)) = self.searching.as_mut().filter(|s| s.0 == q) {
            *j |= jump;
        } else {
            let (tx, rx) = channel();
            let (old, new, text) = (self.old.clone(), self.new.clone(), q.clone());
            std::thread::spawn(move || tx.send(scan(&old, &new, text)));
            self.searching = Some((q, jump, rx));
        }
    }

    /// Returns whether a search is still going on.
    fn poll(&mut self) -> bool {
        let Some((_, jump, rx)) = &self.searching else { return false };
        let jump = *jump;
        match rx.try_recv() {
            Ok(f) => {
                self.searching = None;
                self.found = Some(f);
                self.place_hits(jump);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => {
                self.searching = None;
                false
            }
        }
    }

    /// Puts the matching lines in the order they appear on screen. Keeps the
    /// current match if it is still there.
    fn place_hits(&mut self, jump: bool) {
        let before = self.hits.get(self.hit).copied();
        self.hits.clear();
        self.hit = 0;
        let Some(f) = &self.found else { return };
        let has = |v: &[u32], l: u32| l != NONE && v.binary_search(&l).is_ok();
        for r in &self.rows {
            if r.kind == RowKind::Fold {
                // Folded lines are the same on both sides.
                let from = f.new.partition_point(|l| *l < r.new);
                self.hits.extend(f.new[from..].iter().take_while(|l| **l < r.new + r.extra).map(|l| (r.old + (l - r.new), *l)));
            } else if has(&f.new, r.new) || has(&f.old, r.old) {
                self.hits.push((r.old, r.new));
            }
        }
        if jump {
            let next = |f: &dyn Fn(&Row) -> u32| self.rows.get(self.row_at_top()..).and_then(|r| r.iter().map(f).find(|l| *l != NONE)).unwrap_or(0);
            let (old, new) = (next(&|r| r.old), next(&|r| r.new));
            self.hit = self.hits.iter().position(|h| if h.1 != NONE { h.1 >= new } else { h.0 >= old }).unwrap_or(0);
            self.show_hit();
        } else if let Some(i) = before.and_then(|b| self.hits.iter().position(|h| *h == b)) {
            self.hit = i;
        }
    }

    pub fn next_hit(&mut self, forward: bool) {
        let n = self.hits.len();
        if n > 0 {
            self.hit = (self.hit + if forward { 1 } else { n - 1 }) % n;
            self.show_hit();
        }
    }

    pub fn hit_label(&self) -> String {
        if self.searching.is_some() {
            return "Searching…".into();
        }
        match (self.find.is_empty(), self.hits.len()) {
            (true, _) => String::new(),
            (_, 0) => "No matches".into(),
            (_, 1) => "1 line".into(),
            (_, n) => format!("{} of {} lines", group(self.hit as u32 + 1), group(n as u32)),
        }
    }

    fn selected_text(&self, s: Selection) -> String {
        let (a, b) = (s.from.min(s.to), s.from.max(s.to));
        let mut out = String::new();
        for r in &self.rows[a.min(self.rows.len())..(b + 1).min(self.rows.len())] {
            if r.kind == RowKind::Fold {
                continue;
            }
            let line = match self.mode {
                Mode::Split if s.new_side => (r.new != NONE).then(|| self.new.line(r.new)),
                Mode::Split => (r.old != NONE).then(|| self.old.line(r.old)),
                _ if r.new != NONE => Some(self.new.line(r.new)),
                _ => Some(self.old.line(r.old)),
            };
            if let Some(l) = line {
                out.push_str(l);
                out.push('\n');
            }
        }
        out
    }

    /// The selected code with its first and last line, and whether it is from
    /// before the change.
    pub fn picked(&self) -> Option<(String, (u32, u32), bool)> {
        let s = self.sel?;
        let (a, b) = (s.from.min(s.to), s.from.max(s.to));
        let rows = &self.rows[a.min(self.rows.len())..(b + 1).min(self.rows.len())];
        let span = |f: &dyn Fn(&Row) -> u32| {
            let l: Vec<u32> = rows.iter().filter(|r| r.kind != RowKind::Fold).map(f).filter(|l| *l != NONE).collect();
            Some((*l.first()? + 1, *l.last()? + 1))
        };
        let (old, new) = (span(&|r| r.old), span(&|r| r.new));
        let (lines, removed) = match (self.mode == Mode::Split && !s.new_side, new, old) {
            (false, Some(n), _) => (n, false),
            (_, _, Some(o)) => (o, true),
            _ => return None,
        };
        Some((self.selected_text(s), lines, removed))
    }

    /// Current line in the working copy, for opening an editor at the right place.
    pub fn line(&self) -> u32 {
        self.top_new_line().map_or(1, |l| l + 1)
    }

    pub fn ui(&mut self, ui: &mut Ui, p: &Palette, font_size: f32) -> Option<Ask> {
        let mut ask = None;
        if self.poll() {
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
        let area = ui.available_rect_before_wrap();
        ui.painter().rect_filled(area, 0.0, p.bg);
        let font = FontId::monospace(font_size);
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, '0')).max(1.0);
        let lh = (font_size * 1.5).round() as f64;
        if lh != self.line_h {
            self.scroll *= lh / self.line_h;
            self.line_h = lh;
        }
        let body = Rect::from_min_max(area.min, pos2(area.max.x - RULER, area.max.y));
        let resp = ui.interact(body, ui.scope_id().with("diff"), Sense::click_and_drag());
        self.height = body.height() as f64;
        let total = self.rows.len() as f64 * lh;
        let max = (total - self.height + lh * 2.0).max(0.0);

        // ---- layout ----
        let digits = self.old.len().max(self.new.len()).max(1).ilog10() + 1;
        let num_w = (digits.max(3) as f32 * cw + 14.0).round();
        let split = self.mode == Mode::Split;
        let half = (body.width() / 2.0).round();
        let gutter = match self.mode {
            Mode::Split | Mode::File => num_w + cw * 2.0,
            Mode::Unified => num_w * 2.0 + cw * 2.0,
        };
        let text_w = if split { half } else { body.width() } - gutter;
        let cols = self.old.max_cols.max(self.new.max_cols) as f32;
        let hmax = ((cols + 4.0) * cw - text_w).max(0.0);

        // ---- scrolling ----
        if let Some(r) = self.jump.take() {
            self.go_to(r);
            self.scroll = self.target.take().unwrap();
        }
        if let Some(r) = self.aside.take() {
            // Only move sideways when the change would otherwise be out of sight.
            let x = self.column_of(r) as f32 * cw;
            let room = (text_w - cw * 6.0).max(cw);
            if x < self.hscroll || x > self.hscroll + room {
                self.hscroll = if x <= room { 0.0 } else { x - text_w * 0.3 };
            }
        }
        let typing = self.covered || ui.ctx().memory(|m| m.focused().is_some());
        let hovered = !self.covered && ui.rect_contains_pointer(area);
        let mut by = 0.0f64;
        if hovered && !ui.input(|i| i.modifiers.ctrl) {
            let d = ui.input(|i| i.smooth_scroll_delta);
            by -= d.y as f64;
            self.hscroll -= d.x;
        }
        if !typing {
            ui.input(|i| {
                let page = self.height * 0.9;
                for (k, d) in [(Key::PageDown, page), (Key::PageUp, -page), (Key::Home, -1e12), (Key::End, 1e12)] {
                    if i.key_pressed(k) {
                        by += d;
                    }
                }
                if i.key_pressed(Key::Space) {
                    by += if i.modifiers.shift { -page } else { page };
                }
            });
        }
        if by != 0.0 {
            self.scroll += by;
            self.target = None;
            self.touched = Some(Instant::now());
        }
        if let Some(t) = self.target {
            let t = t.clamp(0.0, max);
            let dt = ui.input(|i| i.stable_dt).min(0.05) as f64;
            // Long jumps skip ahead so the eye only follows the last stretch.
            let reach = self.height * 1.5;
            self.scroll = self.scroll.clamp(t - reach, t + reach);
            self.scroll += (t - self.scroll) * (1.0 - (-dt * 18.0).exp());
            if (t - self.scroll).abs() < 0.7 {
                self.scroll = t;
                self.target = None;
            }
            ui.ctx().request_repaint();
        }
        self.scroll = self.scroll.clamp(0.0, max);
        self.hscroll = self.hscroll.clamp(0.0, hmax);

        self.ruler_ui(ui, p, Rect::from_min_max(pos2(body.max.x, area.min.y), area.max), total, max);

        // ---- pointer ----
        let row_under = |pos: Pos2, scroll: f64| (((pos.y - body.min.y) as f64 + scroll) / lh).max(0.0) as usize;
        let pointer = resp.hover_pos();
        let over_fold = pointer.map(|q| row_under(q, self.scroll)).filter(|r| self.rows.get(*r).is_some_and(|r| r.kind == RowKind::Fold));
        if resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(q) = ui.input(|i| i.pointer.press_origin())
        {
            let r = row_under(q, self.scroll);
            if r < self.rows.len() {
                self.sel = Some(Selection { from: r, to: r, new_side: q.x > body.min.x + half });
            }
            ui.ctx().memory_mut(|m| m.stop_text_input());
        }
        if resp.dragged_by(egui::PointerButton::Primary)
            && let (Some(q), Some(s)) = (resp.interact_pointer_pos(), &mut self.sel)
        {
            s.to = row_under(q, self.scroll).min(self.rows.len().saturating_sub(1));
            let edge = if q.y < body.min.y { q.y - body.min.y } else { (q.y - body.max.y).max(0.0) };
            if edge != 0.0 {
                self.scroll = (self.scroll + edge as f64 * 0.4).clamp(0.0, max);
                ui.ctx().request_repaint();
            }
            self.touched = Some(Instant::now());
        }
        if resp.clicked() {
            self.sel = None;
            let at = resp.interact_pointer_pos().map(|q| row_under(q, self.scroll));
            if let Some(r) = at.filter(|r| self.rows.get(*r).is_some_and(|r| r.kind == RowKind::Fold)) {
                self.expanded.insert(self.gap_of(self.rows[r]));
                self.layout();
            }
        }
        if resp.secondary_clicked()
            && let Some(q) = pointer
        {
            self.menu_row = row_under(q, self.scroll).min(self.rows.len().saturating_sub(1));
            if self.sel.is_none() {
                self.sel = Some(Selection { from: self.menu_row, to: self.menu_row, new_side: q.x > body.min.x + half });
            }
        }
        if over_fold.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let mut copy = !typing && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
        resp.context_menu(|ui| {
            if ui.button("Copy selected lines").clicked() {
                copy = true;
                ui.close();
            }
            if ui.button("Add a note for the agent… (C)").clicked() {
                ask = Some(Ask::Note);
                ui.close();
            }
            if ui.button("Open this line in editor").clicked() {
                let line = self.rows.get(self.menu_row..).and_then(|r| r.iter().find(|r| r.new != NONE)).map_or(1, |r| r.new + 1);
                ask = Some(Ask::Open(line));
                ui.close();
            }
        });
        if copy && let Some(s) = self.sel {
            ui.ctx().copy_text(self.selected_text(s));
        }

        // ---- painting ----
        let painter = ui.painter().with_clip_rect(body);
        let flash = 1.0 - self.fresh_at.elapsed().as_secs_f32() / FLASH;
        if flash > 0.0 && !self.fresh.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(66));
        }
        let first = (self.scroll / lh) as usize;
        let last = (((self.scroll + self.height) / lh) as usize + 1).min(self.rows.len());
        if self.inline.len() > 5000 {
            self.inline.clear();
        }
        let query = self.find.to_ascii_lowercase();
        for i in first.min(last)..last {
            let row = self.rows[i];
            let y = body.min.y + (i as f64 * lh - self.scroll) as f32;
            let full = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), lh as f32));
            if row.kind == RowKind::Fold {
                painter.rect_filled(full, 0.0, if over_fold == Some(i) { p.raised } else { p.panel });
                let t = format!("⋯  {} unchanged lines", group(row.extra));
                painter.text(pos2(full.min.x + 14.0, full.center().y), egui::Align2::LEFT_CENTER, t, FontId::proportional(font_size - 1.0), p.dim);
                continue;
            }
            let spans = match (row.kind, row.extra) {
                (RowKind::Mod, _) => Some(self.inline_for(row.old, row.new)),
                (RowKind::Del, e) if e != NONE && self.mode == Mode::Unified => Some(self.inline_for(row.old, e)),
                (RowKind::Add, e) if e != NONE && self.mode == Mode::Unified => Some(self.inline_for(e, row.new)),
                _ => None,
            };
            let is_fresh = flash > 0.0 && row.new != NONE && in_hunks(&self.fresh, row.new);
            let side = |rect: Rect, old: bool| {
                let (doc, line) = if old { (&self.old, row.old) } else { (&self.new, row.new) };
                if line == NONE {
                    painter.rect_filled(rect, 0.0, p.panel);
                    return;
                }
                let changed = matches!((row.kind, old), (RowKind::Mod, _) | (RowKind::Del, true) | (RowKind::Add, false));
                let (bg, word, fg, sign) = if old { (p.del_bg, p.del_word, p.del, "−") } else { (p.add_bg, p.add_word, p.add, "+") };
                if changed {
                    painter.rect_filled(rect, 0.0, bg);
                }
                if is_fresh && !old {
                    painter.rect_filled(rect, 0.0, p.accent.gamma_multiply(0.22 * flash.min(1.0)));
                }
                let mid = rect.center().y;
                let num_font = FontId::monospace((font_size - 1.0).max(7.0));
                let num = |x: f32, n: u32| {
                    if n != NONE {
                        painter.text(pos2(x, mid), egui::Align2::RIGHT_CENTER, n + 1, num_font.clone(), if changed { fg } else { p.faint });
                    }
                };
                if self.mode == Mode::Unified {
                    num(rect.min.x + num_w - 6.0, row.old);
                    num(rect.min.x + num_w * 2.0 - 6.0, row.new);
                } else {
                    num(rect.min.x + num_w - 6.0, line);
                }
                if changed {
                    painter.text(pos2(rect.min.x + gutter - cw * 1.7, mid), egui::Align2::LEFT_CENTER, sign, font.clone(), fg);
                }
                if self.mode == Mode::File && row.extra == 1 {
                    painter.hline(rect.min.x..=rect.min.x + gutter - 4.0, rect.min.y + 1.0, Stroke::new(2.0, p.del));
                }
                if let Some(s) = self.sel
                    && (s.from.min(s.to)..=s.from.max(s.to)).contains(&i)
                    && (!split || s.new_side != old)
                {
                    painter.rect_filled(rect, 0.0, p.accent.gamma_multiply(0.25));
                }
                let clip = Rect::from_min_max(pos2(rect.min.x + gutter, rect.min.y), rect.max);
                let marks: &[std::ops::Range<usize>] = match &spans {
                    Some(s) if changed => if old { &s.old } else { &s.new },
                    _ => &[],
                };
                let current = self.hits.get(self.hit) == Some(&(row.old, row.new));
                paint_line(&painter.with_clip_rect(clip.intersect(body)), p, doc, line, clip, &font, cw, self.hscroll, spans.as_ref().map_or(0, |s| s.skip), marks, word, &query, current);
                // Point towards a change that is out of sight sideways.
                if let (true, Some(s), Some(a), Some(b)) = (hmax > 0.0, &spans, marks.first(), marks.last()) {
                    let text = &doc.line(line)[s.skip..];
                    let x = |i: usize| column(text, i - s.skip) as f32 * cw - self.hscroll;
                    let edge = clip.intersect(body);
                    let hint = |x: f32, align: egui::Align2, t: &str| {
                        let g = painter.layout_no_wrap(t.into(), FontId::proportional(font_size), fg);
                        let r = align.anchor_size(pos2(x, mid), vec2(g.size().x + 10.0, rect.height()));
                        painter.rect_filled(r, 0.0, word);
                        painter.galley(pos2(r.min.x + 5.0, mid - g.size().y / 2.0), g, fg);
                    };
                    if x(a.start) >= edge.width() {
                        hint(edge.max.x, egui::Align2::RIGHT_CENTER, "›");
                    } else if x(b.end) <= 0.0 {
                        hint(edge.min.x, egui::Align2::LEFT_CENTER, "‹");
                    }
                }
            };
            if split {
                side(Rect::from_min_max(full.min, pos2(full.min.x + half, full.max.y)), true);
                side(Rect::from_min_max(pos2(full.min.x + half, full.min.y), full.max), false);
            } else {
                side(full, row.new == NONE);
            }
        }
        if split && !self.rows.is_empty() {
            painter.vline(body.min.x + half, body.y_range(), Stroke::new(1.0, p.border));
        }
        if hmax > 0.0 {
            self.hbar_ui(ui, p, body, hmax, text_w);
        }
        ask
    }

    fn inline_for(&mut self, old: u32, new: u32) -> Rc<Inline> {
        let (a, b) = (&self.old, &self.new);
        self.inline.entry((old, new)).or_insert_with(|| Rc::new(diff::inline_pair(a.line(old), b.line(new)))).clone()
    }

    /// Scrollbar that doubles as a map of where the changes are.
    fn ruler_ui(&mut self, ui: &mut Ui, p: &Palette, track: Rect, total: f64, max: f64) {
        let painter = ui.painter().with_clip_rect(track);
        painter.rect_filled(track, 0.0, p.panel);
        let r = ui.interact(track, ui.scope_id().with("ruler"), Sense::click_and_drag());
        let h = track.height();
        // Short files map one to one so marks line up with their rows.
        let scale = (total.min(self.height).max(1.0) / self.height) as f32;
        let mut i = 0;
        while i < self.ruler.len() {
            let v = self.ruler[i];
            let s = i;
            while i < self.ruler.len() && self.ruler[i] == v {
                i += 1;
            }
            if v != 0 {
                let y = |b: usize| track.min.y + b as f32 / BUCKETS as f32 * h * scale;
                let (a, b) = (y(s), y(i).max(y(s) + 2.0));
                let part = |x0: f32, x1: f32, c: Color32| {
                    painter.rect_filled(Rect::from_min_max(pos2(track.min.x + x0, a), pos2(track.min.x + x1, b)), 0.0, c);
                };
                match v {
                    1 => part(4.0, 10.0, p.add),
                    2 => part(4.0, 10.0, p.del),
                    _ => {
                        part(4.0, 7.0, p.del);
                        part(7.0, 10.0, p.add);
                    }
                }
            }
        }
        if max > 0.0 {
            let thumb = ((self.height / total) as f32 * h).clamp(28.0, h);
            let y = track.min.y + (self.scroll / max) as f32 * (h - thumb);
            let active = r.hovered() || r.dragged();
            painter.rect_filled(Rect::from_min_size(pos2(track.min.x, y), vec2(RULER, thumb)), 3.0, p.text.gamma_multiply(if active { 0.3 } else { 0.16 }));
            if (r.dragged() || r.is_pointer_button_down_on())
                && let Some(q) = r.interact_pointer_pos()
            {
                self.scroll = (((q.y - track.min.y - thumb / 2.0) / (h - thumb).max(1.0)) as f64).clamp(0.0, 1.0) * max;
                self.target = None;
                self.touched = Some(Instant::now());
            }
        }
    }

    fn hbar_ui(&mut self, ui: &mut Ui, p: &Palette, body: Rect, hmax: f32, text_w: f32) {
        let track = Rect::from_min_max(pos2(body.min.x, body.max.y - 9.0), body.max);
        let r = ui.interact(track, ui.scope_id().with("hbar"), Sense::click_and_drag());
        let w = (track.width() * text_w / (text_w + hmax)).clamp(40.0, track.width());
        let x = track.min.x + self.hscroll / hmax * (track.width() - w);
        let active = r.hovered() || r.dragged();
        ui.painter().rect_filled(Rect::from_min_size(pos2(x, track.min.y + 2.0), vec2(w, 6.0)), 3.0, p.text.gamma_multiply(if active { 0.4 } else { 0.18 }));
        if r.dragged() {
            self.hscroll = (self.hscroll + r.drag_delta().x * hmax / (track.width() - w).max(1.0)).clamp(0.0, hmax);
        }
    }
}

/// Screen column of a byte offset, counting tabs as the painter does.
fn column(s: &str, at: usize) -> usize {
    s[..at.min(s.len())].chars().fold(0, |c, ch| c + if ch == '\t' { 4 - c % 4 } else { 1 })
}

fn in_hunks(h: &[Hunk], line: u32) -> bool {
    let i = h.partition_point(|h| h.new.end <= line);
    h.get(i).is_some_and(|h| h.new.contains(&line))
}

/// ASCII case-insensitive search; `q` must already be lower case.
fn next_match(s: &str, q: &str, from: usize) -> Option<usize> {
    let (s, q) = (s.as_bytes(), q.as_bytes());
    if q.is_empty() || s.len() < q.len() {
        return None;
    }
    (from..=s.len() - q.len()).find(|&i| s[i].to_ascii_lowercase() == q[0] && s[i..i + q.len()].eq_ignore_ascii_case(q))
}

fn scan(old: &Arc<Doc>, new: &Arc<Doc>, query: String) -> Found {
    let lines = |d: &Doc| (0..d.len()).filter(|l| next_match(diff::clip(d.line(*l)), &query, 0).is_some()).collect::<Vec<u32>>();
    let n = Arc::new(lines(new));
    let o = if Arc::ptr_eq(old, new) { n.clone() } else { Arc::new(lines(old)) };
    Found { query, old: o, new: n }
}

pub fn group(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn paint_line(painter: &Painter, p: &Palette, doc: &Doc, line: u32, rect: Rect, font: &FontId, cw: f32, hscroll: f32, skip: usize, marks: &[std::ops::Range<usize>], mark_color: Color32, query: &str, current: bool) {
    let text = diff::clip(&doc.line(line)[skip..]);
    if text.is_empty() {
        return;
    }
    let first = (hscroll / cw) as usize;
    let end = first + (rect.width() / cw) as usize + 2;
    let mut classes: Vec<(usize, usize, Class)> = vec![];
    syntax::lex(doc.lang, text, doc.state(line), |a, b, c| classes.push((a, b, c)));
    let mut finds = vec![];
    let mut from = 0;
    while let Some(i) = next_match(text, query, from) {
        from = i + query.len();
        finds.push(i..from);
    }

    let mut job = LayoutJob::default();
    job.break_on_newline = false;
    job.wrap.max_width = f32::INFINITY;
    let mut run = String::new();
    let mut style = (p.text, Color32::TRANSPARENT);
    let flush = |job: &mut LayoutJob, run: &mut String, (color, background): (Color32, Color32)| {
        if !run.is_empty() {
            job.append(run, 0.0, TextFormat { font_id: font.clone(), color, background, ..Default::default() });
            run.clear();
        }
    };
    let (mut col, mut ci, mut mi, mut fi) = (0usize, 0, 0, 0);
    if skip > 0 && first == 0 {
        run.push('…');
        col = 1;
    }
    for (i, ch) in text.char_indices() {
        if col >= end {
            break;
        }
        let w = if ch == '\t' { 4 - col % 4 } else { 1 };
        if col + w > first {
            while classes.get(ci).is_some_and(|c| c.1 <= i) {
                ci += 1;
            }
            while marks.get(mi).is_some_and(|m| m.end <= i + skip) {
                mi += 1;
            }
            while finds.get(fi).is_some_and(|m| m.end <= i) {
                fi += 1;
            }
            let color = classes.get(ci).filter(|c| c.0 <= i).map_or(p.text, |c| p.class(c.2));
            let bg = if finds.get(fi).is_some_and(|m| m.start <= i) {
                if current { p.warn.gamma_multiply(0.7) } else { p.find }
            } else if marks.get(mi).is_some_and(|m| m.start <= i + skip) {
                mark_color
            } else {
                Color32::TRANSPARENT
            };
            if (color, bg) != style {
                flush(&mut job, &mut run, style);
                style = (color, bg);
            }
            if ch == '\t' {
                (col.max(first)..col + w).for_each(|_| run.push(' '));
            } else {
                run.push(if ch.is_control() { '·' } else { ch });
            }
        }
        col += w;
    }
    flush(&mut job, &mut run, style);
    if job.text.is_empty() {
        return;
    }
    let galley = painter.layout_job(job);
    let y = rect.center().y - galley.size().y / 2.0;
    painter.galley(pos2(rect.min.x + first as f32 * cw - hscroll, y), galley, p.text);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(old: &str, new: &str, before: &str) -> Loaded {
        let (hunks, fresh) = (diff::compute(old, new, false), diff::compute(before, new, false));
        let doc = |s: &str| Arc::new(Doc::new(s.into(), "a.rs"));
        Loaded { id: 0, old: doc(old), new: doc(new), hunks, fresh, error: None }
    }

    #[test]
    fn keeps_its_place() {
        let old: String = (0..5000).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l3000\n", "changed\n");
        let mut v = View::new(loaded(&old, &new, &new), Mode::Split, 3, false);
        v.configure(Mode::File, 3);
        let on_screen = |v: &View, line: u32| {
            let y = v.row_of_new(line) as f64 * v.line_h - v.scroll;
            (0.0..v.height).contains(&y)
        };
        assert!(on_screen(&v, 3000), "switching view keeps the change visible");

        // Lines inserted above must not shift what is being read.
        let top = v.top_new_line().unwrap();
        let newer = format!("a\nb\nc\n{new}");
        v.update(loaded(&old, &newer, &new), false);
        assert_eq!(v.top_new_line(), Some(top + 3));

        // Following scrolls to the newest edit instead.
        let last = newer.replace("l4500\n", "agent\n");
        v.update(loaded(&old, &last, &newer), true);
        v.scroll = v.target.unwrap();
        assert!(on_screen(&v, 4503));
    }

    #[test]
    fn find_reaches_folded_lines() {
        let old: String = (0..5000).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l100\n", "changed\n").replace("l4000\n", "changed\n");
        let mut v = View::new(loaded(&old, &new, &new), Mode::Split, 3, false);
        let short = v.rows.len();
        v.find = "l25".into();
        v.search(true);
        assert_eq!(v.hit_label(), "1 of 111 lines", "l25, l250-259, l2500-2599");
        let shown = |v: &View| {
            let (o, n) = v.hits[v.hit];
            v.rows.iter().any(|r| (r.old, r.new) == (o, n) && r.kind == RowKind::Same)
        };
        assert!(shown(&v));
        // Moving to another gap closes the one opened before.
        v.next_hit(true);
        assert!(shown(&v) && v.expanded.len() == 1);
        v.next_hit(false);
        assert!(shown(&v) && v.expanded.len() == 1);
        assert!(v.rows.len() > short);
        // Rows only in one of the versions are found too.
        v.find = "l4000".into();
        v.search(true);
        assert_eq!(v.hit_label(), "1 line");
        for m in [Mode::Unified, Mode::File, Mode::Split] {
            v.configure(m, 3);
        }
        assert_eq!(v.hit_label(), "1 line");
    }

    #[test]
    fn large_files_are_searched_in_the_background() {
        let old: String = (0..200_000).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 150000\n", "changed\n");
        let mut v = View::new(loaded(&old, &new, &new), Mode::Split, 3, false);
        for q in ["l", "line 1999", "line 19999"] {
            v.find = q.into();
            let t = Instant::now();
            v.search(true);
            assert!(t.elapsed() < Duration::from_millis(8), "typing must not wait: {:?}", t.elapsed());
        }
        assert_eq!(v.hit_label(), "Searching…");
        let end = Instant::now() + Duration::from_secs(10);
        while v.poll() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(v.hit_label(), "1 of 11 lines", "only the last text typed counts");
        assert!(v.rows.iter().any(|r| r.new == 19999 && r.kind == RowKind::Same), "and its match was unfolded");
        // Another layout needs no new search.
        v.configure(Mode::File, 3);
        assert_eq!(v.hit_label(), "1 of 11 lines");
    }

    #[test]
    fn picks_lines_for_a_note() {
        let mut v = View::new(loaded("a\nb\nc\n", "a\nB\nc\nd\n", ""), Mode::Split, 3, false);
        v.sel = Some(Selection { from: 3, to: 1, new_side: true });
        assert_eq!(v.picked().unwrap(), ("B\nc\nd\n".into(), (2, 4), false));
        v.sel = Some(Selection { from: 1, to: 1, new_side: false });
        assert_eq!(v.picked().unwrap(), ("b\n".into(), (2, 2), true));
        v.sel = None;
        assert!(v.picked().is_none());
    }

    #[test]
    fn finds_the_column_of_a_change() {
        let old = format!("a\n\t{}old\nz\n", "abc ".repeat(200));
        let new = old.replace("old", "new");
        for m in [Mode::Split, Mode::Unified, Mode::File] {
            let mut v = View::new(loaded(&old, &new, &new), m, 3, false);
            let row = v.stops[0];
            assert_eq!(v.column_of(row), 804, "{m:?}");
        }
    }

    #[test]
    fn groups_digits() {
        assert_eq!((group(7).as_str(), group(1234).as_str(), group(1234567).as_str()), ("7", "1,234", "1,234,567"));
    }
}

use crate::diff::{DocKind, Mode};
use crate::engine::{Activity, Cmd, Content, Kind, Source, abs};
use crate::git;
use crate::help;
use crate::history;
use crate::notes::{self, Confirm, Draft};
use crate::placement::{self, Placement};
use crate::review::{Note, notes_prompt};
use crate::session::{Sel, Session, Tab};
use crate::settings::{Settings, Theme};
use crate::shell;
use crate::windows;
use crate::theme::{self, Palette};
use crate::view::{Ask, group};
use crate::widgets::*;
use eframe::egui::{self, Align, Align2, Context, FontId, Frame, Key, Layout, Margin, Modal, Modifiers, Panel, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, ViewportCommand, pos2, vec2};
use notify::Watcher;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;

const ROW: f32 = 30.0;
const TALL: f32 = 44.0;
/// Room the file on the right needs for its name and buttons.
const CONTENT: f32 = 400.0;

/// The sidebar's width: what the user chose, unless the window is too narrow.
struct Side {
    chosen: f32,
    now: f32,
}

impl Side {
    const MIN: f32 = 230.0;

    /// The allowed range for this frame. Pinned to one width whenever that
    /// width changes, so the sidebar follows the window both ways.
    fn range(&mut self, window: f32) -> std::ops::RangeInclusive<f32> {
        let max = (window - CONTENT).clamp(Self::MIN, 640.0);
        let want = self.chosen.min(max);
        if want != self.now {
            self.now = want;
            return want..=want;
        }
        Self::MIN..=max
    }

    /// Any other width on screen means the user dragged the divider.
    fn shown(&mut self, width: f32) {
        if (width - self.now).abs() > 1.0 {
            (self.chosen, self.now) = (width, width);
        }
    }
}

pub struct App {
    st: Settings,
    saved: Settings,
    session: Option<Session>,
    problem: Option<(String, String)>,
    /// A project git does not trust yet: what was opened, and the folder to trust.
    untrusted: Option<(PathBuf, String)>,
    show_settings: bool,
    show_help: bool,
    help_page: help::Page,
    side: Side,
    ask_menu: bool,
    menu_on: bool,
    menu_error: Option<String>,
    find_open: bool,
    focus_find: bool,
    title: String,
    hwnd: HWND,
    fade: crate::fade::Fade,
    /// Key of the open project.
    project: Option<String>,
    placement: Placement,
    /// When the window last moved, until that has been saved.
    moved: Option<Instant>,
    /// Set when another window may have changed the settings.
    stale: Arc<AtomicBool>,
    _watcher: Option<notify::RecommendedWatcher>,
    recents: Recents,
    draft: Option<Draft>,
    show_notes: bool,
    confirm: Option<Confirm>,
    /// A short message at the bottom, whether it is bad news, and since when.
    toast: Option<(String, bool, Instant)>,
    /// Looked up when Settings opens: what the editor command leads to, the
    /// editors on this PC, and the space saved timelines take.
    editor: Option<(String, shell::Editor)>,
    editors: Vec<(&'static str, &'static str)>,
    saved_size: u64,
}

const TOAST: Duration = Duration::from_secs(6);

/// Knows which recent projects are still there. Looks in the background, since
/// a disconnected network drive can take many seconds to answer.
#[derive(Default)]
struct Recents {
    gone: Arc<Mutex<HashSet<String>>>,
    busy: Arc<AtomicBool>,
    checked: Option<Instant>,
}

impl Recents {
    fn check(&mut self, ctx: &Context, all: &[String]) {
        if self.checked.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) || self.busy.swap(true, Ordering::Relaxed) {
            return;
        }
        self.checked = Some(Instant::now());
        let (gone, busy, ctx, all) = (self.gone.clone(), self.busy.clone(), ctx.clone(), all.to_vec());
        std::thread::spawn(move || {
            let now: HashSet<String> = all.into_iter().filter(|r| !Path::new(r).is_dir()).collect();
            let changed = std::mem::replace(&mut *gone.lock().unwrap(), now.clone()) != now;
            busy.store(false, Ordering::Relaxed);
            if changed {
                ctx.request_repaint();
            }
        });
    }

    /// Missing projects are only hidden: an unplugged drive may come back.
    fn present<'a>(&self, all: &'a [String]) -> Vec<&'a String> {
        let gone = self.gone.lock().unwrap();
        all.iter().filter(|r| !gone.contains(*r)).collect()
    }
}

/// Wakes this window when the settings file changes.
fn watch_settings(ctx: Context, stale: Arc<AtomicBool>) -> Option<notify::RecommendedWatcher> {
    let dir = crate::settings::dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut w = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
        if ev.is_ok_and(|e| e.need_rescan() || e.paths.iter().any(|p| p.ends_with("settings.json"))) {
            stale.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        }
    })
    .ok()?;
    w.watch(&dir, notify::RecursiveMode::NonRecursive).ok()?;
    Some(w)
}

impl App {
    pub fn new(cc: &eframe::CreationContext, st: Settings, start: Option<(Result<git::Repo, String>, PathBuf)>) -> App {
        let ctx = &cc.egui_ctx;
        let hwnd = placement::hwnd(cc).unwrap_or(std::ptr::null_mut());
        let project = start.as_ref().and_then(|s| s.0.as_ref().ok()).map(|r| windows::key(&r.root));
        let placement = placement::restore(hwnd, project.as_deref()).unwrap_or_default();
        windows::mark(hwnd, project.as_deref());
        let stale = Arc::new(AtomicBool::new(false));
        let watcher = watch_settings(ctx.clone(), stale.clone());
        if placement.maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        theme::install(ctx);
        theme::apply_preference(ctx, st.theme);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        shell::repair_menu();
        let menu_on = shell::menu_enabled();
        let mut app = App {
            ask_menu: !st.asked_menu && !menu_on,
            saved: st.clone(),
            st,
            session: None,
            problem: None,
            untrusted: None,
            show_settings: false,
            show_help: false,
            help_page: help::Page::default(),
            side: Side { chosen: 330.0, now: 0.0 },
            menu_on,
            menu_error: None,
            find_open: false,
            focus_find: false,
            title: String::new(),
            hwnd,
            fade: Default::default(),
            project,
            placement,
            moved: None,
            stale,
            _watcher: watcher,
            recents: Recents::default(),
            draft: None,
            show_notes: false,
            confirm: None,
            toast: None,
            editor: None,
            editors: vec![],
            saved_size: 0,
        };
        app.recents.check(ctx, &app.st.recents);
        if app.st.on_top {
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        }
        if let Some((repo, p)) = start {
            app.show(ctx, repo, &p);
        }
        app
    }

    /// The window keeps its project: its timeline and checkpoint would be lost
    /// otherwise. Another project gets a window of its own.
    fn open(&mut self, ctx: &Context, path: &Path) {
        let lock = windows::Lock::startup();
        let repo = git::open(path);
        if let Ok(r) = &repo
            && let Some(w) = windows::find(&windows::key(&r.root))
        {
            // Already open, here or in another window.
            if w != self.hwnd {
                windows::focus(w);
            }
            return;
        }
        if self.session.is_some() {
            let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            // The new window waits for this too.
            drop(lock);
            match repo.map(|r| shell::new_window(&r.root)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.say(format!("Couldn’t open another window: {e}"), true),
                Err(e) if e.contains("not a git repository") => self.say(format!("“{name}” isn’t a git project, so there is nothing to compare its changes with."), true),
                // The new window explains it and offers to trust the project.
                Err(e) if git::untrusted(&e).is_some() => {
                    if let Err(e) = shell::new_window(path) {
                        self.say(format!("Couldn’t open another window: {e}"), true);
                    }
                }
                Err(e) => self.say(format!("Can’t open “{name}”: {e}"), true),
            }
            return;
        }
        self.save_placement();
        self.show(ctx, repo, path);
    }

    fn say(&mut self, text: String, bad: bool) {
        self.toast = Some((text, bad, Instant::now()));
    }

    /// Whether a dialog has the user's attention.
    fn busy(&self) -> bool {
        self.show_settings || self.show_help || self.ask_menu || self.show_notes || self.draft.is_some() || self.confirm.is_some()
    }

    fn save_placement(&mut self) {
        if self.moved.take().is_some() {
            placement::save(self.placement, self.project.as_deref());
        }
    }

    /// Picks up settings changed in another window.
    fn sync_settings(&mut self, ctx: &Context) {
        let Some(mut disk) = Settings::try_load() else { return };
        // Keeping on top is about one window, so it only applies to new ones.
        disk.on_top = self.st.on_top;
        if self.st == self.saved && disk != self.saved {
            if disk.theme != self.st.theme {
                theme::apply_preference(ctx, disk.theme);
            }
            self.st = disk.clone();
            self.saved = disk;
        }
        self.ask_menu &= !self.st.asked_menu;
        self.menu_on = shell::menu_enabled();
    }

    fn show(&mut self, ctx: &Context, repo: Result<git::Repo, String>, path: &Path) {
        self.project = repo.as_ref().ok().map(|r| windows::key(&r.root));
        windows::mark(self.hwnd, self.project.as_deref());
        self.untrusted = None;
        match repo {
            Ok(repo) => {
                self.st.remember(&repo.root.display().to_string());
                let c = ctx.clone();
                self.session = Some(Session::open(repo, &self.st, Arc::new(move || c.request_repaint())));
                self.problem = None;
                self.find_open = false;
            }
            Err(e) => {
                let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                self.session = None;
                self.problem = Some(if e.contains("not a git repository") {
                    (format!("“{name}” isn’t a git project"), "Watch shows changes by comparing against git. Run “git init” in that folder first, or open a different one.".into())
                } else if !path.exists() {
                    (format!("“{name}” can’t be found"), format!("{} may have been moved or deleted.", path.display()))
                } else if let Some(dir) = git::untrusted(&e) {
                    let text = format!("Git does not open it until you trust it. This is common after moving to a new PC or reinstalling Windows.\n\n{dir}\n\nTrust it only if you know where it came from: a project’s own git settings can start programs.");
                    self.untrusted = Some((path.to_path_buf(), dir));
                    (format!("“{name}” belongs to another Windows account"), text)
                } else {
                    (format!("Can’t open “{name}”"), e)
                });
            }
        }
    }

    fn pick_folder(&mut self, ctx: &Context) {
        if let Some(p) = rfd::FileDialog::new().set_title("Choose a git project to watch").pick_folder() {
            self.open(ctx, &p);
        }
    }

    fn keys(&mut self, ctx: &Context) {
        let ctrl = |k| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        if ctrl(Key::O) {
            self.pick_folder(ctx);
        }
        let asking = self.show_notes || self.draft.is_some() || self.confirm.is_some();
        if ctrl(Key::Comma) && !asking {
            self.show_settings = !self.show_settings;
            self.show_help = false;
        }
        if ctx.input(|i| i.key_pressed(Key::F1)) && !asking {
            self.show_help = !self.show_help;
            self.show_settings = false;
        }
        let busy = self.busy();
        if ctrl(Key::F) && self.session.is_some() && !busy {
            (self.find_open, self.focus_find) = (true, true);
        }
        if ctrl(Key::Plus) || ctrl(Key::Equals) {
            self.st.font_size = (self.st.font_size + 1.0).min(28.0);
        }
        if ctrl(Key::Minus) {
            self.st.font_size = (self.st.font_size - 1.0).max(8.0);
        }
        if ctrl(Key::Num0) {
            self.st.font_size = Settings::default().font_size;
        }
        let zoom = ctx.input(|i| if i.modifiers.ctrl { i.zoom_delta() } else { 1.0 });
        if zoom != 1.0 {
            self.st.font_size = (self.st.font_size * zoom).clamp(8.0, 28.0);
        }
        let Some(s) = &mut self.session else { return };
        if ctx.input(|i| i.key_pressed(Key::F5)) {
            s.send(Cmd::Refresh);
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) && self.find_open && !busy {
            self.find_open = false;
            if let Some(v) = &mut s.view {
                v.find.clear();
                v.search(false);
            }
        }
        if ctx.memory(|m| m.focused().is_some()) || busy {
            return;
        }
        let key = |k| ctx.input(|i| i.key_pressed(k) && !i.modifiers.any());
        for (k, m) in [(Key::Num1, Mode::Split), (Key::Num2, Mode::Unified), (Key::Num3, Mode::File)] {
            if key(k) {
                self.st.mode = m;
            }
        }
        if key(Key::W) {
            self.st.ignore_ws = !self.st.ignore_ws;
        }
        if key(Key::F) {
            let on = !s.follow;
            s.set_follow(on);
            self.st.follow = on;
        }
        if let Some(v) = &mut s.view {
            if key(Key::N) {
                v.step(true);
            }
            if key(Key::P) {
                v.step(false);
            }
        }
        if key(Key::R) {
            s.review_and_next();
        }
        if key(Key::C) {
            self.draft = note_here(s);
            return;
        }
        let down = key(Key::ArrowDown) || key(Key::J);
        if down || key(Key::ArrowUp) || key(Key::K) {
            if matches!(s.sel, Some(Sel::Edit(_))) {
                // The timeline lists newest first, so down means older.
                s.step_edit(!down, false);
            } else if s.tab == Tab::Changes {
                let q = s.filter.to_lowercase();
                let paths: Vec<&String> = s.files.iter().map(|f| &f.path).filter(|p| p.to_lowercase().contains(&q)).collect();
                let cur = paths.iter().position(|p| matches!(&s.sel, Some(Sel::Change(c)) if c == *p));
                let next = match (cur, down) {
                    (None, _) => 0,
                    (Some(i), true) => i + 1,
                    (Some(i), false) => i.wrapping_sub(1),
                };
                if let Some(p) = paths.get(next).map(|p| p.to_string()) {
                    s.pick(Sel::Change(p));
                }
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            self.open(ctx, &p);
        }
        let now = placement::current(self.hwnd, self.placement);
        if now != self.placement {
            self.placement = now;
            self.moved = Some(Instant::now());
        }
        // Save once it settles, so it is kept even if Windows shuts us down.
        if let Some(t) = self.moved {
            if t.elapsed() > Duration::from_millis(600) {
                self.save_placement();
            } else {
                ctx.request_repaint_after(Duration::from_millis(650));
            }
        }
        if self.stale.swap(false, Ordering::Relaxed) {
            self.sync_settings(ctx);
        }
        self.fade.set(self.hwnd, self.st.fade, self.st.fade_percent, self.draft.is_some());
        let mut title = "Watch".to_string();
        if let Some(s) = &mut self.session {
            s.pump(&self.st);
            if s.busy() {
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            if s.just_went_quiet() && self.st.alert_quiet && !ctx.input(|i| i.focused) {
                ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            }
            // Keep "15s ago" honest, but redraw only when it would change.
            ctx.request_repaint_after(s.last_edit().map_or(Duration::from_secs(60), |t| ago_changes(age(t))));
            if let Some(t) = s.copy.take() {
                ctx.copy_text(t);
            }
            if let Some((t, bad)) = s.news.drain(..).next_back() {
                self.toast = Some((t, bad, Instant::now()));
            }
            title = format!("{} – Watch", s.name);
        }
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let p = Palette::of(&ctx);
        self.keys(&ctx);
        if self.session.is_some() {
            self.top_bar(ui, &p);
            self.sidebar(ui, &p);
            self.content(ui, &p);
        } else {
            self.start_page(ui, &p);
        }
        if self.ask_menu {
            self.first_run(&ctx, &p);
        } else if self.show_settings {
            self.settings_dialog(&ctx, &p);
        } else if self.show_help {
            self.show_help = !help::show(&ctx, &p, &mut self.help_page, dialog_frame(&p));
        } else if self.draft.is_some() {
            self.note_dialog(&ctx, &p);
        } else if self.show_notes {
            self.notes_dialog(&ctx, &p);
        } else if let Some(c) = &self.confirm
            && let Some(yes) = notes::confirm(&ctx, &p, c, dialog_frame(&p))
            && let Some(c) = self.confirm.take()
            && let Some(s) = &self.session
            && yes
        {
            s.send(Cmd::Restore { path: c.path, to: c.to });
        }
        self.toast_ui(&ctx, &p);
        if self.st.theme != self.saved.theme {
            theme::apply_preference(&ctx, self.st.theme);
        }
        if self.st.on_top != self.saved.on_top {
            let level = if self.st.on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
        }
        if self.st != self.saved {
            let on_top = self.st.on_top;
            let theme = self.st.theme;
            self.st = self.st.save_changes(&self.saved);
            self.st.on_top = on_top;
            if self.st.theme != theme {
                theme::apply_preference(&ctx, self.st.theme);
            }
            self.saved = self.st.clone();
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.save_placement();
    }

    fn clear_color(&self, v: &egui::Visuals) -> [f32; 4] {
        v.panel_fill.to_normalized_gamma_f32()
    }
}

// ---------------------------------------------------------------- top bar

impl App {
    fn top_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let frame = Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 8));
        let (mut open, mut choose) = (None, false);
        Panel::top("top").frame(frame).show(ui, |ui| {
            let Some(s) = &mut self.session else { return };
            ui.horizontal(|ui| {
                ui.menu_button(RichText::new(format!("{}  ⏷", s.name)).font(theme::bold(14.5)), |ui| {
                    ui.set_min_width(280.0);
                    if s.worktrees.len() > 1 {
                        ui.label(RichText::new("Worktrees").small().color(p.dim));
                        for (path, branch) in &s.worktrees {
                            let label = format!("{branch}   {}", path.file_name().unwrap_or_default().to_string_lossy());
                            if ui.selectable_label(*path == s.root, label).on_hover_text(path.display().to_string()).clicked() {
                                open = Some(path.clone());
                                ui.close();
                            }
                        }
                        ui.separator();
                    }
                    let here = s.root.display().to_string();
                    self.recents.check(&ctx, &self.st.recents);
                    let recents: Vec<&String> = self.recents.present(&self.st.recents).into_iter().filter(|r| **r != here).take(8).collect();
                    if !recents.is_empty() {
                        ui.label(RichText::new("Recent projects").small().color(p.dim));
                        for r in recents {
                            let name = Path::new(r).file_name().map_or(r.clone(), |n| n.to_string_lossy().into_owned());
                            if ui.button(name).on_hover_text(r).clicked() {
                                open = Some(r.into());
                                ui.close();
                            }
                        }
                        ui.separator();
                    }
                    if ui.button("Open folder…").clicked() {
                        choose = true;
                        ui.close();
                    }
                    if ui.button("Show in Explorer").clicked() {
                        shell::reveal(&s.root);
                        ui.close();
                    }
                })
                .response
                .on_hover_text(s.root.display().to_string());

                let mut branch = if s.head.branch.is_empty() { "…".to_string() } else { s.head.branch.clone() };
                if s.head.ahead > 0 {
                    branch += &format!("  ↑{}", s.head.ahead);
                }
                if s.head.behind > 0 {
                    branch += &format!("  ↓{}", s.head.behind);
                }
                ui.label(RichText::new(branch).color(p.dim)).on_hover_text("Current branch, with commits ahead of and behind its remote");
                ui.add_space(8.0);

                let (color, text) = match s.last_edit().map(age) {
                    Some(a) if a < Duration::from_secs(15) => (p.add, {
                        let n = s.recent_edits(Duration::from_secs(60));
                        format!("Working · {n} edit{} in the last minute", if n == 1 { "" } else { "s" })
                    }),
                    Some(a) => (p.warn, format!("Last edit {}", since(a))),
                    None => (p.faint, "Waiting for changes".to_string()),
                };
                // The buttons on the right come first; the rest only shows where it fits.
                let right_id = ui.scope_id().with("right");
                let right = ui.data(|d| d.get_temp::<f32>(right_id)).unwrap_or(360.0);
                let fits = |ui: &Ui, t: &str, extra: f32| {
                    let w = ui.painter().layout_no_wrap(t.into(), FontId::proportional(13.5), p.dim).size().x;
                    ui.available_width() > w + extra + right + 12.0
                };
                let (dot, r) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, color);
                r.on_hover_text(format!("{text}\nWatch sees saved files. It can’t see an agent thinking, running tests or building."));
                if fits(ui, &text, 0.0) {
                    ui.label(RichText::new(text).color(p.dim));
                }
                for a in &s.agents {
                    let label = if a.count > 1 { format!("{} ×{}", a.name, a.count) } else { a.name.to_string() };
                    if !fits(ui, &label, 16.0) {
                        break;
                    }
                    Frame::new().fill(p.raised).corner_radius(6).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
                        ui.label(RichText::new(label).size(12.5));
                    })
                    .response
                    .on_hover_text("Running inside this project right now. Edits by any other tool are shown too.");
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, p, "\u{E713}", "Settings (Ctrl+,)", true).clicked() {
                        self.show_settings = true;
                    }
                    if icon_button(ui, p, "\u{E897}", "Help: what everything means (F1)", true).clicked() {
                        self.show_help = true;
                    }
                    if icon_button(ui, p, if self.st.on_top { "\u{E77A}" } else { "\u{E718}" }, if self.st.on_top { "Stop keeping on top" } else { "Keep on top of other windows" }, true).clicked() {
                        self.st.on_top = !self.st.on_top;
                    }
                    let label = match s.waiting() { 0 => "Follow".to_string(), n => format!("Follow · {n} next") };
                    if pill(ui, p, &label, s.follow, "Show each file as it is edited (F). Files saved together are shown one after another. Picking a file yourself pauses this.").clicked() {
                        let on = !s.follow;
                        s.set_follow(on);
                        self.st.follow = on;
                    }
                    if !s.state.notes.is_empty() {
                        let n = s.state.notes.len();
                        if ui.button(format!("{n} note{}", if n == 1 { "" } else { "s" })).on_hover_text("Your notes for the agent, ready to copy").clicked() {
                            self.show_notes = true;
                        }
                    }
                    source_menu(ui, p, s);
                    let used = ui.min_rect().width();
                    ui.data_mut(|d| d.insert_temp(right_id, used));
                });
            });
        });
        if choose {
            self.pick_folder(&ctx);
        }
        if let Some(o) = open {
            self.open(&ctx, &o);
        }
    }
}

fn source_menu(ui: &mut Ui, p: &Palette, s: &mut Session) {
    let when = format!("Since checkpoint ({})", since(age(s.checkpoint)));
    let label = match &s.source {
        Source::Uncommitted => "Uncommitted changes".to_string(),
        Source::Checkpoint => when.clone(),
        Source::Branch => format!("Compared with {}", s.fork.as_ref().map_or("base", |f| &f.0)),
        Source::Commit(c) => format!("Commit {}", &c[..c.len().min(8)]),
    };
    let mut next = None;
    ui.menu_button(format!("{label}  ⏷"), |ui| {
        ui.set_min_width(300.0);
        let mut item = |ui: &mut Ui, src: Source, title: &str, about: &str| {
            if ui.selectable_label(s.source == src, title).on_hover_text(about).clicked() {
                next = Some(src);
                ui.close();
            }
        };
        item(ui, Source::Uncommitted, "Uncommitted changes", "Everything not yet committed. Files disappear once the agent commits them.");
        item(ui, Source::Checkpoint, &when, "Everything that changed since the checkpoint, including what the agent has committed. A checkpoint is set when you open the project.");
        if let Some((name, _)) = &s.fork {
            item(ui, Source::Branch, &format!("Compared with {name}"), "Everything this branch changed since it left that branch, committed or not.");
        }
        ui.separator();
        if ui.button("Set checkpoint now").on_hover_text("Start fresh from the current state, for example before giving an agent its next task. Your files are not touched.").clicked() {
            s.send(Cmd::Checkpoint);
            next = Some(Source::Checkpoint);
            ui.close();
        }
        if ui.button("Copy these changes for an AI review").on_hover_text("Copies every change in this list as one prompt. Files that may hold passwords are left out.").clicked() {
            s.send(Cmd::Export(None));
            ui.close();
        }
    })
    .response
    .on_hover_text("What the changes are compared with");
    if let Some(n) = next {
        s.set_source(n, None);
        s.tab = Tab::Changes;
    }
    let _ = p;
}

// ---------------------------------------------------------------- sidebar

impl App {
    fn sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        let st = self.st.clone();
        let Some(s) = &mut self.session else { return };
        let frame = Frame::new().fill(p.panel);
        // The divider takes its highlight from here; everything inside keeps the usual style.
        let style = ui.style().clone();
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.hovered.fg_stroke = Stroke::new(1.0, p.accent.gamma_multiply(0.6));
        widgets.active.fg_stroke = Stroke::new(1.0, p.accent);
        let range = self.side.range(ui.available_width());
        let shown = Panel::left("side").frame(frame).resizable(true).default_size(330.0).size_range(range).show(ui, |ui| {
            ui.set_style(style.clone());
            ui.spacing_mut().item_spacing.y = 0.0;
            Frame::new().inner_margin(Margin { left: 10, right: 10, top: 9, bottom: 8 }).show(ui, |ui| {
                let tabs = [
                    (Tab::Changes, "Changes", "Files that differ right now"),
                    (Tab::Activity, "Timeline", "Every edit as it happened, one step at a time"),
                    (Tab::Commits, "Commits", "Look inside recent commits"),
                    (Tab::Files, "Files", "Open any file in the project"),
                ];
                if let Some(t) = segmented_wide(ui, p, s.tab, &tabs) {
                    s.tab = t;
                    s.filter.clear();
                    s.scroll_list = true;
                    match t {
                        Tab::Changes => s.show_changes(),
                        Tab::Commits if s.commits.is_none() => s.send(Cmd::LoadCommits),
                        Tab::Files if s.all_files.is_none() => s.send(Cmd::LoadFiles),
                        _ => {}
                    }
                }
                ui.add_space(8.0);
                ui.add(TextEdit::singleline(&mut s.filter).hint_text("Filter").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 5)));
            });
            if let Some(e) = &s.error {
                Frame::new().fill(p.del_bg).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(e).color(p.del)).wrap());
                });
            }
            match s.tab {
                Tab::Changes => changes_tab(ui, p, s, &st),
                Tab::Activity => timeline_tab(ui, p, s),
                Tab::Commits => commits_tab(ui, p, s),
                Tab::Files => files_tab(ui, p, s),
            }
        });
        ui.set_style(style);
        self.side.shown(shown.response.rect.width());
    }
}

fn hint(ui: &mut Ui, p: &Palette, text: &str) {
    Frame::new().inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(text).color(p.dim)).wrap());
    });
}

/// Virtualised list that can bring one row into view.
fn list(ui: &mut Ui, id: &str, h: f32, n: usize, reveal: Option<usize>, mut add: impl FnMut(&mut Ui, usize)) {
    let mut area = ScrollArea::vertical().id_salt(id).auto_shrink(false);
    let state_id = ui.scope_id().with((id, "offset"));
    if let Some(i) = reveal {
        let view = ui.available_height();
        let cur: f32 = ui.data(|d| d.get_temp(state_id)).unwrap_or(0.0);
        let y = i as f32 * h;
        if y < cur || y + h > cur + view {
            area = area.vertical_scroll_offset((y - view * 0.3).max(0.0));
        }
    }
    let out = area.show_rows(ui, h, n, |ui, range| range.for_each(|i| add(ui, i)));
    ui.data_mut(|d| d.insert_temp(state_id, out.state.clamped_offset().y));
}

fn changes_tab(ui: &mut Ui, p: &Palette, s: &mut Session, st: &Settings) {
    if let Some(c) = s.commit.clone().filter(|_| matches!(s.source, Source::Commit(_))) {
        let mut close = false;
        Frame::new().fill(p.raised).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.add(egui::Button::new("Back to live").fill(p.bg)).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(&c.subject).truncate()));
                });
            });
        });
        if close {
            s.set_source(Source::Uncommitted, None);
        }
    }
    let q = s.filter.to_lowercase();
    let shown: Vec<usize> = (0..s.files.len()).filter(|&i| q.is_empty() || s.files[i].path.to_lowercase().contains(&q)).collect();
    let (adds, dels) = shown.iter().fold((0, 0), |(a, d), &i| (a + s.files[i].adds, d + s.files[i].dels));
    let unseen = shown.iter().filter(|&&i| s.unseen(&s.files[i])).count();
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let done = shown.iter().filter(|&&i| s.reviewed(&s.files[i])).count();
    let total = group(shown.len() as u32);
    let mut left = if done > 0 { format!("{done} of {total} reviewed") } else { format!("{total} file{}", if shown.len() == 1 { "" } else { "s" }) };
    if unseen > 0 {
        left += &format!(" · {unseen} unseen");
    }
    let used = counts(ui.painter(), p, bar.max.x - 16.0, bar.center().y, adds, dels);
    fit(ui.painter(), bar.min.x + 16.0, bar.center().y, &left, FontId::proportional(12.0), p.dim, bar.width() - 40.0 - used);
    if unseen > 0 && ui.interact(bar, ui.scope_id().with("seen"), Sense::click()).on_hover_text("Click to mark all as seen").clicked() {
        s.mark_all_seen();
    }

    if shown.is_empty() {
        let t = match (&s.source, s.ready) {
            (_, false) => "Reading the project…",
            _ if !q.is_empty() => "No changed files match the filter.",
            (Source::Uncommitted, _) => "Nothing uncommitted. Edits will appear here the moment they are saved.",
            (Source::Commit(_), _) => "No file changes in this commit.",
            _ => "Nothing has changed since then.",
        };
        hint(ui, p, t);
        return;
    }
    let cur = match &s.sel {
        Some(Sel::Change(c)) => shown.iter().position(|&i| s.files[i].path == *c),
        _ => None,
    };
    let reveal = if std::mem::take(&mut s.scroll_list) { cur } else { None };
    let live = !matches!(s.source, Source::Commit(_));
    let (mut picked, mut toggle, mut export, mut told) = (None, None, None, None);
    list(ui, "changes", ROW, shown.len(), reveal, |ui, n| {
        let f = &s.files[shown[n]];
        let (r, resp) = row(ui, p, ROW, cur == Some(n), &f.path);
        let (dir, name) = split_path(&f.path);
        let mid = r.center().y;
        let pt = ui.painter();
        let letter = if f.status == '?' { 'A' } else { f.status };
        pt.text(pos2(r.min.x + 6.0, mid), Align2::CENTER_CENTER, letter, theme::bold(12.0), status_color(p, f.status));
        let mut right = r.max.x;
        let reviewed = s.reviewed(f);
        if live {
            let spot = egui::Rect::from_center_size(pos2(r.max.x - 5.0, mid), vec2(22.0, ROW));
            let tick = ui.interact(spot, resp.id.with("tick"), Sense::click());
            tick.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, reviewed, format!("Reviewed {}", f.path)));
            if reviewed || resp.hovered() || tick.hovered() {
                let c = if reviewed { p.add } else if tick.hovered() { p.text } else { p.faint };
                pt.text(spot.center(), Align2::CENTER_CENTER, "\u{E73E}", theme::icon(12.0), c);
            }
            if tick.on_hover_text(if reviewed { "Reviewed. The mark goes away if the file is edited again." } else { "Mark as reviewed (R)" }).clicked() {
                toggle = Some(f.path.clone());
            }
            right -= 20.0;
        }
        right -= counts(pt, p, right, mid, f.adds, f.dels);
        if st.warn_risky && !f.risks.is_empty() {
            pt.text(pos2(right - 7.0, mid), Align2::CENTER_CENTER, "\u{E7BA}", theme::icon(12.0), p.warn);
            right -= 18.0;
        }
        if s.unseen(f) {
            pt.circle_filled(pos2(right - 4.0, mid), 3.0, p.accent);
            right -= 14.0;
        }
        let x = r.min.x + 20.0;
        let font = if s.unseen(f) { theme::bold(13.5) } else { FontId::proportional(13.5) };
        let w = fit(pt, x, mid, name, font, if f.status == 'D' || reviewed { p.dim } else { p.text }, right - x - 6.0);
        let place = match &f.orig {
            Some(o) => came_from(o, &f.path),
            None => dir.to_string(),
        };
        fit(pt, x + w + 8.0, mid, &place, FontId::proportional(12.0), p.faint, right - x - w - 16.0);
        let hot = f.modified.map(age).filter(|a| *a < Duration::from_millis(2500) && !matches!(s.source, Source::Commit(_)));
        if let Some(a) = hot {
            let k = 1.0 - a.as_secs_f32() / 2.5;
            pt.rect_filled(egui::Rect::from_min_size(pos2(r.min.x - 14.0, r.min.y + 4.0), vec2(3.0, ROW - 8.0)), 1.5, p.accent.gamma_multiply(k));
            ui.ctx().request_repaint_after(Duration::from_millis(66));
        }
        if resp.clicked() {
            picked = Some(f.path.clone());
        }
        let file = abs(&s.root, &f.path);
        resp.context_menu(|ui| {
            if ui.button("Copy this change for an AI review").clicked() {
                export = Some(f.path.clone());
                ui.close();
            }
            ui.separator();
            if let Some(t) = file_menu(ui, &file, &f.path, &st.editor, 1) {
                told = Some(t);
            }
        });
        let when = f.modified.map_or(String::new(), |m| format!(", saved {}", since(age(m))));
        let from = f.orig.as_ref().map_or(String::new(), |o| format!("\nfrom {o}"));
        let risks = if st.warn_risky { f.risks.iter().map(|r| format!("\n⚠ {r}")).collect() } else { String::new() };
        resp.on_hover_text(format!("{}{from}\n{}{when}{risks}", f.path, status_word(f.status)));
    });
    s.news.extend(told);
    if let Some(p) = toggle {
        s.toggle_reviewed(&p);
    }
    if let Some(p) = export {
        s.send(Cmd::Export(Some(p)));
    }
    if let Some(path) = picked {
        s.pick(Sel::Change(path));
    }
}

/// What to look at right now, as a note about to be written.
fn note_here(s: &Session) -> Option<Draft> {
    let f = s.shown.as_ref()?;
    let (code, lines, removed) = match s.view.as_ref().and_then(|v| v.picked()) {
        Some((c, l, r)) => (c, Some(l), r),
        None => (String::new(), None, false),
    };
    Some(Draft::new(Note { path: f.path.clone(), lines, removed, code, text: String::new() }))
}

fn file_menu(ui: &mut Ui, file: &Path, rel: &str, editor: &str, line: u32) -> Option<(String, bool)> {
    let (mut done, mut told) = (false, None);
    if ui.add_enabled(file.is_file(), egui::Button::new("Open in editor")).clicked() {
        told = shell::open_in_editor(editor, file, line);
        done = true;
    }
    if ui.button("Show in Explorer").clicked() {
        shell::reveal(file);
        done = true;
    }
    if ui.button("Copy path").clicked() {
        ui.ctx().copy_text(file.display().to_string());
        done = true;
    }
    if ui.button("Copy relative path").clicked() {
        ui.ctx().copy_text(rel.to_string());
        done = true;
    }
    if done {
        ui.close();
    }
    told
}

fn timeline_tab(ui: &mut Ui, p: &Palette, s: &mut Session) {
    let q = s.filter.to_lowercase();
    let matches = |a: &Activity| match &a.kind {
        Kind::Edit { path, orig, .. } => path.to_lowercase().contains(&q) || orig.as_ref().is_some_and(|o| o.to_lowercase().contains(&q)),
        Kind::Commit(c) => c.subject.to_lowercase().contains(&q),
        Kind::Head(t) => t.to_lowercase().contains(&q),
    };
    let shown: Vec<usize> = (0..s.activity.len()).rev().filter(|&i| q.is_empty() || matches(&s.activity[i])).collect();
    if shown.is_empty() {
        hint(ui, p, if q.is_empty() { "Each edit made from now on is recorded here, so you can replay the work step by step, even if it is later overwritten or reverted." } else { "Nothing in the timeline matches the filter." });
        return;
    }
    let cur = match s.sel {
        Some(Sel::Edit(e)) => shown.iter().position(|&i| i + s.base == e),
        _ => None,
    };
    let reveal = if std::mem::take(&mut s.scroll_list) { cur } else { None };
    let (mut picked, mut commit) = (None, None);
    list(ui, "timeline", TALL, shown.len(), reveal, |ui, n| {
        let i = shown[n];
        let a = &s.activity[i];
        let label = match &a.kind {
            Kind::Edit { path, .. } => path.as_str(),
            Kind::Commit(c) => c.subject.as_str(),
            Kind::Head(t) => t.as_str(),
        };
        let (r, resp) = row(ui, p, TALL, cur == Some(n), label);
        let pt = ui.painter();
        let (y1, y2) = (r.min.y + 14.0, r.min.y + 31.0);
        let when = pt.text(pos2(r.max.x, y1), Align2::RIGHT_CENTER, ago(age(a.time)), FontId::proportional(12.0), p.faint);
        let x = r.min.x + 20.0;
        let (color, title, sub) = match &a.kind {
            Kind::Edit { path, orig, status, adds, dels, .. } => {
                let (dir, name) = split_path(path);
                counts(pt, p, r.max.x, y2, *adds, *dels);
                let sub = match orig {
                    Some(o) => format!("Renamed {}", came_from(o, path)),
                    None => format!("{}{}{dir}", status_word(*status), if dir.is_empty() { "" } else { " · " }),
                };
                (status_color(p, *status), name, sub)
            }
            Kind::Commit(c) => (p.accent, c.subject.as_str(), format!("Committed {} by {}", &c.oid[..c.oid.len().min(8)], c.author)),
            Kind::Head(t) => (p.faint, t.as_str(), String::new()),
        };
        pt.vline(r.min.x + 6.0, resp.rect.y_range(), Stroke::new(1.0, p.border));
        pt.circle_filled(pos2(r.min.x + 6.0, y1), 4.0, color);
        fit(pt, x, y1, title, theme::bold(13.0), p.text, when.min.x - x - 8.0);
        fit(pt, x, y2, &sub, FontId::proportional(12.0), p.dim, r.max.x - x - 84.0);
        if resp.clicked() {
            match &a.kind {
                Kind::Edit { .. } => picked = Some(i + s.base),
                Kind::Commit(c) => commit = Some(c.clone()),
                Kind::Head(_) => {}
            }
        }
        resp.on_hover_text(label);
    });
    if let Some(e) = picked {
        s.pick(Sel::Edit(e));
    }
    open_commit(s, commit);
}

fn open_commit(s: &mut Session, c: Option<git::Commit>) {
    if let Some(c) = c {
        s.follow = false;
        s.set_source(Source::Commit(c.oid.clone()), Some(c));
        s.tab = Tab::Changes;
        s.filter.clear();
    }
}

fn commits_tab(ui: &mut Ui, p: &Palette, s: &mut Session) {
    let Some(commits) = &s.commits else { return hint(ui, p, "Loading…") };
    let q = s.filter.to_lowercase();
    let shown: Vec<&git::Commit> = commits.iter().filter(|c| q.is_empty() || c.subject.to_lowercase().contains(&q) || c.author.to_lowercase().contains(&q) || c.oid.starts_with(&q)).collect();
    if shown.is_empty() {
        return hint(ui, p, "No commits to show.");
    }
    let mut picked = None;
    list(ui, "commits", TALL, shown.len(), None, |ui, i| {
        let c = shown[i];
        let (r, resp) = row(ui, p, TALL, s.source == Source::Commit(c.oid.clone()), &c.subject);
        let pt = ui.painter();
        let t = std::time::UNIX_EPOCH + Duration::from_secs(c.time);
        let when = pt.text(pos2(r.max.x, r.min.y + 14.0), Align2::RIGHT_CENTER, ago(age(t)), FontId::proportional(12.0), p.faint);
        fit(pt, r.min.x, r.min.y + 14.0, &c.subject, theme::bold(13.0), p.text, when.min.x - r.min.x - 8.0);
        fit(pt, r.min.x, r.min.y + 31.0, &format!("{} · {}", &c.oid[..c.oid.len().min(8)], c.author), FontId::proportional(12.0), p.dim, r.width());
        if resp.clicked() {
            picked = Some(c.clone());
        }
        resp.on_hover_text(&c.subject);
    });
    open_commit(s, picked);
}

enum Node<'a> {
    Dir(&'a str, usize),
    File(&'a str, usize),
}

/// Lists the visible part of the tree, folders first. `files` must be sorted.
fn flatten<'a>(files: &'a [String], prefix: usize, depth: usize, open: &std::collections::HashSet<String>, out: &mut Vec<Node<'a>>) {
    let mut plain = vec![];
    let mut i = 0;
    while i < files.len() {
        match files[i][prefix..].find('/') {
            Some(n) => {
                let dir = &files[i][..prefix + n];
                let len = files[i..].partition_point(|f| f.len() > dir.len() && f.starts_with(dir) && f.as_bytes()[dir.len()] == b'/');
                out.push(Node::Dir(dir, depth));
                if open.contains(dir) {
                    flatten(&files[i..i + len], dir.len() + 1, depth + 1, open, out);
                }
                i += len;
            }
            None => {
                plain.push(Node::File(&files[i], depth));
                i += 1;
            }
        }
    }
    out.extend(plain);
}

fn files_tab(ui: &mut Ui, p: &Palette, s: &mut Session) {
    let Some(files) = &s.all_files else { return hint(ui, p, "Loading…") };
    let q = s.filter.to_lowercase();
    let mut nodes = vec![];
    if q.is_empty() {
        flatten(files, 0, 0, &s.expanded, &mut nodes);
    } else {
        nodes.extend(files.iter().filter(|f| f.to_lowercase().contains(&q)).map(|f| Node::File(f, 0)));
    }
    if nodes.is_empty() {
        return hint(ui, p, "No files match.");
    }
    let (mut toggle, mut picked) = (None, None);
    list(ui, "files", 26.0, nodes.len(), None, |ui, i| {
        let (path, depth, dir) = match nodes[i] {
            Node::Dir(d, n) => (d, n, true),
            Node::File(f, n) => (f, n, false),
        };
        let selected = matches!(&s.sel, Some(Sel::Browse(b)) if b == path) && !dir;
        let (r, resp) = row(ui, p, 26.0, selected, path);
        let (parent, name) = split_path(path);
        let x = r.min.x + depth as f32 * 14.0;
        let mid = r.center().y;
        let pt = ui.painter();
        if dir {
            let glyph = if s.expanded.contains(path) { "\u{E70D}" } else { "\u{E76C}" };
            pt.text(pos2(x + 4.0, mid), Align2::CENTER_CENTER, glyph, theme::icon(9.0), p.dim);
        }
        let w = fit(pt, x + 16.0, mid, name, FontId::proportional(13.5), p.text, r.max.x - x - 16.0);
        if !q.is_empty() {
            fit(pt, x + 24.0 + w, mid, parent, FontId::proportional(12.0), p.faint, r.max.x - x - w - 24.0);
        }
        if resp.clicked() {
            if dir { toggle = Some(path.to_string()) } else { picked = Some(path.to_string()) }
        }
    });
    if let Some(d) = toggle
        && !s.expanded.remove(&d)
    {
        s.expanded.insert(d);
    }
    if let Some(f) = picked {
        s.pick(Sel::Browse(f));
    }
}

// ---------------------------------------------------------------- content

impl App {
    fn content(&mut self, ui: &mut Ui, p: &Palette) {
        let Some(s) = &mut self.session else { return };
        let frame = Frame::new().fill(p.bg);
        egui::CentralPanel::no_frame().frame(frame).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let Some(f) = s.shown.clone() else {
                if let Some(c) = s.last_commit().cloned().filter(|_| s.source == Source::Uncommitted && s.files.is_empty()) {
                    center_message(ui, p, "Everything is committed", &format!("“{}”, {}", c.subject, since(age(std::time::UNIX_EPOCH + Duration::from_secs(c.time)))));
                    ui.add_space(12.0);
                    let go = ui.vertical_centered(|ui| ui.button("See what was committed").clicked()).inner;
                    open_commit(s, go.then_some(c));
                    return;
                }
                let (a, b) = if s.ready { ("Nothing to show yet", "When a file in this project changes, its diff appears here.") } else { ("Reading the project…", "") };
                center_message(ui, p, a, b);
                return;
            };
            let browsing = matches!(s.sel, Some(Sel::Browse(_)));
            let edit = match s.sel {
                Some(Sel::Edit(i)) => Some(i),
                _ => None,
            };
            let file = abs(&s.root, &f.path);
            let line = s.view.as_ref().map_or(1, |v| v.line());
            let (mut told, mut confirm) = (None, None);
            let live = !matches!(s.source, Source::Commit(_));
            // Where space is short the name matters more than buttons that have keys.
            let narrow = ui.available_width() < 470.0;
            Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.menu_button("⋯", |ui| {
                            ui.set_min_width(220.0);
                            told = file_menu(ui, &file, &f.path, &self.st.editor, line);
                            ui.separator();
                            if ui.button("Add a note for the agent… (C)").clicked() {
                                self.draft = note_here(s);
                                ui.close();
                            }
                            if edit.is_none() && !browsing {
                                if ui.button("Copy this change for an AI review").clicked() {
                                    s.send(Cmd::Export(Some(f.path.clone())));
                                    ui.close();
                                }
                                if live && !s.settled && f.status != 'S' && ui.button("Undo all changes to this file…").clicked() {
                                    let gone = f.base == Content::None;
                                    confirm = Some(Confirm {
                                        path: f.path.clone(),
                                        to: f.base.clone(),
                                        title: if gone { "Delete this new file?" } else { "Undo all changes to this file?" }.into(),
                                        text: if gone { "It did not exist before. Its contents stay in the timeline, so you can restore it from there." } else { "It goes back to how it was before the changes shown here. The version it has now stays in the timeline, so you can undo this as well." }.into(),
                                    });
                                    ui.close();
                                }
                            }
                            ui.separator();
                            checkbox(ui, p, &mut self.st.ignore_ws, "Ignore whitespace (W)");
                            ui.label(RichText::new("Unchanged lines around edits").small().color(p.dim));
                            ui.horizontal(|ui| {
                                for (n, l) in [(2, "2"), (4, "4"), (10, "10"), (25, "25"), (u32::MAX, "All")] {
                                    ui.selectable_value(&mut self.st.context, n, l);
                                }
                            });
                        })
                        .response
                        .on_hover_text("More options");
                        let modes = [(Mode::Split, "Split", "Side by side (1)"), (Mode::Unified, "Unified", "One column (2)"), (Mode::File, "Full file", "The whole file with changes marked (3)")];
                        if !browsing || f.base != f.target {
                            if let Some(m) = segmented(ui, p, self.st.mode, &modes) {
                                self.st.mode = m;
                            }
                            let n = s.view.as_ref().map_or(0, |v| v.stops.len());
                            if let Some(v) = s.view.as_mut().filter(|_| !narrow) {
                                if icon_button(ui, p, "\u{E70D}", "Next change (N)", n > 0).clicked() {
                                    v.step(true);
                                }
                                if icon_button(ui, p, "\u{E70E}", "Previous change (P)", n > 0).clicked() {
                                    v.step(false);
                                }
                            }
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let (dir, name) = split_path(&f.path);
                            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
                            let pt = ui.painter();
                            let (adds, dels) = s.view.as_ref().map_or((f.adds, f.dels), |v| crate::diff::totals(&v.hunks));
                            let w = fit(pt, r.min.x, r.center().y, name, theme::bold(14.5), p.text, r.width() - if narrow { 50.0 } else { 90.0 });
                            let mut x = r.min.x + w + 10.0;
                            x += 5.0 + counts_left(pt, p, x, r.center().y, adds, dels);
                            let place = match &f.orig {
                                Some(o) if dir.is_empty() => format!("renamed {}", came_from(o, &f.path)),
                                Some(o) => format!("{dir}  ·  renamed {}", came_from(o, &f.path)),
                                None => dir.to_string(),
                            };
                            fit(pt, x, r.center().y, &place, FontId::proportional(12.5), if f.orig.is_some() { p.dim } else { p.faint }, r.max.x - x - 10.0);
                            resp.on_hover_text(match &f.orig {
                                Some(o) => format!("{}\nrenamed from {o}", f.path),
                                None => f.path.clone(),
                            });
                        });
                    });
                });
            });

            // One quiet line of context when this isn't simply the live file.
            let (edits, now) = match edit {
                Some(i) => s.trail_of_edit(i),
                None if browsing || matches!(s.source, Source::Commit(_)) => Default::default(),
                None => (s.edits_of(&f.path), f.path.clone()),
            };
            if let Some(i) = edit {
                let n = edits.iter().position(|e| *e == i);
                let mut act = None;
                let latest = s.files.iter().any(|x| x.path == now) || abs(&s.root, &now).is_file();
                banner(ui, p, |ui| {
                    if icon_button(ui, p, "\u{E76B}", "Earlier edit to this file", n.is_some_and(|n| n > 0)).clicked() {
                        act = Some(Some(false));
                    }
                    if icon_button(ui, p, "\u{E76C}", "Later edit to this file", n.is_some_and(|n| n + 1 < edits.len())).clicked() {
                        act = Some(Some(true));
                    }
                    let when = f.modified.map_or(String::new(), |t| ago(age(t)));
                    let pos = n.map_or(String::new(), |n| format!("Edit {} of {}", n + 1, edits.len()));
                    let word = if narrow { String::new() } else { format!(" · {}", status_word(f.status)) };
                    ui.label(RichText::new(format!("{pos}{word} · {when}")).color(p.dim));
                    if ui.button("Show current").on_hover_text("Go to this file as it is now").clicked() {
                        act = Some(None);
                    }
                    ui.menu_button("Restore  ⏷", |ui| {
                        ui.set_min_width(230.0);
                        for (label, to, which) in [("File as it was after this edit…", &f.target, "right after"), ("File as it was before this edit…", &f.base, "right before")] {
                            let kept = !matches!(to, Content::Work(_));
                            if ui.add_enabled(kept, egui::Button::new(label)).clicked() {
                                let gone = *to == Content::None;
                                confirm = Some(Confirm {
                                    path: now.clone(),
                                    to: to.clone(),
                                    title: if gone { "Delete this file?" } else { "Restore this version?" }.into(),
                                    text: format!(
                                        "{} {which} this edit, made {}. {}",
                                        if gone { "The file did not exist" } else { "The whole file goes back to how it was" },
                                        f.modified.map_or("earlier".into(), |t| since(age(t))),
                                        if latest { "The version it has now stays in the timeline, so you can undo this as well." } else { "The file does not exist right now, so nothing is replaced." }
                                    ),
                                });
                                ui.close();
                            }
                        }
                    })
                    .response
                    .on_hover_text("Put the file back to this point in its history");
                });
                match act {
                    Some(Some(fwd)) => s.step_edit(fwd, true),
                    Some(None) if s.files.iter().any(|x| x.path == now) => s.pick(Sel::Change(now)),
                    Some(None) => s.pick(Sel::Browse(now)),
                    None => {}
                }
            } else if s.settled {
                banner(ui, p, |ui| {
                    ui.label(RichText::new("This file no longer differs: it was committed or reverted. This is the last diff.").color(p.dim));
                });
            } else if live && !browsing {
                let (mut go, mut mark) = (false, false);
                let reviewed = s.reviewed(&f);
                banner(ui, p, |ui| {
                    if edits.is_empty() {
                        ui.label(RichText::new("Changed before Watch was opened").color(p.dim));
                    } else {
                        ui.label(RichText::new(format!("Edited {} time{}", edits.len(), if edits.len() == 1 { "" } else { "s" })).color(p.dim));
                        go = ui.button("Step through edits").clicked();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        mark = pill(ui, p, "Reviewed", reviewed, "Mark this file as reviewed and go to the next one (R). The mark goes away if the file is edited again.").clicked();
                    });
                });
                if mark {
                    s.review_and_next();
                }
                if go {
                    s.tab = Tab::Activity;
                    s.pick(Sel::Edit(*edits.last().unwrap()));
                }
            }

            if self.st.warn_risky && edit.is_none() && !browsing && !f.risks.is_empty() {
                let mut ask = false;
                let text = f.risks.join(" · ");
                Frame::new().fill(p.warn.gamma_multiply(0.14)).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ask = ui.button("Ask the agent…").on_hover_text("Write a note about this").clicked();
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.label(RichText::new("\u{E7BA}").font(theme::icon(13.0)).color(p.warn));
                                ui.add(egui::Label::new(RichText::new(&text).color(p.text)).truncate()).on_hover_text(&text);
                            });
                        });
                    });
                });
                if ask {
                    self.draft = Some(Draft::new(Note { path: f.path.clone(), text: format!("Why was this needed? {}.", f.risks.join(". ")), ..Default::default() }));
                }
            }
            self.confirm = confirm.or(self.confirm.take());
            s.news.extend(told);

            let covered = self.show_settings || self.show_help || self.ask_menu || self.show_notes || self.draft.is_some() || self.confirm.is_some();
            let Some(v) = &mut s.view else { return };
            v.covered = covered;
            if self.find_open {
                banner(ui, p, |ui| {
                    let r = ui.add(TextEdit::singleline(&mut v.find).hint_text("Find in this diff").desired_width(260.0).margin(Margin::symmetric(8, 4)));
                    if std::mem::take(&mut self.focus_find) {
                        r.request_focus();
                    }
                    if r.changed() {
                        v.search(true);
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let back = ui.input(|i| i.modifiers.shift);
                        v.next_hit(!back);
                        r.request_focus();
                    }
                    if icon_button(ui, p, "\u{E70E}", "Previous match (Shift+Enter)", true).clicked() {
                        v.next_hit(false);
                    }
                    if icon_button(ui, p, "\u{E70D}", "Next match (Enter)", true).clicked() {
                        v.next_hit(true);
                    }
                    ui.label(RichText::new(v.hit_label()).color(p.dim));
                });
            }
            let one_sided = v.old.kind == DocKind::Missing || v.new.kind == DocKind::Missing;
            let mode = match self.st.mode {
                _ if browsing && f.base == f.target => Mode::File,
                // Nothing to put side by side for a new or deleted file.
                Mode::Split if one_sided => Mode::Unified,
                m => m,
            };
            v.configure(mode, self.st.context);

            if let Some((a, b)) = explain(v, &f) {
                center_message(ui, p, &a, &b);
                return;
            }
            if v.hunks.is_empty() && !browsing {
                banner(ui, p, |ui| {
                    let t = match &f.orig {
                        Some(o) => format!("Renamed from {o}. The text is unchanged."),
                        None => "No visible text changes: only line endings, whitespace, or file details differ.".into(),
                    };
                    ui.label(RichText::new(t).color(p.dim));
                });
            }
            match v.ui(ui, p, self.st.font_size) {
                Some(Ask::Open(line)) => s.news.extend(shell::open_in_editor(&self.st.editor, &file, line)),
                Some(Ask::Note) => self.draft = note_here(s),
                None => {}
            }
        });
    }
}

fn counts_left(pt: &egui::Painter, p: &Palette, x: f32, mid: f32, adds: u32, dels: u32) -> f32 {
    let mut end = x;
    for (n, sign, c) in [(adds, "+", p.add), (dels, "−", p.del)] {
        if n > 0 {
            end = pt.text(pos2(end, mid), Align2::LEFT_CENTER, format!("{sign}{}", group(n)), FontId::proportional(12.5), c).max.x + 6.0;
        }
    }
    end - x
}

fn banner(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui)) {
    Frame::new().fill(p.panel).inner_margin(Margin { left: 12, right: 12, top: 0, bottom: 7 }).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(add);
    });
}

/// Reasons there is no text to show.
fn explain(v: &crate::view::View, f: &crate::engine::FileEntry) -> Option<(String, String)> {
    if let Some(e) = &v.error {
        return Some(("This version can’t be shown".into(), e.clone()));
    }
    let size = |b: u64| match b {
        0..=1023 => format!("{b} bytes"),
        1024..=1048575 => format!("{:.1} KB", b as f64 / 1024.0),
        _ => format!("{:.1} MB", b as f64 / 1048576.0),
    };
    let (o, n) = (&v.old, &v.new);
    let either = |k| o.kind == k || n.kind == k;
    if either(DocKind::Binary) {
        let t = match (o.kind, n.kind) {
            (DocKind::Missing, _) => format!("Added, {}", size(n.size)),
            (_, DocKind::Missing) => format!("Deleted, was {}", size(o.size)),
            _ => format!("{} before, {} now", size(o.size), size(n.size)),
        };
        return Some(("Binary file".into(), t));
    }
    if either(DocKind::TooLarge) {
        return Some(("Too large to compare".into(), format!("This file is {}.", size(o.size.max(n.size)))));
    }
    if either(DocKind::Directory) || f.status == 'S' {
        return Some(("Submodule".into(), "This is a separate git project. Open its folder in Watch to see inside.".into()));
    }
    if o.kind == DocKind::Missing && n.kind == DocKind::Missing {
        return Some(("This file no longer exists".into(), "It was deleted or moved. Its earlier edits are still in the timeline.".into()));
    }
    if o.len() == 0 && n.len() == 0 {
        return Some(("Empty file".into(), String::new()));
    }
    None
}

fn center_message(ui: &mut Ui, p: &Palette, title: &str, text: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.36);
        ui.label(RichText::new(title).heading());
        ui.add_space(8.0);
        ui.add(egui::Label::new(RichText::new(text).color(p.dim)).wrap());
    });
}

// ---------------------------------------------------------------- start page and dialogs

impl App {
    fn start_page(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let mut open = None;
        let mut failed = None;
        let frame = Frame::new().fill(p.bg);
        egui::CentralPanel::no_frame().frame(frame).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(460.0);
                ui.add_space((ui.available_height() * 0.16).max(24.0));
                let (title, text) = match &self.problem {
                    Some((a, b)) => (a.as_str(), b.as_str()),
                    None => ("Watch your agents work", "Open a git project to see every file change as it happens, whichever AI tool is making it."),
                };
                ui.label(RichText::new(title).font(theme::bold(24.0)));
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(text).color(p.dim)).wrap());
                ui.add_space(16.0);
                let on_accent = if ctx.theme() == egui::Theme::Dark { p.bg } else { egui::Color32::WHITE };
                let main = |text: &str| egui::Button::new(RichText::new(text).color(on_accent)).fill(p.accent).min_size(vec2(150.0, 34.0));
                let pick = if let Some((path, dir)) = &self.untrusted {
                    let tip = format!("Adds this folder to the ones git trusts:\ngit config --global --add safe.directory {dir}");
                    if ui.add(main("Trust this project")).on_hover_text(tip).clicked() {
                        match git::trust(dir) {
                            Ok(()) => open = Some(path.clone()),
                            Err(e) => failed = Some(format!("Git could not save this: {e}")),
                        }
                    }
                    ui.add_space(8.0);
                    ui.add(egui::Button::new("Open another folder…"))
                } else {
                    ui.add(main("Open folder…"))
                };
                if pick.clicked() {
                    self.pick_folder(&ctx);
                }
                ui.add_space(8.0);
                ui.label(RichText::new("or drop a folder here").small().color(p.faint));
                ui.add_space(22.0);
                self.recents.check(&ctx, &self.st.recents);
                let recents = self.recents.present(&self.st.recents);
                if !recents.is_empty() {
                    ScrollArea::vertical().max_height((ui.available_height() - 50.0).max(80.0)).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for r in recents {
                            let (rect, resp) = row(ui, p, TALL, false, r);
                            let name = Path::new(r).file_name().map_or(r.clone(), |n| n.to_string_lossy().into_owned());
                            fit(ui.painter(), rect.min.x, rect.min.y + 14.0, &name, theme::bold(13.5), p.text, rect.width());
                            fit(ui.painter(), rect.min.x, rect.min.y + 31.0, r, FontId::proportional(12.0), p.faint, rect.width());
                            if resp.clicked() {
                                open = Some(PathBuf::from(r));
                            }
                        }
                    });
                }
                ui.add_space(8.0);
                if ui.button("Settings").clicked() {
                    self.show_settings = true;
                }
                if ui.button("Help").clicked() {
                    self.show_help = true;
                }
            });
        });
        if let Some(e) = failed {
            self.say(e, true);
        }
        if let Some(o) = open {
            self.open(&ctx, &o);
        }
    }

    fn note_dialog(&mut self, ctx: &Context, p: &Palette) {
        let Some(d) = &mut self.draft else { return };
        let done = notes::write(ctx, p, d, dialog_frame(p));
        if matches!(done, notes::Done::Keep) {
            return;
        }
        let (Some(d), Some(s)) = (self.draft.take(), &mut self.session) else { return };
        match done {
            notes::Done::Save => match d.at.and_then(|i| s.state.notes.get_mut(i)) {
                Some(n) => *n = d.note,
                None => {
                    s.state.notes.push(d.note);
                    self.say("Note saved. Add more, then copy them all from the top bar.".into(), false);
                }
            },
            notes::Done::Copy => {
                ctx.copy_text(notes_prompt(&[d.note]));
                self.say("Copied. Paste it into your AI tool.".into(), false);
            }
            _ => {}
        }
    }

    fn notes_dialog(&mut self, ctx: &Context, p: &Palette) {
        let Some(s) = &mut self.session else { return };
        let act = notes::list(ctx, p, &s.state.notes, dialog_frame(p));
        match act {
            Some(notes::Act::Edit(i)) => self.draft = Some(Draft { note: s.state.notes[i].clone(), at: Some(i), fresh: true }),
            Some(notes::Act::Remove(i)) => {
                s.state.notes.remove(i);
            }
            Some(notes::Act::Clear) => s.state.notes.clear(),
            Some(notes::Act::Copy) => {
                let n = s.state.notes.len();
                ctx.copy_text(notes_prompt(&s.state.notes));
                self.say(format!("Copied {n} note{}. Paste into your AI tool.", if n == 1 { "" } else { "s" }), false);
                self.show_notes = false;
                return;
            }
            Some(notes::Act::Close) => self.show_notes = false,
            None => {}
        }
        self.show_notes &= self.session.as_ref().is_some_and(|s| !s.state.notes.is_empty());
    }

    fn toast_ui(&mut self, ctx: &Context, p: &Palette) {
        let Some((text, bad, at)) = &self.toast else { return };
        let Some(left) = TOAST.checked_sub(at.elapsed()).filter(|d| !d.is_zero()) else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left);
        let r = egui::Area::new(egui::Id::unique("toast")).order(egui::Order::Tooltip).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -22.0)).show(ctx, |ui| {
            Frame::new().fill(p.panel).stroke(Stroke::new(1.0, if *bad { p.warn } else { p.border })).corner_radius(9).inner_margin(Margin::symmetric(14, 9)).show(ui, |ui| {
                ui.set_max_width((ctx.content_rect().width() - 80.0).min(560.0));
                ui.add(egui::Label::new(RichText::new(text).color(p.text)).wrap());
            });
        });
        if r.response.interact(Sense::click()).clicked() {
            self.toast = None;
        }
    }

    fn set_menu(&mut self, on: bool) {
        self.menu_error = shell::set_menu(on).err().map(|e| format!("Windows refused the change: {e}"));
        self.menu_on = shell::menu_enabled();
    }

    fn first_run(&mut self, ctx: &Context, p: &Palette) {
        Modal::new(egui::Id::unique("first")).frame(dialog_frame(p)).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading("Add “Watch Changes” to the right-click menu?");
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new("Right-click any git project folder in Explorer and choose “Watch Changes” to open it here. You can change this later in Settings.").color(p.dim)).wrap());
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let label = RichText::new("Add to menu").color(if ctx.theme() == egui::Theme::Dark { p.bg } else { egui::Color32::WHITE });
                if ui.add(egui::Button::new(label).fill(p.accent)).clicked() {
                    self.set_menu(true);
                    self.st.asked_menu = true;
                    self.ask_menu = false;
                    // Surface a failure where the switch lives.
                    self.show_settings = self.menu_error.is_some();
                }
                if ui.button("Not now").clicked() {
                    self.st.asked_menu = true;
                    self.ask_menu = false;
                }
            });
        });
    }

    fn settings_dialog(&mut self, ctx: &Context, p: &Palette) {
        self.menu_on = shell::menu_enabled();
        if self.editor.is_none() {
            self.editors = shell::editors();
            self.saved_size = history::size();
        }
        if self.editor.as_ref().is_none_or(|e| e.0 != self.st.editor) {
            self.editor = Some((self.st.editor.clone(), shell::editor(&self.st.editor)));
        }
        let screen = ctx.content_rect().size();
        let r = Modal::new(egui::Id::unique("settings")).frame(dialog_frame(p)).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.heading("Settings");
            ScrollArea::vertical().max_height((screen.y - 160.0).max(120.0)).show(ui, |ui| {
            ui.set_max_width(ui.available_width() - 12.0);
            let line = |ui: &mut Ui, label: &str, add: &mut dyn FnMut(&mut Ui)| {
                ui.horizontal(|ui| {
                    ui.label(label);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| add(ui));
                });
            };
            line(ui, "Theme", &mut |ui| {
                if let Some(t) = segmented(ui, p, self.st.theme, &[(Theme::Light, "Light", ""), (Theme::Dark, "Dark", ""), (Theme::System, "System", "Match Windows")]) {
                    self.st.theme = t;
                }
            });
            line(ui, "Code size", &mut |ui| {
                ui.add(egui::Slider::new(&mut self.st.font_size, 8.0..=28.0).step_by(1.0));
            });
            line(ui, "Open files in", &mut |ui| {
                ui.menu_button("⏷", |ui| {
                    ui.set_min_width(180.0);
                    if ui.button("Choose for me").clicked() {
                        self.st.editor.clear();
                        ui.close();
                    }
                    for (name, command) in &self.editors {
                        if ui.button(*name).clicked() {
                            self.st.editor = command.to_string();
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("Editors found on this PC");
                ui.add(TextEdit::singleline(&mut self.st.editor).desired_width(200.0).hint_text("Choose for me"));
            });
            if let Some((_, e)) = &self.editor {
                let (t, c) = if e.asked { (format!("Opens {}. You can also type a command or the full path of a program.", e.name), p.dim) } else { (format!("Not found on this PC, so {} is used instead.", e.name), p.warn) };
                ui.label(RichText::new(t).small().color(c));
            }
            ui.separator();
            checkbox(ui, p, &mut self.st.history, "Keep the timeline after closing");
            if self.st.history {
                line(ui, "Use at most", &mut |ui| {
                    if let Some(n) = segmented(ui, p, self.st.history_mb, &[(100, "100 MB", ""), (250, "250 MB", ""), (500, "500 MB", ""), (crate::settings::MAX_HISTORY_MB, "1 GB", "")]) {
                        self.st.history_mb = n;
                    }
                });
                line(ui, "Delete after", &mut |ui| {
                    if let Some(n) = segmented(ui, p, self.st.history_days, &[(7, "7 days", ""), (30, "30 days", ""), (90, "90 days", ""), (0, "Never", "Only when space runs out")]) {
                        self.st.history_days = n;
                    }
                });
            }
            line(ui, &format!("Using {:.1} MB for all projects", self.saved_size as f64 / 1048576.0), &mut |ui| {
                if ui.add_enabled(self.saved_size > 0, egui::Button::new("Delete saved timelines")).clicked() {
                    history::clear();
                    self.saved_size = history::size();
                }
            });
            ui.add(egui::Label::new(RichText::new("The oldest go first. Saved as ordinary files on this PC, not encrypted. Contents of files that may hold passwords are never saved.").small().color(p.dim)).wrap());
            ui.separator();
            let mut on = self.menu_on;
            if checkbox(ui, p, &mut on, "Show “Watch Changes” when right-clicking folders").changed() {
                self.set_menu(on);
            }
            if let Some(e) = &self.menu_error {
                ui.label(RichText::new(e).color(p.del));
            }
            checkbox(ui, p, &mut self.st.on_top, "Keep window on top");
            checkbox(ui, p, &mut self.st.fade, "See-through while the mouse is somewhere else");
            if self.st.fade {
                line(ui, "Transparency", &mut |ui| {
                    ui.add(egui::Slider::new(&mut self.st.fade_percent, crate::fade::MIN..=crate::fade::MAX).step_by(5.0).suffix("%"));
                });
                ui.add(egui::Label::new(RichText::new("Move the mouse over Watch and it is solid again. Goes well with “Keep window on top”.").small().color(p.dim)).wrap());
            }
            checkbox(ui, p, &mut self.st.warn_risky, "Warn about risky changes, such as deleted tests");
            checkbox(ui, p, &mut self.st.alert_quiet, "Flash the taskbar when edits stop for 45 seconds");
            ui.separator();
            ui.add(egui::Label::new(RichText::new("Shortcuts:  ↑ ↓ files  ·  N P changes  ·  1 2 3 views  ·  F follow  ·  R reviewed  ·  C note  ·   W whitespace  ·  Ctrl+F find  ·  Ctrl+ + − code size  ·  F5 refresh  ·  F1 help").small().color(p.dim)).wrap());
            ui.label(RichText::new(format!("Watch {}. It changes a file only when you ask it to restore one.", env!("CARGO_PKG_VERSION"))).small().color(p.dim));
            });
            ui.button("Done").clicked()
        });
        if r.inner || r.should_close() {
            self.show_settings = false;
            self.editor = None;
        }
    }
}

fn dialog_frame(p: &Palette) -> Frame {
    Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.border)).corner_radius(12).inner_margin(22)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_gives_way_and_comes_back() {
        let mut s = Side { chosen: 330.0, now: 0.0 };
        assert_eq!(s.range(1200.0), 330.0..=330.0);
        s.shown(330.0);
        assert_eq!(s.range(1200.0), 230.0..=640.0, "free to drag");
        assert_eq!(s.range(700.0), 300.0..=300.0);
        s.shown(300.0);
        assert_eq!(s.range(500.0), 230.0..=230.0, "never narrower than its tabs");
        s.shown(230.0);
        assert_eq!(s.range(1200.0), 330.0..=330.0, "back to the chosen width");
        s.shown(330.0);
        s.shown(500.0);
        assert_eq!(s.range(1200.0), 230.0..=640.0);
        assert_eq!((s.range(800.0), s.range(1200.0)), (400.0..=400.0, 500.0..=500.0), "dragged width is the new choice");
    }

    #[test]
    fn tree_puts_folders_first() {
        let files: Vec<String> = ["a.txt", "src/a.rs", "src/x/b.rs", "src.txt", "z/q"].iter().map(|s| s.to_string()).collect();
        let mut sorted = files.clone();
        sorted.sort();
        let mut out = vec![];
        flatten(&sorted, 0, 0, &["src".to_string()].into(), &mut out);
        let names: Vec<_> = out.iter().map(|n| match n { Node::Dir(d, k) => format!("{k}{d}/"), Node::File(f, k) => format!("{k}{f}") }).collect();
        assert_eq!(names, ["0src/", "1src/x/", "1src/a.rs", "0z/", "0a.txt", "0src.txt"]);
    }
}

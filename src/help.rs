//! The help window: what the main ideas mean, and what the colours stand for.

use crate::theme::{self, Palette};
use crate::widgets::{segmented_wide, status_color};
use eframe::egui::{self, Align2, Color32, Context, FontId, Frame, Modal, Rect, RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Page {
    #[default]
    Ideas,
    Colours,
}

const IDEAS: &[(&str, &[(&str, &str)])] = &[
    (
        "How to use it with an AI agent",
        &[
            ("1  Open", "Before the agent starts, right-click the project folder and choose “Watch Changes”, or use Open folder. It must be a git project."),
            ("2  Start clean", "Commit your own work first, or choose “Set checkpoint now” in the menu at the top right. Either way you will see only what the agent does."),
            ("3  Follow", "Turn on Follow, then give the agent its task."),
            ("4  Watch", "Files open by themselves as they are edited. Click any file to read it in peace, and press F to catch up again."),
            ("5  Review", "When the edits stop, go through the files. Press N for the next change, and R to mark a file as reviewed and go to the next."),
            ("6  Ask for fixes", "Select lines and press C to write a note. When you are done, copy all notes from the top bar and paste them to the agent."),
            ("7  Finish", "Commit if you are happy. Set a new checkpoint before the next task."),
        ],
    ),
    (
        "The four tabs",
        &[
            ("Changes", "Files that are different right now, newest first. This is the total result of the work so far."),
            ("Timeline", "Every edit as it happens, in real time. If a file is edited five times, you get five entries, even if the work is later undone."),
            ("Commits", "Recent commits. Click one to see what it changed, then “Back to live” to return."),
            ("Files", "Every file in the project, changed or not, for reading."),
        ],
    ),
    (
        "Watching and replaying",
        &[
            ("Follow", "Watch work live. Shows each file as it is edited, one after another when several are saved together. Picking a file yourself pauses it, so you are never pulled away. Press F to resume."),
            ("Step through edits", "Replay work that already happened. Shows one edit at a time and only what that edit changed. ‹ › stay within one file, ↑ ↓ go through all edits."),
            ("Unseen", "A file that changed since you last looked at it. Click the line that counts the files to mark them all as seen."),
        ],
    ),
    (
        "Working with your agent",
        &[
            ("Notes", "Select lines and press C, or right-click them. Notes are collected with their file, line numbers and code, and copied as one message."),
            ("AI review", "“Copy these changes for an AI review”, in the menu at the top right, copies all changes as a prompt. Paste it into any AI tool for a second opinion."),
            ("Reviewed", "A green tick on files you have checked (R). It goes away by itself if the file is edited again."),
            ("Warnings", "An amber triangle marks changes worth a second look: tests removed or turned off, large deletions, files that may hold passwords, and secret keys in the code."),
            ("Restore", "While stepping through edits, “Restore” puts the file back to that point. “Undo all changes” is in the ⋯ menu. What you replace stays in the timeline."),
        ],
    ),
    (
        "What changes are compared with",
        &[
            ("Uncommitted changes", "Everything since the last commit. This is the usual choice."),
            ("Since checkpoint", "Everything since a moment you choose, or since Watch was opened. Set a checkpoint before giving an agent a task to see only that task’s work, even after it commits."),
            ("Compared with main", "Everything this branch changed. Appears once the branch has a commit of its own."),
        ],
    ),
    (
        "Ways to view a file",
        &[
            ("Split", "Before on the left, after on the right."),
            ("Unified", "One column, with removed lines above added ones."),
            ("Full file", "The whole file as it is now, with changed lines marked."),
        ],
    ),
    (
        "Good to know",
        &[
            ("Any tool works", "Watch looks at the files themselves, so edits by any agent, editor or person appear. A tool’s name in the top bar means it is running in this project, not that it made a certain edit."),
            ("After closing", "The timeline is saved on this PC and is there next time. Settings has its size limit, age limit and an off switch. Edits made while Watch is closed show in Changes, but not one by one."),
            ("See-through window", "Settings can make Watch see-through while the mouse is somewhere else. It is solid again as soon as the mouse is over it."),
            ("Your files", "Watch only changes a file when you ask it to restore one, and asks you first."),
            ("Several projects", "Each project opens in its own window."),
        ],
    ),
    (
        "Shortcuts",
        &[
            ("F", "Follow on or off"),
            ("↑ ↓", "Previous or next file, or edit"),
            ("N  P", "Next or previous change in the file"),
            ("1  2  3", "Split, Unified, Full file"),
            ("R", "Mark as reviewed, then next file"),
            ("C", "Note for the agent about the selected lines"),
            ("W", "Ignore whitespace"),
            ("Ctrl+F", "Find in this file"),
            ("Ctrl + −", "Code size (Ctrl+0 resets it)"),
            ("Ctrl+O", "Open another project"),
            ("F5", "Refresh"),
            ("F1", "This window"),
        ],
    ),
];

/// Returns true when the window should close.
pub fn show(ctx: &Context, p: &Palette, page: &mut Page, frame: Frame) -> bool {
    let screen = ctx.content_rect().size();
    let r = Modal::new(egui::Id::unique("help")).frame(frame).show(ctx, |ui| {
        ui.set_width((screen.x - 90.0).clamp(260.0, 560.0));
        ui.heading("Help");
        ui.add_space(4.0);
        if let Some(n) = segmented_wide(ui, p, *page, &[(Page::Ideas, "How it works", ""), (Page::Colours, "Colours and dots", "")]) {
            *page = n;
        }
        ui.add_space(4.0);
        // The same height on both pages, so switching doesn't move the tabs.
        let h = (screen.y - 210.0).clamp(120.0, 520.0);
        ScrollArea::vertical().id_salt(*page as u8).max_height(h).min_scrolled_height(h).auto_shrink(false).show(ui, |ui| {
            // Keeps text clear of the scrollbar.
            ui.set_max_width(ui.available_width() - 12.0);
            match page {
                Page::Ideas => IDEAS.iter().for_each(|(title, items)| {
                    section(ui, title);
                    items.iter().for_each(|(name, text)| entry(ui, p, 140.0, text, |ui, r| {
                        ui.painter().text(pos2(r.min.x, r.min.y), Align2::LEFT_TOP, name, theme::bold(13.0), p.text);
                    }));
                }),
                Page::Colours => colours(ui, p),
            }
        });
        ui.add_space(8.0);
        ui.button("Done").clicked()
    });
    r.inner || r.should_close()
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).font(theme::bold(14.5)));
    ui.add_space(2.0);
}

/// A sample or name on the left and its meaning, wrapped, on the right.
fn entry(ui: &mut Ui, p: &Palette, left: f32, text: &str, sample: impl FnOnce(&Ui, Rect)) {
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(left, 18.0), Sense::hover());
        sample(ui, r);
        ui.add(egui::Label::new(RichText::new(text).size(13.0).color(p.dim)).wrap());
    });
}

fn colours(ui: &mut Ui, p: &Palette) {
    const LEFT: f32 = 140.0;
    let mono = || FontId::monospace(12.5);
    let line = |ui: &mut Ui, bg: Color32, sign: &str, fg: Color32, word: Color32, text: &str| {
        entry(ui, p, LEFT, text, |ui, r| {
            let pt = ui.painter();
            let r = Rect::from_min_size(r.min, vec2(LEFT - 16.0, 18.0));
            pt.rect_filled(r, 2.0, bg);
            let mid = r.center().y;
            let x = pt.text(pos2(r.min.x + 5.0, mid), Align2::LEFT_CENTER, sign, mono(), fg).max.x + 5.0;
            let a = pt.layout_no_wrap("total = ".into(), mono(), p.text);
            let b = pt.layout_no_wrap("count".into(), mono(), p.text);
            let at = pos2(x + a.size().x, mid - b.size().y / 2.0);
            pt.rect_filled(Rect::from_min_size(at, b.size()), 0.0, word);
            pt.galley(pos2(x, at.y), a, p.text);
            pt.galley(at, b, p.text);
        });
    };
    let dot = |ui: &mut Ui, c: Color32, name: &str, text: &str| {
        entry(ui, p, LEFT, text, |ui, r| {
            ui.painter().circle_filled(pos2(r.min.x + 6.0, r.center().y), 4.0, c);
            ui.painter().text(pos2(r.min.x + 20.0, r.center().y), Align2::LEFT_CENTER, name, theme::bold(13.0), p.text);
        });
    };

    section(ui, "In the code");
    line(ui, p.del_bg, "−", p.del, Color32::TRANSPARENT, "Removed line.");
    line(ui, p.add_bg, "+", p.add, Color32::TRANSPARENT, "Added line.");
    line(ui, p.add_bg, "+", p.add, p.add_word, "Darker shade: the exact words that changed.");
    entry(ui, p, LEFT, "Blue tint that fades: this line changed a moment ago.", |ui, r| {
        let r = Rect::from_min_size(r.min, vec2(LEFT - 16.0, 18.0));
        ui.painter().rect_filled(r, 2.0, p.add_bg);
        ui.painter().rect_filled(r, 2.0, p.accent.gamma_multiply(0.22));
    });
    entry(ui, p, LEFT, "Marks on the scrollbar: where the changes are in the whole file.", |ui, r| {
        let track = Rect::from_min_size(r.min, vec2(14.0, 18.0));
        ui.painter().rect_filled(track, 2.0, p.raised);
        ui.painter().rect_filled(Rect::from_min_size(track.min + vec2(4.0, 3.0), vec2(6.0, 4.0)), 0.0, p.del);
        ui.painter().rect_filled(Rect::from_min_size(track.min + vec2(4.0, 11.0), vec2(6.0, 4.0)), 0.0, p.add);
    });
    entry(ui, p, LEFT, "The change is further along this line. Scroll sideways that way to see it.", |ui, r| {
        for (i, t) in ["‹", "›"].iter().enumerate() {
            let b = Rect::from_min_size(r.min + vec2(i as f32 * 20.0, 0.0), vec2(16.0, 18.0));
            ui.painter().rect_filled(b, 2.0, p.add_word);
            ui.painter().text(b.center(), Align2::CENTER_CENTER, t, FontId::proportional(13.0), p.add);
        }
    });
    entry(ui, p, LEFT, "In Full file view: lines were deleted just above here.", |ui, r| {
        ui.painter().hline(r.min.x..=r.min.x + 44.0, r.center().y, Stroke::new(2.0, p.del));
    });

    section(ui, "In the Changes list");
    for (s, name, text) in [
        ('M', "Modified", "An existing file was edited."),
        ('A', "Added", "A new file."),
        ('D', "Deleted", "The file was removed."),
        ('R', "Renamed", "Same file, new name. The old name is shown beside it."),
        ('U', "Conflict", "A merge needs sorting out by hand."),
        ('S', "Submodule", "A separate git project inside this one."),
    ] {
        entry(ui, p, LEFT, text, |ui, r| {
            ui.painter().text(pos2(r.min.x + 6.0, r.center().y), Align2::CENTER_CENTER, s, theme::bold(12.0), status_color(p, s));
            ui.painter().text(pos2(r.min.x + 20.0, r.center().y), Align2::LEFT_CENTER, name, theme::bold(13.0), p.text);
        });
    }
    dot(ui, p.accent, "Unseen", "Blue dot and bold name: changed since you last looked at it.");
    entry(ui, p, LEFT, "Blue bar at the left edge that fades: saved in the last few seconds.", |ui, r| {
        ui.painter().rect_filled(Rect::from_min_size(r.min + vec2(4.0, 0.0), vec2(3.0, 18.0)), 1.5, p.accent);
        ui.painter().text(pos2(r.min.x + 20.0, r.center().y), Align2::LEFT_CENTER, "Just saved", theme::bold(13.0), p.text);
    });
    for (glyph, c, name, text) in [("\u{E73E}", p.add, "Reviewed", "You marked this version of the file as reviewed."), ("\u{E7BA}", p.warn, "Warning", "Worth a second look. Point at the file to see why.")] {
        entry(ui, p, LEFT, text, |ui, r| {
            ui.painter().text(pos2(r.min.x + 6.0, r.center().y), Align2::CENTER_CENTER, glyph, theme::icon(12.0), c);
            ui.painter().text(pos2(r.min.x + 20.0, r.center().y), Align2::LEFT_CENTER, name, theme::bold(13.0), p.text);
        });
    }
    entry(ui, p, LEFT, "Lines added and removed.", |ui, r| {
        let e = ui.painter().text(pos2(r.min.x, r.center().y), Align2::LEFT_CENTER, "+12", FontId::proportional(12.5), p.add);
        ui.painter().text(pos2(e.max.x + 6.0, r.center().y), Align2::LEFT_CENTER, "−3", FontId::proportional(12.5), p.del);
    });

    section(ui, "Timeline dots");
    dot(ui, status_color(p, 'M'), "Amber", "Modified.");
    dot(ui, status_color(p, 'A'), "Green", "Added.");
    dot(ui, status_color(p, 'D'), "Red", "Deleted.");
    dot(ui, p.accent, "Blue", "Renamed, reverted or committed.");
    dot(ui, p.faint, "Grey", "Switched to another branch or commit.");

    section(ui, "Dot in the top bar");
    dot(ui, p.add, "Green", "Working: a file was edited in the last 15 seconds.");
    dot(ui, p.warn, "Amber", "Nothing has been saved since then. The agent may still be thinking, testing or building.");
    dot(ui, p.faint, "Grey", "Waiting: no edits since Watch was opened.");
}

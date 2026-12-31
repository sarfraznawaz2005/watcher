//! Turning a review into something an agent can act on: notes on lines, which
//! files have been checked, and changes written out as a prompt.

use crate::diff::{self, Doc, Hunk};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub path: String,
    /// First and last line, counted from 1. None is about the whole file.
    pub lines: Option<(u32, u32)>,
    /// The lines are from before the change.
    pub removed: bool,
    pub code: String,
    pub text: String,
}

impl Note {
    pub fn place(&self) -> String {
        match self.lines {
            None => String::new(),
            Some((a, b)) => format!("{}{}", if a == b { format!("line {a}") } else { format!("lines {a}–{b}") }, if self.removed { ", before the change" } else { "" }),
        }
    }
}

/// What the user has done with a project, kept next to its saved timeline.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The version of each file that was marked as reviewed.
    pub reviewed: BTreeMap<String, u64>,
    pub notes: Vec<Note>,
}

impl State {
    pub fn load(dir: &Path) -> State {
        std::fs::read(dir.join("review.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) {
        let file = dir.join("review.json");
        if *self == State::default() {
            let _ = std::fs::remove_file(file);
        } else if std::fs::create_dir_all(dir).is_ok()
            && let Ok(j) = serde_json::to_vec_pretty(self)
        {
            crate::settings::write(&file, &j);
        }
    }
}

/// A fence that nothing inside the text can close by accident.
fn fenced(kind: &str, text: &str) -> String {
    let (mut run, mut longest) = (0, 2);
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    format!("{fence}{kind}\n{}\n{fence}\n", text.trim_end_matches('\n'))
}

pub fn notes_prompt(notes: &[Note]) -> String {
    const MAX_LINES: usize = 60;
    let mut out = String::from(if notes.len() == 1 { "Please address this review note.\n" } else { "Please address each of these review notes.\n" });
    for (i, n) in notes.iter().enumerate() {
        let place = if n.lines.is_some() { format!(", {}", n.place()) } else { String::new() };
        let number = if notes.len() > 1 { format!("{}. ", i + 1) } else { String::new() };
        out += &format!("\n{number}`{}`{place}\n", n.path);
        if !n.code.is_empty() {
            let total = n.code.lines().count();
            let mut code: Vec<&str> = n.code.lines().take(MAX_LINES).collect();
            let more = format!("… {} more lines", total.saturating_sub(MAX_LINES));
            if total > MAX_LINES {
                code.push(&more);
            }
            out += &fenced("", &code.join("\n"));
        }
        out += &format!("{}\n", n.text.trim());
    }
    out
}

/// The change to one file in the usual unified format.
pub fn unified(path: &str, orig: Option<&str>, status: char, old: &Doc, new: &Doc) -> String {
    const AROUND: u32 = 3;
    let from = if matches!(status, 'A' | '?') { "/dev/null".into() } else { format!("a/{}", orig.unwrap_or(path)) };
    let to = if status == 'D' { "/dev/null".into() } else { format!("b/{path}") };
    let mut out = format!("--- {from}\n+++ {to}\n");
    let hunks: Vec<Hunk> = diff::compute(&old.text, &new.text, false);
    let mut i = 0;
    while i < hunks.len() {
        // Changes close together share one block.
        let mut j = i;
        while j + 1 < hunks.len() && hunks[j + 1].old.start - hunks[j].old.end <= AROUND * 2 {
            j += 1;
        }
        let lead = AROUND.min(hunks[i].old.start);
        let tail = AROUND.min(old.len().saturating_sub(hunks[j].old.end));
        let (o0, n0) = (hunks[i].old.start - lead, hunks[i].new.start - lead);
        let (o1, n1) = (hunks[j].old.end + tail, hunks[j].new.end + tail);
        let start = |a: u32, b: u32| if a == b { a } else { a + 1 };
        out += &format!("@@ -{},{} +{},{} @@\n", start(o0, o1), o1 - o0, start(n0, n1), n1 - n0);
        let mut at = o0;
        for h in &hunks[i..=j] {
            (at..h.old.start).for_each(|l| out += &format!(" {}\n", old.line(l)));
            h.old.clone().for_each(|l| out += &format!("-{}\n", old.line(l)));
            h.new.clone().for_each(|l| out += &format!("+{}\n", new.line(l)));
            at = h.old.end;
        }
        (at..o1).for_each(|l| out += &format!(" {}\n", old.line(l)));
        i = j + 1;
    }
    out
}

pub fn review_prompt(diff: &str, left_out: &[String]) -> String {
    let mut out = String::from("Review the following changes. Look for bugs, missing cases, and anything that does not belong. Give the file and line for each problem, most serious first.\n\n");
    out += &fenced("diff", diff);
    if !left_out.is_empty() {
        out += &format!("\nNot included: {}.\n", left_out.join(", "));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_read_well() {
        let n = |lines, code: &str, text: &str| Note { path: "src/a.md".into(), lines, removed: false, code: code.into(), text: text.into() };
        let one = notes_prompt(&[n(Some((3, 4)), "a\nb", "Why?")]);
        assert_eq!(one, "Please address this review note.\n\n`src/a.md`, lines 3–4\n```\na\nb\n```\nWhy?\n");
        let two = notes_prompt(&[n(None, "", "Rename it"), n(Some((1, 1)), "```rust\nx", "Fence")]);
        assert!(two.contains("\n1. `src/a.md`\nRename it\n") && two.contains("2. `src/a.md`, line 1\n````\n```rust\nx\n````\nFence"));
    }

    #[test]
    fn unified_applies_with_git() {
        let root = std::env::temp_dir().join(format!("watch-test-unified-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let old: String = (0..60).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l0\n", "first\n").replace("l5\n", "").replace("l30\n", "l30\nx\ny\n").replace("l59\n", "l59\nend\n");
        crate::git::run(&root, &["init", "-q"]).unwrap();
        std::fs::write(root.join("a.txt"), &old).unwrap();
        let d = unified("a.txt", None, 'M', &Doc::new(old.into(), "a.txt"), &Doc::new(new.clone().into(), "a.txt"));
        std::fs::write(root.join("p.diff"), d).unwrap();
        crate::git::run(&root, &["-c", "core.autocrlf=false", "apply", "p.diff"]).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), new);
        std::fs::remove_dir_all(root).unwrap();
    }
}

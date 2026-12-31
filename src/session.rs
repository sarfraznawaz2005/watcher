//! State for one watched project: what the background threads have reported and
//! what the user is looking at.

use crate::agents::{self, Agent};
use crate::engine::{self, Activity, Cmd, Content, FileEntry, Kind, Msg, Outbox, Source};
use crate::git::{Commit, Head, Repo};
use crate::history::{self, Limits};
use crate::loader::{self, Request};
use crate::review::State;
use crate::settings::Settings;
use crate::store::Store;
use crate::view::View;
use crate::widgets::age;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Changes,
    Activity,
    Commits,
    Files,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Sel {
    /// A file in the change list.
    Change(String),
    /// One recorded edit, by absolute timeline index.
    Edit(usize),
    /// Any file in the project, for reading.
    Browse(String),
}

struct Pending {
    id: u64,
    keep: bool,
    jump: bool,
    prev: Option<Content>,
}

/// An edited file that follow mode still has to show.
struct Follow {
    path: String,
    before: Content,
    since: Instant,
    /// Brand new files wait a moment, in case they are only temporary.
    created: bool,
    /// The change list has caught up with this edit.
    listed: bool,
}

impl Follow {
    fn new(path: &str, before: &Content, status: char) -> Follow {
        Follow { path: path.into(), before: before.clone(), since: Instant::now(), created: status == 'A', listed: false }
    }
}

pub const TIMELINE: usize = 5000;

pub struct Session {
    pub root: PathBuf,
    pub name: String,
    tx: Sender<Cmd>,
    loader: Sender<Request>,
    rx: Receiver<Msg>,
    _alive: Arc<()>,

    pub head: Head,
    pub fork: Option<(String, String)>,
    pub worktrees: Vec<(PathBuf, String)>,
    pub agents: Vec<Agent>,
    pub error: Option<String>,
    pub source: Source,
    pub commit: Option<Commit>,
    pub files: Vec<FileEntry>,
    pub ready: bool,
    pub activity: VecDeque<Activity>,
    /// Absolute index of `activity[0]`.
    pub base: usize,
    pub commits: Option<Vec<Commit>>,
    pub all_files: Option<Vec<String>>,
    pub expanded: HashSet<String>,
    pub checkpoint: SystemTime,

    pub tab: Tab,
    pub filter: String,
    pub sel: Option<Sel>,
    pub shown: Option<FileEntry>,
    pub view: Option<View>,
    /// The selected file has left the change list; its last diff stays up.
    pub settled: bool,
    pub follow: bool,
    /// Agents often save several files at once; each gets its turn.
    queue: VecDeque<Follow>,
    followed: Instant,
    /// When the file on screen left the list.
    left: Option<Instant>,
    seen: HashMap<String, u64>,
    pending: Option<Pending>,
    next_id: u64,
    ignore_ws: bool,
    pub scroll_list: bool,
    alerted: bool,
    /// Absolute index of the first edit made since Watch was opened.
    live_from: usize,
    /// Review marks and notes for the agent.
    pub state: State,
    saved: State,
    dir: PathBuf,
    limits: Limits,
    /// Things to tell the user, and whether they are bad news.
    pub news: Vec<(String, bool)>,
    /// Text on its way to the clipboard.
    pub copy: Option<String>,
}

impl Session {
    pub fn open(repo: Repo, st: &Settings, wake: Arc<dyn Fn() + Send + Sync>) -> Session {
        let (msg_tx, rx) = channel();
        let out = Outbox { tx: msg_tx, wake };
        let store = Arc::new(Mutex::new(Store::default()));
        let root = repo.root.clone();
        let alive = Arc::new(());
        let (limits, dir) = (Limits::of(st), history::folder(&root));
        let state = if limits.on { State::load(&dir) } else { State::default() };
        agents::start(root.clone(), Arc::downgrade(&alive), out.clone());
        Session {
            loader: loader::start(root.clone(), store.clone(), out.clone()),
            tx: engine::start(repo, store, out, limits),
            name: root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned()),
            root,
            rx,
            _alive: alive,
            head: Head::default(),
            fork: None,
            worktrees: vec![],
            agents: vec![],
            error: None,
            source: Source::Uncommitted,
            commit: None,
            files: vec![],
            ready: false,
            activity: VecDeque::new(),
            base: 0,
            commits: None,
            all_files: None,
            expanded: HashSet::new(),
            checkpoint: SystemTime::now(),
            tab: Tab::Changes,
            filter: String::new(),
            sel: None,
            shown: None,
            view: None,
            settled: false,
            follow: st.follow,
            queue: VecDeque::new(),
            left: None,
            followed: Instant::now() - Duration::from_secs(60),
            seen: HashMap::new(),
            pending: None,
            next_id: 0,
            ignore_ws: st.ignore_ws,
            scroll_list: false,
            alerted: true,
            live_from: 0,
            saved: state.clone(),
            state,
            dir,
            limits,
            news: vec![],
            copy: None,
        }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    pub fn pump(&mut self, st: &Settings) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Head { head, fork, worktrees } => {
                    if fork.is_none() && self.source == Source::Branch {
                        self.set_source(Source::Uncommitted, None);
                    }
                    (self.head, self.fork, self.worktrees) = (head, fork, worktrees);
                }
                Msg::Files(source, files) if source == self.source => self.set_files(files),
                Msg::Files(..) => {}
                Msg::Activity(list) => self.add_activity(list),
                Msg::History(list) => {
                    self.activity = list.into();
                    self.live_from = self.activity.len();
                }
                Msg::Restored(r) => self.news.push(match r {
                    Ok(t) => (t, false),
                    Err(t) => (t, true),
                }),
                Msg::Export { text, files } => {
                    if files > 0 {
                        self.copy = Some(text);
                        self.news.push((format!("Copied the changes in {files} file{}. Paste into any AI tool for a review.", if files == 1 { "" } else { "s" }), false));
                    } else {
                        self.news.push(("There are no text changes to copy.".into(), true));
                    }
                }
                Msg::Commits(c) => self.commits = Some(c),
                Msg::AllFiles(f) => self.all_files = Some(f),
                Msg::CheckpointSet(t) => self.checkpoint = t,
                Msg::Error(e) => self.error = e,
                Msg::Agents(a) => self.agents = a,
                Msg::Diff(l) => {
                    let Some(pend) = self.pending.take_if(|q| q.id == l.id) else { continue };
                    match &mut self.view {
                        Some(v) if pend.keep => v.update(*l, pend.jump),
                        old => {
                            let find = old.take().map(|v| v.find).unwrap_or_default();
                            let mut v = View::new(*l, st.mode, st.context, pend.jump);
                            v.find = find;
                            v.search(false);
                            self.view = Some(v);
                        }
                    }
                }
            }
        }
        if st.ignore_ws != self.ignore_ws {
            self.ignore_ws = st.ignore_ws;
            self.reload(false);
        }
        let limits = Limits::of(st);
        if limits != self.limits {
            self.limits = limits;
            self.send(Cmd::Keep(limits));
        }
        if self.state != self.saved {
            if limits.on {
                self.state.save(&self.dir);
            }
            self.saved = self.state.clone();
        }
        self.move_on();
        self.run_follow();
    }

    fn add_activity(&mut self, list: Vec<Activity>) {
        let list: Vec<Activity> = list.into_iter().filter(|a| !self.was_temporary(a)).collect();
        for a in &list {
            if let Kind::Edit { path, before, status, .. } = &a.kind {
                self.alerted = false;
                if *status == 'D' {
                    self.queue.retain(|f| f.path != *path);
                } else if let Some(f) = self.queue.iter_mut().find(|f| f.path == *path) {
                    // Keeps its turn, and shows everything since its first edit.
                    f.listed = false;
                } else {
                    self.queue.push_back(Follow::new(path, before, *status));
                    // Far behind, only the newest matter. The rest stay unseen.
                    if self.queue.len() > 8 {
                        self.queue.pop_front();
                    }
                }
            }
        }
        self.activity.extend(list);
        while self.activity.len() > TIMELINE {
            self.activity.pop_front();
            self.base += 1;
        }
    }

    /// Tools often save through a short-lived temporary file. When one shows up
    /// and vanishes within moments, forget both halves of it.
    fn was_temporary(&mut self, a: &Activity) -> bool {
        let Kind::Edit { path, status: 'D', .. } = &a.kind else { return false };
        let recent = self.activity.iter().rev().take(200).position(|b| matches!(&b.kind, Kind::Edit { path: p, .. } if p == path));
        let Some(i) = recent.map(|r| self.activity.len() - 1 - r) else { return false };
        let b = &self.activity[i];
        if !matches!(b.kind, Kind::Edit { status: 'A', .. }) || age(b.time) > Duration::from_secs(3) {
            return false;
        }
        self.queue.retain(|f| f.path != *path);
        self.activity.remove(i);
        self.live_from = self.live_from.min(self.base + self.activity.len());
        if let Some(Sel::Edit(e)) = &mut self.sel
            && *e > i + self.base
        {
            *e -= 1;
        }
        true
    }

    fn set_files(&mut self, mut files: Vec<FileEntry>) {
        files.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)));
        if !self.ready {
            // Whatever was already dirty at startup is not news.
            self.seen = files.iter().map(|f| (f.path.clone(), f.version)).collect();
        }
        self.files = files;
        self.ready = true;
        self.queue.iter_mut().for_each(|f| f.listed = true);
        match self.sel.clone() {
            None => {
                if let Some(f) = self.files.first() {
                    let p = f.path.clone();
                    self.select(Sel::Change(p));
                }
            }
            Some(Sel::Change(p)) => match self.files.iter().find(|f| f.path == p) {
                Some(f) => {
                    let changed = self.shown.as_ref().is_none_or(|s| (s.version, &s.base, &s.target) != (f.version, &f.base, &f.target));
                    self.settled = false;
                    self.left = None;
                    self.shown = Some(f.clone());
                    if changed {
                        let jump = self.follow && !self.reading();
                        self.reload(jump);
                    }
                }
                None => {
                    self.settled = true;
                    self.left.get_or_insert_with(Instant::now);
                }
            },
            Some(Sel::Browse(_)) => self.reload(false),
            Some(Sel::Edit(_)) => {}
        }
        if let (Some(Sel::Change(p)), Some(f)) = (&self.sel, &self.shown) {
            let (p, v) = (p.clone(), f.version);
            self.mark_seen(p, v);
        }
    }

    /// A file that was committed or reverted has nothing left to show. Waits a
    /// moment, as tools sometimes put a file back only to change it again.
    fn move_on(&mut self) {
        if self.left.is_none_or(|t| t.elapsed() < Duration::from_millis(1500)) || self.reading() {
            return;
        }
        self.left = None;
        if self.settled && matches!(self.sel, Some(Sel::Change(_))) {
            self.first_change();
        }
    }

    /// Shows the newest change, or nothing when there is none.
    fn first_change(&mut self) {
        match self.files.first().map(|f| f.path.clone()) {
            Some(p) => self.select(Sel::Change(p)),
            None => {
                (self.sel, self.view, self.shown, self.pending) = (None, None, None, None);
                self.settled = false;
            }
        }
    }

    /// The Changes tab shows changes, not whatever another tab had open.
    pub fn show_changes(&mut self) {
        if !matches!(self.sel, Some(Sel::Change(_))) {
            self.first_change();
        }
    }

    pub fn last_commit(&self) -> Option<&Commit> {
        self.live().find_map(|a| if let Kind::Commit(c) = &a.kind { Some(c) } else { None })
    }

    /// The user scrolled moments ago, so don't move things under them.
    fn reading(&self) -> bool {
        self.view.as_ref().and_then(|v| v.touched).is_some_and(|t| t.elapsed() < Duration::from_secs(6))
    }

    fn run_follow(&mut self) {
        let live = self.follow && !matches!(self.source, Source::Commit(_));
        if !live || self.reading() || self.pending.is_some() {
            return;
        }
        let wait = |f: &Follow| {
            let t = f.since.elapsed();
            t < Duration::from_millis(if f.created { 450 } else { 0 }) || (!f.listed && t < Duration::from_secs(2))
        };
        // Long enough to take in a change, but quicker when many are waiting.
        let stay = Duration::from_millis(if self.queue.len() > 3 { 1500 } else { 2500 });
        if self.followed.elapsed() < stay || self.queue.front().is_none_or(wait) {
            return;
        }
        let Some(Follow { path, before, .. }) = self.queue.pop_front() else { return };
        // Committed or undone before its turn came.
        let Some(f) = self.files.iter().find(|f| f.path == path).cloned() else { return };
        self.followed = Instant::now();
        if self.sel == Some(Sel::Change(path.clone())) {
            return;
        }
        self.sel = Some(Sel::Change(path.clone()));
        self.seen.insert(path, f.version);
        self.shown = Some(f);
        self.settled = false;
        self.left = None;
        self.scroll_list = true;
        self.request(false, true, Some(before));
    }

    /// How many edited files follow mode still has to show.
    pub fn waiting(&self) -> usize {
        if self.follow { self.queue.len() } else { 0 }
    }

    /// True while something is going to happen without any new message.
    pub fn busy(&self) -> bool {
        self.waiting() > 0 || self.left.is_some()
    }

    pub fn unseen(&self, f: &FileEntry) -> bool {
        !matches!(self.source, Source::Commit(_)) && self.seen.get(&f.path) != Some(&f.version)
    }

    /// Looking at an old commit says nothing about the live file.
    fn mark_seen(&mut self, path: String, version: u64) {
        if !matches!(self.source, Source::Commit(_)) {
            self.seen.insert(path, version);
        }
    }

    /// Editing a file again makes its mark go away.
    pub fn reviewed(&self, f: &FileEntry) -> bool {
        !matches!(self.source, Source::Commit(_)) && self.state.reviewed.get(&f.path) == Some(&f.version)
    }

    pub fn toggle_reviewed(&mut self, path: &str) {
        let Some(f) = self.files.iter().find(|f| f.path == path).filter(|_| !matches!(self.source, Source::Commit(_))) else { return };
        if self.reviewed(f) {
            self.state.reviewed.remove(path);
        } else {
            self.state.reviewed.insert(path.to_string(), f.version);
        }
    }

    /// Marks the file on screen and moves on to the next one that needs a look.
    pub fn review_and_next(&mut self) {
        let Some(Sel::Change(p)) = self.sel.clone() else { return };
        self.toggle_reviewed(&p);
        let Some(at) = self.files.iter().position(|f| f.path == p) else { return };
        if self.reviewed(&self.files[at]) {
            let n = self.files.len();
            let next = (1..n).map(|k| &self.files[(at + k) % n]).find(|f| !self.reviewed(f)).map(|f| f.path.clone());
            match next {
                Some(p) => self.pick(Sel::Change(p)),
                None => self.news.push(("Every changed file is reviewed.".into(), false)),
            }
        }
    }

    pub fn mark_all_seen(&mut self) {
        self.seen = self.files.iter().map(|f| (f.path.clone(), f.version)).collect();
    }

    pub fn select(&mut self, sel: Sel) {
        self.shown = match &sel {
            Sel::Change(p) => self.files.iter().find(|f| f.path == *p).cloned(),
            Sel::Edit(i) => self.edit(*i),
            Sel::Browse(p) => {
                let work = Content::Work(p.clone());
                Some(match self.files.iter().find(|f| f.path == *p && f.target == work) {
                    Some(f) => f.clone(),
                    None => FileEntry { path: p.clone(), orig: None, status: ' ', base: work.clone(), target: work, version: 0, modified: None, adds: 0, dels: 0, counted: true, risks: vec![] },
                })
            }
        };
        if let (Sel::Change(p), Some(f)) = (&sel, &self.shown) {
            let v = f.version;
            self.mark_seen(p.clone(), v);
        }
        self.sel = Some(sel);
        self.settled = false;
        self.left = None;
        self.scroll_list = true;
        self.request(false, false, None);
    }

    /// Selecting something by hand means the user wants to stay there.
    pub fn pick(&mut self, sel: Sel) {
        self.follow = false;
        self.select(sel);
    }

    pub fn set_follow(&mut self, on: bool) {
        self.follow = on;
        if on {
            self.followed = Instant::now() - Duration::from_secs(60);
            if let Some(v) = &mut self.view {
                v.touched = None;
            }
            if matches!(self.source, Source::Commit(_)) {
                self.set_source(Source::Uncommitted, None);
            }
            let newest = self.live().find_map(|a| match &a.kind {
                Kind::Edit { path, before, status, .. } if *status != 'D' => Some(Follow { listed: true, ..Follow::new(path, before, 'M') }),
                _ => None,
            });
            self.queue = newest.into_iter().collect();
        }
    }

    fn edit(&self, i: usize) -> Option<FileEntry> {
        let a = self.activity.get(i.checked_sub(self.base)?)?;
        let Kind::Edit { path, orig, status, before, after, adds, dels } = &a.kind else { return None };
        Some(FileEntry { path: path.clone(), orig: orig.clone(), status: *status, base: before.clone(), target: after.clone(), version: 0, modified: Some(a.time), adds: *adds, dels: *dels, counted: true, risks: vec![] })
    }

    /// Steps to the previous or next edit, optionally staying within one file.
    pub fn step_edit(&mut self, forward: bool, same_file: bool) {
        let Some(Sel::Edit(cur)) = self.sel else { return };
        let same = if same_file { self.trail_of_edit(cur).0 } else { vec![] };
        let ok = |i: &usize| matches!(self.activity.get(i - self.base).map(|a| &a.kind), Some(Kind::Edit { .. })) && (!same_file || same.contains(i));
        let end = self.base + self.activity.len();
        let next = if forward { (cur + 1..end).find(ok) } else { (self.base..cur.max(self.base)).rev().find(ok) };
        if let Some(n) = next {
            self.pick(Sel::Edit(n));
        }
    }

    /// Timeline indices of this session's edits to a file, under every name it has had.
    pub fn edits_of(&self, path: &str) -> Vec<usize> {
        trail(&self.activity, path, None).0.into_iter().map(|i| i + self.base).collect()
    }

    /// The same for the file an edit belongs to, along with its latest name.
    pub fn trail_of_edit(&self, i: usize) -> (Vec<usize>, String) {
        let Some(at) = i.checked_sub(self.base) else { return Default::default() };
        let Some(Kind::Edit { path, .. }) = self.activity.get(at).map(|a| &a.kind) else { return Default::default() };
        let (list, name) = trail(&self.activity, path, Some(at));
        (list.into_iter().map(|i| i + self.base).collect(), name)
    }

    fn reload(&mut self, jump: bool) {
        self.request(true, jump, None);
    }

    fn request(&mut self, keep: bool, jump: bool, prev: Option<Content>) {
        let Some(f) = &self.shown else { return };
        // A newer request replaces one still in flight, along with its intent.
        let (keep, jump, prev) = match self.pending.take() {
            Some(p) if keep => (p.keep, jump || p.jump, prev.or(p.prev)),
            _ => (keep, jump, prev),
        };
        self.next_id += 1;
        self.pending = Some(Pending { id: self.next_id, keep, jump, prev: prev.clone() });
        let _ = self.loader.send(Request {
            id: self.next_id,
            path: f.path.clone(),
            old_path: f.orig.clone().unwrap_or_else(|| f.path.clone()),
            base: f.base.clone(),
            target: f.target.clone(),
            prev_doc: if keep && prev.is_none() { self.view.as_ref().map(|v| v.new.clone()) } else { None },
            prev,
            ignore_ws: self.ignore_ws,
        });
    }

    pub fn set_source(&mut self, s: Source, commit: Option<Commit>) {
        if s != self.source {
            self.source = s.clone();
            self.commit = commit;
            self.files.clear();
            self.ready = true;
            (self.sel, self.view, self.shown, self.pending) = (None, None, None, None);
            self.settled = false;
            self.left = None;
            self.send(Cmd::SetSource(s));
        }
    }

    pub fn last_edit(&self) -> Option<SystemTime> {
        self.live().find(|a| matches!(a.kind, Kind::Edit { .. })).map(|a| a.time)
    }

    /// Newest first, without what earlier sessions left behind.
    fn live(&self) -> impl Iterator<Item = &Activity> {
        self.activity.iter().skip(self.live_from.saturating_sub(self.base)).rev()
    }

    pub fn recent_edits(&self, within: Duration) -> usize {
        self.live().take_while(|a| age(a.time) < within).filter(|a| matches!(a.kind, Kind::Edit { .. })).count()
    }

    /// True once, when edits have been arriving and then stop for a while.
    pub fn just_went_quiet(&mut self) -> bool {
        let quiet = !self.alerted && self.last_edit().is_some_and(|t| age(t) > Duration::from_secs(45));
        self.alerted |= quiet;
        quiet
    }
}

/// Follows one file through its renames. `path` is its name at edit `at`, or
/// now. Returns its edits, oldest first, and the last name it had.
fn trail(activity: &VecDeque<Activity>, path: &str, at: Option<usize>) -> (Vec<usize>, String) {
    let rename = |a: &Activity| match &a.kind {
        Kind::Edit { path, orig: Some(o), .. } => Some((o.clone(), path.clone())),
        _ => None,
    };
    let mut name = path.to_string();
    let mut end = activity.len();
    for i in at.map_or(end, |a| a + 1)..activity.len() {
        match rename(&activity[i]) {
            Some((from, to)) if from == name => name = to,
            // Another file took over the name.
            Some((_, to)) if to == name => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let last = name.clone();
    let mut out = vec![];
    for i in (0..end).rev() {
        let moved = rename(&activity[i]);
        // Before this point the name belonged to a file that has since moved.
        if moved.as_ref().is_some_and(|(from, _)| *from == name) {
            break;
        }
        if matches!(&activity[i].kind, Kind::Edit { path, .. } if *path == name) {
            out.push(i);
            if let Some((from, _)) = moved {
                name = from;
            }
        }
    }
    out.reverse();
    (out, last)
}

impl Drop for Session {
    fn drop(&mut self) {
        self.send(Cmd::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real project, followed the way the window does it.
    #[test]
    fn follow_shows_every_file_and_lets_go_after_a_commit() {
        let root = std::env::temp_dir().join(format!("watch-test-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let g = |args: &[&str]| crate::git::run(&root, &[&["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"], args].concat()).unwrap();
        let write = |names: &[&str], text: &str| names.iter().for_each(|n| std::fs::write(root.join(n), text).unwrap());
        g(&["init", "-q", "-b", "main"]);
        write(&["a.txt", "b.txt", "c.txt"], "one\n");
        g(&["add", "."]);
        g(&["commit", "-qm", "first"]);
        let st = Settings { history: false, follow: true, ..Default::default() };
        let mut s = Session::open(crate::git::open(&root).unwrap(), &st, Arc::new(|| ()));
        let run = |s: &mut Session, secs: f32, done: &dyn Fn(&Session, &[String]) -> bool| {
            let (end, mut seen) = (Instant::now() + Duration::from_secs_f32(secs), Vec::<String>::new());
            while Instant::now() < end && !done(s, &seen) {
                s.pump(&st);
                if let (Some(Sel::Change(p)), Some(_)) = (&s.sel, &s.view)
                    && seen.last() != Some(p)
                {
                    seen.push(p.clone());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            seen
        };
        run(&mut s, 10.0, &|s, _| s.ready);
        // Three files saved in the same instant, as by a script.
        write(&["a.txt", "b.txt", "c.txt"], "two\n");
        let mut seen = run(&mut s, 15.0, &|s, seen| ["a.txt", "b.txt", "c.txt"].iter().all(|n| seen.iter().any(|x| x == n)) && s.waiting() == 0);
        seen.sort();
        seen.dedup();
        assert_eq!(seen, ["a.txt", "b.txt", "c.txt"], "each one is shown");
        assert!(s.files.iter().all(|f| !s.unseen(f)));

        // Part of the work is committed: go on to what is left.
        let Some(Sel::Change(on_screen)) = s.sel.clone() else { panic!() };
        g(&["commit", "-qm", "part", "--", &on_screen]);
        run(&mut s, 10.0, &|s, _| s.sel != Some(Sel::Change(on_screen.clone())));
        assert!(matches!(&s.sel, Some(Sel::Change(p)) if *p != on_screen), "{:?}", s.sel);
        // All of it: nothing stays on screen.
        g(&["commit", "-qam", "all"]);
        run(&mut s, 10.0, &|s, _| s.sel.is_none());
        assert!(s.sel.is_none() && s.view.is_none() && s.shown.is_none());
        assert_eq!(s.last_commit().unwrap().subject, "all");
        // An old edit opened from the timeline makes way in the Changes tab.
        s.pick(Sel::Edit(0));
        assert!(s.shown.is_some());
        s.show_changes();
        assert!(s.shown.is_none() && s.view.is_none());
        // And the next edit is followed as before.
        s.set_follow(true);
        write(&["b.txt"], "three\n");
        assert_eq!(run(&mut s, 10.0, &|_, seen| !seen.is_empty()), ["b.txt"]);
        drop(s);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn history_follows_renames() {
        let edit = |path: &str, orig: Option<&str>| Activity {
            time: SystemTime::now(),
            kind: Kind::Edit { path: path.into(), orig: orig.map(Into::into), status: 'M', before: Content::None, after: Content::None, adds: 0, dels: 0 },
        };
        let log: VecDeque<Activity> = [
            edit("a", None),      // 0
            edit("b", None),      // 1
            edit("a", None),      // 2
            edit("z", Some("a")), // 3: a becomes z
            edit("a", None),      // 4: an unrelated new a
            edit("z", None),      // 5
            edit("y", Some("z")), // 6: z becomes y
            edit("a", None),      // 7
        ]
        .into();
        let all = (vec![0, 2, 3, 5, 6], "y".to_string());
        assert_eq!(trail(&log, "y", None), all);
        for (at, name) in [(0, "a"), (2, "a"), (3, "z"), (5, "z"), (6, "y")] {
            assert_eq!(trail(&log, name, Some(at)), all, "from edit {at}");
        }
        let new_a = (vec![4, 7], "a".to_string());
        assert_eq!(trail(&log, "a", None), new_a);
        assert_eq!(trail(&log, "a", Some(4)), new_a);
        assert_eq!(trail(&log, "b", None), (vec![1], "b".to_string()));
        // There and back again.
        let log: VecDeque<Activity> = [edit("a", None), edit("z", Some("a")), edit("a", Some("z"))].into();
        assert_eq!(trail(&log, "a", None), (vec![0, 1, 2], "a".to_string()));
        assert_eq!(trail(&log, "a", Some(0)), (vec![0, 1, 2], "a".to_string()));
    }
}

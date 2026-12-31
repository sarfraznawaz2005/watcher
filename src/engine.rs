//! Background thread that turns file system noise into meaningful updates.

use crate::diff::{self, Doc};
use crate::git::{self, Blobs, Commit, Entry, Head};
use crate::history::{History, Limits};
use crate::pairs::{self, Print};
use crate::{review, risk};
use crate::store::{self, Store};
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Somewhere the bytes of a file version can be read from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    None,
    Blob(String),
    Work(String),
    Snap(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub path: String,
    pub orig: Option<String>,
    pub status: char,
    pub base: Content,
    pub target: Content,
    /// Changes whenever the working copy does.
    pub version: u64,
    pub modified: Option<SystemTime>,
    pub adds: u32,
    pub dels: u32,
    pub counted: bool,
    /// What makes this change worth a second look.
    pub risks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Working folder against HEAD.
    Uncommitted,
    /// Working folder against the moment the checkpoint was set.
    Checkpoint,
    /// Working folder against where the branch forked.
    Branch,
    Commit(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Kind {
    Edit { path: String, orig: Option<String>, status: char, before: Content, after: Content, adds: u32, dels: u32 },
    Commit(Commit),
    Head(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Activity {
    pub time: SystemTime,
    pub kind: Kind,
}

pub enum Cmd {
    Fs(notify::Result<notify::Event>),
    Refresh,
    SetSource(Source),
    Checkpoint,
    LoadCommits,
    LoadFiles,
    /// Puts a file back to an earlier version. The only thing that ever writes
    /// to the project, and only after the user confirms.
    Restore { path: String, to: Content },
    /// Writes out the listed changes, or one file's, as text for an agent.
    Export(Option<String>),
    Keep(Limits),
    Stop,
}

pub enum Msg {
    Head { head: Head, fork: Option<(String, String)>, worktrees: Vec<(PathBuf, String)> },
    Files(Source, Vec<FileEntry>),
    /// Edits from earlier sessions. Sent once, before anything else.
    History(Vec<Activity>),
    Activity(Vec<Activity>),
    Restored(Result<String, String>),
    Export { text: String, files: usize },
    Commits(Vec<Commit>),
    AllFiles(Vec<String>),
    CheckpointSet(SystemTime),
    Error(Option<String>),
    Diff(Box<crate::loader::Loaded>),
    Agents(Vec<crate::agents::Agent>),
}

/// Delivers messages to the UI thread and wakes it up.
#[derive(Clone)]
pub struct Outbox {
    pub tx: Sender<Msg>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl Outbox {
    pub fn send(&self, m: Msg) {
        if self.tx.send(m).is_ok() {
            (self.wake)();
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    modified: Option<SystemTime>,
    size: u64,
}

impl Stamp {
    fn of(p: &Path) -> Option<Stamp> {
        std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| Stamp { modified: m.modified().ok(), size: m.len() })
    }
    fn version(s: Option<Stamp>) -> u64 {
        s.map_or(0, |s| {
            let t = s.modified.and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
            t.wrapping_mul(31).wrapping_add(s.size).max(1)
        })
    }
}

#[derive(Clone)]
struct Known {
    stamp: Option<Stamp>,
    /// None when deleted or too large to keep.
    snap: Option<u64>,
    /// The committed name, when git sees this file as renamed.
    orig: Option<String>,
}

pub fn abs(root: &Path, rel: &str) -> PathBuf {
    root.join(rel.replace('/', "\\"))
}

/// Reads a file, riding out the brief moments when a writer has it locked.
pub fn read_work(root: &Path, rel: &str) -> std::io::Result<Vec<u8>> {
    let p = abs(root, rel);
    for _ in 0..6 {
        match std::fs::read(&p) {
            Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => std::thread::sleep(Duration::from_millis(25)),
            r => return r,
        }
    }
    std::fs::read(&p)
}

pub fn start(repo: git::Repo, store: Arc<Mutex<Store>>, out: Outbox, limits: Limits) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let fs_tx = tx.clone();
    std::thread::spawn(move || {
        let mut e = Engine {
            history: History::new(&repo.root, limits),
            root: repo.root,
            git_dir: repo.git_dir,
            store,
            out,
            source: Source::Uncommitted,
            head: None,
            fork: None,
            dirty: vec![],
            plain: vec![],
            pairs: HashMap::new(),
            prints: RefCell::default(),
            ignored: HashSet::new(),
            known: HashMap::new(),
            checkpoint: (String::new(), HashMap::new()),
            counts: HashMap::new(),
            sent: None,
            commits_wanted: false,
            files_wanted: false,
            unread: false,
            retries: 0,
        };
        e.run(rx, fs_tx);
    });
    tx
}

struct Engine {
    root: PathBuf,
    git_dir: PathBuf,
    store: Arc<Mutex<Store>>,
    out: Outbox,
    source: Source,
    head: Option<Head>,
    fork: Option<(String, String)>,
    /// What git reports, with plain renames recognised.
    dirty: Vec<Entry>,
    /// The same without that.
    plain: Vec<Entry>,
    /// New name to old name of every plain rename. Kept for as long as both
    /// still hold, however much the file changes afterwards.
    pairs: HashMap<String, String>,
    prints: RefCell<HashMap<String, Arc<Print>>>,
    history: History,
    ignored: HashSet<String>,
    /// Last seen content of every dirty file.
    known: HashMap<String, Known>,
    /// Commit at checkpoint time, plus the content of files dirty back then.
    checkpoint: (String, HashMap<String, Option<u64>>),
    counts: HashMap<(String, u8), Counted>,
    sent: Option<(Source, Vec<FileEntry>)>,
    commits_wanted: bool,
    files_wanted: bool,
    /// A file was locked during the last pass, so another one is due soon.
    unread: bool,
    retries: u32,
}

#[derive(Clone)]
struct Counted {
    base: Content,
    target: Content,
    version: u64,
    adds: u32,
    dels: u32,
    same: bool,
    risks: Vec<String>,
}

impl Engine {
    fn run(&mut self, rx: Receiver<Cmd>, fs_tx: Sender<Cmd>) {
        // Start watching before the first scan so nothing falls in between.
        let watcher = notify::recommended_watcher(move |ev| {
            let _ = fs_tx.send(Cmd::Fs(ev));
        })
        .and_then(|mut w| {
            w.watch(&self.root, RecursiveMode::Recursive)?;
            // Linked worktrees keep HEAD and the index outside the folder.
            if !self.git_dir.starts_with(&self.root) {
                w.watch(&self.git_dir, RecursiveMode::NonRecursive)?;
            }
            Ok(w)
        });
        let _watcher = match watcher {
            Ok(w) => Some(w),
            Err(e) => {
                self.out.send(Msg::Error(Some(format!("Live updates are unavailable: {e}"))));
                None
            }
        };
        let (old, places) = self.history.load(crate::session::TIMELINE);
        if !old.is_empty() {
            self.store.lock().unwrap().on_disk(places);
            self.out.send(Msg::History(old));
        }
        let mut took = self.cycle();
        // A slow safety net in case the OS ever drops an event.
        let idle = Duration::from_secs(60);
        loop {
            let wait = if self.unread { Duration::from_millis(150 << self.retries.min(6)) } else { idle };
            let first = match rx.recv_timeout(wait) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => Cmd::Refresh,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let Some(rescan) = self.handle(first) else { return };
            if rescan {
                // Let a burst of writes settle, but never fall far behind it.
                let began = Instant::now();
                let quiet = Duration::from_millis(50);
                let limit = Duration::from_millis(250).max(took * 2);
                let floor = took;
                loop {
                    let elapsed = began.elapsed();
                    if elapsed >= limit {
                        break;
                    }
                    match rx.recv_timeout(quiet.max(floor.saturating_sub(elapsed)).min(limit - elapsed)) {
                        Ok(c) => {
                            if self.handle(c).is_none() {
                                return;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                took = self.cycle();
            }
        }
    }

    /// Returns whether a rescan is needed, or None to shut down.
    fn handle(&mut self, c: Cmd) -> Option<bool> {
        match c {
            Cmd::Stop => return None,
            Cmd::Refresh => return Some(true),
            Cmd::Fs(Ok(ev)) => return Some(ev.need_rescan() || ev.paths.iter().any(|p| self.relevant(p))),
            Cmd::Fs(Err(_)) => return Some(true),
            Cmd::SetSource(s) => {
                self.source = s;
                self.sent = None;
                self.publish();
            }
            Cmd::Checkpoint => {
                self.set_checkpoint();
                self.publish();
            }
            Cmd::LoadCommits => {
                self.commits_wanted = true;
                self.send_commits();
            }
            Cmd::LoadFiles => {
                self.files_wanted = true;
                self.send_files();
            }
            Cmd::Restore { path, to } => {
                let r = self.restore(&path, &to);
                self.out.send(Msg::Restored(r));
                return Some(true);
            }
            Cmd::Export(only) => self.export(only.as_deref()),
            Cmd::Keep(limits) => self.history.set(limits),
        }
        Some(false)
    }

    fn relevant(&self, p: &Path) -> bool {
        let in_git = |rel: &str| {
            !rel.ends_with(".lock") && (matches!(rel, "HEAD" | "index" | "packed-refs" | "MERGE_HEAD") || rel.starts_with("refs/") || rel.starts_with("refs\\"))
        };
        if let Ok(rel) = p.strip_prefix(&self.root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if rel.is_empty() || rel == ".git" {
                return false;
            }
            if let Some(g) = rel.strip_prefix(".git/") {
                return in_git(g);
            }
            let mut part = rel.as_str();
            loop {
                if self.ignored.contains(part) {
                    return false;
                }
                match part.rfind('/') {
                    Some(i) => part = &part[..i],
                    None => return true,
                }
            }
        }
        p.strip_prefix(&self.git_dir).is_ok_and(|r| in_git(&r.to_string_lossy()))
    }

    fn cycle(&mut self) -> Duration {
        let began = Instant::now();
        // Back off, as some programs keep a file locked for as long as they run.
        self.retries = if self.unread { self.retries + 1 } else { 0 };
        self.unread = false;
        let st = match git::status(&self.root) {
            Ok(s) => s,
            Err(e) => {
                let gone = !self.root.exists();
                self.out.send(Msg::Error(Some(if gone { "This folder no longer exists.".into() } else { e })));
                return began.elapsed();
            }
        };
        self.out.send(Msg::Error(None));
        self.ignored = st.ignored;
        self.dirty = self.pair(st.entries.clone());
        let new: HashSet<&str> = st.entries.iter().filter(|e| e.status == '?').map(|e| e.path.as_str()).collect();
        self.pairs = self.dirty.iter().filter(|e| new.contains(e.path.as_str())).filter_map(|e| Some((e.path.clone(), e.orig.clone()?))).collect();
        self.plain = st.entries;
        let first = self.head.is_none();
        let old = self.head.replace(st.head.clone());
        let moved = old.as_ref().is_some_and(|o| o.oid != st.head.oid || o.branch != st.head.branch);

        let mut activity = vec![];
        if first || moved {
            self.fork = git::fork_point(&self.root, &st.head.branch).filter(|f| f.1 != st.head.oid);
        }
        if old.as_ref() != Some(&st.head) {
            self.out.send(Msg::Head { head: st.head.clone(), fork: self.fork.clone(), worktrees: git::worktrees(&self.root) });
        }
        self.track(first, moved, &mut activity);
        if first {
            self.set_checkpoint();
        }
        if let (true, Some(old)) = (moved, old) {
            activity.extend(self.head_activity(&old, &st.head));
            if self.commits_wanted {
                self.send_commits();
            }
        }
        if !activity.is_empty() {
            self.history.save(&activity, &self.store);
            self.out.send(Msg::Activity(activity));
        }
        self.publish();
        if self.files_wanted && !first {
            self.send_files();
        }
        began.elapsed()
    }

    /// Joins files that are missing with new ones that hold the same text.
    fn pair(&self, mut entries: Vec<Entry>) -> Vec<Entry> {
        let gone: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].status == 'D' && entries[i].old_oid.is_some() && !abs(&self.root, &entries[i].path).exists()).collect();
        let new: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].status == '?').collect();
        if gone.is_empty() || new.is_empty() {
            return entries;
        }
        let at: HashMap<&str, usize> = gone.iter().map(|&i| (entries[i].path.as_str(), i)).collect();
        let mut found: Vec<(usize, usize)> = new.iter().filter_map(|&n| Some((n, *at.get(self.pairs.get(&entries[n].path)?.as_str())?))).collect();
        let used: HashSet<usize> = found.iter().flat_map(|f| [f.0, f.1]).collect();
        let (gone, new): (Vec<usize>, Vec<usize>) = (gone.into_iter().filter(|i| !used.contains(i)).collect(), new.into_iter().filter(|i| !used.contains(i)).collect());
        if !gone.is_empty() && !new.is_empty() {
            let mut blobs = Blobs::new(&self.root);
            let mut prints = self.prints.borrow_mut();
            if prints.len() > 4000 {
                prints.clear();
            }
            let mut print = |key: String, read: &mut dyn FnMut() -> Option<Vec<u8>>| -> Option<Arc<Print>> {
                if let Some(p) = prints.get(&key) {
                    return Some(p.clone());
                }
                let p = Arc::new(Print::of(&read()?));
                prints.insert(key, p.clone());
                Some(p)
            };
            let old: Vec<(usize, Arc<Print>)> = gone
                .into_iter()
                .filter_map(|i| {
                    let oid = entries[i].old_oid.clone()?;
                    Some((i, print(oid.clone(), &mut || blobs.get(&oid).ok())?))
                })
                .collect();
            let fresh: Vec<(usize, Arc<Print>)> = new
                .into_iter()
                .filter_map(|i| {
                    let path = &entries[i].path;
                    let stamp = Stamp::of(&abs(&self.root, path)).filter(|s| s.size <= store::MAX_FILE)?;
                    Some((i, print(format!("{path}\0{}", Stamp::version(Some(stamp))), &mut || read_work(&self.root, path).ok())?))
                })
                .collect();
            let refs = |v: &'_ [(usize, Arc<Print>)]| -> Vec<(String, Arc<Print>)> { v.iter().map(|(i, p)| (entries[*i].path.clone(), p.clone())).collect() };
            let (a, b) = (refs(&old), refs(&fresh));
            let a: Vec<(&str, &Print)> = a.iter().map(|(s, p)| (s.as_str(), &**p)).collect();
            let b: Vec<(&str, &Print)> = b.iter().map(|(s, p)| (s.as_str(), &**p)).collect();
            found.extend(pairs::find(&a, &b).into_iter().map(|(n, g)| (fresh[n].0, old[g].0)));
        }
        let mut drop = HashSet::new();
        for (n, g) in found {
            let from = entries[g].clone();
            let e = &mut entries[n];
            (e.status, e.orig, e.old_oid) = ('R', Some(from.path), from.old_oid);
            drop.insert(g);
        }
        let mut i = 0;
        entries.retain(|_| {
            i += 1;
            !drop.contains(&(i - 1))
        });
        entries
    }

    fn head_activity(&self, old: &Head, new: &Head) -> Vec<Activity> {
        let now = SystemTime::now();
        let note = |s: String| vec![Activity { time: now, kind: Kind::Head(s) }];
        if old.branch != new.branch {
            return note(format!("Switched to {}", new.branch));
        }
        let range = if old.oid.is_empty() { new.oid.clone() } else { format!("{}..{}", old.oid, new.oid) };
        match git::log(&self.root, &range, 50) {
            Ok(c) if !c.is_empty() => c.into_iter().rev().map(|c| Activity { time: now, kind: Kind::Commit(c) }).collect(),
            _ => note(format!("HEAD moved to {}", &new.oid[..new.oid.len().min(8)])),
        }
    }

    /// Compares every dirty file with what was last seen and records the edits.
    fn track(&mut self, first: bool, head_moved: bool, activity: &mut Vec<Activity>) {
        let root = self.root.clone();
        let mut blobs = Blobs::new(&root);
        let now = SystemTime::now();
        let current: HashSet<String> = self.dirty.iter().filter(|e| e.status != 'S').map(|e| e.path.clone()).collect();
        for e in self.dirty.clone() {
            if e.status == 'S' {
                continue;
            }
            let stamp = Stamp::of(&abs(&root, &e.path));
            let mut known = self.known.get(&e.path).cloned();
            // A new name for a file: carry its history over to that name.
            // It may have been noticed as a new file before the old one went away.
            let late = known.as_ref().is_some_and(|k| k.orig.is_none()) && e.orig.is_some();
            let mut renamed = e.orig.clone().filter(|_| (known.is_none() || late) && stamp.is_some() && e.status == 'R');
            // The old name of a renamed file that has now been deleted. That is
            // recorded under the name it had last.
            if e.status == 'D' && known.is_none() && self.known.iter().any(|(p, k)| k.orig.as_ref() == Some(&e.path) && !current.contains(p)) {
                self.known.insert(e.path.clone(), Known { stamp, snap: None, orig: None });
                continue;
            }
            if renamed.is_none() && known.as_ref().is_some_and(|k| k.stamp == stamp) {
                continue;
            }
            let bytes = match stamp {
                Some(s) if s.size <= store::MAX_FILE => match read_work(&root, &e.path) {
                    Ok(b) => Some(b),
                    // Still locked or already gone again: try once more shortly.
                    Err(_) => {
                        self.unread = true;
                        continue;
                    }
                },
                _ => None,
            };
            if let Some(o) = &mut renamed {
                // It may have had yet another name since the last commit.
                if let Some((p, _)) = self.known.iter().find(|(p, k)| k.orig.as_ref() == Some(o) && !current.contains(*p)) {
                    *o = p.clone();
                }
                known = if current.contains(o) { None } else { self.known.remove(o).filter(|k| k.snap.is_some()) };
            }
            let snap = bytes.as_ref().map(|b| self.store.lock().unwrap().put(b));
            // A file git never knew, moved elsewhere. Those that only just
            // appeared are left alone: tools save through temporary files.
            if e.status == '?' && known.is_none() && !first && bytes.as_ref().is_some_and(|b| !b.is_empty()) {
                let settled = |k: &Known| k.stamp.and_then(|s| s.modified).and_then(|m| now.duration_since(m).ok()).is_some_and(|d| d > Duration::from_secs(3));
                let from = self.known.iter().find(|(p, k)| k.snap == snap && k.orig.is_none() && settled(k) && !current.contains(*p) && !abs(&root, p).exists()).map(|(p, _)| p.clone());
                if let Some(p) = from {
                    known = self.known.remove(&p);
                    renamed = Some(p);
                }
            }
            self.known.insert(e.path.clone(), Known { stamp, snap, orig: e.orig.clone() });
            if first || renamed.is_none() && known.as_ref().is_some_and(|k| k.snap == snap && k.stamp.is_some() == stamp.is_some()) {
                continue;
            }
            // Files that only became dirty because HEAD moved under them were
            // not edited; their timestamp gives that away.
            let recent = stamp.and_then(|s| s.modified).is_none_or(|m| now.duration_since(m).is_ok_and(|d| d < Duration::from_secs(90)) || m > now);
            if head_moved && known.is_none() && renamed.is_none() && !recent {
                continue;
            }
            let before = match &known {
                Some(k) => k.snap.map_or(Content::None, Content::Snap),
                None => e.old_oid.clone().map_or(Content::None, Content::Blob),
            };
            let after = snap.map_or(if stamp.is_some() { Content::Work(e.path.clone()) } else { Content::None }, Content::Snap);
            let existed = match &known {
                Some(k) => k.stamp.is_some(),
                None => e.old_oid.is_some(),
            };
            let status = match (existed, stamp.is_some()) {
                _ if renamed.is_some() => 'R',
                (_, false) => 'D',
                (false, true) => 'A',
                _ => 'M',
            };
            let old = self.load(&mut blobs, &before).unwrap_or_default();
            let (adds, dels, same) = count(&old, bytes.as_deref().unwrap_or_default());
            if same && renamed.is_none() && existed && stamp.is_some() && bytes.is_some() {
                continue;
            }
            activity.push(Activity { time: now, kind: Kind::Edit { path: e.path, orig: renamed, status, before, after, adds, dels } });
        }

        // Files that stopped being dirty were committed, reverted or removed.
        let gone: Vec<String> = self.known.keys().filter(|k| !current.contains(*k)).cloned().collect();
        for path in gone {
            let k = self.known.remove(&path).unwrap();
            if head_moved {
                continue;
            }
            // Renamed back to the committed name.
            let (path, orig) = match k.orig.clone() {
                Some(o) if !current.contains(&o) && !abs(&root, &path).exists() && abs(&root, &o).is_file() => (o, Some(path)),
                _ => (path, None),
            };
            let bytes = read_work(&root, &path).ok().filter(|b| b.len() as u64 <= store::MAX_FILE);
            let snap = bytes.as_ref().map(|b| self.store.lock().unwrap().put(b));
            let (Some(_), true) = (k.stamp.or(snap.map(|_| Stamp { modified: None, size: 0 })), k.snap != snap || orig.is_some()) else { continue };
            let before = k.snap.map_or(Content::None, Content::Snap);
            let old = self.load(&mut blobs, &before).unwrap_or_default();
            let (adds, dels, _) = count(&old, bytes.as_deref().unwrap_or_default());
            let status = if orig.is_some() { 'R' } else if snap.is_some() { 'V' } else { 'D' };
            activity.push(Activity { time: now, kind: Kind::Edit { path, orig, status, before, after: snap.map_or(Content::None, Content::Snap), adds, dels } });
        }
        // The timeline reads oldest first in the order files were written.
        activity.sort_by_key(|a| match &a.kind {
            Kind::Edit { path, .. } => self.known.get(path).and_then(|k| k.stamp).and_then(|s| s.modified),
            _ => None,
        });
    }

    fn set_checkpoint(&mut self) {
        let mut store = self.store.lock().unwrap();
        store.unpin_all();
        let mut files = HashMap::new();
        for e in &self.dirty {
            if let Some(o) = &e.orig {
                files.insert(o.clone(), None);
            }
            let Some(k) = self.known.get(&e.path) else { continue };
            match (k.stamp, k.snap) {
                (None, _) => {
                    files.insert(e.path.clone(), None);
                }
                (Some(_), Some(s)) => {
                    let mut ok = store.pin(s);
                    // The version may have aged out of the history meanwhile.
                    if !ok && let Ok(b) = read_work(&self.root, &e.path) && store::hash(&b) == s {
                        store.put(&b);
                        ok = store.pin(s);
                    }
                    if ok {
                        files.insert(e.path.clone(), Some(s));
                    }
                }
                _ => {}
            }
        }
        drop(store);
        self.checkpoint = (self.head.as_ref().map(|h| h.oid.clone()).unwrap_or_default(), files);
        self.counts.retain(|k, _| k.1 != 1);
        self.out.send(Msg::CheckpointSet(SystemTime::now()));
    }

    fn load(&self, blobs: &mut Blobs, c: &Content) -> Result<Vec<u8>, String> {
        load(&self.root, blobs, &self.store, c)
    }

    fn worktree_entries(&self, base: &str, renames: bool) -> Result<Vec<Entry>, String> {
        let head = self.head.as_ref().map(|h| h.oid.as_str()).unwrap_or_default();
        if base == head {
            return Ok(self.dirty.clone());
        }
        let mut v = if base.is_empty() {
            // The checkpoint predates the first commit: everything is new.
            git::all_files(&self.root)?.into_iter().map(|path| Entry { path, orig: None, status: 'A', old_oid: None, new_oid: None }).collect()
        } else {
            git::diff_worktree(&self.root, base, renames)?
        };
        let have: HashSet<String> = v.iter().map(|e| e.path.clone()).collect();
        v.extend(self.plain.iter().filter(|e| e.status == '?' && !have.contains(&e.path)).cloned());
        Ok(if renames { self.pair(v) } else { v })
    }

    fn collect(&self) -> Result<Vec<FileEntry>, String> {
        let entries = match &self.source {
            Source::Uncommitted => self.dirty.clone(),
            Source::Checkpoint => {
                let mut v = self.worktree_entries(&self.checkpoint.0, false)?;
                let have: HashSet<String> = v.iter().flat_map(|e| [Some(e.path.clone()), e.orig.clone()]).flatten().collect();
                v.extend(self.checkpoint.1.keys().filter(|p| !have.contains(*p)).map(|p| Entry { path: p.clone(), orig: None, status: 'M', old_oid: None, new_oid: None }));
                v
            }
            Source::Branch => match &self.fork {
                Some(f) => self.worktree_entries(&f.1, true)?,
                None => self.dirty.clone(),
            },
            Source::Commit(c) => {
                let files = git::commit_files(&self.root, c)?;
                let blob = |o: Option<String>| o.map_or(Content::None, Content::Blob);
                return Ok(files
                    .into_iter()
                    .map(|e| FileEntry { path: e.path, orig: e.orig, status: e.status, base: blob(e.old_oid), target: blob(e.new_oid), version: 1, modified: None, adds: 0, dels: 0, counted: false, risks: vec![] })
                    .collect());
            }
        };
        let mut out = Vec::with_capacity(entries.len());
        for e in entries {
            let stamp = Stamp::of(&abs(&self.root, &e.path));
            let mut base = e.old_oid.map_or(Content::None, Content::Blob);
            let mut status = e.status;
            if self.source == Source::Checkpoint && let Some(o) = self.checkpoint.1.get(&e.path) {
                base = o.map_or(Content::None, Content::Snap);
                status = match (o.is_some(), stamp.is_some()) {
                    (true, true) => 'M',
                    (true, false) => 'D',
                    (false, true) => 'A',
                    (false, false) => continue,
                };
            } else if self.source == Source::Checkpoint
                && let Some(Some(s)) = e.orig.as_ref().and_then(|o| self.checkpoint.1.get(o))
            {
                // Renamed since, after being edited before the checkpoint.
                base = Content::Snap(*s);
            }
            out.push(FileEntry {
                target: if stamp.is_some() { Content::Work(e.path.clone()) } else { Content::None },
                path: e.path,
                orig: e.orig,
                status,
                base,
                version: Stamp::version(stamp),
                modified: stamp.and_then(|s| s.modified),
                adds: 0,
                dels: 0,
                counted: status == 'S',
                risks: vec![],
            });
        }
        Ok(out)
    }

    /// Sends the file list at once, then again as line counts become known.
    fn publish(&mut self) {
        let mut files = match self.collect() {
            Ok(f) => f,
            Err(e) => {
                self.out.send(Msg::Error(Some(e)));
                return;
            }
        };
        let slot = match self.source {
            Source::Uncommitted => 0u8,
            Source::Checkpoint => 1,
            Source::Branch => 2,
            Source::Commit(_) => 3,
        };
        let mut same = HashSet::new();
        let mut missing = vec![];
        let live: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
        self.counts.retain(|k, _| k.1 != slot || live.contains(k.0.as_str()));
        for (i, f) in files.iter_mut().enumerate() {
            match self.counts.get(&(f.path.clone(), slot)) {
                Some(c) if c.base == f.base && c.target == f.target && c.version == f.version => {
                    (f.adds, f.dels, f.counted) = (c.adds, c.dels, true);
                    f.risks = c.risks.clone();
                    if c.same {
                        same.insert(i);
                    }
                }
                _ if f.counted => {}
                _ => missing.push(i),
            }
        }
        // Against a checkpoint, untouched files only drop out once compared.
        let hide = self.source == Source::Checkpoint;
        if missing.len() > 40 || self.sent.is_none() {
            self.send_list(&files, &same, hide);
        }
        let root = self.root.clone();
        let mut blobs = Blobs::new(&root);
        let mut last = Instant::now();
        for i in missing {
            let f = &mut files[i];
            let size = if let Content::Work(p) = &f.target { Stamp::of(&abs(&root, p)).map_or(0, |s| s.size) } else { 0 };
            let (mut adds, mut dels, mut eq, mut failed) = (0, 0, false, false);
            if size <= store::MAX_FILE {
                match (load(&root, &mut blobs, &self.store, &f.base), load(&root, &mut blobs, &self.store, &f.target)) {
                    (Ok(a), Ok(b)) => {
                        (adds, dels, eq) = count(&a, &b);
                        // A new name is a change, even around the same text.
                        eq &= (f.base == Content::None) == (f.target == Content::None) && f.orig.is_none();
                        if !eq {
                            f.risks = risks(&f.path, f.status, &a, &b, adds, dels);
                        }
                    }
                    (_, b) => failed = b.is_err() && matches!(f.target, Content::Work(_)),
                }
            }
            (f.adds, f.dels, f.counted) = (adds, dels, true);
            if eq {
                same.insert(i);
            }
            if failed {
                self.unread = true;
                continue;
            }
            self.counts.insert((f.path.clone(), slot), Counted { base: f.base.clone(), target: f.target.clone(), version: f.version, adds, dels, same: eq, risks: f.risks.clone() });
            if last.elapsed() > Duration::from_millis(300) {
                self.send_list(&files, &same, hide);
                last = Instant::now();
            }
        }
        self.send_list(&files, &same, hide);
    }

    fn send_list(&mut self, files: &[FileEntry], same: &HashSet<usize>, hide: bool) {
        let list: Vec<FileEntry> = files.iter().enumerate().filter(|(i, f)| !hide || (f.counted && !same.contains(i))).map(|(_, f)| f.clone()).collect();
        let next = Some((self.source.clone(), list));
        if next != self.sent {
            let (s, l) = next.clone().unwrap();
            self.sent = next;
            self.out.send(Msg::Files(s, l));
        }
    }

    /// Never loses anything: whatever is there now is in the timeline first.
    fn restore(&mut self, path: &str, to: &Content) -> Result<String, String> {
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        if path.is_empty() || !Path::new(path).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
            return Err("That file is outside the project.".into());
        }
        let full = abs(&self.root, path);
        // A link inside the project could lead anywhere.
        let mut dir = full.as_path();
        while let Some(d) = dir.parent().filter(|_| dir != self.root) {
            if std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_symlink()) {
                return Err(format!("{name} is reached through a link, so it was left alone."));
            }
            dir = d;
        }
        if full.is_dir() {
            return Err(format!("{name} is a folder now."));
        }
        let bytes = match to {
            Content::None => None,
            Content::Blob(o) => Some(git::checked_out(&self.root, o, path)?),
            Content::Snap(_) => Some(load(&self.root, &mut Blobs::new(&self.root), &self.store, to)?),
            Content::Work(_) => return Err("That version was too large to keep.".into()),
        };
        for _ in 0..3 {
            self.cycle();
            let now = match Stamp::of(&full) {
                None => None,
                Some(s) if s.size > store::MAX_FILE => return Err(format!("{name} is too large to keep a copy of, so it was left alone.")),
                Some(_) => Some(read_work(&self.root, path).map_err(|e| format!("Can’t read {name}: {e}"))?),
            };
            if now == bytes {
                return Ok(format!("{name} already looks like that"));
            }
            // An agent may have written to it since the scan; look again then.
            if let Some(k) = self.known.get(path)
                && k.snap != now.as_ref().map(|b| store::hash(b))
            {
                continue;
            }
            if now.is_some() && !self.known.contains_key(path) && git::run(&self.root, &["ls-files", "--error-unmatch", "--", path]).is_err() {
                return Err(format!("Git ignores {name}, so its current version can’t be kept. It was left alone."));
            }
            let done = match &bytes {
                None => std::fs::remove_file(&full),
                Some(b) => full.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&full, b)),
            };
            return match done {
                Ok(()) if bytes.is_none() => Ok(format!("Deleted {name}. It can be restored from the timeline.")),
                Ok(()) => Ok(format!("Restored {name}. The previous version is in the timeline.")),
                Err(e) => Err(format!("Couldn’t change {name}: {e}")),
            };
        }
        Err(format!("{name} is being edited right now. Try again when it is quiet."))
    }

    fn export(&self, only: Option<&str>) {
        const MAX: usize = 400_000;
        let mut blobs = Blobs::new(&self.root);
        let (mut diff, mut left, mut files) = (String::new(), vec![], 0);
        let list = self.sent.as_ref().map_or(&[][..], |s| &s.1);
        for f in list.iter().filter(|f| only.is_none_or(|o| o == f.path)) {
            if risk::secret(&f.path) {
                left.push(format!("{} (may hold passwords or keys)", f.path));
                continue;
            }
            let (Ok(a), Ok(b)) = (load(&self.root, &mut blobs, &self.store, &f.base), load(&self.root, &mut blobs, &self.store, &f.target)) else {
                left.push(format!("{} (can’t be read)", f.path));
                continue;
            };
            if f.status == 'S' || diff::is_binary(&a) || diff::is_binary(&b) {
                left.push(format!("{} (not text)", f.path));
                continue;
            }
            if a.len().max(b.len()) as u64 > store::MAX_FILE {
                left.push(format!("{} (too large)", f.path));
                continue;
            }
            let one = review::unified(&f.path, f.orig.as_deref(), f.status, &Doc::new(a, &f.path), &Doc::new(b, &f.path));
            if diff.len() + one.len() > MAX {
                left.push(format!("{} (too long)", f.path));
                continue;
            }
            diff += &one;
            files += 1;
        }
        self.out.send(Msg::Export { text: if files > 0 { review::review_prompt(&diff, &left) } else { String::new() }, files });
    }

    fn send_commits(&self) {
        self.out.send(Msg::Commits(git::log(&self.root, "HEAD", 300).unwrap_or_default()));
    }

    fn send_files(&self) {
        self.out.send(Msg::AllFiles(git::all_files(&self.root).unwrap_or_default()));
    }
}

pub fn load(root: &Path, blobs: &mut Blobs, store: &Mutex<Store>, c: &Content) -> Result<Vec<u8>, String> {
    match c {
        Content::None => Ok(vec![]),
        Content::Blob(o) => blobs.get(o),
        Content::Work(p) => read_work(root, p).map_err(|e| e.to_string()),
        Content::Snap(k) => store.lock().unwrap().get(*k).ok_or_else(|| "This older version is no longer kept.".into()),
    }
}

fn risks(path: &str, status: char, a: &[u8], b: &[u8], adds: u32, dels: u32) -> Vec<String> {
    let text = |b: &[u8]| if diff::is_binary(b) || b.len() > 4 << 20 { String::new() } else { diff::decode(b.to_vec()) };
    risk::look(path, status, &text(a), &text(b), adds, dels)
}

/// Added lines, removed lines, and whether the two versions are equivalent.
fn count(a: &[u8], b: &[u8]) -> (u32, u32, bool) {
    if a == b {
        return (0, 0, true);
    }
    if diff::is_binary(a) || diff::is_binary(b) {
        return (0, 0, false);
    }
    let (a, b) = (diff::decode(a.to_vec()), diff::decode(b.to_vec()));
    let (adds, dels) = diff::totals(&diff::compute(&a, &b, false));
    (adds, dels, adds + dels == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Rig {
        root: PathBuf,
        tx: Sender<Cmd>,
        rx: Receiver<Msg>,
        store: Arc<Mutex<Store>>,
    }

    fn g(root: &Path, args: &[&str]) {
        let mut a = vec!["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
        a.extend(args);
        git::run(root, &a).unwrap();
    }

    fn repo(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("watch-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        g(&root, &["init", "-q", "-b", "main"]);
        fs::write(root.join(".gitignore"), "out/\n*.log\n").unwrap();
        fs::write(root.join("src/a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(root.join("b.txt"), "b\n").unwrap();
        g(&root, &["add", "."]);
        g(&root, &["commit", "-qm", "first"]);
        root
    }

    fn rig(root: &Path) -> Rig {
        let (mtx, rx) = channel();
        let store = Arc::new(Mutex::new(Store::default()));
        let r = git::open(root).unwrap();
        let root = r.root.clone();
        let tx = start(r, store.clone(), Outbox { tx: mtx, wake: Arc::new(|| ()) }, Limits { on: false, megabytes: 10, days: 1 });
        Rig { root, tx, rx, store }
    }

    impl Rig {
        fn wait<T>(&self, what: &str, mut f: impl FnMut(Msg) -> Option<T>) -> T {
            let end = Instant::now() + Duration::from_secs(15);
            while let Ok(m) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                if let Some(t) = f(m) {
                    return t;
                }
            }
            panic!("timed out waiting for {what}");
        }
        /// Waits for a list like `["M src/a.txt +1 -0"]`.
        fn files(&self, want: &[&str]) {
            let mut last = vec![];
            let end = Instant::now() + Duration::from_secs(15);
            while let Ok(m) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                if let Msg::Files(_, f) = m {
                    last = f.iter().map(|f| format!("{} {} +{} -{}", f.status, f.path, f.adds, f.dels)).collect();
                    last.sort();
                    if last == want {
                        return;
                    }
                }
            }
            panic!("wanted {want:?}, last saw {last:?}");
        }
        fn edit(&self) -> (String, char, u32, u32, Content, Content) {
            self.wait("edit", |m| match m {
                Msg::Activity(a) => a.into_iter().find_map(|a| match a.kind {
                    Kind::Edit { path, status, adds, dels, before, after, .. } => Some((path, status, adds, dels, before, after)),
                    _ => None,
                }),
                _ => None,
            })
        }
        fn text(&self, c: &Content) -> String {
            String::from_utf8(load(&self.root, &mut Blobs::new(&self.root), &self.store, c).unwrap()).unwrap()
        }
    }

    #[test]
    fn records_each_edit_and_revert() {
        let root = repo("edits");
        let r = rig(&root);
        r.files(&[]);
        let a = root.join("src/a.txt");
        fs::write(&a, "one\r\nTWO\r\nthree\r\n").unwrap();
        let e = r.edit();
        assert_eq!((e.0.as_str(), e.1, e.2, e.3), ("src/a.txt", 'M', 1, 1));
        assert_eq!(r.text(&e.4), "one\ntwo\nthree\n");
        fs::write(&a, "one\r\nTWO\r\nthree\r\nfour\r\n").unwrap();
        let e = r.edit();
        assert_eq!((e.2, e.3), (1, 0), "only what the second edit changed");
        r.files(&["M src/a.txt +2 -1"]);
        fs::write(&a, "one\ntwo\nthree\n").unwrap();
        assert_eq!(r.edit().1, 'V');
        fs::write(root.join("new.txt"), "x\ny\n").unwrap();
        let e = r.edit();
        assert_eq!((e.0.as_str(), e.1, e.2), ("new.txt", 'A', 2));
        fs::remove_file(root.join("new.txt")).unwrap();
        assert_eq!(r.edit().1, 'D');
        fs::remove_file(root.join("b.txt")).unwrap();
        let e = r.edit();
        assert_eq!((e.0.as_str(), e.1, e.3), ("b.txt", 'D', 1));
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn records_renames() {
        let root = repo("rename");
        let r = rig(&root);
        r.files(&[]);
        let renamed = || {
            r.wait("rename", |m| match m {
                Msg::Activity(a) => a.into_iter().find_map(|a| match a.kind {
                    Kind::Edit { path, orig, status, adds, dels, before, after } => Some((path, orig, status, adds, dels, r.text(&before), r.text(&after))),
                    _ => None,
                }),
                _ => None,
            })
        };
        let text = "one\ntwo\nthree\n".to_string();
        g(&root, &["mv", "src/a.txt", "src/z.txt"]);
        assert_eq!(renamed(), ("src/z.txt".into(), Some("src/a.txt".into()), 'R', 0, 0, text.clone(), text.clone()));
        // An edit first, then a rename: one entry, and no phantom deletion.
        let edited = format!("{text}four\n");
        fs::write(root.join("src/z.txt"), &edited).unwrap();
        assert_eq!(r.edit().1, 'M');
        g(&root, &["mv", "src/z.txt", "src/y.txt"]);
        let e = renamed();
        assert_eq!((e.0.as_str(), e.1.as_deref(), e.2, e.3, e.6.as_str()), ("src/y.txt", Some("src/z.txt"), 'R', 0, edited.as_str()));
        fs::write(root.join("b.txt"), "next\n").unwrap();
        assert_eq!(r.edit().0, "b.txt", "no phantom deletion of the old name");
        fs::write(root.join("src/y.txt"), &text).unwrap();
        assert_eq!(r.edit().1, 'M');
        g(&root, &["mv", "src/y.txt", "src/a.txt"]);
        let e = renamed();
        assert_eq!((e.0.as_str(), e.1.as_deref(), e.2), ("src/a.txt", Some("src/y.txt"), 'R'), "renaming back");
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn records_plain_renames() {
        let root = repo("plain");
        let text: String = (0..20).map(|i| format!("line {i}\n")).collect();
        fs::write(root.join("src/a.txt"), &text).unwrap();
        g(&root, &["commit", "-qam", "longer"]);
        let r = rig(&root);
        r.files(&[]);
        let next = || {
            r.wait("edit", |m| match m {
                Msg::Activity(a) => a.into_iter().find_map(|a| match a.kind {
                    Kind::Edit { path, orig, status, adds, dels, .. } => Some((path, orig, status, adds, dels)),
                    _ => None,
                }),
                _ => None,
            })
        };
        let is = |p: &str, o: Option<&str>, s, a, d| (p.to_string(), o.map(str::to_string), s, a, d);
        // Renamed and edited at once, by a tool that knows nothing about git.
        fs::write(root.join("src/a.txt"), text.replace("line 3\n", "three\n")).unwrap();
        assert_eq!(next().2, 'M');
        fs::rename(root.join("src/a.txt"), root.join("src/b.txt")).unwrap();
        assert_eq!(next(), is("src/b.txt", Some("src/a.txt"), 'R', 0, 0));
        r.files(&["R src/b.txt +1 -1"]);
        // It stays the same file even when little of it is left.
        fs::write(root.join("src/b.txt"), "all new\n").unwrap();
        assert_eq!(next(), is("src/b.txt", None, 'M', 1, 20));
        r.files(&["R src/b.txt +1 -20"]);
        fs::rename(root.join("src/b.txt"), root.join("src/c.txt")).unwrap();
        fs::write(root.join("src/c.txt"), &text).unwrap();
        r.files(&["R src/c.txt +0 -0"]);
        while r.rx.try_recv().is_ok() {}
        // Against the checkpoint it is a rename as well.
        r.tx.send(Cmd::SetSource(Source::Checkpoint)).unwrap();
        r.files(&["R src/c.txt +0 -0"]);
        r.tx.send(Cmd::SetSource(Source::Uncommitted)).unwrap();
        // Deleting it is one entry, under its last name.
        fs::remove_file(root.join("src/c.txt")).unwrap();
        assert_eq!(next(), is("src/c.txt", None, 'D', 0, 20));
        r.files(&["D src/a.txt +0 -20"]);
        fs::write(root.join("b.txt"), "next\n").unwrap();
        assert_eq!(next().0, "b.txt", "nothing about the old name");
        // Written under the new name first, the old one removed later.
        g(&root, &["checkout", "-q", "."]);
        r.files(&[]);
        fs::write(root.join("src/d.txt"), &text).unwrap();
        r.files(&["? src/d.txt +20 -0"]);
        while r.rx.try_recv().is_ok() {}
        fs::remove_file(root.join("src/a.txt")).unwrap();
        assert_eq!(next(), is("src/d.txt", Some("src/a.txt"), 'R', 0, 0));
        r.files(&["R src/d.txt +0 -0"]);
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn restores_versions() {
        let root = repo("restore");
        let r = rig(&root);
        r.files(&[]);
        let a = root.join("src/a.txt");
        let put = |path: &str, to: Content| {
            r.tx.send(Cmd::Restore { path: path.into(), to }).unwrap();
            r.wait("answer", |m| if let Msg::Restored(x) = m { Some(x) } else { None })
        };
        fs::write(&a, "first try\r\n").unwrap();
        let one = r.edit();
        fs::write(&a, "second try\r\n").unwrap();
        let two = r.edit();
        put("src/a.txt", one.5.clone()).unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"first try\r\n", "byte for byte");
        // That was an edit like any other, so it can be undone too.
        let back = r.edit();
        assert_eq!(r.text(&back.4), "second try\r\n");
        put("src/a.txt", two.5.clone()).unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"second try\r\n");
        r.edit();
        // Even an edit nobody has seen yet is kept.
        fs::write(&a, "unseen\n").unwrap();
        put("src/a.txt", two.4.clone()).unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"first try\r\n");
        // Undoing everything gives the committed file.
        let head = g_out(&root, &["rev-parse", "HEAD:src/a.txt"]);
        put("src/a.txt", Content::Blob(head)).unwrap();
        assert_eq!(g_out(&root, &["status", "--porcelain"]), "", "{:?}", fs::read_to_string(&a));
        // A new file goes away, and comes back along with its folder.
        fs::create_dir_all(root.join("deep/er")).unwrap();
        fs::write(root.join("deep/er/n.txt"), "new\n").unwrap();
        let n = r.wait("new file", |m| match m {
            Msg::Activity(a) => a.into_iter().find_map(|a| match a.kind {
                Kind::Edit { path, after, .. } if path == "deep/er/n.txt" => Some(after),
                _ => None,
            }),
            _ => None,
        });
        put("deep/er/n.txt", Content::None).unwrap();
        assert!(!root.join("deep/er/n.txt").exists());
        fs::remove_dir_all(root.join("deep")).unwrap();
        put("deep/er/n.txt", n.clone()).unwrap();
        assert_eq!(fs::read(root.join("deep/er/n.txt")).unwrap(), b"new\n");
        // Nothing outside the project, and nothing by way of a folder.
        for p in ["../x.txt", "C:/x.txt", "", "/x.txt", "src"] {
            assert!(put(p, n.clone()).is_err(), "{p}");
        }
        assert!(put("src/a.txt", Content::Snap(12345)).is_err(), "a version that is gone changes nothing");
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    fn g_out(root: &Path, args: &[&str]) -> String {
        git::text(root, args).unwrap()
    }

    #[test]
    fn writes_changes_out_for_an_agent() {
        let root = repo("export");
        let r = rig(&root);
        fs::write(root.join("b.txt"), "changed\n").unwrap();
        fs::write(root.join(".env"), "TOKEN=1\n").unwrap();
        r.files(&["? .env +1 -0", "M b.txt +1 -1"]);
        r.tx.send(Cmd::Export(None)).unwrap();
        let (text, files) = r.wait("export", |m| if let Msg::Export { text, files } = m { Some((text, files)) } else { None });
        assert_eq!(files, 1);
        assert!(text.contains("--- a/b.txt\n+++ b/b.txt\n@@ -1,1 +1,1 @@\n-b\n+changed\n"), "{text}");
        assert!(text.contains(".env (may hold") && !text.contains("TOKEN"));
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn checkpoint_survives_commits_and_ignores_older_edits() {
        let root = repo("checkpoint");
        fs::write(root.join("b.txt"), "b\ndirty before\n").unwrap();
        let r = rig(&root);
        r.files(&["M b.txt +1 -0"]);
        r.tx.send(Cmd::SetSource(Source::Checkpoint)).unwrap();
        r.files(&[]);
        fs::write(root.join("src/a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        r.files(&["M src/a.txt +1 -0"]);
        g(&root, &["add", "."]);
        g(&root, &["commit", "-qm", "agent work"]);
        let subject = r.wait("commit", |m| match m {
            Msg::Activity(a) => a.into_iter().find_map(|a| if let Kind::Commit(c) = a.kind { Some(c.subject) } else { None }),
            _ => None,
        });
        assert_eq!(subject, "agent work");
        // Uncommitted is now empty, but the checkpoint still shows the work.
        r.tx.send(Cmd::SetSource(Source::Uncommitted)).unwrap();
        r.files(&[]);
        r.tx.send(Cmd::SetSource(Source::Checkpoint)).unwrap();
        r.files(&["M src/a.txt +1 -0"]);
        fs::write(root.join("b.txt"), "b\ndirty before\nmore\n").unwrap();
        r.files(&["M b.txt +1 -0", "M src/a.txt +1 -0"]);
        r.tx.send(Cmd::Checkpoint).unwrap();
        r.files(&[]);
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_edit_to_a_locked_file_is_not_lost() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        let root = repo("locked");
        let r = rig(&root);
        r.files(&[]);
        let mut f = fs::OpenOptions::new().append(true).share_mode(0).open(root.join("src/a.txt")).unwrap();
        f.write_all(b"four\n").unwrap();
        f.sync_all().unwrap();
        // Long enough for the change to be noticed while it can't be read, and
        // closing the file afterwards raises no further event.
        std::thread::sleep(Duration::from_millis(1200));
        drop(f);
        // The list and the edit can arrive in either order; both must come.
        let (mut edit, mut listed) = (None, false);
        r.wait("the edit and the list", |m| {
            match m {
                Msg::Activity(a) => edit = edit.take().or(a.into_iter().find_map(|a| if let Kind::Edit { path, adds, dels, .. } = a.kind { Some((path, adds, dels)) } else { None })),
                Msg::Files(_, f) => listed = f.len() == 1 && (f[0].path.as_str(), f[0].status, f[0].adds, f[0].dels) == ("src/a.txt", 'M', 1, 0),
                _ => {}
            }
            (edit.is_some() && listed).then_some(())
        });
        assert_eq!(edit.unwrap(), ("src/a.txt".to_string(), 1, 0));
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ignored_files_cause_no_work() {
        let root = repo("ignored");
        fs::create_dir_all(root.join("out")).unwrap();
        fs::write(root.join("out/x"), "1").unwrap();
        let r = rig(&root);
        r.files(&[]);
        std::thread::sleep(Duration::from_millis(400));
        while r.rx.try_recv().is_ok() {}
        for i in 0..50 {
            fs::write(root.join(format!("out/{i}")), "x").unwrap();
        }
        std::thread::sleep(Duration::from_millis(700));
        assert!(r.rx.try_recv().is_err(), "ignored writes must not trigger a scan");
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn linked_worktree_and_branch_base() {
        let root = repo("worktree");
        let wt = root.with_extension("wt");
        let _ = fs::remove_dir_all(&wt);
        g(&root, &["worktree", "add", "-q", "-b", "agent", &wt.display().to_string()]);
        let r = rig(&wt);
        r.files(&[]);
        fs::write(wt.join("b.txt"), "changed\n").unwrap();
        r.files(&["M b.txt +1 -1"]);
        g(&wt, &["commit", "-qam", "in worktree"]);
        // Only the git dir outside the folder changes on commit.
        r.files(&[]);
        r.tx.send(Cmd::SetSource(Source::Branch)).unwrap();
        r.files(&["M b.txt +1 -1"]);
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(wt);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn repository_without_commits() {
        let root = std::env::temp_dir().join(format!("watch-test-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        g(&root, &["init", "-q"]);
        let r = rig(&root);
        fs::write(root.join("é 日本.txt"), "x\n").unwrap();
        r.files(&["? é 日本.txt +1 -0"]);
        g(&root, &["add", "."]);
        g(&root, &["commit", "-qm", "root"]);
        r.files(&[]);
        r.tx.send(Cmd::Stop).unwrap();
        let _ = fs::remove_dir_all(root);
    }
}

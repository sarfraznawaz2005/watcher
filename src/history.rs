//! Keeps the timeline after Watch closes.
//!
//! Each project has a folder of log files, only ever appended to. A log holds
//! compressed file versions and the edits that refer to them, so removing the
//! oldest log is all it takes to free space. These are plain files that can be
//! copied to another PC; nothing is encrypted or tied to a Windows account.

use crate::engine::{Activity, Content, Kind};
use crate::risk;
use crate::settings::{self, Settings};
use crate::store::{self, Place, Store};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub on: bool,
    /// For all projects together.
    pub megabytes: u32,
    /// 0 keeps everything until space runs out.
    pub days: u32,
}

impl Limits {
    pub fn of(s: &Settings) -> Limits {
        Limits { on: s.history, megabytes: s.history_mb, days: s.history_days }
    }
}

const MAGIC: &[u8; 8] = b"WATCHLG1";
const VERSION: u8 = 1;
const EVENT: u8 = 2;
/// Small enough that dropping one frees space without losing much.
const LOG: u64 = 8 << 20;
/// Larger versions are left out, so one huge file can't push out the rest.
const MAX_VERSION: usize = 4 << 20;
/// How much is written between checks of the total size.
const CHECK: u64 = 1 << 20;

pub fn root() -> PathBuf {
    settings::dir().join("history")
}

pub fn folder(project: &Path) -> PathBuf {
    let name: String = project.file_name().map_or("project".into(), |n| n.to_string_lossy().into_owned());
    root().join(format!("{name}-{:016x}", store::hash(crate::windows::key(project).as_bytes())))
}

pub struct History {
    dir: PathBuf,
    all: PathBuf,
    limits: Limits,
    /// The log being written and how long it should be.
    log: Option<(PathBuf, u64)>,
    /// Versions already in that log.
    have: HashSet<u64>,
    unchecked: u64,
    marked: bool,
}

impl History {
    pub fn new(project: &Path, limits: Limits) -> History {
        History::at(folder(project), root(), limits)
    }

    fn at(dir: PathBuf, all: PathBuf, limits: Limits) -> History {
        History { dir, all, limits, log: None, have: HashSet::new(), unchecked: 0, marked: false }
    }

    pub fn set(&mut self, limits: Limits) {
        self.limits = limits;
        if limits.on {
            trim(&self.all, limits, 0);
        }
    }

    /// The newest saved edits, oldest first, and where their contents are.
    pub fn load(&self, max: usize) -> (Vec<Activity>, HashMap<u64, Place>) {
        let (mut parts, mut places, mut n) = (vec![], HashMap::new(), 0);
        if !self.limits.on {
            return (vec![], places);
        }
        trim(&self.all, self.limits, 0);
        let mut logs: Vec<PathBuf> = logs(&self.dir).into_iter().map(|l| l.0).collect();
        logs.sort();
        for path in logs.into_iter().rev() {
            if n >= max {
                break;
            }
            let part = read(&path, &mut places).unwrap_or_default();
            n += part.len();
            parts.push(part);
        }
        let mut list = settle(parts.into_iter().rev().flatten().collect());
        list.drain(..list.len().saturating_sub(max));
        (list, places)
    }

    pub fn save(&mut self, list: &[Activity], store: &Mutex<Store>) {
        if !self.limits.on || list.is_empty() {
            return;
        }
        if !std::mem::replace(&mut self.marked, true) {
            let opened = Activity { time: list[0].time, kind: Kind::Head(OPENED.into()) };
            let _ = self.append(&opened, store);
        }
        for a in list {
            if self.append(a, store).is_err() {
                // Never build on a log that may end halfway.
                self.log = None;
            }
        }
    }

    fn append(&mut self, a: &Activity, store: &Mutex<Store>) -> std::io::Result<()> {
        let good = self.log.as_ref().is_some_and(|(p, len)| *len < LOG && fs::metadata(p).is_ok_and(|m| m.len() == *len));
        let mut buf = vec![];
        if !good {
            fs::create_dir_all(&self.dir)?;
            let ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
            let mut path = self.dir.join(format!("{ms:013}-{}.log", std::process::id()));
            for i in 1.. {
                if !path.exists() {
                    break;
                }
                path = self.dir.join(format!("{ms:013}-{}-{i}.log", std::process::id()));
            }
            self.log = Some((path, 0));
            self.have.clear();
            buf.extend(MAGIC);
        }
        let mut added = vec![];
        if let Kind::Edit { path, before, after, .. } = &a.kind
            && !risk::secret(path)
        {
            let store = store.lock().unwrap();
            for c in [before, after] {
                if let Content::Snap(k) = c
                    && !self.have.contains(k)
                    && !added.contains(k)
                    && let Some(data) = store.packed(*k).filter(|d| d.len() <= MAX_VERSION)
                {
                    frame(&mut buf, VERSION, *k, data);
                    added.push(*k);
                }
            }
        }
        frame(&mut buf, EVENT, 0, &serde_json::to_vec(a)?);
        let n = buf.len() as u64;
        if self.unchecked + n > CHECK || self.unchecked == 0 {
            trim(&self.all, self.limits, n + CHECK);
            self.unchecked = 0;
        }
        self.unchecked += n;
        // Trimming may have removed the very log we were adding to.
        let (path, len) = self.log.as_mut().unwrap();
        if *len > 0 && !path.exists() {
            self.log = None;
            return self.append(a, store);
        }
        fs::OpenOptions::new().append(true).create(true).open(&path)?.write_all(&buf)?;
        *len += n;
        self.have.extend(added);
        Ok(())
    }
}

pub const OPENED: &str = "Watch opened";

fn frame(out: &mut Vec<u8>, kind: u8, key: u64, data: &[u8]) {
    out.push(kind);
    out.extend(key.to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
}

/// Reads one log. Stops quietly at a cut-off end, as after a power failure.
fn read(path: &Path, places: &mut HashMap<u64, Place>) -> std::io::Result<Vec<Activity>> {
    let f = fs::File::open(path)?;
    let total = f.metadata()?.len();
    let mut r = BufReader::new(f);
    let mut magic = [0; 8];
    r.read_exact(&mut magic)?;
    let mut out = vec![];
    if magic != *MAGIC {
        return Ok(out);
    }
    let file: Arc<Path> = path.into();
    let mut at = 8u64;
    let mut head = [0; 13];
    while r.read_exact(&mut head).is_ok() {
        let key = u64::from_le_bytes(head[1..9].try_into().unwrap());
        let len = u32::from_le_bytes(head[9..].try_into().unwrap());
        at += 13;
        if at + len as u64 > total {
            break;
        }
        if head[0] == EVENT {
            let mut data = vec![0; len as usize];
            r.read_exact(&mut data)?;
            if let Ok(mut a) = serde_json::from_slice::<Activity>(&data) {
                if let Kind::Edit { before, after, .. } = &mut a.kind {
                    // Too large to have been kept, and the file has moved on.
                    for c in [before, after] {
                        if matches!(c, Content::Work(_)) {
                            *c = Content::Snap(0);
                        }
                    }
                }
                out.push(a);
            }
        } else {
            places.insert(key, Place { file: file.clone(), at, len });
            r.seek_relative(len as i64)?;
        }
        at += len as u64;
    }
    Ok(out)
}

/// Drops files that only existed for a moment while a tool was saving.
fn settle(list: Vec<Activity>) -> Vec<Activity> {
    let mut out: Vec<Activity> = Vec::with_capacity(list.len());
    for a in list {
        if let Kind::Edit { path, status: 'D', .. } = &a.kind {
            let last = out.iter().rposition(|b| matches!(&b.kind, Kind::Edit { path: p, .. } if p == path));
            if let Some(i) = last
                && matches!(out[i].kind, Kind::Edit { status: 'A', .. })
                && a.time.duration_since(out[i].time).is_ok_and(|d| d <= Duration::from_secs(3))
            {
                out.remove(i);
                continue;
            }
        }
        out.push(a);
    }
    out
}

/// (path, last written, size) of every log in one project's folder.
fn logs(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let Ok(d) = fs::read_dir(dir) else { return vec![] };
    d.flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((e.path(), m.modified().ok()?, m.len()))
        })
        .collect()
}

fn projects(all: &Path) -> Vec<PathBuf> {
    fs::read_dir(all).map_or(vec![], |d| d.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
}

pub fn size() -> u64 {
    projects(&root()).iter().flat_map(|p| logs(p)).map(|l| l.2).sum()
}

/// Removes logs that are too old, then the oldest ones until `room` more bytes
/// fit under the limit. Counts every project, not just this one.
fn trim(all: &Path, limits: Limits, room: u64) {
    let mut list: Vec<_> = projects(all).iter().flat_map(|p| logs(p)).collect();
    list.sort_by_key(|l| l.1);
    let mut total: u64 = list.iter().map(|l| l.2).sum();
    let max = (limits.megabytes as u64) << 20;
    let oldest = (limits.days > 0).then(|| SystemTime::now().checked_sub(Duration::from_secs(limits.days as u64 * 86400))).flatten();
    for (path, time, len) in list {
        let old = oldest.is_some_and(|o| time < o);
        if !old && total + room <= max {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total -= len;
        }
        // Only goes when empty, so notes and review marks stay.
        if let Some(d) = path.parent() {
            let _ = fs::remove_dir(d);
        }
    }
}

/// Deletes every saved timeline. Notes and review marks stay.
pub fn clear() {
    trim(&root(), Limits { on: true, megabytes: 0, days: 0 }, 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(path: &str, status: char, before: Content, after: Content) -> Activity {
        Activity { time: SystemTime::now(), kind: Kind::Edit { path: path.into(), orig: None, status, before, after, adds: 1, dels: 0 } }
    }

    fn noise(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
    }

    fn rig(name: &str, megabytes: u32) -> (PathBuf, History, Mutex<Store>) {
        let all = std::env::temp_dir().join(format!("watch-test-history-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&all);
        (all.clone(), History::at(all.join("p"), all, Limits { on: true, megabytes, days: 30 }), Mutex::default())
    }

    #[test]
    fn comes_back_after_closing() {
        let (all, mut h, store) = rig("back", 100);
        let put = |b: &[u8]| Content::Snap(store.lock().unwrap().put(b));
        h.save(&[edit("a.txt", 'M', put(b"one"), put(b"two"))], &store);
        h.save(&[edit("a.txt", 'M', put(b"two"), put(b"three")), edit(".env", 'M', Content::None, put(b"PASSWORD"))], &store);
        h.save(&[edit("t.tmp", 'A', Content::None, put(b"t")), edit("t.tmp", 'D', put(b"t"), Content::None)], &store);
        let (list, places) = h.load(100);
        assert_eq!(list.len(), 4, "the opening mark and three edits; the temporary file is gone");
        let mut later = Store::default();
        later.on_disk(places);
        let get = |a: &Activity| match &a.kind {
            Kind::Edit { after: Content::Snap(k), .. } => later.get(*k),
            _ => None,
        };
        assert_eq!(get(&list[1]).unwrap(), b"two");
        assert_eq!(get(&list[2]).unwrap(), b"three");
        assert!(get(&list[3]).is_none(), "contents of files with passwords are never saved");
        let raw = fs::read(&h.log.as_ref().unwrap().0).unwrap();
        assert!(!raw.windows(8).any(|w| w == b"PASSWORD"));

        // A log cut off mid-write still gives everything before the cut.
        let log = h.log.clone().unwrap().0;
        fs::write(&log, &raw[..raw.len() - 5]).unwrap();
        assert!(h.load(100).0.len() >= 4);
        assert_eq!(h.load(2).0.len(), 2, "newest only");
        // And the next save starts a new log instead of adding to a broken one.
        h.save(&[edit("b.txt", 'M', Content::None, put(b"b"))], &store);
        assert!(h.log.clone().unwrap().0 != log);
        assert!(h.load(100).0.iter().any(|a| matches!(&a.kind, Kind::Edit { path, .. } if path == "b.txt")));

        h.set(Limits { on: false, megabytes: 100, days: 30 });
        let before = logs(&h.dir).len();
        h.save(&[edit("c.txt", 'M', Content::None, put(b"c"))], &store);
        assert_eq!((logs(&h.dir).len(), h.load(100).0.len()), (before, 0), "off means off");
        fs::remove_dir_all(all).unwrap();
    }

    #[test]
    fn never_grows_past_the_limit() {
        let (all, mut h, store) = rig("limit", 20);
        let size = || logs(&all.join("p")).iter().chain(&logs(&all.join("q"))).map(|l| l.2).sum::<u64>();
        // Another project's older history counts towards the limit and goes first.
        fs::create_dir_all(all.join("q")).unwrap();
        fs::write(all.join("q/0000000000001-1.log"), noise(9, 6 << 20)).unwrap();
        for i in 0..40u64 {
            let k = store.lock().unwrap().put(&noise(i + 100, 1 << 20));
            h.save(&[edit("a.bin", 'M', Content::None, Content::Snap(k))], &store);
            assert!(size() <= 20 << 20, "{} bytes after {i}", size());
        }
        assert!(size() > 8 << 20, "but it makes use of the space it has");
        assert!(!all.join("q").exists());
        let (list, _) = h.load(1000);
        assert!(matches!(&list.last().unwrap().kind, Kind::Edit { .. }), "the newest edits are the ones kept");

        // Age: everything written before the cut-off goes, whatever the size.
        for l in logs(&all.join("p")) {
            let f = fs::OpenOptions::new().write(true).open(&l.0).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(31 * 86400)).unwrap();
        }
        assert!(h.load(1000).0.is_empty());
        assert_eq!(size(), 0);
        let _ = fs::remove_dir_all(all);
    }
}

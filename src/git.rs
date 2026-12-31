//! Read-only access to a repository through the git CLI.
//!
//! Watch must never get in the way of the agent it is observing, so every call
//! passes `--no-optional-locks` (a plain `git status` would take index.lock and
//! can make a concurrent `git commit` fail), and `cat-file` is not kept running
//! because open pack files block `git gc` on Windows.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn command(root: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("--no-optional-locks").args(["-c", "core.quotepath=false", "-c", "color.ui=false"]).arg("-C").arg(root);
    // We look for certain messages, so they have to be in English.
    c.env("GIT_TERMINAL_PROMPT", "0").env("LANGUAGE", "en").stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    // Inherited from a git hook or an agent, these would redirect us elsewhere.
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_EXTERNAL_DIFF"] {
        c.env_remove(v);
    }
    c
}

pub fn run(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = command(root).args(args).output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "Git was not found. Install Git for Windows and make sure it is on your PATH.".to_string(),
        _ => format!("Could not run git: {e}"),
    })?;
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

pub fn text(root: &Path, args: &[&str]) -> Result<String, String> {
    run(root, args).map(|b| String::from_utf8_lossy(&b).trim().to_string())
}

pub struct Repo {
    pub root: PathBuf,
    pub git_dir: PathBuf,
}

pub fn native(p: &str) -> PathBuf {
    PathBuf::from(p.replace('/', "\\"))
}

pub fn open(path: &Path) -> Result<Repo, String> {
    let dir = if path.is_file() { path.parent().unwrap_or(path) } else { path };
    let out = text(dir, &["rev-parse", "--show-toplevel", "--absolute-git-dir"])?;
    let mut l = out.lines();
    match (l.next(), l.next()) {
        (Some(r), Some(g)) => Ok(Repo { root: native(r), git_dir: native(g) }),
        _ => Err("This repository has no working folder to watch.".into()),
    }
}

/// Git refuses a repository that belongs to another Windows account until its
/// folder is listed as safe. Gives the folder to list, as git names it.
pub fn untrusted(error: &str) -> Option<String> {
    if !error.contains("dubious ownership") {
        return None;
    }
    let dir = error.lines().rev().find_map(|l| l.trim().strip_prefix("git config --global --add safe.directory "))?.trim();
    // Quoted for a shell when it has spaces or the like.
    let dir = dir.strip_prefix('\'').and_then(|d| d.strip_suffix('\'')).map_or_else(|| dir.to_string(), |d| d.replace(r"'\''", "'"));
    (!dir.is_empty() && dir != "*").then_some(dir)
}

pub fn trust(dir: &str) -> Result<(), String> {
    run(&std::env::temp_dir(), &["config", "--global", "--add", "safe.directory", dir]).map(|_| ())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head {
    /// Empty for a repository without commits.
    pub oid: String,
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: String,
    pub orig: Option<String>,
    pub status: char,
    pub old_oid: Option<String>,
    pub new_oid: Option<String>,
}

#[derive(Default, Debug)]
pub struct Status {
    pub head: Head,
    pub entries: Vec<Entry>,
    pub ignored: HashSet<String>,
}

fn oid(s: &str) -> Option<String> {
    (!s.is_empty() && s.bytes().any(|b| b != b'0')).then(|| s.to_string())
}

pub fn status(root: &Path) -> Result<Status, String> {
    run(root, &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all", "--ignored=matching"]).map(|b| parse_status(&b))
}

fn parse_status(bytes: &[u8]) -> Status {
    let mut st = Status::default();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut it = bytes.split(|b| *b == 0).map(String::from_utf8_lossy);
    while let Some(rec) = it.next() {
        let (tag, rest) = rec.split_at(rec.len().min(2));
        let entry = match tag {
            "# " => {
                let mut f = rest.split(' ');
                match (f.next(), f.next()) {
                    (Some("branch.oid"), Some(o)) if o != "(initial)" => st.head.oid = o.into(),
                    (Some("branch.head"), Some(b)) => st.head.branch = b.into(),
                    (Some("branch.ab"), Some(a)) => {
                        st.head.ahead = a.trim_start_matches('+').parse().unwrap_or(0);
                        st.head.behind = f.next().and_then(|b| b.trim_start_matches('-').parse().ok()).unwrap_or(0);
                    }
                    _ => {}
                }
                continue;
            }
            "! " => {
                st.ignored.insert(rest.trim_end_matches('/').to_string());
                continue;
            }
            // A trailing slash is a nested repository; its files are its own business.
            "? " if rest.ends_with('/') => continue,
            "? " => Entry { path: rest.into(), orig: None, status: '?', old_oid: None, new_oid: None },
            "1 " | "2 " | "u " => {
                let n = match tag { "1 " => 8, "2 " => 9, _ => 10 };
                let f: Vec<&str> = rest.splitn(n, ' ').collect();
                if f.len() < n {
                    continue;
                }
                let (x, y) = (f[0].as_bytes()[0], f[0].as_bytes()[1]);
                let status = match tag {
                    _ if f[1].starts_with('S') => 'S',
                    "u " => 'U',
                    _ if y == b'D' || (x == b'D' && y == b'.') => 'D',
                    "2 " => if x == b'C' || y == b'C' { 'A' } else { 'R' },
                    _ if x == b'A' || y == b'A' => 'A',
                    _ => 'M',
                };
                let old = if tag == "u " { f[7] } else { f[5] };
                let orig = if tag == "2 " { it.next().map(|s| s.into_owned()) } else { None };
                Entry { path: f[n - 1].into(), orig, status, old_oid: oid(old), new_oid: None }
            }
            _ => continue,
        };
        // `git rm --cached` reports the same path as deleted and as untracked.
        match index.get(&entry.path) {
            Some(&i) => st.entries[i].status = 'M',
            None => {
                index.insert(entry.path.clone(), st.entries.len());
                st.entries.push(entry);
            }
        }
    }
    st
}

fn parse_raw(bytes: &[u8]) -> Vec<Entry> {
    let mut out = vec![];
    let mut it = bytes.split(|b| *b == 0).map(|b| String::from_utf8_lossy(b).into_owned());
    while let Some(rec) = it.next() {
        let Some(i) = rec.find(':') else { continue };
        let f: Vec<&str> = rec[i + 1..].split(' ').collect();
        if f.len() < 5 {
            continue;
        }
        let Some(first) = it.next() else { break };
        let letter = f[4].chars().next().unwrap_or('M');
        let (path, orig) = if matches!(letter, 'R' | 'C') { (it.next().unwrap_or_default(), Some(first)) } else { (first, None) };
        let status = match letter {
            _ if f[0] == "160000" || f[1] == "160000" => 'S',
            'C' => 'A',
            'T' => 'M',
            c => c,
        };
        out.push(Entry { path, orig, status, old_oid: oid(f[2]), new_oid: oid(f[3]) });
    }
    out
}

/// Tracked files that differ between a commit and the working folder.
pub fn diff_worktree(root: &Path, base: &str, renames: bool) -> Result<Vec<Entry>, String> {
    let r = if renames { "-M" } else { "--no-renames" };
    run(root, &["diff", "--raw", "-z", "--no-abbrev", "--no-ext-diff", r, base, "--"]).map(|b| parse_raw(&b))
}

pub fn commit_files(root: &Path, commit: &str) -> Result<Vec<Entry>, String> {
    let args = ["show", "--first-parent", "-m", "--raw", "-z", "--no-abbrev", "--no-ext-diff", "-M", "--format=", commit, "--"];
    run(root, &args).map(|b| parse_raw(&b))
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Commit {
    pub oid: String,
    pub author: String,
    pub time: u64,
    pub subject: String,
}

pub fn log(root: &Path, range: &str, max: usize) -> Result<Vec<Commit>, String> {
    let out = text(root, &["log", "-z", "--format=%H%x1f%an%x1f%ct%x1f%s", &format!("-n{max}"), range, "--"])?;
    Ok(out
        .split('\0')
        .filter_map(|r| {
            let mut f = r.splitn(4, '\u{1f}');
            Some(Commit { oid: f.next()?.into(), author: f.next()?.into(), time: f.next()?.parse().ok()?, subject: f.next()?.into() })
        })
        .collect())
}

/// The branch work is normally merged into, and where the current branch left it.
pub fn fork_point(root: &Path, current: &str) -> Option<(String, String)> {
    let default = text(root, &["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"]).ok().filter(|s| !s.is_empty());
    let name = default.or_else(|| {
        ["main", "master"].iter().find(|b| **b != current && run(root, &["rev-parse", "-q", "--verify", &format!("refs/heads/{b}")]).is_ok()).map(|b| b.to_string())
    })?;
    let base = text(root, &["merge-base", "HEAD", &name]).ok()?;
    Some((name, base))
}

pub fn worktrees(root: &Path) -> Vec<(PathBuf, String)> {
    let out = text(root, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    out.split("\n\n")
        .filter_map(|block| {
            let get = |k: &str| block.lines().find_map(|l| l.trim_end().strip_prefix(k));
            if block.lines().any(|l| l.trim_end() == "bare" || l.starts_with("prunable")) {
                return None;
            }
            let name = get("branch refs/heads/").unwrap_or("(detached)");
            Some((native(get("worktree ")?), name.to_string()))
        })
        .collect()
}

pub fn all_files(root: &Path) -> Result<Vec<String>, String> {
    let out = run(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?;
    let mut v: Vec<String> = out.split(|b| *b == 0).filter(|b| !b.is_empty() && !b.ends_with(b"/")).map(|b| String::from_utf8_lossy(b).into_owned()).collect();
    v.sort_unstable();
    v.dedup();
    Ok(v)
}

/// A stored version as git would write it to the working folder, with the line
/// endings and filters this project uses.
pub fn checked_out(root: &Path, oid: &str, path: &str) -> Result<Vec<u8>, String> {
    let out = run(root, &["cat-file", "--filters", &format!("--path={path}"), oid])?;
    let raw = run(root, &["cat-file", "blob", oid])?;
    if raw != out {
        // The file may have been there with other line endings than git would
        // pick today. Git remembers its size, and expects to see that again.
        let index = text(root, &["ls-files", "-s", "--debug", "--", path]).unwrap_or_default();
        let size = index.lines().find_map(|l| l.trim().strip_prefix("size: ")?.split_whitespace().next()?.parse::<usize>().ok());
        if index.contains(oid) && size == Some(raw.len()) {
            return Ok(raw);
        }
    }
    Ok(out)
}

/// Lazily started `git cat-file --batch`. Drop it as soon as a batch is done.
pub struct Blobs<'a> {
    root: &'a Path,
    proc: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
}

impl<'a> Blobs<'a> {
    pub fn new(root: &'a Path) -> Self {
        Blobs { root, proc: None }
    }

    pub fn get(&mut self, oid: &str) -> Result<Vec<u8>, String> {
        let r = self.fetch(oid).map_err(|e| e.to_string());
        if r.is_err() {
            self.close();
        }
        r?.ok_or_else(|| format!("Git object {} is missing", &oid[..oid.len().min(8)]))
    }

    fn fetch(&mut self, oid: &str) -> std::io::Result<Option<Vec<u8>>> {
        if self.proc.is_none() {
            let mut c = command(self.root).args(["cat-file", "--batch"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
            let (i, o) = (c.stdin.take().unwrap(), c.stdout.take().unwrap());
            self.proc = Some((c, i, BufReader::with_capacity(1 << 16, o)));
        }
        let (_, stdin, stdout) = self.proc.as_mut().unwrap();
        stdin.write_all(format!("{oid}\n").as_bytes())?;
        stdin.flush()?;
        let mut head = String::new();
        if stdout.read_line(&mut head)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let Some(size) = head.trim().rsplit(' ').next().and_then(|s| s.parse::<usize>().ok()) else {
            return Ok(None);
        };
        let mut buf = vec![0; size + 1];
        stdout.read_exact(&mut buf)?;
        buf.pop();
        Ok(Some(buf))
    }

    fn close(&mut self) {
        if let Some((mut c, i, o)) = self.proc.take() {
            drop((i, o));
            let _ = c.wait();
        }
    }
}

impl Drop for Blobs<'_> {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_folder_to_trust() {
        let e = |d: &str| format!("fatal: detected dubious ownership in repository at 'D:/x'\n'D:/x' is owned by:\n\tA\nTo add an exception for this directory, call:\n\n\tgit config --global --add safe.directory {d}");
        assert_eq!(untrusted(&e("D:/work/shop")).as_deref(), Some("D:/work/shop"));
        assert_eq!(untrusted(&e("'D:/my work/it'\\''s'")).as_deref(), Some("D:/my work/it's"));
        assert_eq!(untrusted(&e("'*'")), None);
        assert_eq!(untrusted("fatal: not a git repository (or any of the parent directories): .git"), None);
    }

    #[test]
    fn status_v2() {
        let z = "0".repeat(40);
        let raw = format!(
            "# branch.oid abc\0# branch.head main\0# branch.ab +2 -1\0\
             1 .M N... 100644 100644 100644 aa aa src/a b.rs\0\
             1 A. N... 000000 100644 100644 {z} bb new.rs\0\
             2 R. N... 100644 100644 100644 cc cc R100 to.rs\0from.rs\0\
             1 D. N... 100644 000000 000000 dd {z} both.rs\0\
             ? both.rs\0? nested/\0? u.txt\0! target/\0"
        );
        let s = parse_status(raw.as_bytes());
        assert_eq!((s.head.oid.as_str(), s.head.branch.as_str(), s.head.ahead, s.head.behind), ("abc", "main", 2, 1));
        let got: Vec<_> = s.entries.iter().map(|e| (e.path.as_str(), e.status, e.old_oid.as_deref(), e.orig.as_deref())).collect();
        assert_eq!(
            got,
            [("src/a b.rs", 'M', Some("aa"), None), ("new.rs", 'A', None, None), ("to.rs", 'R', Some("cc"), Some("from.rs")), ("both.rs", 'M', Some("dd"), None), ("u.txt", '?', None, None)]
        );
        assert!(s.ignored.contains("target"));
    }
}

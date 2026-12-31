//! Spots AI coding tools whose current folder is inside the watched project.

use crate::engine::{Msg, Outbox};
use std::path::Path;
use std::sync::Weak;
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, PartialEq, Debug)]
pub struct Agent {
    pub name: &'static str,
    pub count: usize,
}

/// (executable name, text that identifies its script when run by node, bun or python, label)
const TOOLS: &[(&str, &str, &str)] = &[
    ("claude", "claude-code", "Claude Code"),
    ("opencode", "opencode", "OpenCode"),
    ("codex", "@openai/codex", "Codex"),
    ("gemini", "gemini-cli", "Gemini CLI"),
    ("aider", "aider", "Aider"),
    ("goose", "goose-ai", "Goose"),
    ("crush", "@charmland/crush", "Crush"),
    ("amp", "@sourcegraph/amp", "Amp"),
    ("qwen", "qwen-code", "Qwen Code"),
    ("droid", "@factory", "Droid"),
    ("cursor-agent", "cursor-agent", "Cursor Agent"),
    ("copilot", "@github/copilot", "Copilot CLI"),
    ("auggie", "@augmentcode/auggie", "Auggie"),
    ("kimi", "kimi-cli", "Kimi CLI"),
    ("kilo", "@kilocode/cli", "Kilo Code"),
    ("kiro-cli", "kiro-cli", "Kiro"),
    ("cline", "/cline/", "Cline"),
];
const RUNTIMES: &[&str] = &["node", "bun", "deno", "python", "python3", "pythonw"];

fn stem(name: &str) -> String {
    let n = name.to_ascii_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_string()
}

fn identify(name: &str, args: &[String]) -> Option<&'static str> {
    let s = stem(name);
    if !RUNTIMES.contains(&s.as_str()) {
        return TOOLS.iter().find(|t| t.0 == s).map(|t| t.2);
    }
    // Only the script itself, so `node build.js --for aider` does not match.
    let script = args.iter().skip(1).find(|a| !a.starts_with('-'))?.replace('\\', "/").to_ascii_lowercase();
    let file = script.rsplit('/').next().unwrap_or("");
    let file = stem(file.trim_end_matches(".js"));
    TOOLS.iter().find(|t| script.contains(t.1) || file == t.0).map(|t| t.2)
}

fn inside(cwd: &Path, root: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().trim_start_matches(r"\\?\").trim_end_matches('\\').to_lowercase() + "\\";
    n(cwd).starts_with(&n(root))
}

pub fn start(root: std::path::PathBuf, alive: Weak<()>, out: Outbox) {
    std::thread::spawn(move || {
        let mut last = None;
        while alive.strong_count() > 0 {
            let found = scan(&root);
            if last.as_ref() != Some(&found) {
                out.send(Msg::Agents(found.clone()));
                last = Some(found);
            }
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(500));
                if alive.strong_count() == 0 {
                    return;
                }
            }
        }
    });
}

/// Ids and names of all processes. Far cheaper than opening each one, which
/// matters for something that runs every few seconds.
fn processes() -> Vec<(u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = vec![];
    // SAFETY: plain Win32 enumeration; the entry is sized as the API requires
    // and the snapshot handle is closed exactly once.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

fn scan(root: &Path) -> Vec<Agent> {
    let candidates: Vec<Pid> = processes()
        .into_iter()
        .filter(|(_, name)| {
            let s = stem(name);
            RUNTIMES.contains(&s.as_str()) || TOOLS.iter().any(|t| t.0 == s)
        })
        .map(|(pid, _)| Pid::from_u32(pid))
        .collect();
    if candidates.is_empty() {
        return vec![];
    }
    let Ok(mut sys) = System::new() else { return vec![] };
    let detail = ProcessRefreshKind::nothing().without_tasks().with_cmd(UpdateKind::Always).with_cwd(UpdateKind::Always);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&candidates), true, detail);
    let mut out: Vec<Agent> = vec![];
    for p in candidates.iter().filter_map(|c| sys.process(*c)) {
        let args: Vec<String> = p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let Some(name) = identify(&p.name().to_string_lossy(), &args) else { continue };
        if !p.cwd().is_some_and(|c| inside(c, root)) {
            continue;
        }
        match out.iter_mut().find(|a| a.name == name) {
            Some(a) => a.count += 1,
            None => out.push(Agent { name, count: 1 }),
        }
    }
    out.sort_by_key(|a| a.name);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_running_processes() {
        let me = std::process::id();
        assert!(processes().iter().any(|(p, n)| *p == me && n.ends_with(".exe")));
        let t = std::time::Instant::now();
        println!("{:?} in {:?}", scan(Path::new("D:\\")), t.elapsed());
    }

    #[test]
    fn identifies_tools() {
        let a = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(identify("claude.exe", &[]), Some("Claude Code"));
        assert_eq!(identify("node.exe", &a(&["node", "--no-warnings", r"C:\npm\node_modules\@google\gemini-cli\dist\index.js"])), Some("Gemini CLI"));
        assert_eq!(identify("node.exe", &a(&["node", "server.js", "aider"])), None);
        assert_eq!(identify("notepad.exe", &[]), None);
    }

    #[test]
    fn inside_needs_a_real_prefix() {
        assert!(inside(Path::new(r"D:\Dev\App\src\"), Path::new(r"d:\dev\app")));
        assert!(inside(Path::new(r"D:\Dev\App"), Path::new(r"d:\dev\app")));
        assert!(!inside(Path::new(r"D:\Dev\Apple"), Path::new(r"d:\dev\app")));
    }
}

//! Windows integration: Explorer context menu, editors, revealing files.

use crate::git::CREATE_NO_WINDOW;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

const LABEL: &str = "Watch Changes";
/// Right-clicking a folder, and right-clicking the empty space inside one.
const KEYS: [&str; 2] = [r"Software\Classes\Directory\shell\WatchChanges", r"Software\Classes\Directory\Background\shell\WatchChanges"];

fn exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

fn registered_command() -> Option<String> {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(format!(r"{}\command", KEYS[0]), KEY_READ).ok()?.get_value("").ok()
}

pub fn menu_enabled() -> bool {
    registered_command().is_some()
}

pub fn set_menu(on: bool) -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for key in KEYS {
        if on {
            let exe = exe().ok_or(std::io::ErrorKind::NotFound)?;
            let exe = exe.display();
            let (k, _) = hkcu.create_subkey(key)?;
            k.set_value("", &LABEL)?;
            k.set_value("Icon", &format!("\"{exe}\",0"))?;
            let (c, _) = k.create_subkey("command")?;
            c.set_value("", &format!("\"{exe}\" \"%V\""))?;
        } else if let Err(e) = hkcu.delete_subkey_all(key)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

/// Points an existing menu entry at this copy if the one it names was moved.
pub fn repair_menu() {
    if let Some(cmd) = registered_command()
        && let Some(old) = cmd.split('"').nth(1)
        && !Path::new(old).exists()
    {
        let _ = set_menu(true);
    }
}

fn on_path(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.into());
    }
    let has_ext = direct.extension().is_some();
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|d| d.is_absolute()).find_map(|d| {
        let exts: &[&str] = if has_ext { &[""] } else { &[".exe", ".cmd", ".bat"] };
        exts.iter().map(|e| d.join(format!("{name}{e}"))).find(|p| p.is_file())
    })
}

/// (name, command, program, usual places). First come, first used.
const EDITORS: &[(&str, &str, &str, &[&str])] = &[
    ("Visual Studio Code", "code", "Code.exe", &[r"%LOCALAPPDATA%\Programs\Microsoft VS Code", r"%ProgramFiles%\Microsoft VS Code"]),
    ("Cursor", "cursor", "Cursor.exe", &[r"%LOCALAPPDATA%\Programs\cursor", r"%ProgramFiles%\cursor"]),
    ("Windsurf", "windsurf", "Windsurf.exe", &[r"%LOCALAPPDATA%\Programs\Windsurf", r"%ProgramFiles%\Windsurf"]),
    ("Antigravity", "antigravity", "Antigravity.exe", &[r"%LOCALAPPDATA%\Programs\Antigravity", r"%ProgramFiles%\Antigravity"]),
    ("Kiro", "kiro", "Kiro.exe", &[r"%LOCALAPPDATA%\Programs\Kiro", r"%ProgramFiles%\Kiro"]),
    ("Zed", "zed", "Zed.exe", &[r"%LOCALAPPDATA%\Programs\Zed", r"%ProgramFiles%\Zed"]),
    ("VSCodium", "codium", "VSCodium.exe", &[r"%LOCALAPPDATA%\Programs\VSCodium", r"%ProgramFiles%\VSCodium"]),
    ("VS Code Insiders", "code-insiders", "Code - Insiders.exe", &[r"%LOCALAPPDATA%\Programs\Microsoft VS Code Insiders", r"%ProgramFiles%\Microsoft VS Code Insiders"]),
    ("Sublime Text", "subl", "sublime_text.exe", &[r"%ProgramFiles%\Sublime Text"]),
    ("Notepad++", "notepad++", "notepad++.exe", &[r"%ProgramFiles%\Notepad++", r"%ProgramFiles(x86)%\Notepad++"]),
];

fn installed(program: &str, places: &[&str]) -> Option<PathBuf> {
    let usual = places.iter().find_map(|p| {
        let (var, rest) = p.strip_prefix('%')?.split_once('%')?;
        let f = PathBuf::from(format!("{}{rest}", std::env::var(var).ok()?)).join(program);
        f.is_file().then_some(f)
    });
    // Installed somewhere else: Windows keeps note of where.
    usual.or_else(|| {
        [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|h| {
            let read = |key: String| RegKey::predef(h).open_subkey_with_flags(key, KEY_READ).ok()?.get_value::<String, _>("").ok();
            let path = |s: String| Some(PathBuf::from(if s.starts_with('"') { s.split('"').nth(1)? } else { s.trim() })).filter(|p| p.is_absolute() && p.is_file());
            read(format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{program}"))
                .and_then(path)
                .or_else(|| read(format!(r"Software\Classes\Applications\{program}\shell\open\command")).and_then(path))
        })
    })
}

/// Name and command of every known editor on this PC.
pub fn editors() -> Vec<(&'static str, &'static str)> {
    EDITORS.iter().filter(|e| installed(e.2, e.3).is_some() || on_path(e.1).is_some()).map(|e| (e.0, e.1)).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Editor {
    pub name: String,
    exe: PathBuf,
    /// False when what the user asked for isn't there and this is a stand-in.
    pub asked: bool,
}

/// Works out what "open in editor" means. An empty command means any editor.
pub fn editor(command: &str) -> Editor {
    let command = command.trim().trim_matches('"');
    let known = |e: &(&str, &str, &str, &[&str])| Some(Editor { name: e.0.into(), exe: installed(e.2, e.3).or_else(|| on_path(e.1))?, asked: true });
    if !command.is_empty() {
        if let Some(e) = EDITORS.iter().find(|e| e.1.eq_ignore_ascii_case(command)).and_then(known) {
            return e;
        }
        if let Some(exe) = on_path(command) {
            return Editor { name: exe.file_stem().unwrap_or_default().to_string_lossy().into_owned(), exe, asked: true };
        }
    }
    let any = EDITORS.iter().find_map(known);
    Editor { asked: command.is_empty(), ..any.unwrap_or(Editor { name: "Notepad".into(), exe: "notepad.exe".into(), asked: true }) }
}

/// Said once is enough.
static TOLD: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// Opens a file for editing. It is never "launched", so a .bat or .js can't be
/// run by accident. Returns something to tell the user when it didn't go as asked.
pub fn open_in_editor(command: &str, file: &Path, line: u32) -> Option<(String, bool)> {
    let e = editor(command);
    let stem = e.exe.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let mut c = Command::new(&e.exe);
    match stem.as_str() {
        "code" | "code-insiders" | "code - insiders" | "cursor" | "windsurf" | "codium" | "vscodium" | "antigravity" | "kiro" => c.arg("-g").arg(format!("{}:{line}", file.display())),
        "zed" | "subl" | "sublime_text" => c.arg(format!("{}:{line}", file.display())),
        "notepad++" => c.arg(format!("-n{line}")).arg(file),
        _ => c.arg(file),
    };
    match c.creation_flags(CREATE_NO_WINDOW).spawn() {
        Err(x) => Some((format!("Couldn’t start {}: {x}", e.name), true)),
        Ok(_) if !e.asked => Some((format!("“{}” wasn’t found, so this opened in {}. You can choose an editor in Settings.", command.trim(), e.name), true)),
        Ok(_) if command.trim().is_empty() && e.name == "Notepad" && !std::mem::replace(&mut *TOLD.lock().unwrap(), true) => Some(("Opened in Notepad, as no code editor was found. You can choose one in Settings.".into(), false)),
        Ok(_) => None,
    }
}

/// Opens a project in a window of its own.
pub fn new_window(project: &Path) -> std::io::Result<()> {
    Command::new(std::env::current_exe()?).arg(project).spawn().map(|_| ())
}

pub fn reveal(file: &Path) {
    let mut c = Command::new("explorer.exe");
    if file.exists() {
        c.raw_arg(format!("/select,\"{}\"", file.display()));
    } else if let Some(d) = file.ancestors().find(|a| a.is_dir()) {
        c.arg(d);
    }
    let _ = c.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_an_editor() {
        println!("installed: {:?}; default: {:?}", editors(), editor(""));
        assert!(editor("").asked);
        let e = editor("no-such-editor-anywhere");
        assert!(!e.asked, "says that it is a stand-in");
        assert_eq!(e.exe, editor("").exe);
        let own = std::env::current_exe().unwrap();
        assert_eq!(editor(&format!("\"{}\"", own.display())).exe, own, "a full path is used as it is");
        assert_eq!(editor("notepad").name.to_lowercase(), "notepad");
    }
}

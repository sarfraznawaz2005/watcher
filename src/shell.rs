//! Windows integration: Explorer context menu, editors, revealing files.

use crate::git::CREATE_NO_WINDOW;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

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

/// Opens a file in the configured editor, or Notepad when there is none.
/// Files are never "launched", so a .bat or .js can't be run by accident.
pub fn open_in_editor(editor: &str, file: &Path, line: u32) {
    let editor = editor.trim().trim_matches('"');
    if !editor.is_empty()
        && let Some(exe) = on_path(editor)
    {
        let stem = exe.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let mut c = Command::new(&exe);
        match stem.as_str() {
            "code" | "code-insiders" | "cursor" | "windsurf" | "codium" | "antigravity" | "kiro" => c.arg("-g").arg(format!("{}:{line}", file.display())),
            "zed" | "subl" | "sublime_text" => c.arg(format!("{}:{line}", file.display())),
            "notepad++" => c.arg(format!("-n{line}")).arg(file),
            _ => c.arg(file),
        };
        if c.creation_flags(CREATE_NO_WINDOW).spawn().is_ok() {
            return;
        }
    }
    let _ = Command::new("notepad.exe").arg(file).spawn();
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

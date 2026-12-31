use crate::diff::Mode;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Theme {
    System,
    Dark,
    Light,
}

/// Saved timelines may never take more than 1 GB, whatever the file says.
pub const MAX_HISTORY_MB: u32 = 1000;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    pub font_size: f32,
    pub mode: Mode,
    pub context: u32,
    pub ignore_ws: bool,
    pub follow: bool,
    pub on_top: bool,
    /// See-through while the mouse is somewhere else, and how much, in percent.
    pub fade: bool,
    pub fade_percent: u32,
    pub alert_quiet: bool,
    pub editor: String,
    /// Keep timelines after closing, and how much of them.
    pub history: bool,
    pub history_mb: u32,
    pub history_days: u32,
    /// Point out changes that deserve a second look.
    pub warn_risky: bool,
    pub recents: Vec<String>,
    /// Whether the first-run question has been answered.
    pub asked_menu: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: Theme::Light,
            font_size: 13.0,
            mode: Mode::Split,
            context: 4,
            ignore_ws: false,
            follow: true,
            on_top: false,
            fade: false,
            fade_percent: 30,
            alert_quiet: false,
            editor: String::new(),
            history: true,
            history_mb: 250,
            history_days: 30,
            warn_risky: true,
            recents: vec![],
            asked_menu: false,
        }
    }
}

pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("WATCH_DATA_DIR") {
        return d.into();
    }
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_else(|| ".".into())).join("Watch")
}

/// Several windows may save at once, so never leave a half-written file.
pub fn write(path: &std::path::Path, bytes: &[u8]) {
    let _ = std::fs::create_dir_all(dir());
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

impl Settings {
    pub fn load() -> Settings {
        Settings::try_load().unwrap_or_default()
    }

    /// None if the file is missing or can't be read right now.
    pub fn try_load() -> Option<Settings> {
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(dir().join("settings.json")).ok()?).ok()?;
        let old = json.get("history").is_none();
        let mut s: Settings = serde_json::from_value(json).ok()?;
        // Used to be filled in for everyone; now empty means "find one".
        if old && s.editor == "code" {
            s.editor.clear();
        }
        s.font_size = s.font_size.clamp(8.0, 28.0);
        s.history_mb = s.history_mb.clamp(10, MAX_HISTORY_MB);
        s.fade_percent = s.fade_percent.clamp(crate::fade::MIN, crate::fade::MAX);
        Some(s)
    }

    /// Saves what this window changed since `before`, on top of whatever other
    /// windows have saved meanwhile. Returns the combined settings.
    pub fn save_changes(&self, before: &Settings) -> Settings {
        let _lock = crate::windows::Lock::files();
        let merged = self.merged(before, Settings::try_load().unwrap_or_else(|| before.clone()));
        if let Ok(j) = serde_json::to_vec_pretty(&merged) {
            write(&dir().join("settings.json"), &j);
        }
        merged
    }

    fn merged(&self, before: &Settings, disk: Settings) -> Settings {
        let json = |s: &Settings| serde_json::to_value(s).unwrap_or_default();
        let (mine, old, mut out) = (json(self), json(before), json(&disk));
        if let (Some(m), Some(o)) = (mine.as_object(), out.as_object_mut()) {
            for (k, v) in m.iter().filter(|(k, v)| *k != "recents" && old.get(*k) != Some(v)) {
                o.insert(k.clone(), v.clone());
            }
        }
        let mut out: Settings = serde_json::from_value(out).unwrap_or(disk);
        if self.recents != before.recents
            && let Some(newest) = self.recents.first()
        {
            out.remember(newest);
        }
        out
    }

    pub fn remember(&mut self, p: &str) {
        self.recents.retain(|r| !r.eq_ignore_ascii_case(p));
        self.recents.insert(0, p.to_string());
        self.recents.truncate(12);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_do_not_undo_each_other() {
        let before = Settings::default();
        let mut disk = before.clone();
        disk.theme = Theme::Dark;
        disk.remember("B");
        let mut mine = before.clone();
        mine.font_size = 17.0;
        mine.remember("A");
        let m = mine.merged(&before, disk.clone());
        assert_eq!((m.theme, m.font_size, m.recents), (Theme::Dark, 17.0, vec!["A".to_string(), "B".to_string()]));
        assert_eq!(before.merged(&before, disk.clone()), disk);
    }
}

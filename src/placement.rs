//! Remembers where each project's window was, in physical pixels, and always fits it to
//! the usable part of a monitor that is actually connected.

use crate::{settings, windows};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos};

#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub maximized: bool,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
struct Spot {
    #[serde(flatten)]
    at: Placement,
    /// Seconds since 1970, to forget the projects not opened for longest.
    used: u64,
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The window moved most recently, a starting point for new projects.
    last: Option<Placement>,
    projects: HashMap<String, Spot>,
}

const MAX_PROJECTS: usize = 200;

impl Saved {
    fn parse(b: &[u8]) -> Saved {
        let mut s: Saved = serde_json::from_slice(b).unwrap_or_default();
        // The first version stored a single position for every project.
        s.last = s.last.or_else(|| serde_json::from_slice(b).ok());
        s
    }

    fn record(&mut self, project: Option<&str>, p: Placement, now: u64) {
        self.last = Some(p);
        if let Some(k) = project {
            self.projects.insert(k.into(), Spot { at: p, used: now });
            while self.projects.len() > MAX_PROJECTS {
                let old = self.projects.iter().min_by_key(|s| s.1.used).map(|s| s.0.clone()).unwrap();
                self.projects.remove(&old);
            }
        }
    }
}

fn file() -> std::path::PathBuf {
    settings::dir().join("window.json")
}

fn read() -> Saved {
    std::fs::read(file()).map(|b| Saved::parse(&b)).unwrap_or_default()
}

pub fn hwnd(h: &impl HasWindowHandle) -> Option<HWND> {
    match h.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get() as HWND),
        _ => None,
    }
}

/// Shrinks and moves a window so that all of it is inside the work area.
fn fit(p: Placement, area: RECT) -> Placement {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let (w, h) = (p.w.min(aw), p.h.min(ah));
    Placement { x: p.x.clamp(area.left, area.right - w), y: p.y.clamp(area.top, area.bottom - h), w, h, ..p }
}

/// First run: a comfortable share of the screen, centred.
fn initial(area: RECT, scale: f32) -> Placement {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let w = ((aw as f32 * 0.85) as i32).min((1500.0 * scale) as i32);
    let h = ((ah as f32 * 0.88) as i32).min((1000.0 * scale) as i32);
    Placement { x: area.left + (aw - w) / 2, y: area.top + (ah - h) / 2, w, h, maximized: false }
}

/// Moves a window aside if it would cover another one, in steps down and to the
/// right, then starting over from the top left corner.
fn cascade(p: Placement, area: RECT, taken: &[RECT], step: i32) -> Placement {
    let free = |q: &Placement| !taken.iter().any(|r| (r.left - q.x).abs() < step / 2 && (r.top - q.y).abs() < step / 2);
    let shifted = (0..40).map(|k| Placement { x: p.x + k * step, y: p.y + k * step, ..p }).take_while(|q| q.x + q.w <= area.right && q.y + q.h <= area.bottom);
    // Windows about as large as the screen give up some size to stay visible.
    let corner = (0..12).map(|k| {
        let (x, y) = (area.left + k * step, area.top + k * step);
        Placement { x, y, w: p.w.min(area.right - x), h: p.h.min(area.bottom - y), ..p }
    });
    shifted.chain(corner).find(free).unwrap_or(p)
}

/// Positions the still hidden window. Returns what was applied.
pub fn restore(hwnd: HWND, project: Option<&str>) -> Option<Placement> {
    let saved = read();
    let own = project.and_then(|k| saved.projects.get(k)).map(|s| s.at);
    let taken = windows::others(hwnd);
    let mut start = own.or(saved.last).filter(|p| p.w >= 200 && p.h >= 150);
    // Someone else's maximized state would hide the windows already open.
    if own.is_none() && !taken.is_empty() && let Some(p) = &mut start {
        p.maximized = false;
    }
    // SAFETY: the handle belongs to our live window and all structs are sized.
    unsafe {
        let monitor = match start {
            Some(p) => {
                let r = RECT { left: p.x, top: p.y, right: p.x.saturating_add(p.w), bottom: p.y.saturating_add(p.h) };
                MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST)
            }
            None => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        };
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let p = start.map_or_else(|| initial(info.rcWork, scale), |p| fit(p, info.rcWork));
        let p = cascade(p, info.rcWork, &taken, (34.0 * scale) as i32);
        // Arriving on a monitor with another scale resizes the window, so the
        // second call puts the intended size back.
        for _ in 0..2 {
            SetWindowPos(hwnd, std::ptr::null_mut(), p.x, p.y, p.w, p.h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        // From now on this is the project's own spot. An existing one is kept
        // even if we had to step aside this time.
        if own.is_none() && project.is_some() {
            save(p, project);
        }
        Some(p)
    }
}

/// Current placement. While maximized, keeps the last normal position.
pub fn current(hwnd: HWND, last: Placement) -> Placement {
    // SAFETY: as above.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return last;
        }
        if IsZoomed(hwnd) != 0 {
            return Placement { maximized: true, ..last };
        }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 {
            return last;
        }
        Placement { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, maximized: false }
    }
}

pub fn save(p: Placement, project: Option<&str>) {
    let _lock = windows::Lock::files();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut s = read();
    s.record(project, p, now);
    if let Ok(j) = serde_json::to_vec_pretty(&s) {
        settings::write(&file(), &j);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1020 };

    #[test]
    fn new_windows_step_aside() {
        let p = Placement { x: 144, y: 61, w: 1632, h: 897, maximized: false };
        let mut taken = vec![];
        for _ in 0..10 {
            let q = cascade(p, AREA, &taken, 42);
            assert_eq!(fit(q, AREA), q, "stays on screen");
            assert!(q.w > 1200 && q.h > 500);
            assert!(!taken.iter().any(|r: &RECT| (r.left - q.x).abs() < 21 && (r.top - q.y).abs() < 21), "covers another window");
            taken.push(RECT { left: q.x, top: q.y, right: q.x + q.w, bottom: q.y + q.h });
        }
        assert_eq!(cascade(p, AREA, &[], 42), p);
    }

    #[test]
    fn remembers_projects_separately() {
        let p = |x| Placement { x, y: 1, w: 800, h: 600, maximized: false };
        let mut s = Saved::parse(br#"{"x":7,"y":1,"w":800,"h":600,"maximized":false}"#);
        assert_eq!(s.last, Some(p(7)), "reads the older format");
        s.record(Some("a"), p(10), 1);
        s.record(Some("b"), p(20), 2);
        s.record(None, p(30), 3);
        let s2 = Saved::parse(&serde_json::to_vec(&s).unwrap());
        assert_eq!((s2.projects["a"].at, s2.projects["b"].at, s2.last), (p(10), p(20), Some(p(30))));
        for i in 0..300 {
            s.record(Some(&format!("p{i}")), p(1), 10 + i);
        }
        assert!(s.projects.len() == MAX_PROJECTS && !s.projects.contains_key("a") && s.projects.contains_key("p299"));
    }

    #[test]
    fn always_fits_the_screen() {
        let p = |x, y, w, h| Placement { x, y, w, h, maximized: false };
        assert_eq!(fit(p(100, 50, 900, 700), AREA), p(100, 50, 900, 700), "a good position is untouched");
        assert_eq!(fit(p(5000, -900, 1200, 800), AREA), p(720, 0, 1200, 800), "an unplugged monitor");
        assert_eq!(fit(p(200, 200, 4000, 3000), AREA), p(0, 0, 1920, 1020), "larger than the screen");
        let second = RECT { left: -1280, top: 100, right: 0, bottom: 1000 };
        assert_eq!(fit(p(-1200, 150, 800, 600), second), p(-1200, 150, 800, 600), "a monitor to the left");
        for (area, scale) in [(AREA, 1.25), (RECT { left: 0, top: 0, right: 1366, bottom: 728 }, 1.0), (RECT { left: 0, top: 0, right: 3840, bottom: 2064 }, 1.5)] {
            let i = initial(area, scale);
            assert_eq!(fit(i, area), i);
        }
    }
}

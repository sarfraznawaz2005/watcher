//! Makes the window see-through while the mouse is somewhere else. Mouse over it
//! makes it solid at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::thread::Thread;
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GUI_INMOVESIZE, GUITHREADINFO, GWL_EXSTYLE, GetAncestor, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsIconic, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW, WS_EX_LAYERED, WindowFromPoint,
};

const SOLID: u8 = 255;
const TICK: Duration = Duration::from_millis(40);

/// Most see-through that is still easy to find and read.
pub const MAX: u32 = 80;
pub const MIN: u32 = 10;

fn alpha(on: bool, percent: u32) -> u8 {
    if on { (255 * (100 - percent.clamp(MIN, MAX)) / 100) as u8 } else { SOLID }
}

/// Watches the mouse from its own thread, because Watch does not redraw while
/// nothing happens and is not told about a mouse over its title bar.
#[derive(Default)]
pub struct Fade {
    away: Arc<AtomicU8>,
    typing: Arc<AtomicBool>,
    thread: Option<Thread>,
}

impl Fade {
    /// `typing`: stay solid while the window has the focus, wherever the mouse is.
    pub fn set(&mut self, hwnd: HWND, on: bool, percent: u32, typing: bool) {
        self.typing.store(typing, Ordering::Relaxed);
        let a = alpha(on, percent);
        if self.thread.is_none() {
            if !on || hwnd.is_null() {
                return;
            }
            self.away.store(a, Ordering::Relaxed);
            let (away, typing, hwnd) = (self.away.clone(), self.typing.clone(), hwnd as usize);
            self.thread = std::thread::Builder::new().name("fade".into()).spawn(move || run(hwnd as HWND, &away, &typing)).ok().map(|t| t.thread().clone());
        } else if self.away.swap(a, Ordering::Relaxed) != a
            && let Some(t) = &self.thread
        {
            t.unpark();
        }
    }
}

fn run(hwnd: HWND, away: &AtomicU8, typing: &AtomicBool) {
    let mut now = None;
    loop {
        let a = away.load(Ordering::Relaxed);
        if a == SOLID {
            if now.take().is_some() {
                clear(hwnd);
            }
            // Costs nothing while the setting is off.
            std::thread::park();
            continue;
        }
        // SAFETY: a plain query; a stale handle gives 0.
        if unsafe { IsIconic(hwnd) } == 0 {
            let want = if in_use(hwnd, typing.load(Ordering::Relaxed)) { SOLID } else { a };
            // The window library drops the style when it changes its own.
            if now != Some(want) || !layered(hwnd) {
                apply(hwnd, want);
                now = Some(want);
            }
        }
        std::thread::park_timeout(TICK);
    }
}

/// The mouse is over a visible part of the window, or busy with it: selecting
/// text, or moving or resizing it, can take the mouse outside.
fn in_use(hwnd: HWND, typing: bool) -> bool {
    // SAFETY: plain queries; null handles are allowed or checked, and the
    // structure has its size filled in.
    unsafe {
        let mut at = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut at) != 0 && GetAncestor(WindowFromPoint(at), GA_ROOT) == hwnd {
            return true;
        }
        if typing && GetForegroundWindow() == hwnd {
            return true;
        }
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = size_of::<GUITHREADINFO>() as u32;
        let thread = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
        thread != 0 && GetGUIThreadInfo(thread, &mut info) != 0 && (info.hwndCapture == hwnd || info.flags & GUI_INMOVESIZE != 0)
    }
}

fn layered(hwnd: HWND) -> bool {
    // SAFETY: a plain query.
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0 }
}

fn apply(hwnd: HWND, alpha: u8) {
    // SAFETY: changes our own window; fails harmlessly while it is closing.
    unsafe {
        if !layered(hwnd) {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_LAYERED as isize);
        }
        SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
    }
}

fn clear(hwnd: HWND) {
    // SAFETY: as in `apply`.
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & !(WS_EX_LAYERED as isize));
        RedrawWindow(hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_invisible() {
        assert_eq!(alpha(false, 50), SOLID);
        assert_eq!(alpha(true, 40), 153);
        assert_eq!(alpha(true, 100), alpha(true, MAX));
        assert!(alpha(true, 5000) >= 50 && alpha(true, 0) < SOLID);
    }
}

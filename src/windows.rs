//! Coordination between separate Watch windows (each is its own process).

use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetPropW, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, SW_RESTORE, SetForegroundWindow, SetPropW, ShowWindowAsync,
};
use windows_sys::core::BOOL;
use windows_sys::w;

/// Held while several processes must not do the same thing at once.
pub struct Lock(HANDLE);

impl Lock {
    fn take(name: *const u16) -> Lock {
        // SAFETY: `name` is a static wide string; a null handle is handled in
        // drop. On timeout we carry on: a stuck window must not block others.
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, name);
            if !h.is_null() {
                WaitForSingleObject(h, 4000);
            }
            Lock(h)
        }
    }

    /// From looking for an open window until the new one is tagged.
    pub fn startup() -> Lock {
        Lock::take(w!("Local\\Watch.Startup"))
    }

    /// Around reading, changing and writing back a settings file.
    pub fn files() -> Lock {
        Lock::take(w!("Local\\Watch.Files"))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: releasing a mutex we failed to acquire is a harmless error.
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }
}

/// The same folder always gives the same key, however its path was typed.
pub fn key(root: &Path) -> String {
    root.to_string_lossy().trim_end_matches('\\').to_lowercase()
}

/// 1 marks a window without a project.
fn tag(project: Option<&str>) -> usize {
    project.map_or(1, |k| (crate::store::hash(k.as_bytes()) as usize).max(2))
}

const PROP: *const u16 = w!("Watch.Project");

pub fn mark(hwnd: HWND, project: Option<&str>) {
    // SAFETY: tags our own window; Windows drops the property with the window.
    unsafe { SetPropW(hwnd, PROP, tag(project) as HANDLE) };
}

fn all() -> Vec<(HWND, usize)> {
    unsafe extern "system" fn each(hwnd: HWND, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the vector below, alive for the whole enumeration.
        unsafe {
            let t = GetPropW(hwnd, PROP) as usize;
            if t != 0 {
                (*(out as *mut Vec<(HWND, usize)>)).push((hwnd, t));
            }
        }
        1
    }
    let mut v: Vec<(HWND, usize)> = vec![];
    // SAFETY: the callback only runs during this call.
    unsafe { EnumWindows(Some(each), &mut v as *mut _ as LPARAM) };
    v
}

pub fn find(project: &str) -> Option<HWND> {
    let t = tag(Some(project));
    all().into_iter().find(|w| w.1 == t).map(|w| w.0)
}

pub fn focus(hwnd: HWND) {
    // SAFETY: stale handles make these calls fail without side effects.
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
}

/// Where the other Watch windows are, ignoring minimized and maximized ones.
pub fn others(me: HWND) -> Vec<RECT> {
    all()
        .into_iter()
        .filter(|w| w.0 != me)
        .filter_map(|(h, _)| {
            // SAFETY: plain queries on a handle that may already be gone.
            unsafe {
                let mut r: RECT = std::mem::zeroed();
                (IsWindowVisible(h) != 0 && IsIconic(h) == 0 && IsZoomed(h) == 0 && GetWindowRect(h, &mut r) != 0).then_some(r)
            }
        })
        .collect()
}

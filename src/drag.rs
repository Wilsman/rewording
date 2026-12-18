//! Moves the bubble while its header is held. Rune's `window_drag` only works
//! on ordinary windows, not overlays, so this follows the mouse itself.

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::thread;
#[cfg(windows)]
use std::time::Duration;

#[cfg(windows)]
use windows::Win32::Foundation::{POINT, RECT};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetCursorPos, GetSystemMetrics, GetWindowRect, SM_SWAPBUTTON, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SetWindowPos, WindowFromPoint,
};

#[cfg(windows)]
static DRAGGING: AtomicBool = AtomicBool::new(false);

/// Follows the mouse with the window under it until the button is let go.
#[cfg(windows)]
pub fn start() {
    let mut from = POINT::default();
    let mut origin = RECT::default();
    if unsafe { GetCursorPos(&mut from) }.is_err() {
        return;
    }
    let window = unsafe { GetAncestor(WindowFromPoint(from), GA_ROOT) };
    if !crate::automation::is_own_window(Some(&(window.0 as isize).to_string()))
        || unsafe { GetWindowRect(window, &mut origin) }.is_err()
        || DRAGGING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    // The async key state is of the physical buttons, which may be swapped.
    let button = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 { VK_RBUTTON } else { VK_LBUTTON };
    // A window handle isn't Send; its value is.
    let window = window.0 as isize;
    thread::spawn(move || {
        let window = windows::Win32::Foundation::HWND(window as *mut _);
        let mut at = from;
        while unsafe { GetAsyncKeyState(button.0 as i32) } < 0 {
            let mut now = POINT::default();
            if unsafe { GetCursorPos(&mut now) }.is_ok() && now != at {
                at = now;
                let (dx, dy) = (now.x - from.x, now.y - from.y);
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = unsafe { SetWindowPos(window, None, origin.left + dx, origin.top + dy, 0, 0, flags) };
            }
            thread::sleep(Duration::from_millis(8));
        }
        DRAGGING.store(false, Ordering::Release);
    });
}

#[cfg(target_os = "macos")]
pub fn start() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    let Some(event) = app.currentEvent() else { return };
    let Some(window) = event.window(mtm) else { return };
    window.performWindowDragWithEvent(&event);
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn start() {}

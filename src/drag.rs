//! Moves the bubble while its header is held. Rune's `window_drag` only works
//! on ordinary windows, not overlays, so this follows the mouse itself.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetCursorPos, GetSystemMetrics, GetWindowRect, SM_SWAPBUTTON, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SetWindowPos, WindowFromPoint,
};

use crate::screen::PxRect;

static DRAGGING: AtomicBool = AtomicBool::new(false);
/// How far, in pixels, the bubble has been dragged from where it was placed.
static OFFSET: Mutex<(i32, i32)> = Mutex::new((0, 0));

/// Follows the mouse with the window under it until the button is let go.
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
    let before = *OFFSET.lock().unwrap();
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
                if unsafe { SetWindowPos(window, None, origin.left + dx, origin.top + dy, 0, 0, flags) }.is_ok() {
                    *OFFSET.lock().unwrap() = (before.0 + dx, before.1 + dy);
                }
            }
            thread::sleep(Duration::from_millis(8));
        }
        DRAGGING.store(false, Ordering::Release);
    });
}

pub fn dragging() -> bool {
    DRAGGING.load(Ordering::Acquire)
}

/// Forgets the last drag: a new bubble is placed by the text again.
pub fn reset() {
    *OFFSET.lock().unwrap() = (0, 0);
}

/// Where the bubble placed at `rect` is now.
pub fn moved(rect: PxRect) -> PxRect {
    let (x, y) = *OFFSET.lock().unwrap();
    PxRect { left: rect.left + x, top: rect.top + y, right: rect.right + x, bottom: rect.bottom + y }
}

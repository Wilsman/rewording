//! Where popups go: from a point in physical desktop pixels (what Win32 and UI
//! Automation report) to a rect in Rune's points, kept inside the work area.

#[cfg(windows)]
use windows::Win32::Foundation::{POINT, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
#[cfg(windows)]
use windows::Win32::UI::HiDpi::GetDpiForSystem;

use crate::automation::ScreenPoint;

/// A rect in physical desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PxRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PxRect {
    pub fn contains(&self, point: ScreenPoint) -> bool {
        point.x >= self.left && point.x < self.right && point.y >= self.top && point.y < self.bottom
    }
}

/// Points to pixels on the primary display (the space Rune places overlays in).
#[cfg(windows)]
pub fn scale() -> f32 {
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

#[cfg(not(windows))]
pub fn scale() -> f32 {
    1.0
}

/// The work area (screen minus taskbar) of the monitor nearest `point`.
#[cfg(windows)]
pub fn work_area(point: ScreenPoint) -> PxRect {
    let monitor = unsafe { MonitorFromPoint(POINT { x: point.x, y: point.y }, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        let RECT { left, top, right, bottom } = info.rcWork;
        PxRect { left, top, right, bottom }
    } else {
        PxRect { left: 0, top: 0, right: 1920, bottom: 1080 }
    }
}

#[cfg(target_os = "macos")]
pub fn work_area(_point: ScreenPoint) -> PxRect {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> CGRect;
    }
    let bounds = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    if bounds.size.width > 0.0 && bounds.size.height > 0.0 {
        PxRect {
            left: bounds.origin.x.round() as i32,
            top: bounds.origin.y.round() as i32,
            right: (bounds.origin.x + bounds.size.width).round() as i32,
            bottom: (bounds.origin.y + bounds.size.height).round() as i32,
        }
    } else {
        PxRect { left: 0, top: 0, right: 1920, bottom: 1080 }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn work_area(_point: ScreenPoint) -> PxRect {
    PxRect { left: 0, top: 0, right: 1920, bottom: 1080 }
}

/// Where a popup of `size` points lands, and whether it sits above the text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// In points, for `OverlayPlacement::Rect`.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// The same rect in pixels, for hit tests against the mouse.
    pub px: PxRect,
    pub above: bool,
}

/// Places a popup next to selected text. `top` is the top of the selection
/// when known; `bottom` is the caret or the bottom of the selection. The popup
/// goes above the text when `prefer_above` and there is room, else below.
pub fn place(top: Option<ScreenPoint>, bottom: ScreenPoint, size: (f32, f32), gap: f32, prefer_above: bool) -> Placement {
    place_in(work_area(bottom), scale(), top, bottom, size, gap, prefer_above)
}

fn place_in(
    area: PxRect,
    scale: f32,
    top: Option<ScreenPoint>,
    bottom: ScreenPoint,
    size: (f32, f32),
    gap: f32,
    prefer_above: bool,
) -> Placement {
    let w = (size.0 * scale).round() as i32;
    let h = (size.1 * scale).round() as i32;
    let gap = (gap * scale).round() as i32;
    // Without the top of the selection, assume one line of text above the caret.
    let line = (24.0 * scale).round() as i32;
    let text_top = top.map_or(bottom.y - line, |t| t.y.min(bottom.y));
    let above_y = text_top - gap - h;
    let below_y = bottom.y + gap;
    let fits_above = above_y >= area.top;
    let fits_below = below_y + h <= area.bottom;
    let above = if prefer_above { fits_above || !fits_below } else { !fits_below && fits_above };
    let y = if above { above_y } else { below_y }.clamp(area.top, (area.bottom - h).max(area.top));
    // Start at the selection's left edge; with only the caret known, centre on it.
    let x_anchor = top.map_or(bottom.x - w / 2, |t| t.x);
    let x = x_anchor.clamp(area.left + gap, (area.right - w - gap).max(area.left));
    Placement {
        x: x as f32 / scale,
        y: y as f32 / scale,
        width: size.0,
        height: size.1,
        px: PxRect { left: x, top: y, right: x + w, bottom: y + h },
        above,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: PxRect = PxRect { left: 0, top: 0, right: 1920, bottom: 1040 };
    fn p(x: i32, y: i32) -> ScreenPoint {
        ScreenPoint { x, y }
    }

    #[test]
    fn prefers_above_the_selection() {
        let at = place_in(AREA, 1.0, Some(p(100, 400)), p(300, 440), (200.0, 40.0), 6.0, true);
        assert!(at.above);
        assert_eq!((at.x, at.y), (100.0, 354.0));
    }

    #[test]
    fn falls_below_near_the_top_edge() {
        let at = place_in(AREA, 1.0, Some(p(100, 10)), p(300, 30), (200.0, 40.0), 6.0, true);
        assert!(!at.above);
        assert_eq!(at.y, 36.0);
    }

    #[test]
    fn stays_inside_the_right_edge_and_converts_to_points() {
        let at = place_in(AREA, 2.0, None, p(1900, 600), (100.0, 50.0), 4.0, false);
        assert!(at.px.right <= 1920 - 8);
        assert_eq!(at.width, 100.0);
        assert_eq!(at.x, at.px.left as f32 / 2.0);
        assert!(!at.above);
    }
}

//! Native macOS text automation: NSPasteboard clipboard snapshots, frontmost
//! app tracking, CoreGraphics synthetic shortcuts and input polling, and
//! Accessibility queries for text-input detection and selection bounds.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSData, NSString};

const MAX_SAVED_TYPE_BYTES: usize = 8 * 1024 * 1024;

// CoreGraphics constants.
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_SOURCE_STATE_COMBINED: i32 = 0;
const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 1 << 17;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 1 << 18;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 1 << 19;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 1 << 20;

// macOS virtual key codes (ANSI).
const K_VK_C: u16 = 0x08;
const K_VK_V: u16 = 0x09;
const K_VK_SPACE: u16 = 0x31;
const K_VK_ESCAPE: u16 = 0x35;
const K_VK_LEFT: u16 = 0x7B;
const K_VK_RIGHT: u16 = 0x7C;

// Accessibility constants.
const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_VALUE_CGRECT_TYPE: u32 = 3;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
    fn CGEventCreateKeyboardEvent(source: *const c_void, virtual_key: u16, key_down: bool) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGEventSourceFlagsState(state_id: i32) -> u64;
    fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    fn CFStringCreateWithCString(alloc: *const c_void, c_str: *const c_char, encoding: u32) -> *const c_void;
    fn CFStringGetCString(the_string: *const c_void, buffer: *mut c_char, buffer_size: isize, encoding: u32) -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> *mut c_void;
    fn AXUIElementCopyAttributeValue(element: *const c_void, attribute: *const c_void, value: *mut *mut c_void) -> i32;
    fn AXUIElementIsAttributeSettable(element: *const c_void, attribute: *const c_void, settable: *mut bool) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        parameter: *const c_void,
        result: *mut *mut c_void,
    ) -> i32;
    fn AXValueGetValue(value: *const c_void, value_type: u32, value_ptr: *mut c_void) -> bool;
}

struct CfOwned(*const c_void);

impl CfOwned {
    fn new(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn cf_str(value: &str) -> Option<CfOwned> {
    let c = CString::new(value).ok()?;
    CfOwned::new(unsafe { CFStringCreateWithCString(ptr::null(), c.as_ptr(), K_CF_STRING_ENCODING_UTF8) })
}

fn cf_to_string(ptr: *const c_void) -> Option<String> {
    if ptr.is_null() || unsafe { CFGetTypeID(ptr) } != unsafe { CFStringGetTypeID() } {
        return None;
    }
    let mut buf = vec![0u8; 512];
    if unsafe { CFStringGetCString(ptr, buf.as_mut_ptr().cast(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) } {
        let s = unsafe { CStr::from_ptr(buf.as_ptr().cast()) };
        Some(s.to_string_lossy().into_owned())
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Default)]
pub struct ClipboardSnapshot {
    entries: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Clone, Default)]
pub struct TargetApp {
    pub exe: String,
    pub title: String,
    pub is_chromium: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserActivity {
    None,
    Escape,
    Typing,
    MouseDown(ScreenPoint),
}

// -- Clipboard (NSPasteboard) ----------------------------------------------

pub fn save_clipboard() -> Result<ClipboardSnapshot, String> {
    let pb = NSPasteboard::generalPasteboard();
    let mut entries = Vec::new();
    if let Some(types) = pb.types() {
        for i in 0..types.count() {
            let ty = types.objectAtIndex(i);
            let name = ty.to_string();
            if let Some(data) = pb.dataForType(&ty) {
                let bytes = unsafe { data.as_bytes_unchecked() };
                if bytes.len() <= MAX_SAVED_TYPE_BYTES {
                    entries.push((name, bytes.to_vec()));
                }
            }
        }
    }
    Ok(ClipboardSnapshot { entries })
}

pub fn clipboard_sequence_number() -> u32 {
    NSPasteboard::generalPasteboard().changeCount() as u32
}

pub fn restore_clipboard(snapshot: &ClipboardSnapshot) -> Result<(), String> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    for (name, bytes) in &snapshot.entries {
        let ty = NSString::from_str(name);
        let data = NSData::with_bytes(bytes);
        pb.setData_forType(Some(&data), &ty);
    }
    Ok(())
}

pub fn read_clipboard_text() -> Result<String, String> {
    let pb = NSPasteboard::generalPasteboard();
    let Some(value) = pb.stringForType(unsafe { NSPasteboardTypeString }) else {
        return Ok(String::new());
    };
    Ok(value.to_string())
}

pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let value = NSString::from_str(text);
    if pb.setString_forType(&value, unsafe { NSPasteboardTypeString }) {
        Ok(())
    } else {
        Err("macOS couldn't write to the clipboard.".into())
    }
}

// -- Frontmost app / windows -----------------------------------------------

fn parse_pid(handle: Option<&str>) -> Option<i32> {
    handle?.parse::<i32>().ok().filter(|pid| *pid > 0)
}

fn frontmost_app() -> Option<objc2::rc::Retained<NSRunningApplication>> {
    NSWorkspace::sharedWorkspace().frontmostApplication()
}

pub fn capture_foreground_window_handle() -> Option<String> {
    frontmost_app().map(|app| app.processIdentifier().to_string())
}

pub fn is_foreground_window(handle: Option<&str>) -> bool {
    let Some(target) = parse_pid(handle) else { return false };
    frontmost_app().is_some_and(|app| app.processIdentifier() == target)
}

pub fn focus_window(handle: Option<&str>) -> bool {
    let Some(target) = parse_pid(handle) else { return false };
    let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(target) else {
        return false;
    };
    #[allow(deprecated)]
    app.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::ActivateAllWindows)
}

pub fn is_own_window(handle: Option<&str>) -> bool {
    parse_pid(handle).is_some_and(|pid| pid as u32 == std::process::id())
}

fn is_chromium_bundle(bundle: &str, name: &str) -> bool {
    let b = bundle.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    ["chrome", "chromium", "brave", "edgemac", "microsoft.edgemac", "arc", "electron", "vscode", "cursor", "slack", "discord", "notion", "obsidian", "vivaldi", "opera"]
        .iter()
        .any(|needle| b.contains(needle) || n.contains(needle))
}

pub fn target_app(target_handle: Option<&str>) -> TargetApp {
    let app = parse_pid(target_handle)
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        .or_else(frontmost_app);
    let Some(app) = app else { return TargetApp::default() };
    let name = app.localizedName().map(|s| s.to_string()).unwrap_or_default();
    let bundle = app.bundleIdentifier().map(|s| s.to_string()).unwrap_or_default();
    let is_chromium = is_chromium_bundle(&bundle, &name);
    TargetApp {
        exe: if name.is_empty() { bundle } else { name.clone() },
        title: ax_window_title(app.processIdentifier()).unwrap_or(name),
        is_chromium,
    }
}

// -- Accessibility queries -------------------------------------------------

fn ax_copy(element: *const c_void, attr: &str) -> Option<CfOwned> {
    let key = cf_str(attr)?;
    let mut out: *mut c_void = ptr::null_mut();
    let err = unsafe { AXUIElementCopyAttributeValue(element, key.0, &mut out) };
    if err == K_AX_ERROR_SUCCESS { CfOwned::new(out) } else { None }
}

fn focused_element(target_handle: Option<&str>) -> Option<CfOwned> {
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    let pid = parse_pid(target_handle).or_else(|| frontmost_app().map(|app| app.processIdentifier()))?;
    let app = CfOwned::new(unsafe { AXUIElementCreateApplication(pid) })?;
    ax_copy(app.0, "AXFocusedUIElement")
}

fn ax_window_title(pid: i32) -> Option<String> {
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    let app = CfOwned::new(unsafe { AXUIElementCreateApplication(pid) })?;
    let window = ax_copy(app.0, "AXFocusedWindow")?;
    let title = ax_copy(window.0, "AXTitle")?;
    cf_to_string(title.0)
}

pub fn focus_accepts_text_input(target_handle: Option<&str>) -> bool {
    let Some(element) = focused_element(target_handle) else {
        return false;
    };
    if let Some(editable) = ax_copy(element.0, "AXEditable") {
        if unsafe { CFGetTypeID(editable.0) } == unsafe { CFBooleanGetTypeID() } {
            if unsafe { CFBooleanGetValue(editable.0) } {
                return true;
            }
        }
    }
    if let Some(role) = ax_copy(element.0, "AXRole").and_then(|r| cf_to_string(r.0)) {
        if matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField") {
            if let Some(value_attr) = cf_str("AXValue") {
                let mut settable = false;
                if unsafe { AXUIElementIsAttributeSettable(element.0, value_attr.0, &mut settable) } == K_AX_ERROR_SUCCESS {
                    return settable;
                }
            }
            return true;
        }
    }
    false
}

fn selection_rect(target_handle: Option<&str>) -> Option<CGRect> {
    let element = focused_element(target_handle)?;
    let range = ax_copy(element.0, "AXSelectedTextRange")?;
    let attr = cf_str("AXBoundsForRange")?;
    let mut value: *mut c_void = ptr::null_mut();
    let err = unsafe { AXUIElementCopyParameterizedAttributeValue(element.0, attr.0, range.0, &mut value) };
    if err != K_AX_ERROR_SUCCESS {
        return None;
    }
    let value = CfOwned::new(value)?;
    let mut rect = CGRect::default();
    if unsafe { AXValueGetValue(value.0, K_AX_VALUE_CGRECT_TYPE, (&mut rect as *mut CGRect).cast()) } {
        if rect.size.width > 0.0 || rect.size.height > 0.0 {
            return Some(rect);
        }
    }
    None
}

pub fn capture_selection_top(target_handle: Option<&str>) -> Option<ScreenPoint> {
    let rect = selection_rect(target_handle)?;
    Some(ScreenPoint { x: rect.origin.x.round() as i32, y: rect.origin.y.round() as i32 })
}

pub fn capture_text_anchor(target_handle: Option<&str>) -> Option<ScreenPoint> {
    if let Some(rect) = selection_rect(target_handle) {
        return Some(ScreenPoint {
            x: (rect.origin.x + rect.size.width / 2.0).round() as i32,
            y: (rect.origin.y + rect.size.height).round() as i32,
        });
    }
    cursor_position()
}

// -- Input state & synthetic shortcuts -------------------------------------

pub fn cursor_position() -> Option<ScreenPoint> {
    let event = CfOwned::new(unsafe { CGEventCreate(ptr::null()) })?;
    let point = unsafe { CGEventGetLocation(event.0) };
    Some(ScreenPoint { x: point.x.round() as i32, y: point.y.round() as i32 })
}

pub fn shortcut_modifiers_are_pressed() -> bool {
    let flags = unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_COMBINED) };
    let mods = K_CG_EVENT_FLAG_MASK_SHIFT
        | K_CG_EVENT_FLAG_MASK_CONTROL
        | K_CG_EVENT_FLAG_MASK_ALTERNATE
        | K_CG_EVENT_FLAG_MASK_COMMAND;
    (flags & mods) != 0 || unsafe { CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED, K_VK_SPACE) }
}

const MODIFIER_KEY_CODES: [u16; 8] = [
    0x37, // kVK_Command
    0x36, // kVK_RightCommand
    0x38, // kVK_Shift
    0x3C, // kVK_RightShift
    0x3A, // kVK_Option
    0x3D, // kVK_RightOption
    0x3B, // kVK_Control
    0x3E, // kVK_RightControl
];

fn key_is_down(code: u16) -> bool {
    unsafe { CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED, code) }
}

pub fn held_keys() -> Vec<u16> {
    (0u16..=0x7F)
        .filter(|code| !MODIFIER_KEY_CODES.contains(code) && key_is_down(*code))
        .collect()
}

pub fn current_user_activity(ignored: &[u16]) -> UserActivity {
    if (0..3).any(|button| unsafe { CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED, button) }) {
        return cursor_position().map_or(UserActivity::None, UserActivity::MouseDown);
    }
    if key_is_down(K_VK_ESCAPE) {
        return UserActivity::Escape;
    }
    let typing = (0u16..=0x7F)
        .filter(|code| !MODIFIER_KEY_CODES.contains(code) && !ignored.contains(code))
        .any(key_is_down);
    if typing { UserActivity::Typing } else { UserActivity::None }
}

fn ensure_accessibility() -> Result<(), String> {
    if unsafe { AXIsProcessTrusted() } {
        Ok(())
    } else {
        Err("Allow Accessibility for Rewording in System Settings → Privacy & Security → Accessibility.".into())
    }
}

fn post_key(virtual_key: u16, key_down: bool, flags: u64) -> Result<(), String> {
    let event = CfOwned::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), virtual_key, key_down) })
        .ok_or("macOS couldn't create the keyboard event.")?;
    unsafe {
        CGEventSetFlags(event.0.cast_mut(), flags);
        CGEventPost(K_CG_HID_EVENT_TAP, event.0.cast_mut());
    }
    Ok(())
}

fn tap_key(virtual_key: u16, flags: u64) -> Result<(), String> {
    post_key(virtual_key, true, flags)?;
    post_key(virtual_key, false, flags)?;
    Ok(())
}

pub fn send_copy_shortcut() -> Result<(), String> {
    ensure_accessibility()?;
    tap_key(K_VK_C, K_CG_EVENT_FLAG_MASK_COMMAND)
}

pub fn send_paste_shortcut() -> Result<(), String> {
    ensure_accessibility()?;
    tap_key(K_VK_V, K_CG_EVENT_FLAG_MASK_COMMAND)
}

/// Caret steps an editor needs to cross `text`: CRLF is a single step.
pub fn caret_steps(text: &str) -> usize {
    text.replace("\r\n", "\n").chars().count()
}

/// Extends the selection leftwards from the caret by `steps` characters.
pub fn select_left(steps: usize) -> Result<(), String> {
    ensure_accessibility()?;
    for _ in 0..steps {
        tap_key(K_VK_LEFT, K_CG_EVENT_FLAG_MASK_SHIFT)?;
    }
    Ok(())
}

/// Drops the selection and leaves the caret at its right end.
pub fn collapse_selection_right() -> Result<(), String> {
    ensure_accessibility()?;
    tap_key(K_VK_RIGHT, 0)
}

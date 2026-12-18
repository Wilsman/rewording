//! Non-Windows stub for `automation.rs`, allowing local builds and UI/logic
//! iteration off Windows until macOS/Linux Accessibility hooks are implemented.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Default)]
pub struct ClipboardSnapshot;

#[derive(Debug, Clone, Default)]
pub struct TargetApp {
    pub exe: String,
    pub title: String,
    pub is_chromium: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserActivity {
    None,
    #[allow(dead_code)]
    Escape,
    #[allow(dead_code)]
    Typing,
    #[allow(dead_code)]
    MouseDown(ScreenPoint),
}

const NOT_IMPLEMENTED: &str = "Text automation isn't implemented on this OS yet.";

pub fn save_clipboard() -> Result<ClipboardSnapshot, String> {
    Err(NOT_IMPLEMENTED.into())
}

pub fn clipboard_sequence_number() -> u32 {
    0
}

pub fn restore_clipboard(_snapshot: &ClipboardSnapshot) -> Result<(), String> {
    Ok(())
}

pub fn read_clipboard_text() -> Result<String, String> {
    Err(NOT_IMPLEMENTED.into())
}

pub fn write_clipboard_text(_text: &str) -> Result<(), String> {
    Err(NOT_IMPLEMENTED.into())
}

pub fn capture_foreground_window_handle() -> Option<String> {
    None
}

pub fn target_app(_target_handle: Option<&str>) -> TargetApp {
    TargetApp::default()
}

pub fn capture_selection_top(_target_handle: Option<&str>) -> Option<ScreenPoint> {
    None
}

pub fn focus_accepts_text_input(_target_handle: Option<&str>) -> bool {
    false
}

pub fn capture_text_anchor(_target_handle: Option<&str>) -> Option<ScreenPoint> {
    None
}

pub fn is_foreground_window(_handle: Option<&str>) -> bool {
    false
}

pub fn focus_window(_handle: Option<&str>) -> bool {
    false
}

pub fn held_keys() -> Vec<u16> {
    Vec::new()
}

pub fn current_user_activity(_ignored: &[u16]) -> UserActivity {
    UserActivity::None
}

pub fn cursor_position() -> Option<ScreenPoint> {
    None
}

pub fn shortcut_modifiers_are_pressed() -> bool {
    false
}

pub fn send_copy_shortcut() -> Result<(), String> {
    Err(NOT_IMPLEMENTED.into())
}

pub fn send_paste_shortcut() -> Result<(), String> {
    Err(NOT_IMPLEMENTED.into())
}

/// Caret steps an editor needs to cross `text`: CRLF is a single step.
pub fn caret_steps(text: &str) -> usize {
    text.replace("\r\n", "\n").chars().count()
}

pub fn select_left(_steps: usize) -> Result<(), String> {
    Err(NOT_IMPLEMENTED.into())
}

pub fn collapse_selection_right() -> Result<(), String> {
    Err(NOT_IMPLEMENTED.into())
}

pub fn is_own_window(_handle: Option<&str>) -> bool {
    false
}

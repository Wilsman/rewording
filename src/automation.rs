use std::{ffi::c_void, mem::size_of};

use clipboard_win::{
    Clipboard, Getter,
    formats::{Format, Html, RawData, Unicode},
    options::NoClear,
    raw,
};
use windows::Win32::{
    Foundation::{CloseHandle, HWND, POINT},
    Graphics::Gdi::ClientToScreen,
    System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        DataExchange::EnumClipboardFormats,
        Ole::{
            SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
            SafeArrayUnaccessData,
        },
        Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        Variant::{VT_BOOL, VariantClear},
    },
    UI::{
        Accessibility::{
            CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
            IUIAutomationValuePattern, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
            UIA_IsReadOnlyAttributeId, UIA_TextPatternId, UIA_ValuePatternId,
        },
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
            KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VK_CONTROL,
            VK_ESCAPE, VK_LBUTTON, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MBUTTON,
            VK_MENU, VK_RBUTTON, VK_RCONTROL, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
            VK_SPACE, VK_XBUTTON1, VK_XBUTTON2,
        },
        WindowsAndMessaging::{
            GUITHREADINFO, GetClassNameW, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo,
            GetWindowTextW, GetWindowThreadProcessId, SetForegroundWindow,
        },
    },
};

const VK_C: VIRTUAL_KEY = VIRTUAL_KEY(0x43);
const VK_V: VIRTUAL_KEY = VIRTUAL_KEY(0x56);
const RTF_FORMAT_NAME: &str = "Rich Text Format";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Default)]
pub struct ClipboardSnapshot {
    text: Option<String>,
    html: Option<String>,
    rtf: Option<Vec<u8>>,
    had_unpreserved_content: bool,
}

impl ClipboardSnapshot {
    fn has_restorable_content(&self) -> bool {
        self.text.is_some() || self.html.is_some() || self.rtf.is_some()
    }
}

fn clipboard_error(context: &str, error: impl std::fmt::Display) -> String {
    format!("{context}: {error}")
}

fn rtf_format() -> Option<u32> {
    clipboard_win::register_format(RTF_FORMAT_NAME).map(|value| value.get())
}

const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_UNICODETEXT: u32 = 13;

fn enumerate_clipboard_formats() -> Vec<u32> {
    let mut formats = Vec::new();
    let mut current = 0;
    loop {
        current = unsafe { EnumClipboardFormats(current) };
        if current == 0 {
            break;
        }
        formats.push(current);
    }
    formats
}

fn detect_unpreserved_content(formats: &[u32], html_format: Option<u32>) -> bool {
    if formats.is_empty() {
        return false;
    }
    let rtf_format_id = rtf_format();
    formats.iter().any(|format| {
        *format != CF_TEXT
            && *format != CF_OEMTEXT
            && *format != CF_UNICODETEXT
            && Some(*format) != html_format
            && Some(*format) != rtf_format_id
    })
}

pub fn save_clipboard() -> Result<ClipboardSnapshot, String> {
    let _clipboard = Clipboard::new_attempts(10)
        .map_err(|error| clipboard_error("Unable to open the clipboard", error))?;

    let text = if Unicode.is_format_avail() {
        let mut value = String::new();
        Unicode
            .read_clipboard(&mut value)
            .map_err(|error| clipboard_error("Unable to read clipboard text", error))?;
        Some(value)
    } else {
        None
    };

    let html_format = Html::new();
    let html = html_format.as_ref().and_then(|format| {
        if !format.is_format_avail() {
            return None;
        }
        let mut value = String::new();
        format.read_clipboard(&mut value).ok()?;
        Some(value)
    });

    let rtf = rtf_format().and_then(|format_id| {
        let format = RawData(format_id);
        if !format.is_format_avail() {
            return None;
        }
        let mut value = Vec::new();
        format.read_clipboard(&mut value).ok()?;
        Some(value)
    });

    let formats = enumerate_clipboard_formats();
    let had_unpreserved_content =
        detect_unpreserved_content(&formats, html_format.as_ref().map(|format| format.code()));

    Ok(ClipboardSnapshot {
        text,
        html,
        rtf,
        had_unpreserved_content,
    })
}

pub fn clipboard_sequence_number() -> u32 {
    clipboard_win::seq_num().map_or(0, |value| value.get())
}

pub fn restore_clipboard(snapshot: &ClipboardSnapshot) -> Result<(), String> {
    // The snapshot cannot round-trip images, files, or other non-text formats.
    // Clearing the clipboard in that case would destroy both the original content
    // (already lost) and the transformed text, leaving an empty clipboard.
    // Leave the transformed text in place instead.
    if !snapshot.has_restorable_content() && snapshot.had_unpreserved_content {
        return Ok(());
    }
    let _clipboard = Clipboard::new_attempts(10)
        .map_err(|error| clipboard_error("Unable to open the clipboard", error))?;
    raw::empty().map_err(|error| clipboard_error("Unable to clear the clipboard", error))?;

    if let Some(text) = &snapshot.text {
        raw::set_string_with(text, NoClear)
            .map_err(|error| clipboard_error("Unable to restore clipboard text", error))?;
    }
    if let (Some(html), Some(format)) = (&snapshot.html, Html::new()) {
        raw::set_html_with(format.code(), html, NoClear)
            .map_err(|error| clipboard_error("Unable to restore clipboard HTML", error))?;
    }
    if let (Some(rtf), Some(format_id)) = (&snapshot.rtf, rtf_format()) {
        raw::set_without_clear(format_id, rtf)
            .map_err(|error| clipboard_error("Unable to restore clipboard RTF", error))?;
    }

    Ok(())
}

pub fn read_clipboard_text() -> Result<String, String> {
    let _clipboard = Clipboard::new_attempts(10)
        .map_err(|error| clipboard_error("Unable to open the clipboard", error))?;
    if !Unicode.is_format_avail() {
        return Ok(String::new());
    }

    let mut value = String::new();
    Unicode
        .read_clipboard(&mut value)
        .map_err(|error| clipboard_error("Unable to read clipboard text", error))?;
    Ok(value.trim().to_owned())
}

pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    let _clipboard = Clipboard::new_attempts(10)
        .map_err(|error| clipboard_error("Unable to open the clipboard", error))?;
    raw::set_string(text)
        .map_err(|error| clipboard_error("Unable to write transformed text", error))
}

pub fn capture_foreground_window_handle() -> Option<String> {
    let handle = unsafe { GetForegroundWindow() };
    if handle.0.is_null() {
        None
    } else {
        Some((handle.0 as isize).to_string())
    }
}

fn parse_window_handle(handle: Option<&str>) -> Option<HWND> {
    handle
        .and_then(|value| value.parse::<isize>().ok())
        .map(|value| HWND(value as *mut c_void))
}

/// The executable file name and window title of a target window.
#[derive(Debug, Clone, Default)]
pub struct TargetApp {
    pub exe: String,
    pub title: String,
    /// Chromium and Electron windows build their accessibility tree lazily.
    pub is_chromium: bool,
}

fn window_text(target: HWND) -> String {
    let mut buffer = [0u16; 512];
    let length = unsafe { GetWindowTextW(target, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0)])
}

fn window_class(target: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(target, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0)])
}

fn process_exe_name(target: HWND) -> Option<String> {
    let mut process_id = 0;
    if unsafe { GetWindowThreadProcessId(target, Some(&mut process_id)) } == 0 {
        return None;
    }
    let process =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }.ok()?;
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let queried = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    queried.ok()?;
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    path.rsplit(['\\', '/']).next().map(str::to_owned)
}

pub fn target_app(target_handle: Option<&str>) -> TargetApp {
    let Some(target) = parse_window_handle(target_handle) else {
        return TargetApp::default();
    };
    TargetApp {
        exe: process_exe_name(target).unwrap_or_default(),
        title: window_text(target),
        is_chromium: window_class(target).starts_with("Chrome_WidgetWin"),
    }
}

fn capture_cursor_position() -> Option<ScreenPoint> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some(ScreenPoint {
        x: point.x,
        y: point.y,
    })
}

fn capture_gui_caret(target: HWND) -> Option<ScreenPoint> {
    let thread_id = unsafe { GetWindowThreadProcessId(target, None) };
    if thread_id == 0 {
        return None;
    }

    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(thread_id, &mut info) }.is_err() || info.hwndCaret.0.is_null() {
        return None;
    }

    let mut point = POINT {
        x: info.rcCaret.left,
        y: info.rcCaret.bottom,
    };
    if !unsafe { ClientToScreen(info.hwndCaret, &mut point) }.as_bool() {
        return None;
    }

    Some(ScreenPoint {
        x: point.x,
        y: point.y,
    })
}

fn text_range_bounding_rectangles(
    range: &windows::Win32::UI::Accessibility::IUIAutomationTextRange,
) -> Option<Vec<f64>> {
    let safe_array = unsafe { range.GetBoundingRectangles() }.ok()?;
    if safe_array.is_null() {
        return None;
    }

    let result = (|| {
        let lower = unsafe { SafeArrayGetLBound(safe_array, 1) }.ok()?;
        let upper = unsafe { SafeArrayGetUBound(safe_array, 1) }.ok()?;
        if upper < lower {
            return None;
        }
        let length = usize::try_from(upper - lower + 1).ok()?;
        let mut raw_data = std::ptr::null_mut();
        unsafe { SafeArrayAccessData(safe_array, &mut raw_data) }.ok()?;
        let values = unsafe { std::slice::from_raw_parts(raw_data.cast::<f64>(), length) }.to_vec();
        let _ = unsafe { SafeArrayUnaccessData(safe_array) };
        Some(values)
    })();

    let _ = unsafe { SafeArrayDestroy(safe_array) };
    result
}

/// Runs `query` against the UI Automation element that currently has keyboard
/// focus, provided it belongs to the same process as `target`.
fn with_focused_element<T>(
    target: HWND,
    query: impl FnOnce(&IUIAutomation, &IUIAutomationElement) -> Option<T>,
) -> Option<T> {
    let mut target_process_id = 0;
    if unsafe { GetWindowThreadProcessId(target, Some(&mut target_process_id)) } == 0 {
        return None;
    }

    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = (|| {
        let automation: IUIAutomation = unsafe {
            CoCreateInstance(
                &CUIAutomation,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )
        }
        .ok()?;
        let element = unsafe { automation.GetFocusedElement() }.ok()?;
        if unsafe { element.CurrentProcessId() }.ok()? as u32 != target_process_id {
            return None;
        }
        query(&automation, &element)
    })();

    if initialized {
        unsafe { CoUninitialize() };
    }
    result
}

/// Top-left corner of the current selection, where pasted text will start.
pub fn capture_selection_top(target_handle: Option<&str>) -> Option<ScreenPoint> {
    let target = parse_window_handle(target_handle)?;
    with_focused_element(target, |_, element| {
        let pattern: IUIAutomationTextPattern =
            unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) }.ok()?;
        let selection = unsafe { pattern.GetSelection() }.ok()?;
        if unsafe { selection.Length() }.ok()? <= 0 {
            return None;
        }
        let range = unsafe { selection.GetElement(0) }.ok()?;
        let rectangles = text_range_bounding_rectangles(&range)?;
        let first = rectangles
            .chunks_exact(4)
            .find(|rectangle| rectangle[2] > 2.0 && rectangle[3] > 0.0)?;
        Some(ScreenPoint {
            x: first[0].round() as i32,
            y: first[1].round() as i32,
        })
    })
}

fn capture_uia_selection_anchor(target: HWND) -> Option<ScreenPoint> {
    with_focused_element(target, |_, element| {
        let pattern: IUIAutomationTextPattern =
            unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) }.ok()?;
        let selection = unsafe { pattern.GetSelection() }.ok()?;
        let selection_count = unsafe { selection.Length() }.ok()?;
        if selection_count <= 0 {
            return None;
        }

        let range = unsafe { selection.GetElement(selection_count - 1) }.ok()?;
        let rectangles = text_range_bounding_rectangles(&range)?;
        let rectangle = rectangles
            .chunks_exact(4)
            .filter(|rectangle| rectangle[2] > 2.0 && rectangle[3] > 0.0)
            .next_back()?;

        Some(ScreenPoint {
            x: (rectangle[0] + rectangle[2]).round() as i32,
            y: (rectangle[1] + rectangle[3]).round() as i32,
        })
    })
}

/// Reads the `IsReadOnly` text attribute of the current selection. This is the
/// most specific signal: browsers and Word report it per range, so it tells a
/// web page apart from a text box inside that page.
fn selection_is_read_only(element: &IUIAutomationElement) -> Option<bool> {
    let pattern: IUIAutomationTextPattern =
        unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) }.ok()?;
    let selection = unsafe { pattern.GetSelection() }.ok()?;
    if unsafe { selection.Length() }.ok()? <= 0 {
        return None;
    }
    let range = unsafe { selection.GetElement(0) }.ok()?;
    let mut value = unsafe { range.GetAttributeValue(UIA_IsReadOnlyAttributeId) }.ok()?;
    // Anything other than VT_BOOL is the "mixed" or "not supported" sentinel.
    let read_only = unsafe {
        let inner = &value.Anonymous.Anonymous;
        (inner.vt == VT_BOOL).then(|| inner.Anonymous.boolVal.0 != 0)
    };
    let _ = unsafe { VariantClear(&mut value) };
    read_only
}

/// Whether a single element is a writable text control, judged by its own
/// value pattern and control type.
fn element_is_editable(element: &IUIAutomationElement) -> Option<bool> {
    if let Ok(value) =
        unsafe { element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
        && let Ok(read_only) = unsafe { value.CurrentIsReadOnly() }
    {
        return Some(!read_only.as_bool());
    }
    (unsafe { element.CurrentControlType() }.ok()? == UIA_EditControlTypeId).then_some(true)
}

/// Walks up from the element that holds the selection to `root`, looking for
/// a text box. Chromium and Electron report a whole page as a read-only
/// document, so the document's own flags say nothing about a box inside it.
fn selection_is_inside_text_box(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
) -> Option<bool> {
    let pattern: IUIAutomationTextPattern =
        unsafe { root.GetCurrentPatternAs(UIA_TextPatternId) }.ok()?;
    let selection = unsafe { pattern.GetSelection() }.ok()?;
    if unsafe { selection.Length() }.ok()? <= 0 {
        return None;
    }
    let range = unsafe { selection.GetElement(0) }.ok()?;
    let walker = unsafe { automation.ControlViewWalker() }.ok()?;
    let mut current = unsafe { range.GetEnclosingElement() }.ok()?;
    for _ in 0..12 {
        if unsafe { automation.CompareElements(&current, root) }.is_ok_and(|same| same.as_bool()) {
            return Some(false);
        }
        if element_is_editable(&current) == Some(true) {
            return Some(true);
        }
        current = unsafe { walker.GetParentElement(&current) }.ok()?;
    }
    None
}

fn uia_focus_is_editable(target: HWND) -> Option<bool> {
    with_focused_element(target, |automation, element| {
        if let Some(read_only) = selection_is_read_only(element) {
            return Some(!read_only);
        }
        if unsafe { element.CurrentControlType() }.ok()? == UIA_DocumentControlTypeId {
            return selection_is_inside_text_box(automation, element).or(Some(false));
        }
        element_is_editable(element)
    })
}

/// Best-effort check for whether the focused control in `target_handle` accepts
/// typed text. Web pages, PDFs, and other read-only views report `false`.
pub fn focus_accepts_text_input(target_handle: Option<&str>) -> bool {
    let Some(target) = parse_window_handle(target_handle) else {
        return true;
    };
    if let Some(editable) = uia_focus_is_editable(target) {
        return editable;
    }
    capture_gui_caret(target).is_some()
}

pub fn capture_text_anchor(target_handle: Option<&str>) -> Option<ScreenPoint> {
    if let Some(target) = parse_window_handle(target_handle) {
        if let Some(anchor) = capture_gui_caret(target) {
            return Some(anchor);
        }
        if let Some(anchor) = capture_uia_selection_anchor(target) {
            return Some(anchor);
        }
    }

    capture_cursor_position()
}

pub fn is_foreground_window(handle: Option<&str>) -> bool {
    let Some(target) = parse_window_handle(handle) else {
        return false;
    };
    (unsafe { GetForegroundWindow() }) == target
}

pub fn focus_window(handle: Option<&str>) -> bool {
    let Some(target) = parse_window_handle(handle) else {
        return true;
    };
    if unsafe { GetForegroundWindow() } == target {
        return true;
    }
    for _ in 0..5 {
        let _ = unsafe { SetForegroundWindow(target) };
        std::thread::sleep(std::time::Duration::from_millis(30));
        if unsafe { GetForegroundWindow() } == target {
            return true;
        }
    }
    false
}

fn key_is_down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
}

/// What the user is doing right now, used to dismiss the quick switcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserActivity {
    None,
    Escape,
    Typing,
    MouseDown(ScreenPoint),
}

const MODIFIER_KEYS: [VIRTUAL_KEY; 11] = [
    VK_SHIFT,
    VK_CONTROL,
    VK_MENU,
    VK_LSHIFT,
    VK_RSHIFT,
    VK_LCONTROL,
    VK_RCONTROL,
    VK_LMENU,
    VK_RMENU,
    VK_LWIN,
    VK_RWIN,
];
const MOUSE_KEYS: [VIRTUAL_KEY; 5] = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2];

fn typing_keys() -> impl Iterator<Item = VIRTUAL_KEY> {
    (0x08u16..=0xFE)
        .map(VIRTUAL_KEY)
        .filter(|key| !MODIFIER_KEYS.contains(key) && !MOUSE_KEYS.contains(key))
}

/// The non-modifier keys held down right now, as virtual-key codes.
pub fn held_keys() -> Vec<u16> {
    typing_keys().filter(|key| key_is_down(*key)).map(|key| key.0).collect()
}

/// Polls the keyboard and mouse. Modifier keys alone do not count as typing,
/// and neither do the keys in `ignored` (ones already held before a popup
/// showed, such as a key another app left stuck down).
pub fn current_user_activity(ignored: &[u16]) -> UserActivity {
    if MOUSE_KEYS.into_iter().any(key_is_down) {
        return capture_cursor_position().map_or(UserActivity::None, UserActivity::MouseDown);
    }
    if key_is_down(VK_ESCAPE) {
        return UserActivity::Escape;
    }
    let typing = typing_keys().filter(|key| !ignored.contains(&key.0)).any(key_is_down);
    if typing {
        UserActivity::Typing
    } else {
        UserActivity::None
    }
}

pub fn cursor_position() -> Option<ScreenPoint> {
    capture_cursor_position()
}

pub fn shortcut_modifiers_are_pressed() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_SPACE]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(key.0 as i32) < 0 })
}

fn keyboard_input(key: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: unsafe { MapVirtualKeyW(key.0 as u32, MAPVK_VK_TO_VSC) as u16 },
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    }
}

fn send_control_shortcut(key: VIRTUAL_KEY) -> Result<(), String> {
    let inputs = [
        keyboard_input(VK_CONTROL, false),
        keyboard_input(key, false),
        keyboard_input(key, true),
        keyboard_input(VK_CONTROL, true),
    ];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent == inputs.len() as u32 {
        Ok(())
    } else {
        Err("Windows could not send the keyboard shortcut.".into())
    }
}

pub fn send_copy_shortcut() -> Result<(), String> {
    send_control_shortcut(VK_C)
}

pub fn send_paste_shortcut() -> Result<(), String> {
    send_control_shortcut(VK_V)
}

/// Caret steps an editor needs to cross `text`: CRLF is a single step.
pub fn caret_steps(text: &str) -> usize {
    text.replace("\r\n", "\n").chars().count()
}

/// Arrow keys are extended keys; without the flag they read as the numpad.
fn arrow_input(key: VIRTUAL_KEY, key_up: bool) -> INPUT {
    let mut input = keyboard_input(key, key_up);
    unsafe { input.Anonymous.ki.dwFlags |= KEYEVENTF_EXTENDEDKEY };
    input
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent == inputs.len() as u32 {
        Ok(())
    } else {
        Err("Windows could not send the selection keys.".into())
    }
}

/// Extends the selection leftwards from the caret by `steps` characters.
pub fn select_left(steps: usize) -> Result<(), String> {
    let mut inputs = Vec::with_capacity(steps * 2 + 2);
    inputs.push(keyboard_input(VK_SHIFT, false));
    for _ in 0..steps {
        inputs.push(arrow_input(VK_LEFT, false));
        inputs.push(arrow_input(VK_LEFT, true));
    }
    inputs.push(keyboard_input(VK_SHIFT, true));
    send_inputs(&inputs)
}

/// Drops the selection and leaves the caret at its right end.
pub fn collapse_selection_right() -> Result<(), String> {
    send_inputs(&[arrow_input(VK_RIGHT, false), arrow_input(VK_RIGHT, true)])
}

/// True when `handle` belongs to this process (the settings window or a popup).
pub fn is_own_window(handle: Option<&str>) -> bool {
    let Some(target) = parse_window_handle(handle) else {
        return false;
    };
    let mut process_id = 0;
    unsafe { GetWindowThreadProcessId(target, Some(&mut process_id)) };
    process_id == std::process::id()
}

#[cfg(test)]
mod tests {
    use super::{VK_C, caret_steps, keyboard_input};

    #[test]
    fn crlf_counts_as_one_caret_step() {
        assert_eq!(caret_steps("a\r\nb"), 3);
        assert_eq!(caret_steps("a\nb"), 3);
        assert_eq!(caret_steps("héllo"), 5);
    }

    #[test]
    fn injected_keyboard_input_includes_a_hardware_scan_code() {
        let input = keyboard_input(VK_C, false);
        let scan_code = unsafe { input.Anonymous.ki.wScan };

        assert_ne!(scan_code, 0);
    }
}

//! Saved settings: `%APPDATA%\Rewording\settings.json`, the API key in Windows
//! Credential Manager, and the launch-at-login entry.
//!
//! The first launch reads the Tauri app's settings (and shares its credential),
//! so an existing install keeps its key, model and hotkey.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::models::{DEFAULT_HOTKEY, Engine, LEGACY_DEFAULT_MODEL, Mode, Settings};

#[cfg(windows)]
const KEYRING_SERVICE: &str = "dev.rewording.tauri-preview";
#[cfg(windows)]
const KEYRING_USER: &str = "openrouter-api-key";
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "Rewording";
/// Passed by the launch-at-login entry, so a start at login stays in the tray.
pub const LOGIN_ARG: &str = "--login";

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    engine: Option<Engine>,
    model: Option<String>,
    hotkey: Option<String>,
    default_mode: Option<Mode>,
    custom_prompt: Option<String>,
    launch_at_login: Option<bool>,
    #[serde(alias = "restoreOriginalClipboard")]
    restore_clipboard: Option<bool>,
    summarize_outside_inputs: Option<bool>,
    #[serde(alias = "showQuickSwitcher")]
    show_switcher: Option<bool>,
    learn_voice: Option<bool>,
    unload_idle_minutes: Option<u32>,
    onboarded: Option<bool>,
}

#[cfg(windows)]
fn app_data() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn app_data() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|dir| PathBuf::from(dir).join("Library").join("Application Support"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn app_data() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|dir| PathBuf::from(dir).join(".local").join("share")))
}

#[cfg(windows)]
pub(crate) fn local_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

#[cfg(not(windows))]
pub(crate) fn local_data() -> Option<PathBuf> {
    app_data()
}

fn settings_path() -> Option<PathBuf> {
    app_data().map(|dir| dir.join("Rewording").join("settings.json"))
}

fn legacy_path() -> Option<PathBuf> {
    app_data().map(|dir| dir.join("dev.rewording.tauri-preview").join("settings.json"))
}

/// The saved settings, and whether there were any (an install from before the tour).
fn read_stored() -> (Stored, bool) {
    let raw = [settings_path(), legacy_path()].into_iter().flatten().find_map(|path| std::fs::read_to_string(path).ok());
    let found = raw.is_some();
    (raw.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default(), found)
}

/// Turns Tauri's `Control+Shift+Space` into Rune's `ctrl+shift+space`.
pub fn normalize_hotkey(value: &str) -> String {
    value
        .split('+')
        .map(|part| {
            let part = part.trim().to_ascii_lowercase();
            match part.as_str() {
                "control" | "commandorcontrol" | "cmdorctrl" => "ctrl".to_owned(),
                "option" => "alt".to_owned(),
                "meta" | "win" | "windows" | "cmd" | "command" => "super".to_owned(),
                _ => part,
            }
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("+")
}

fn env_value(key: &str) -> Option<String> {
    std::env::var(key).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

#[cfg(windows)]
fn credential() -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|error| format!("Credential Manager is unavailable: {error}"))
}

#[cfg(windows)]
fn load_api_key() -> String {
    match credential().and_then(|entry| entry.get_password().map_err(|error| error.to_string())) {
        Ok(key) => key,
        Err(_) => env_value("OPENROUTER_API_KEY").unwrap_or_default(),
    }
}

#[cfg(windows)]
fn save_api_key(api_key: &str) -> Result<(), String> {
    let entry = credential()?;
    if api_key.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(format!("Couldn't remove the API key: {error}")),
        }
    } else {
        entry.set_password(api_key).map_err(|error| format!("Couldn't store the API key: {error}"))
    }
}

#[cfg(not(windows))]
fn load_api_key() -> String {
    env_value("OPENROUTER_API_KEY").unwrap_or_default()
}

#[cfg(not(windows))]
fn save_api_key(_api_key: &str) -> Result<(), String> {
    Err("Credential Manager isn't available on this OS.".into())
}

pub fn load() -> Settings {
    let (stored, existing) = read_stored();
    let defaults = Settings::default();
    Settings {
        engine: match env_value("REWORDING_ENGINE").as_deref() {
            Some("openrouter") => Engine::OpenRouter,
            Some("local") => Engine::Local,
            _ => stored.engine.unwrap_or_default(),
        },
        api_key: load_api_key(),
        model: env_value("REWORDING_MODEL")
            .or(stored.model)
            .or_else(|| env_value("MODEL"))
            .filter(|model| model != LEGACY_DEFAULT_MODEL && !model.trim().is_empty())
            .unwrap_or(defaults.model),
        // REWORDING_HOTKEY lets a second copy run beside an installed one while developing.
        hotkey: env_value("REWORDING_HOTKEY")
            .or(stored.hotkey)
            .map(|hotkey| normalize_hotkey(&hotkey))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| DEFAULT_HOTKEY.into()),
        default_mode: stored.default_mode.unwrap_or(defaults.default_mode),
        custom_prompt: stored.custom_prompt.unwrap_or(defaults.custom_prompt),
        launch_at_login: login_item_enabled(),
        restore_clipboard: stored.restore_clipboard.unwrap_or(defaults.restore_clipboard),
        summarize_outside_inputs: stored.summarize_outside_inputs.unwrap_or(defaults.summarize_outside_inputs),
        show_switcher: stored.show_switcher.unwrap_or(defaults.show_switcher),
        learn_voice: stored.learn_voice.unwrap_or(defaults.learn_voice),
        // At most a day, like Hex.
        unload_idle_minutes: stored.unload_idle_minutes.unwrap_or(defaults.unload_idle_minutes).min(24 * 60),
        // An existing install skips the tour; REWORDING_TOUR=1 shows it again.
        onboarded: env_value("REWORDING_TOUR").is_none() && stored.onboarded.unwrap_or(existing),
    }
}

/// Saves everything; the key only when it changed, since Credential Manager is slow-ish.
pub fn save(settings: &Settings, key_changed: bool) -> Result<(), String> {
    let path = settings_path().ok_or("APPDATA isn't set, so settings can't be saved.")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("Couldn't create the settings folder: {error}"))?;
    }
    if key_changed {
        save_api_key(settings.api_key.trim())?;
    }
    let stored = Stored {
        engine: Some(settings.engine),
        model: Some(settings.model.trim().into()),
        hotkey: Some(settings.hotkey.clone()),
        default_mode: Some(settings.default_mode),
        custom_prompt: Some(settings.custom_prompt.trim().into()),
        launch_at_login: Some(settings.launch_at_login),
        restore_clipboard: Some(settings.restore_clipboard),
        summarize_outside_inputs: Some(settings.summarize_outside_inputs),
        show_switcher: Some(settings.show_switcher),
        learn_voice: Some(settings.learn_voice),
        unload_idle_minutes: Some(settings.unload_idle_minutes),
        onboarded: Some(settings.onboarded),
    };
    let json = serde_json::to_string_pretty(&stored).map_err(|error| error.to_string())?;
    std::fs::write(&path, json).map_err(|error| format!("Couldn't save settings: {error}"))?;
    set_login_item(settings.launch_at_login)
}

#[cfg(windows)]
fn login_item_enabled() -> bool {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|key| key.get_value::<String, _>(RUN_VALUE))
        .is_ok()
}

#[cfg(not(windows))]
fn login_item_enabled() -> bool {
    false
}

/// Entries saved before `LOGIN_ARG` existed start without it, so they gain it.
/// Only an entry for this exe changes, so a copy run from elsewhere leaves it be.
#[cfg(windows)]
pub fn add_login_arg() {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let (Ok(exe), Ok(key)) = (std::env::current_exe(), RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN_KEY)) else { return };
    let Ok(command) = key.get_value::<String, _>(RUN_VALUE) else { return };
    if command.eq_ignore_ascii_case(&format!("\"{}\"", exe.display())) {
        if let Err(error) = set_login_item(true) {
            eprintln!("store: {error}");
        }
    }
}

#[cfg(not(windows))]
pub fn add_login_arg() {}

#[cfg(windows)]
fn set_login_item(enabled: bool) -> Result<(), String> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(RUN_KEY)
        .map_err(|error| format!("Couldn't open Windows startup apps: {error}"))?;
    if enabled {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        key.set_value(RUN_VALUE, &format!("\"{}\" {LOGIN_ARG}", exe.display()))
            .map_err(|error| format!("Couldn't add Rewording to startup apps: {error}"))
    } else {
        match key.delete_value(RUN_VALUE) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("Couldn't remove Rewording from startup apps: {error}")),
        }
    }
}

#[cfg(not(windows))]
fn set_login_item(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Stored, normalize_hotkey};

    #[test]
    fn tauri_accelerators_become_rune_shortcuts() {
        assert_eq!(normalize_hotkey("Control+Shift+Space"), "ctrl+shift+space");
        assert_eq!(normalize_hotkey("CommandOrControl+Alt+R"), "ctrl+alt+r");
        assert_eq!(normalize_hotkey("ctrl+shift+space"), "ctrl+shift+space");
    }

    #[test]
    fn tauri_settings_files_still_load() {
        let stored: Stored =
            serde_json::from_str(r#"{"model":"x","restoreOriginalClipboard":false,"showQuickSwitcher":false,"defaultMode":"concise"}"#)
                .unwrap();
        assert_eq!(stored.restore_clipboard, Some(false));
        assert_eq!(stored.show_switcher, Some(false));
        assert_eq!(stored.default_mode, Some(crate::models::Mode::Concise));
    }
}

//! The tray icon: a click opens settings; the menu picks the default action.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::local;
use crate::models::{Mode, Settings};
use crate::updater;
use crate::ui::settings::SettingsUi;

const ICON: &[u8] = include_bytes!("../assets/tray-idle-32.rgba");

static TRAY: OnceLock<Tray> = OnceLock::new();
/// The default action the menu shows checked, as an index into `Mode::ALL`.
static CURRENT: AtomicU8 = AtomicU8::new(0);

fn menu(current: Mode) -> Vec<TrayItem> {
    let mut items = vec![TrayItem::action("settings", "Settings…"), TrayItem::Separator];
    for mode in Mode::ALL {
        let mark = if mode == current { "✓   " } else { "      " };
        items.push(TrayItem::action(format!("mode:{}", mode.id()), format!("{mark}{}", mode.label())));
    }
    items.push(TrayItem::Separator);
    // Only while the model is in memory; once freed there's nothing to offer.
    if local::status() == local::Status::Ready {
        items.push(TrayItem::action("free-model", "Free model from memory"));
    }
    // Like Hex's tray: the same offer as the sidebar. A dimmed item takes an
    // id of its own, so the menu never keeps it dimmed once it comes back.
    match updater::status() {
        updater::Status::Ready { version } => items.push(TrayItem::action("update", format!("Restart to update to {version}"))),
        updater::Status::Restarting { .. } => items.push(TrayItem::action("update-restarting", "Restarting to update…").enabled(false)),
        updater::Status::Available { version } => items.push(TrayItem::action("download-update", format!("Download version {version}…"))),
        _ => {}
    }
    items.push(TrayItem::action("quit", "Quit Rewording"));
    items
}

/// Whether the menu now offers to free the model.
static OFFERS_FREE: AtomicBool = AtomicBool::new(false);

/// Rebuilds the menu when the model has just loaded or been freed.
pub fn refresh_model() {
    let loaded = local::status() == local::Status::Ready;
    if OFFERS_FREE.swap(loaded, Ordering::AcqRel) != loaded {
        refresh(Mode::ALL[CURRENT.load(Ordering::Relaxed) as usize]);
    }
}

/// Moves the menu's check mark to `mode`.
pub fn refresh(mode: Mode) {
    CURRENT.store(Mode::ALL.iter().position(|m| *m == mode).unwrap_or(0) as u8, Ordering::Relaxed);
    if let Some(tray) = TRAY.get() {
        tray.set_menu(menu(mode));
    }
}

const TOOLTIP: &str = "Rewording: highlight text and press the shortcut";

/// Shows or hides Restart to update, and says in the tooltip that one waits.
pub fn refresh_updates() {
    refresh(Mode::ALL[CURRENT.load(Ordering::Relaxed) as usize]);
    if let Some(tray) = TRAY.get() {
        tray.set_tooltip(match updater::status() {
            updater::Status::Ready { .. } => "Rewording: update ready",
            _ => TOOLTIP,
        });
    }
}

/// Adds the icon. Without one (Explorer not running), the settings window opens instead.
pub fn install(settings: &Arc<Mutex<Settings>>, window: AppHandle<SettingsUi>) -> bool {
    let current = settings.lock().unwrap_or_else(|p| p.into_inner()).default_mode;
    CURRENT.store(Mode::ALL.iter().position(|m| *m == current).unwrap_or(0) as u8, Ordering::Relaxed);
    let spec = TraySpec::new("rewording", "Rewording", TrayIcon::rgba(32, 32, ICON.to_vec()))
        .tooltip(TOOLTIP)
        .menu(menu(current));
    let tray = Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => window.open(),
        TrayEvent::Menu(id) if id == "settings" => window.open(),
        TrayEvent::Menu(id) if id == "quit" => window.quit(),
        TrayEvent::Menu(id) if id == "free-model" => local::unload_now(),
        TrayEvent::Menu(id) if id == "update" => window.update(|s, _| s.restart_to_update()),
        TrayEvent::Menu(id) if id == "download-update" => window.update(|_, tx| {
            let _ = tx.open_url(updater::RELEASES_PAGE);
        }),
        TrayEvent::Menu(id) => {
            if let Some(mode) = id.strip_prefix("mode:").and_then(Mode::from_id) {
                window.update(move |s, tx| s.set_mode(mode, tx));
            }
        }
        _ => {}
    });
    match tray {
        Ok(tray) => TRAY.set(tray).is_ok(),
        Err(error) => {
            eprintln!("rewording: no tray icon: {error}");
            false
        }
    }
}

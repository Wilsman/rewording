//! The settings window: one short page. Every change saves itself (text
//! fields a moment after the last keystroke), so there is no Save button.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::{AppHandle, Cx, El, Shortcut, ShortcutError, ShortcutId, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, IconButton, IconButtonVariant, Kit, Select, ShortcutRecorder, ShortcutRecorderState, Switch, TextArea,
    TextInput,
};

use crate::engine::{BUSY, Job, Practice};
use crate::local::{self, Status};
use crate::models::{Engine, FAST_MODEL, Mode, Settings};
use crate::ui::playground::{self, Playground};
use crate::ui::tour::{self, Step};
use crate::updater;
use crate::voice;

pub const SIZE: (f32, f32) = (780.0, 600.0);
const SAVE_AFTER: f64 = 0.6;
/// The public source repository, opened from the sidebar's GitHub button.
const REPO_PAGE: &str = "https://github.com/Wilsman/rewording";

pub struct SettingsUi {
    pub saved: Arc<Mutex<Settings>>,
    pub me: Option<AppHandle<SettingsUi>>,
    pub jobs: Option<Sender<Job>>,
    pub engine: Engine,
    engine_open: bool,
    api_key: TextEdit,
    model: TextEdit,
    custom_prompt: TextEdit,
    reveal_key: bool,
    mode: Mode,
    mode_open: bool,
    hotkey: ShortcutRecorderState,
    hotkey_id: Option<ShortcutId>,
    pub(crate) launch_at_login: bool,
    restore_clipboard: bool,
    summarize_outside_inputs: bool,
    show_switcher: bool,
    pub learn_voice: bool,
    pub unload_idle_minutes: u32,
    unload_open: bool,
    save_due: Option<f64>,
    status: Option<(String, bool)>,
    /// The first-run tour's step while it's showing; None shows Settings.
    pub tour: Option<Step>,
    onboarded: bool,
    pub playground: Playground,
    pub pane: Pane,
}

impl SettingsUi {
    pub fn new(saved: Arc<Mutex<Settings>>, me: Option<AppHandle<SettingsUi>>, jobs: Option<Sender<Job>>) -> Self {
        let s = saved.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Self {
            engine: s.engine,
            engine_open: false,
            api_key: TextEdit::new(s.api_key.clone()),
            model: TextEdit::new(s.model.clone()),
            custom_prompt: TextEdit::new(s.custom_prompt.clone()),
            reveal_key: false,
            mode: s.default_mode,
            mode_open: false,
            hotkey: ShortcutRecorderState::new(s.hotkey.parse().ok()),
            hotkey_id: None,
            launch_at_login: s.launch_at_login,
            restore_clipboard: s.restore_clipboard,
            summarize_outside_inputs: s.summarize_outside_inputs,
            show_switcher: s.show_switcher,
            learn_voice: s.learn_voice,
            unload_idle_minutes: s.unload_idle_minutes,
            unload_open: false,
            save_due: None,
            status: None,
            tour: (!s.onboarded).then_some(Step::Welcome),
            onboarded: s.onboarded,
            playground: Playground::default(),
            pane: Pane::General,
            saved,
            me,
            jobs,
        }
    }

    fn current(&self) -> Settings {
        Settings {
            engine: self.engine,
            api_key: self.api_key.text.trim().to_owned(),
            model: self.model.text.trim().to_owned(),
            hotkey: self.hotkey.shortcut().map(|s| s.to_string()).unwrap_or_default(),
            default_mode: self.mode,
            custom_prompt: self.custom_prompt.text.clone(),
            launch_at_login: self.launch_at_login,
            restore_clipboard: self.restore_clipboard,
            summarize_outside_inputs: self.summarize_outside_inputs,
            show_switcher: self.show_switcher,
            learn_voice: self.learn_voice,
            unload_idle_minutes: self.unload_idle_minutes,
            onboarded: self.onboarded,
        }
    }

    /// Saves now: the engine sees the change at once, the disk a moment later.
    fn commit(&mut self) {
        self.save_due = None;
        let next = self.current();
        let key_changed = {
            let mut saved = self.saved.lock().unwrap_or_else(|p| p.into_inner());
            if *saved == next {
                return;
            }
            let changed = saved.api_key != next.api_key;
            *saved = next.clone();
            changed
        };
        local::set_unload_after(next.unload_after());
        let me = self.me.clone();
        std::thread::spawn(move || {
            let result = crate::store::save(&next, key_changed);
            if let Some(me) = me {
                me.update(move |s, _| {
                    s.status = Some(match result {
                        Ok(()) => ("Saved".into(), false),
                        Err(error) => (error, true),
                    })
                });
            }
        });
    }

    /// Ticks off a playground try that worked.
    pub fn practiced(&mut self, practice: Practice) {
        self.playground.mark(practice);
    }

    /// Ends the tour (finished or skipped) and puts the window away, like Hex.
    pub fn finish_tour(&mut self, tx: &mut Tx) {
        self.tour = None;
        self.onboarded = true;
        self.commit();
        tx.close_window();
    }

    pub fn shortcut_keycaps(&self) -> Option<Vec<String>> {
        self.hotkey.shortcut().map(|s| s.keycaps())
    }

    /// Whether the playground is on screen: the tour's try step, or opened in Settings.
    pub fn playground_shown(&self) -> bool {
        match self.tour {
            Some(step) => step == Step::Try,
            None => self.pane == Pane::Playground,
        }
    }

    /// Whether a settings field (key, model, instruction) has the caret.
    pub fn text_field_focused(&self) -> bool {
        self.api_key.focused || self.model.focused || self.custom_prompt.focused
    }

    pub fn set_mode(&mut self, mode: Mode, tx: &mut Tx) {
        self.mode = mode;
        self.mode_open = false;
        crate::tray::refresh(mode);
        self.save_soon(tx);
    }

    fn set_engine(&mut self, engine: Engine, tx: &mut Tx) {
        self.engine = engine;
        self.engine_open = false;
        if engine == Engine::Local {
            local::start(true);
        }
        self.save_soon(tx);
    }

    /// Restart to update: the updater checks once more, installs the newest
    /// update, starts it, and quits Rewording.
    pub fn restart_to_update(&mut self) {
        if let Err(error) = updater::restart() {
            self.status = Some((error, true));
        }
    }

    fn save_soon(&mut self, tx: &mut Tx) {
        self.save_due = Some(tx.clock() + SAVE_AFTER);
        tx.wake_after(Duration::from_secs_f64(SAVE_AFTER));
    }

    /// Registers the startup shortcut. Called once, on the UI thread, after launch.
    pub fn register_startup_hotkey(&mut self) {
        let Some(shortcut) = self.hotkey.shortcut().cloned() else { return };
        match self.register(shortcut) {
            Ok(id) => self.hotkey_id = Some(id),
            Err(error) => {
                self.hotkey.mark_unregistered();
                self.status = Some((rune_kit::shortcut_error_message(&error, self.hotkey.shortcut()), true));
                // Without a working shortcut the app can't do anything; say why.
                if let Some(me) = &self.me {
                    me.open();
                }
            }
        }
    }

    fn register(&self, shortcut: Shortcut) -> Result<ShortcutId, ShortcutError> {
        let (Some(me), Some(jobs)) = (&self.me, self.jobs.clone()) else { return Err(ShortcutError::NotRunning) };
        me.register_shortcut(shortcut, move |s: &mut SettingsUi, _| {
            if BUSY.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            // The foreground window now is the one holding the selection.
            let target = crate::automation::capture_foreground_window_handle();
            // In Rewording's own window the shortcut works on the playground only.
            let practice = if crate::automation::is_own_window(target.as_deref()) {
                match playground::press(s) {
                    Some(practice) => Some(practice),
                    None => return,
                }
            } else {
                None
            };
            let _ = jobs.send(Job::Hotkey { target, practice });
        })
    }

    fn rebind(&mut self, shortcut: Option<&Shortcut>, tx: &mut Tx) -> Result<(), ShortcutError> {
        let new_id = match shortcut {
            Some(shortcut) => Some(self.register(shortcut.clone())?),
            None => None,
        };
        if let (Some(old), Some(me)) = (self.hotkey_id.take(), &self.me) {
            let _ = me.unregister_shortcut(old);
        }
        self.hotkey_id = new_id;
        self.save_soon(tx);
        Ok(())
    }
}

pub fn poll(s: &mut SettingsUi, now: f64, _: &mut Tx) -> bool {
    match s.save_due {
        Some(due) if now >= due => {
            s.commit();
            true
        }
        _ => false,
    }
}

// -- view ------------------------------------------------------------------

/// The sidebar's pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    General,
    Playground,
    Model,
}

impl Pane {
    const ALL: [Self; 3] = [Self::General, Self::Playground, Self::Model];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Playground => "Playground",
            Self::Model => "Model",
        }
    }

    fn glyph(self) -> &'static rune::Icon {
        match self {
            Self::General => &rune_kit::glyphs::KEYBOARD,
            Self::Playground => &rune_kit::glyphs::CURSOR_TEXT,
            Self::Model => &rune_kit::glyphs::SPARKLE,
        }
    }
}

/// Version, what the updater is doing, and Quit, at the foot of the sidebar like Hex.
fn footer(k: &Kit) -> El {
    use updater::Status as U;
    let status = updater::status();
    let (words, danger) = match &status {
        U::Off(reason) => ((*reason).to_owned(), false),
        U::Waiting | U::Current => ("Check for updates".to_owned(), false),
        U::Checking => ("Checking for updates…".to_owned(), false),
        U::Available { version } => (format!("Version {version} is out"), false),
        U::Downloading { done, total, .. } => (format!("Downloading update {}%", local::percent(*done, *total)), false),
        U::Ready { version } => (format!("Version {version} is ready"), false),
        U::Restarting { version } => (format!("Restarting into version {version}…"), false),
        U::Installed { version } => (format!("Version {version} starts next time"), false),
        U::Failed(error) => (error.clone(), true),
    };
    // Like Hex: an update waiting is a state, not the window's main action,
    // so a quiet button as wide as the sidebar, led by an accent dot.
    let restart = |label: &'static str, busy: bool| {
        let dot = k.c.text_accent;
        Button::new(label)
            .disabled(busy)
            .label_with(move |font, ink| {
                row()
                    .gap(8.0)
                    .center_y()
                    .child(el().size(8.0, 8.0).radius(4.0).fill(dot).a11y_hidden())
                    .child(text(label).font(font).color(ink))
            })
            .on_press(|s: &mut SettingsUi| s.restart_to_update())
            .build(k)
            .w_full()
    };
    let button = match &status {
        U::Ready { .. } => Some(restart("Restart to update", false)),
        U::Restarting { .. } => Some(restart("Restarting…", true)),
        U::Available { .. } => Some(
            Button::new("Download update")
                .variant(ButtonVariant::Outline)
                .on_press_tx(|_: &mut SettingsUi, tx: &mut Tx| {
                    let _ = tx.open_url(updater::RELEASES_PAGE);
                })
                .build(k),
        ),
        _ => None,
    };
    let mut line = col()
        .w_full()
        .px(6.0)
        .py(2.0)
        .radius(k.radius.sm)
        .child(text(words).font(k.ty.small).color(if danger { k.c.danger.fg } else { k.c.text_faint }).wrap());
    if matches!(status, U::Waiting | U::Current | U::Failed(_)) {
        line = line
            .role("button")
            .label("Check for updates")
            .hover(k.c.hover)
            .press(k.c.pressed)
            .focusable(true)
            .on_press(|_: &mut SettingsUi| updater::check_now());
    }
    let repo = Button::new("GitHub repo")
        .variant(ButtonVariant::GhostMuted)
        .help("Open the project's source code on GitHub")
        .on_press_tx(|_: &mut SettingsUi, tx: &mut Tx| {
            let _ = tx.open_url(REPO_PAGE);
        })
        .build(k);
    let quit = Button::new("Quit").variant(ButtonVariant::GhostMuted).on_press_tx(|_: &mut SettingsUi, tx: &mut Tx| tx.quit()).build(k);
    col()
        .w_full()
        .gap(2.0)
        .children(button.map(|b| row().w_full().pb(if updater::notes().is_some() { 0.0 } else { 6.0 }).child(b)))
        .children(release_notes(k))
        .child(row().w_full().px(6.0).pb(4.0).child(repo))
        .child(
            row()
                .w_full()
                .center_y()
                .child(text(format!("Version {}", updater::VERSION)).font(k.ty.small).color(k.c.text_weak).px(6.0))
                .child(spacer())
                .child(quit),
        )
        .child(line)
}

/// Under Restart to update, as in Hex: a Release notes link, then the
/// release's first few changes.
fn release_notes(k: &Kit) -> Option<El> {
    const SHOWN: usize = 3;
    let notes = updater::notes()?;
    let url = notes.url.clone();
    let link = row()
        .px(6.0)
        .py(2.0)
        .self_start()
        .radius(k.radius.sm)
        .role("link")
        .label("Release notes")
        .hover(k.c.hover)
        .press(k.c.pressed)
        .focusable(true)
        .on_press_tx(move |_: &mut SettingsUi, tx: &mut Tx| {
            let _ = tx.open_url(&url);
        })
        .child(text("Release notes").font(k.ty.small).color(k.c.text_weak));
    let items = notes
        .items
        .into_iter()
        .take(SHOWN)
        .map(|item| text(format!("· {item}")).font(k.ty.small).color(k.c.text_faint).truncate().px(6.0));
    Some(col().w_full().mt(2.0).pb(6.0).gap(2.0).child(link).children(items))
}

fn nav_item(s: &SettingsUi, k: &Kit, pane: Pane) -> El {
    let on = s.pane == pane;
    let ink = if on { k.c.text_strong } else { k.c.text_weak };
    let mut item = row()
        .key(format!("nav-{}", pane.label()))
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .hover(if on { k.c.surface_raised_base } else { k.c.hover })
        .press(k.c.pressed)
        .role("tab")
        .label(pane.label())
        .focusable(true)
        .on_press(move |s: &mut SettingsUi| s.pane = pane)
        .child(rune::icon(pane.glyph(), 15.0).color(ink))
        .child(text(pane.label()).font(k.ty.ui_medium).color(ink));
    if on {
        item = item.fill(k.c.surface_raised_base);
    }
    item
}

fn sidebar(s: &SettingsUi, k: &Kit) -> El {
    col()
        .w(200.0)
        .h_full()
        .pt(if cfg!(target_os = "macos") { 38.0 } else { 12.0 })
        .pb(10.0)
        .px(8.0)
        .gap(2.0)
        .children(Pane::ALL.iter().map(|pane| nav_item(s, k, *pane)))
        .child(spacer())
        .child(footer(k))
}

/// The page beside the sidebar: its title over a rule, then its settings, scrolling.
fn panel(k: &Kit, title: &str, body: Vec<El>) -> El {
    let content = col().key(format!("pane-{title}")).w_full().padding(16.0).gap(20.0).children(body);
    col()
        .grow(1.0)
        .h_full()
        .mt(8.0)
        .mr(8.0)
        .mb(8.0)
        .radius(k.radius.lg)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_weak)
        .clip_rounded(k.radius.lg)
        .child(row().w_full().h(52.0).px(20.0).center_y().child(text(title.to_owned()).font(k.ty.body_medium).color(k.c.text_strong)))
        .child(el().h(1.0).w_full().fill(k.c.border_weak))
        .child(col().key("scroll").w_full().grow(1.0).shrink().scroll(rune::ScrollSpec { stick_bottom: false }).child(content))
}

pub(crate) fn setting(k: &Kit, title: &str, description: Option<&str>, control: El) -> El {
    let mut words = col().grow(1.0).gap(2.0).child(text(title.to_owned()).font(k.ty.ui_medium).color(k.c.text_strong));
    if let Some(description) = description {
        words = words.child(text(description.to_owned()).font(k.ty.text_xsmall).color(k.c.text_weak).wrap());
    }
    row()
        .w_full()
        .min_h(if description.is_some() { 60.0 } else { 48.0 })
        .px(16.0)
        .py(8.0)
        .gap(16.0)
        .center_y()
        .child(words)
        .child(control)
}

pub(crate) fn card(k: &Kit, rows: Vec<El>) -> El {
    let mut card = col().w_full().radius(k.radius.lg).fill(k.c.surface_raised_base).border(1.0, k.c.border_weak);
    let count = rows.len();
    for (i, item) in rows.into_iter().enumerate() {
        card = card.child(item);
        if i + 1 < count {
            card = card.child(el().h(1.0).w_full().fill(k.c.border_weak));
        }
    }
    card
}

pub(crate) fn section(k: &Kit, label: &str, body: El) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(text(label.to_owned()).font(k.ty.small_medium).color(k.c.text_weak).px(16.0))
        .child(body)
}

pub(crate) fn toggle(k: &Kit, key: &str, on: bool, label: &str, f: impl Fn(&mut SettingsUi) + 'static) -> El {
    Switch::new(on)
        .label(label.to_owned())
        .hide_label()
        .on_toggle_tx(move |s: &mut SettingsUi, tx: &mut Tx| {
            f(s);
            s.save_soon(tx);
        })
        .build(k)
        .key(key.to_owned())
}

/// Whether the shortcut works now, and a way into the playground.
fn status_card(s: &SettingsUi, k: &Kit) -> El {
    let blocker = match s.engine {
        Engine::Local => match local::status() {
            Status::Ready | Status::Loading | Status::Unloaded => None,
            Status::Downloading { .. } | Status::Verifying => Some("Getting the on-device model ready".to_owned()),
            Status::Missing | Status::Failed(_) => Some("Download the on-device model to start".to_owned()),
        },
        Engine::OpenRouter if s.api_key.text.trim().is_empty() => Some("Add an OpenRouter API key to start".to_owned()),
        Engine::OpenRouter => None,
    };
    let (ready, title, detail) = match (blocker, s.hotkey.shortcut()) {
        (Some(blocker), _) => (false, "Not ready yet", blocker),
        (None, Some(shortcut)) => (true, "Ready", format!("Highlight text anywhere and press {}", shortcut.keycaps().join(" "))),
        (None, None) => (false, "No shortcut", "Choose a shortcut to start".to_owned()),
    };
    // A problem saving settings or registering the shortcut shows here.
    let (detail, danger) = match &s.status {
        Some((error, true)) => (error.clone(), true),
        _ => (detail, false),
    };
    let words = col()
        .grow(1.0)
        .gap(2.0)
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_strong))
        .child(text(detail).font(k.ty.text_xsmall).color(if danger { k.c.danger.fg } else { k.c.text_weak }).wrap());
    let try_it = Button::new("Try it").on_press(|s: &mut SettingsUi| s.pane = Pane::Playground).build(k);
    card(k, vec![
        row()
            .w_full()
            .min_h(60.0)
            .px(16.0)
            .py(8.0)
            .gap(12.0)
            .center_y()
            .child(el().size(8.0, 8.0).radius(4.0).fill(if ready { k.c.success.fg } else { k.c.warning.fg }))
            .child(words)
            .child(try_it),
    ])
}

const ENGINE_LABELS: [&str; 2] = ["On this PC", "OpenRouter"];

/// Choices for freeing the on-device model while unused, in minutes (0 = never).
const UNLOAD_CHOICES: [(&str, u32); 4] = [("Never", 0), ("After 5 minutes", 5), ("After 15 minutes", 15), ("After 1 hour", 60)];

fn unload_label(minutes: u32) -> Option<&'static str> {
    UNLOAD_CHOICES.iter().find(|(_, m)| *m == minutes).map(|(label, _)| *label)
}

fn engine_label(engine: Engine) -> &'static str {
    match engine {
        Engine::Local => ENGINE_LABELS[0],
        Engine::OpenRouter => ENGINE_LABELS[1],
    }
}

/// The on-device model: what it is, and its download or load progress.
pub(crate) fn model_row(k: &Kit) -> El {
    let gb = |bytes: u64| bytes as f64 / 1e9;
    let status = local::status();
    let (detail, danger) = match &status {
        Status::Ready => ("Ready. Runs on your graphics card; nothing you highlight leaves this PC.".to_owned(), false),
        Status::Loading => ("Loading onto your graphics card…".to_owned(), false),
        Status::Unloaded => ("Freed from memory while unused. Your next request loads it again first.".to_owned(), false),
        Status::Verifying => ("Checking the download…".to_owned(), false),
        Status::Downloading { done, total } => {
            (format!("Downloading… {}% ({:.1} of {:.1} GB)", local::percent(*done, *total), gb(*done), gb(*total)), false)
        }
        Status::Missing => (format!("A one-time {:.1} GB download. After that it works offline.", gb(local::MODEL.size)), false),
        Status::Failed(error) => (error.clone(), true),
    };
    let mut words = col()
        .grow(1.0)
        .gap(2.0)
        .child(text(local::MODEL.name).font(k.ty.ui_medium).color(k.c.text_strong))
        .child(text(detail).font(k.ty.text_xsmall).color(if danger { k.c.danger.fg } else { k.c.text_weak }).wrap());
    if let Status::Downloading { done, total } = status {
        let fraction = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
        words = words.child(
            row()
                .w_full()
                .h(4.0)
                .mt(6.0)
                .radius(2.0)
                .fill(k.c.border_weak)
                .child(el().h(4.0).radius(2.0).fill(k.c.text_strong).grow(fraction))
                .child(el().h(4.0).grow(1.0 - fraction)),
        );
    }
    let action = matches!(status, Status::Missing | Status::Failed(_)).then(|| {
        Button::new(if status == Status::Missing { "Download" } else { "Try again" })
            .variant(ButtonVariant::Outline)
            .on_press(|_: &mut SettingsUi| local::start(true))
            .build(k)
    });
    row().w_full().min_h(60.0).px(16.0).py(8.0).gap(16.0).center_y().child(words).children(action)
}

fn local_card(k: &Kit, engine_select: El, unload_select: El) -> El {
    let free_now = Button::new("Free from memory")
        .variant(ButtonVariant::Outline)
        .disabled(local::status() != Status::Ready)
        .on_press(|_: &mut SettingsUi| local::unload_now())
        .build(k);
    card(k, vec![
        setting(k, "Runs on", Some("Your PC needs no key. OpenRouter runs bigger models online."), engine_select),
        model_row(k),
        setting(k, "Free memory now", Some("Unloads the model from your graphics card. The next request loads it again."), free_now),
        setting(
            k,
            "Free memory when unused",
            Some("Unloads the model from your graphics card. The next request then takes a second or two longer."),
            unload_select,
        ),
    ])
}

/// The switch for learning the writer's own words, and the words so far.
fn voice_card(s: &SettingsUi, k: &Kit) -> El {
    let mut rows = vec![setting(
        k,
        "Learn how I write",
        Some("Keeps your own words when a rewrite would swap them out. Only those words are saved, on this PC, never your messages."),
        toggle(k, "voice", s.learn_voice, "Learn how I write", |s| s.learn_voice ^= true),
    )];
    if s.learn_voice {
        let words = voice::learned();
        let british = voice::british();
        let note = match (words.is_empty(), british) {
            (true, false) => "Nothing learned yet. A word is kept once rewrites have swapped it out twice.",
            (true, true) => "Keeps your British spelling.",
            (false, false) => "Click a word to stop keeping it.",
            (false, true) => "Keeps British spelling and these words. Click one to remove it.",
        };
        let forget = (!words.is_empty() || british).then(|| {
            Button::new("Forget all").variant(ButtonVariant::GhostMuted).on_press(|_: &mut SettingsUi| voice::forget_all()).build(k)
        });
        let mut learned = col().w_full().px(16.0).py(10.0).gap(8.0).child(
            row()
                .w_full()
                .gap(16.0)
                .center_y()
                .child(text(note).font(k.ty.text_xsmall).color(k.c.text_weak).wrap().grow(1.0))
                .children(forget),
        );
        if !words.is_empty() {
            learned = learned.child(row().w_full().flex_wrap().gap(6.0).children(words.into_iter().map(|word| word_chip(k, word))));
        }
        rows.push(learned);
    }
    card(k, rows)
}

fn word_chip(k: &Kit, word: String) -> El {
    row()
        .key(format!("word-{word}"))
        .h(24.0)
        .px(8.0)
        .center_y()
        .radius(k.radius.sm)
        .border(1.0, k.c.border_weak)
        .hover(k.c.hover)
        .press(k.c.pressed)
        .role("button")
        .label(format!("Stop keeping {word}"))
        .focusable(true)
        .child(text(word.clone()).font(k.ty.small).color(k.c.text_strong))
        .on_press(move |_: &mut SettingsUi| voice::remove(&word))
}

pub fn view(s: &SettingsUi, cx: &mut Cx<SettingsUi>) -> El {
    let k = rune_theme_opencode::kit(cx.system_dark());
    let mut layer = Vec::new();

    let labels: Vec<&str> = Mode::ALL.iter().map(|m| m.label()).collect();
    let mode = Select::new("mode", &labels)
        .current(Some(s.mode.label()))
        .open(s.mode_open)
        .width(160.0)
        .label("Default action")
        .on_toggle(|s: &mut SettingsUi| s.mode_open = !s.mode_open)
        .on_close(|s: &mut SettingsUi| s.mode_open = false)
        .on_choose(|s: &mut SettingsUi, label: &str, tx: &mut Tx| {
            if let Some(mode) = Mode::from_label(label) {
                s.set_mode(mode, tx);
            }
        })
        .build(k, &mut layer);
    let recorder = ShortcutRecorder::new("hotkey", &s.hotkey, |s: &mut SettingsUi| &mut s.hotkey)
        .label("Shortcut")
        .width(160.0)
        .on_change(|s: &mut SettingsUi, shortcut, tx| s.rebind(shortcut, tx))
        .build(k);
    let eye = IconButton::new(if s.reveal_key { k.glyph.eye_off } else { k.glyph.eye })
        .variant(IconButtonVariant::Ghost)
        .label(if s.reveal_key { "Hide key" } else { "Show key" })
        .on_press(|s: &mut SettingsUi| s.reveal_key = !s.reveal_key)
        .build(k);
    let key_input = TextInput::new(&s.api_key)
        .label("OpenRouter API key")
        .placeholder("sk-or-…")
        .secure()
        .revealed(s.reveal_key)
        .width(Some(220.0))
        .trailing(eye)
        .on_edit(|s: &mut SettingsUi| &mut s.api_key)
        .on_change(|s: &mut SettingsUi, tx: &mut Tx| s.save_soon(tx))
        .build(k);
    let model_input = TextInput::new(&s.model)
        .label("Model")
        .placeholder("vendor/model")
        .width(Some(220.0))
        .on_edit(|s: &mut SettingsUi| &mut s.model)
        .on_change(|s: &mut SettingsUi, tx: &mut Tx| s.save_soon(tx))
        .build(k);
    let get_key = Button::new("Get a key")
        .variant(ButtonVariant::GhostMuted)
        .on_press_tx(|_: &mut SettingsUi, tx: &mut Tx| {
            let _ = tx.open_url("https://openrouter.ai/keys");
        })
        .build(k);
    let fastest = (s.model.text.trim() != FAST_MODEL).then(|| {
        Button::new("Use the fastest free model")
            .variant(ButtonVariant::GhostMuted)
            .help(FAST_MODEL)
            .on_press_tx(|s: &mut SettingsUi, tx: &mut Tx| {
                s.model = TextEdit::new(FAST_MODEL);
                s.save_soon(tx);
            })
            .build(k)
    });
    let engine_select = Select::new("engine", &ENGINE_LABELS)
        .current(Some(engine_label(s.engine)))
        .open(s.engine_open)
        .width(160.0)
        .label("Runs on")
        .on_toggle(|s: &mut SettingsUi| s.engine_open = !s.engine_open)
        .on_close(|s: &mut SettingsUi| s.engine_open = false)
        .on_choose(|s: &mut SettingsUi, label: &str, tx: &mut Tx| {
            let engine = if label == ENGINE_LABELS[1] { Engine::OpenRouter } else { Engine::Local };
            s.set_engine(engine, tx);
        })
        .build(k, &mut layer);
    let unload_labels: Vec<&str> = UNLOAD_CHOICES.iter().map(|(label, _)| *label).collect();
    let unload_select = Select::new("unload", &unload_labels)
        .current(unload_label(s.unload_idle_minutes))
        .open(s.unload_open)
        .width(160.0)
        .label("Free memory when unused")
        .on_toggle(|s: &mut SettingsUi| s.unload_open = !s.unload_open)
        .on_close(|s: &mut SettingsUi| s.unload_open = false)
        .on_choose(|s: &mut SettingsUi, label: &str, tx: &mut Tx| {
            if let Some((_, minutes)) = UNLOAD_CHOICES.iter().find(|(l, _)| *l == label) {
                s.unload_idle_minutes = *minutes;
                s.unload_open = false;
                s.save_soon(tx);
            }
        })
        .build(k, &mut layer);
    if let Some(step) = s.tour {
        let tour_model = match s.engine {
            Engine::Local => model_row(k),
            Engine::OpenRouter => setting(k, "API key", Some("Stored in Windows Credential Manager."), key_input),
        };
        let page = tour::view(s, k, step, recorder, tour_model);
        let base = col().w_full().fill(k.c.bg_base).hover_motion_within(rune::Anim::INSTANT, rune::Anim::INSTANT).child(page);
        return rune_kit::root(base, layer);
    }
    let model = match s.engine {
        Engine::Local => local_card(k, engine_select, unload_select),
        Engine::OpenRouter => card(k, vec![
            setting(k, "Runs on", Some("OpenRouter sends what you highlight to an online model."), engine_select),
            setting(k, "API key", Some("Stored in Windows Credential Manager."), key_input),
            setting(k, "Model", Some("Any OpenRouter model id. Smaller models answer faster."), model_input),
            row().w_full().px(8.0).py(4.0).child(get_key).child(spacer()).children(fastest),
        ]),
    };

    let behaviour = card(k, vec![
        setting(
            k,
            "Explain text outside text boxes",
            Some("On web pages and documents, show a summary, answer or definition instead."),
            toggle(k, "summarize", s.summarize_outside_inputs, "Explain text outside text boxes", |s| {
                s.summarize_outside_inputs ^= true
            }),
        ),
        setting(
            k,
            "Offer other versions",
            Some("After a rewrite, a strip of alternatives floats above the text."),
            toggle(k, "switcher", s.show_switcher, "Offer other versions", |s| s.show_switcher ^= true),
        ),
        setting(
            k,
            "Keep my clipboard",
            None,
            toggle(k, "clipboard", s.restore_clipboard, "Keep my clipboard", |s| s.restore_clipboard ^= true),
        ),
        setting(k, "Launch at login", None, toggle(k, "login", s.launch_at_login, "Launch at login", |s| s.launch_at_login ^= true)),
    ]);

    let mut basics = vec![
        setting(k, "Shortcut", Some("Press it with text highlighted."), recorder),
        setting(k, "Default action", Some("What the shortcut does in a text box."), mode),
    ];
    if s.mode == Mode::Custom {
        basics.push(
            col().w_full().px(16.0).pb(12.0).child(
                TextArea::new(&s.custom_prompt)
                    .label("Custom instruction")
                    .placeholder("e.g. Rewrite this as a haiku")
                    .auto_grow(2, 6)
                    .on_edit(|s: &mut SettingsUi| &mut s.custom_prompt)
                    .on_change(|s: &mut SettingsUi, tx: &mut Tx| s.save_soon(tx))
                    .build(k),
            ),
        );
    }

    let general = vec![
        status_card(s, k),
        card(k, basics),
        section(k, "Your style", voice_card(s, k)),
        section(k, "Behaviour", behaviour),
    ];
    let body = match s.pane {
        Pane::General => general,
        Pane::Playground => vec![playground::card(s, k, true)],
        Pane::Model => {
            let mut page = vec![model];
            if s.engine == Engine::Local {
                page.extend(crate::ui::model_stats::view(k));
            }
            page
        }
    };
    let base = row()
        .w_full()
        .h_full()
        .fill(k.c.bg_deep)
        .hover_motion_within(rune::Anim::INSTANT, rune::Anim::INSTANT)
        .child(sidebar(s, k))
        .child(panel(k, s.pane.label(), body));
    rune_kit::root(base, layer)
}

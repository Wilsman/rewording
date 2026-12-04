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

use crate::engine::{BUSY, Job};
use crate::local::{self, Status};
use crate::models::{Engine, FAST_MODEL, Mode, Settings};
use crate::updater;

pub const SIZE: (f32, f32) = (480.0, 640.0);
const SAVE_AFTER: f64 = 0.6;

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
    launch_at_login: bool,
    restore_clipboard: bool,
    summarize_outside_inputs: bool,
    show_switcher: bool,
    pub unload_idle_minutes: u32,
    unload_open: bool,
    save_due: Option<f64>,
    status: Option<(String, bool)>,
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
            unload_idle_minutes: s.unload_idle_minutes,
            unload_open: false,
            save_due: None,
            status: None,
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
            unload_idle_minutes: self.unload_idle_minutes,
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

    /// Restart to update: installs the waiting update, starts it, and quits.
    pub fn restart_to_update(&mut self, tx: &mut Tx) {
        match updater::restart() {
            Ok(()) => tx.quit(),
            Err(error) => self.status = Some((error, true)),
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
        me.register_shortcut(shortcut, move |_, _| {
            if BUSY.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            // The foreground window now is the one holding the selection.
            let target = crate::automation::capture_foreground_window_handle();
            let _ = jobs.send(Job::Hotkey { target });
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

/// Updates: this version, what the updater is doing, and its button.
fn updates_card(k: &Kit) -> El {
    use updater::Status as U;
    let gb = |bytes: u64| bytes as f64 / 1e6;
    let status = updater::status();
    let (detail, danger) = match &status {
        U::Off(reason) => ((*reason).to_owned(), false),
        U::Waiting => ("Checks for updates shortly after launch, then every hour.".to_owned(), false),
        U::Checking => ("Checking for updates…".to_owned(), false),
        U::Current => ("Up to date. Checks every hour.".to_owned(), false),
        U::Available { version } => (format!("Version {version} is out. Rewording can't update itself in this folder."), false),
        U::Downloading { version, done, total } => {
            (format!("Downloading version {version}… {}% ({:.0} of {:.0} MB)", local::percent(*done, *total), gb(*done), gb(*total)), false)
        }
        U::Ready { version } => (format!("Version {version} is ready."), false),
        U::Installed { version } => (format!("Version {version} is installed and starts next time."), false),
        U::Failed(error) => (error.clone(), true),
    };
    let button = match &status {
        U::Ready { .. } => Some(
            Button::new("Restart to update").on_press_tx(|s: &mut SettingsUi, tx: &mut Tx| s.restart_to_update(tx)).build(k),
        ),
        U::Available { .. } => Some(
            Button::new("Download update")
                .variant(ButtonVariant::Outline)
                .on_press_tx(|_: &mut SettingsUi, tx: &mut Tx| {
                    let _ = tx.open_url(updater::RELEASES_PAGE);
                })
                .build(k),
        ),
        U::Waiting | U::Current | U::Failed(_) => Some(
            Button::new("Check for updates")
                .variant(ButtonVariant::Outline)
                .on_press(|_: &mut SettingsUi| updater::check_now())
                .build(k),
        ),
        U::Off(_) | U::Checking | U::Downloading { .. } | U::Installed { .. } => None,
    };
    let words = col()
        .grow(1.0)
        .gap(2.0)
        .child(text(format!("Rewording {}", updater::VERSION)).font(k.ty.ui_medium).color(k.c.text_strong))
        .child(text(detail).font(k.ty.text_xsmall).color(if danger { k.c.danger.fg } else { k.c.text_weak }).wrap());
    card(k, vec![row().w_full().min_h(60.0).px(16.0).py(8.0).gap(16.0).center_y().child(words).children(button)])
}

fn setting(k: &Kit, title: &str, description: Option<&str>, control: El) -> El {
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

fn card(k: &Kit, rows: Vec<El>) -> El {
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

fn section(k: &Kit, label: &str, body: El) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(text(label.to_owned()).font(k.ty.small_medium).color(k.c.text_weak).px(16.0))
        .child(body)
}

fn toggle(k: &Kit, key: &str, on: bool, label: &str, f: impl Fn(&mut SettingsUi) + 'static) -> El {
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

fn status_line(s: &SettingsUi, k: &Kit) -> El {
    let blocker = match s.engine {
        Engine::Local => match local::status() {
            Status::Ready | Status::Loading | Status::Unloaded => None,
            Status::Downloading { .. } | Status::Verifying => Some("Getting the on-device model ready".to_owned()),
            Status::Missing | Status::Failed(_) => Some("Download the on-device model to start".to_owned()),
        },
        Engine::OpenRouter if s.api_key.text.trim().is_empty() => Some("Add an OpenRouter API key to start".to_owned()),
        Engine::OpenRouter => None,
    };
    let (ready, words) = match (blocker, s.hotkey.shortcut()) {
        (Some(blocker), _) => (false, blocker),
        (None, Some(shortcut)) => (true, format!("Ready. Highlight text and press {}", shortcut.keycaps().join(" "))),
        (None, None) => (false, "Choose a shortcut to start".to_owned()),
    };
    row()
        .gap(8.0)
        .center_y()
        .child(el().size(8.0, 8.0).radius(4.0).fill(if ready { k.c.success.fg } else { k.c.warning.fg }))
        .child(text(words).font(k.ty.ui).color(if ready { k.c.text_weak } else { k.c.text_strong }))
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
fn local_card(k: &Kit, engine_select: El, unload_select: El) -> El {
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
    let model_row = row().w_full().min_h(60.0).px(16.0).py(8.0).gap(16.0).center_y().child(words).children(action);
    card(k, vec![
        setting(k, "Runs on", Some("Your PC needs no key. OpenRouter runs bigger models online."), engine_select),
        model_row,
        setting(
            k,
            "Free memory when unused",
            Some("Unloads the model from your graphics card. The next request then takes a second or two longer."),
            unload_select,
        ),
    ])
}

pub fn view(s: &SettingsUi, cx: &mut Cx<SettingsUi>) -> El {
    let k = rune_theme_opencode::kit(cx.system_dark());
    let mut layer = Vec::new();

    let header = col()
        .w_full()
        .gap(6.0)
        .px(16.0)
        .child(text("Rewording").font(rune::TextStyle { size: 20.0, ..k.ty.body_medium }.lh(28.0)).color(k.c.text_strong))
        .child(
            text("Highlight text anywhere and press the shortcut. In a text box it's rewritten in place; anywhere else you get a quick explanation.")
                .font(k.ty.ui)
                .color(k.c.text_weak)
                .wrap(),
        )
        .child(el().h(4.0))
        .child(status_line(s, k));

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

    let saved_note = match &s.status {
        Some((message, true)) => text(message.clone()).font(k.ty.small).color(k.c.danger.fg).wrap(),
        Some((message, false)) => text(message.clone()).font(k.ty.small).color(k.c.text_faint),
        None => el(),
    };
    let footer = row()
        .w_full()
        .px(16.0)
        .center_y()
        .child(saved_note)
        .child(spacer())
        .child(Button::new("Quit Rewording").variant(ButtonVariant::Ghost).on_press_tx(|_: &mut SettingsUi, tx: &mut Tx| tx.quit()).build(k));

    let page = col()
        .key("page")
        .w_full()
        .padding(16.0)
        .pt(20.0)
        .gap(20.0)
        .child(header)
        .child(card(k, basics))
        .child(section(k, "Model", model))
        .child(section(k, "Behaviour", behaviour))
        .child(section(k, "Updates", updates_card(k)))
        .child(footer);
    let base = col().w_full().fill(k.c.bg_base).hover_motion_within(rune::Anim::INSTANT, rune::Anim::INSTANT).child(page);
    rune_kit::root(base, layer)
}

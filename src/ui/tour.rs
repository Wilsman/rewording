//! The first-run tour, after Hex's: Welcome, Setup, Try it, Done. It fills
//! the settings window until it's finished; the model downloads behind it
//! from the moment Rewording starts.

use rune::{Align, El, TextStyle, Transition, Tx, col, el, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::local::{self, Status};
use crate::models::Engine;
use crate::ui::playground;
use crate::ui::settings::{self, SettingsUi};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Welcome,
    Setup,
    Try,
    Done,
}

impl Step {
    pub const ALL: [Self; 4] = [Self::Welcome, Self::Setup, Self::Try, Self::Done];

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    fn next(self) -> Option<Self> {
        Self::ALL.get(self.index() + 1).copied()
    }

    fn back(self) -> Option<Self> {
        self.index().checked_sub(1).map(|i| Self::ALL[i])
    }
}

/// Moves on, or finishes after the last step.
fn advance(s: &mut SettingsUi, tx: &mut Tx) {
    match s.tour.and_then(Step::next) {
        Some(next) => s.tour = Some(next),
        None => s.finish_tour(tx),
    }
}

fn heading(k: &Kit, title: &str, lead: String) -> El {
    col()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text(title.to_owned()).font(TextStyle { size: 26.0, ..k.ty.body_medium }.lh(32.0)).color(k.c.text_strong))
        .child(
            text(lead)
                .font(TextStyle { size: 15.0, ..k.ty.body }.lh(22.0))
                .color(k.c.text_weak)
                .align(Align::Center)
                .wrap()
                .max_w(380.0),
        )
}

/// The shortcut's keys, as keycaps.
fn keycaps(k: &Kit, caps: &[String]) -> El {
    row().gap(6.0).center_y().children(caps.iter().map(|cap| {
        row()
            .h(34.0)
            .min_w(34.0)
            .px(12.0)
            .center()
            .radius(8.0)
            .fill(k.c.surface_raised_base)
            .border(1.0, k.c.border_weak)
            .child(text(cap.clone()).font(k.ty.ui_medium).color(k.c.text_strong))
    }))
}

/// Where the tour is: one dot per step, the current one wider.
fn dots(k: &Kit, current: Step) -> El {
    row().gap(6.0).center_y().children(Step::ALL.iter().map(|step| {
        let on = *step == current;
        el().h(6.0).w(if on { 18.0 } else { 6.0 }).radius(3.0).fill(if on { k.c.text_strong } else { k.c.border_weak })
    }))
}

fn primary(k: &Kit, label: &str) -> El {
    Button::new(label.to_owned()).variant(ButtonVariant::Contrast).on_press_tx(advance).build(k)
}

/// The model's state in one line, for the try step while it's not ready.
fn model_note(s: &SettingsUi, k: &Kit) -> Option<El> {
    if s.engine != Engine::Local {
        return None;
    }
    let words = match local::status() {
        Status::Ready | Status::Unloaded => return None,
        Status::Loading => "Loading the model. It's ready in a few seconds.".to_owned(),
        Status::Verifying => "Checking the download…".to_owned(),
        Status::Downloading { done, total } => {
            format!("The model is still downloading ({}%). The shortcut works once it's done.", local::percent(done, total))
        }
        Status::Missing | Status::Failed(_) => "The model isn't downloaded yet. Go back a step to get it.".to_owned(),
    };
    Some(
        row()
            .gap(8.0)
            .center_y()
            .child(el().size(8.0, 8.0).radius(4.0).fill(k.c.warning.fg))
            .child(text(words).font(k.ty.text_xsmall).color(k.c.text_weak).wrap()),
    )
}

fn welcome(s: &SettingsUi, k: &Kit) -> Vec<El> {
    let caps = s.shortcut_keycaps().unwrap_or_default();
    vec![
        heading(
            k,
            "Rewording",
            "Highlight text anywhere and press one shortcut. In a text box it's rewritten in place; anywhere else you get a quick explanation.".into(),
        ),
        col()
            .items_center()
            .gap(10.0)
            .py(12.0)
            .child(keycaps(k, &caps))
            .child(text("Works in any app").font(k.ty.text_xsmall).color(k.c.text_faint)),
        primary(k, "Get started"),
    ]
}

fn setup(s: &SettingsUi, k: &Kit, recorder: El, model: El) -> Vec<El> {
    let lead = match s.engine {
        Engine::Local => "Rewording runs on your PC, so nothing you highlight leaves it. The model downloads once; you can carry on meanwhile.",
        Engine::OpenRouter => "Rewording sends what you highlight to an online model on OpenRouter.",
    };
    vec![
        heading(k, "Almost ready", lead.into()),
        settings::card(k, vec![model, settings::setting(k, "Shortcut", Some("Press it with text highlighted."), recorder)]),
        primary(k, "Continue"),
    ]
}

fn try_it(s: &SettingsUi, k: &Kit) -> Vec<El> {
    let mut items = vec![heading(k, "Give it a try", format!("Select some text below and press {}.", playground::keys_phrase(s)))];
    items.extend(model_note(s, k));
    items.push(playground::card(s, k, false));
    items.push(primary(k, if s.playground.any_done() { "Continue" } else { "I'll try later" }));
    items
}

fn done(s: &SettingsUi, k: &Kit) -> Vec<El> {
    let login = settings::setting(
        k,
        "Open at login",
        Some("Starts quietly in the tray when you sign in."),
        settings::toggle(k, "tour-login", s.launch_at_login, "Open at login", |s| s.launch_at_login ^= true),
    );
    vec![
        heading(
            k,
            "You're all set",
            "Rewording waits in the system tray. Click its icon for settings, or to try things again in the playground.".into(),
        ),
        settings::card(k, vec![login]),
        primary(k, "Done"),
    ]
}

/// The whole tour page. `recorder` and `model` come from Settings' own
/// builders, so the tour and Settings change the same things.
pub fn view(s: &SettingsUi, k: &Kit, step: Step, recorder: El, model: El) -> El {
    let back = step.back().map(|back| {
        Button::new("Back").variant(ButtonVariant::GhostMuted).on_press(move |s: &mut SettingsUi| s.tour = Some(back)).build(k)
    });
    let skip = matches!(step, Step::Welcome | Step::Setup).then(|| {
        Button::new("Skip tour")
            .variant(ButtonVariant::GhostFaint)
            .on_press_tx(|s: &mut SettingsUi, tx: &mut Tx| s.finish_tour(tx))
            .build(k)
    });
    let top = row()
        .w_full()
        .h(44.0)
        .mt(if cfg!(target_os = "macos") { 32.0 } else { 0.0 })
        .px(16.0)
        .center_y()
        .child(row().w(110.0).children(back))
        .child(spacer())
        .child(dots(k, step))
        .child(spacer())
        .child(row().w(110.0).justify_end().children(skip));
    let items = match step {
        Step::Welcome => welcome(s, k),
        Step::Setup => setup(s, k, recorder, model),
        Step::Try => try_it(s, k),
        Step::Done => done(s, k),
    };
    let body = col()
        .key(format!("tour-{}", step.index()))
        .w_full()
        .px(24.0)
        .gap(20.0)
        .items_center()
        .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
        .children(items);
    // One centred column, like Hex's, scrolling if the window is short.
    let middle = col().w_full().min_h(460.0).py(12.0).items_center().justify_center().child(body.max_w(560.0));
    col()
        .w_full()
        .h_full()
        .child(top)
        .child(col().key("tour-scroll").w_full().grow(1.0).shrink().scroll(rune::ScrollSpec { stick_bottom: false }).child(middle))
}

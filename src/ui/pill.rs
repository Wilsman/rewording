//! The pill that floats over text being reworded: a spinner while the model
//! works, then a strip of alternatives (each made from the original selection),
//! or a one-line message. It never takes focus, so the target app keeps its
//! selection and caret while it shows.

use std::sync::mpsc::Sender;

use rune::{Anim, Cursor, Cx, El, col, el, icon, row, spacer, text};
use rune_kit::{Kit, Spinner};

use crate::engine::{Choice, Job};
use crate::models::Mode;

use super::DICE;

/// The overlay's size in points; the pill itself is as wide as its content.
pub const SIZE: (f32, f32) = (830.0, 64.0);
/// Room around the pill for its shadow.
pub const INSET: f32 = 10.0;
const PILL_H: f32 = 38.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Working(String),
    Ready { current: Choice, pending: Option<Choice> },
    Message { text: String, error: bool },
}

pub struct Pill {
    pub phase: Phase,
    /// The pill sits above the text, so it hugs the overlay's bottom edge.
    pub above: bool,
    pub jobs: Option<Sender<Job>>,
}

impl Pill {
    pub fn new(jobs: Option<Sender<Job>>) -> Self {
        Self { phase: Phase::Working("Rewriting".into()), above: true, jobs }
    }

    fn send(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }
}

fn chip(k: &Kit, s: &Pill, choice: Choice, label: &'static str) -> El {
    let (current, pending) = match &s.phase {
        Phase::Ready { current, pending } => (*current == choice, *pending == Some(choice)),
        _ => (false, false),
    };
    let ink = if current { k.c.text_strong } else { k.c.text_weak };
    let mut chip = row()
        .key(format!("chip-{label}"))
        .role("button")
        .label(label)
        .focusable(false)
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .cursor(Cursor::Pointer);
    if current {
        chip = chip.fill(k.c.surface_raised_hover).checked(true);
        if !pending && choice != Choice::Original {
            chip = chip.help("Click again for another version");
        }
    } else {
        chip = chip.hover(k.c.hover);
    }
    if pending {
        chip = chip.child(Spinner::new().size(12.0).build(k));
    }
    let mut words = row().gap(4.0).center_y().child(text(label).font(k.ty.ui_medium).color(ink));
    // The chosen mode takes its dice, so a click on it asks for another try.
    if current && !pending && choice != Choice::Original {
        words = words.child(icon(&DICE, 11.0).color(k.c.text_weak));
    }
    chip.child(words)
        .on_press(move |s: &mut Pill| {
            if !matches!(s.phase, Phase::Ready { pending: Some(_), .. }) {
                s.send(Job::Swap(choice));
            }
        })
}

fn body(s: &Pill, k: &Kit) -> El {
    match &s.phase {
        Phase::Working(label) => row()
            .gap(10.0)
            .center_y()
            .px(14.0)
            .child(Spinner::new().size(14.0).build(k))
            .child(text(format!("{label}…")).font(k.ty.ui_medium).color(k.c.text_strong)),
        Phase::Ready { .. } => {
            let mut strip = row().gap(2.0).center_y().px(5.0);
            for mode in Mode::SWITCHER {
                strip = strip.child(chip(k, s, Choice::Mode(mode), mode.label()));
            }
            strip
                .child(el().w(1.0).h(18.0).mx(4.0).fill(k.c.border_weak))
                .child(chip(k, s, Choice::Original, "Original"))
        }
        Phase::Message { text: message, error } => row()
            .gap(10.0)
            .center_y()
            .px(14.0)
            .child(el().size(8.0, 8.0).radius(4.0).fill(if *error { k.c.danger.fg } else { k.c.success.fg }))
            .child(text(message.clone()).font(k.ty.ui).color(k.c.text_strong).max_w(SIZE.0 - 80.0)),
    }
}

pub fn view(s: &Pill, cx: &mut Cx<Pill>) -> El {
    let k = rune_theme_opencode::kit(cx.system_dark());
    let pill = k.elevate(
        row()
            .key("pill")
            .hit()
            .h(PILL_H)
            .center_y()
            .radius(14.0)
            .fill(k.c.bg_base)
            .border(1.0, k.c.border_weak)
            .animate_layout()
            .child(body(s, k)),
        &k.elevation.overlay,
    );
    let stack = col().w_full().h_full().padding(INSET).hover_motion_within(Anim::INSTANT, Anim::INSTANT);
    if s.above { stack.child(spacer()).child(pill) } else { stack.child(pill).child(spacer()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_fits_the_pill_and_its_shadow() {
        assert!(SIZE.1 >= PILL_H + 2.0 * INSET);
    }
}

//! The playground: sample text to try the shortcut on, at the top of Settings
//! and as the tour's "Try it" step. It runs the real pipeline (copy, model,
//! paste, popups); the window only says which part was used and ticks it off.

use rune::{El, TextEdit, col, el, icon, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Kit, TextArea};

use crate::engine::Practice;
use crate::ui::settings::SettingsUi;

/// Messy on purpose, so a rewrite visibly fixes it.
pub const DRAFT: &str = "hey so i was thinking we shoud maybe move the meeting to thursday becuase alot of people cant make it on monday";

/// Read-only, like a web page, so the shortcut explains it instead.
pub const PASSAGE: &str = "The Treaty of Westphalia, signed in 1648, ended the Thirty Years' War and established the principle of state sovereignty, which became a cornerstone of modern international law.";

pub struct Playground {
    pub draft: TextEdit,
    /// Rewrite, other version, explain.
    pub done: [bool; 3],
}

impl Default for Playground {
    fn default() -> Self {
        Self { draft: TextEdit::new(DRAFT), done: [false; 3] }
    }
}

impl Playground {
    pub fn mark(&mut self, practice: Practice) {
        let i = match practice {
            Practice::Reword => 0,
            Practice::Swap => 1,
            Practice::Explain => 2,
        };
        self.done[i] = true;
    }

    pub fn any_done(&self) -> bool {
        self.done.iter().any(|d| *d)
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// A small circle, ticked once that part was tried.
fn tick(k: &Kit, done: bool) -> El {
    let ring = el().size(18.0, 18.0).radius(9.0).center();
    if done {
        ring.fill(k.c.success.fg).child(icon(k.glyph.check, 10.0).color(k.c.bg_base))
    } else {
        ring.border(1.5, k.c.border_strong)
    }
}

fn step(k: &Kit, done: bool, title: &str, how: String, body: Option<El>) -> El {
    let words = col()
        .grow(1.0)
        .gap(2.0)
        .child(text(title.to_owned()).font(k.ty.ui_medium).color(if done { k.c.text_weak } else { k.c.text_strong }))
        .child(text(how).font(k.ty.text_xsmall).color(k.c.text_weak).wrap())
        .children(body.map(|b| b.mt(8.0)));
    row().w_full().px(16.0).py(12.0).gap(12.0).child(tick(k, done).mt(1.0)).child(words)
}

/// The shortcut as it reads in a sentence, e.g. "Ctrl Shift Space".
pub fn keys_phrase(s: &SettingsUi) -> String {
    s.shortcut_keycaps().map(|caps| caps.join(" ")).unwrap_or_else(|| "the shortcut".into())
}

/// The three tries in one card. `header` adds the title row (Settings has it, the tour doesn't).
pub fn card(s: &SettingsUi, k: &Kit, header: bool) -> El {
    let keys = keys_phrase(s);
    let p = &s.playground;
    let draft = TextArea::new(&p.draft)
        .label("Practice text")
        .width(None)
        .auto_grow(2, 5)
        .on_edit(|s: &mut SettingsUi| &mut s.playground.draft)
        .build(k);
    let passage = col()
        .w_full()
        .padding(10.0)
        .radius(k.radius.md)
        .fill(k.c.surface_weak)
        .child(text(PASSAGE).font(k.ty.ui).color(k.c.text_base).wrap().selectable(true).selection_color(k.selection()));
    let mut rows = Vec::new();
    if header {
        let reset = p.any_done() || p.draft.text != DRAFT;
        rows.push(
            row()
                .w_full()
                .px(16.0)
                .pt(12.0)
                .center_y()
                .child(text("Everything here runs for real, on sample text.").font(k.ty.text_xsmall).color(k.c.text_weak))
                .child(spacer())
                .children(reset.then(|| {
                    Button::new("Start over")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut SettingsUi| s.playground.reset())
                        .build(k)
                })),
        );
    }
    rows.push(step(k, p.done[0], "Rewrite in place", format!("Select the sentence below and press {keys}."), Some(draft)));
    rows.push(step(
        k,
        p.done[1],
        "Pick another version",
        "After a rewrite, click Shorter or Friendlier on the strip above the text. Original puts it back.".into(),
        None,
    ));
    rows.push(step(k, p.done[2], "Explain anything else", format!("Select this paragraph and press {keys}. Outside a text box you get a summary, answer or definition."), Some(passage)));
    col().w_full().radius(k.radius.lg).fill(k.c.surface_raised_base).border(1.0, k.c.border_weak).children(rows)
}

/// A shortcut press in Rewording's own window: which part of the playground
/// it's for, or None to ignore it (typing in the key or model fields).
pub fn press(s: &SettingsUi) -> Option<Practice> {
    if !s.playground_shown() {
        return None;
    }
    if s.playground.draft.focused {
        return Some(Practice::Reword);
    }
    if s.text_field_focused() {
        return None;
    }
    Some(Practice::Explain)
}


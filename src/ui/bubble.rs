//! The bubble that explains highlighted text outside text boxes: a summary,
//! an answer, a definition, an explanation or a translation, streamed in as
//! the model writes it. Like the pill, it never takes focus.

use std::sync::mpsc::Sender;

use rune::{Anim, Cx, El, ScrollSpec, col, el, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Spinner};

use crate::ai::Insight;
use crate::engine::Job;

/// The overlay's size in points; the card grows to its content inside it.
pub const SIZE: (f32, f32) = (440.0, 420.0);
pub const INSET: f32 = 10.0;
const BODY_MAX_H: f32 = 300.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Reading { chars: usize },
    Streaming,
    Done,
    Failed(String),
}

pub struct Bubble {
    pub status: Status,
    pub insight: Option<Insight>,
    pub text: String,
    pub above: bool,
    pub copied: bool,
    /// Only text captured from a window can be reworded in place.
    pub can_reword: bool,
    pub jobs: Option<Sender<Job>>,
}

impl Bubble {
    pub fn new(jobs: Option<Sender<Job>>) -> Self {
        Self {
            status: Status::Reading { chars: 0 },
            insight: None,
            text: String::new(),
            above: false,
            copied: false,
            can_reword: true,
            jobs,
        }
    }

    fn send(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }
}

fn header(s: &Bubble, k: &Kit) -> El {
    let title = match (&s.status, s.insight) {
        (Status::Failed(_), _) => "Couldn't explain that",
        (_, Some(insight)) => insight.label(),
        _ => "Reading",
    };
    let mut bar = row()
        .h(32.0)
        .pl(14.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .child(text(title).font(k.ty.small_medium).color(k.c.text_weak))
        .child(spacer());
    if matches!(s.status, Status::Done) {
        let copy = if s.copied { "Copied" } else { "Copy" };
        bar = bar
            .child(
                Button::new(copy)
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .icon(if s.copied { k.glyph.check_small } else { k.glyph.copy })
                    .on_press(|s: &mut Bubble| {
                        if crate::automation::write_clipboard_text(&s.text).is_ok() {
                            s.copied = true;
                        }
                    })
                    .build(k)
                    .key("copy"),
            )
            .child(
                Button::new("Reword")
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .disabled(!s.can_reword)
                    .help("Rewrite the highlighted text in place")
                    .on_press(|s: &mut Bubble| s.send(Job::RewordFromBubble))
                    .build(k)
                    .key("reword"),
            );
    }
    bar.child(
        IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label("Close")
            .on_press(|s: &mut Bubble| s.send(Job::DismissBubble))
            .build(k)
            .key("close"),
    )
}

fn content(s: &Bubble, k: &Kit) -> El {
    match &s.status {
        Status::Reading { chars } => row()
            .gap(10.0)
            .center_y()
            .child(Spinner::new().size(14.0).build(k))
            .child(text(reading_label(*chars)).font(k.ty.ui).color(k.c.text_weak)),
        Status::Failed(message) => text(message.clone()).font(k.ty.ui).color(k.c.danger.fg).wrap(),
        Status::Streaming | Status::Done => {
            let mut lines = col().gap(6.0).w_full();
            for line in reply_lines(&s.text) {
                lines = lines.child(paragraph(k, line));
            }
            lines
        }
    }
}

fn reading_label(chars: usize) -> String {
    if chars == 0 { "Reading…".into() } else { format!("Reading {} characters…", group_digits(chars)) }
}

fn group_digits(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The reply's lines. A "Why:" or "Fix:" that a small model left mid-line
/// starts its own line, so it gets its muted lead.
fn reply_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut rest = line;
        while let Some(cut) = ["Why:", "Fix:"].iter().filter_map(|lead| rest.find(&format!(" {lead}"))).filter(|&i| i > 0).min() {
            out.push(&rest[..cut]);
            rest = &rest[cut + 1..];
        }
        out.push(rest);
    }
    out
}

/// One line of the reply: bullets get a hanging dot, "Why:" and "Fix:" a muted lead.
fn paragraph(k: &Kit, line: &str) -> El {
    let line = line.trim();
    if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("• ")) {
        return row()
            .gap(8.0)
            .w_full()
            .items_start()
            .child(el().size(4.0, 4.0).mt(9.0).radius(2.0).fill(k.c.text_weak))
            .child(text(item.to_owned()).font(k.ty.ui).color(k.c.text_strong).wrap().selectable(true).grow(1.0));
    }
    for lead in ["Why:", "Fix:"] {
        if let Some(rest) = line.strip_prefix(lead) {
            return row()
                .gap(6.0)
                .w_full()
                .items_start()
                .child(text(lead).font(k.ty.ui_medium).color(k.c.text_weak))
                .child(text(rest.trim().to_owned()).font(k.ty.ui).color(k.c.text_strong).wrap().selectable(true).grow(1.0));
        }
    }
    text(line.to_owned()).font(k.ty.ui).color(k.c.text_strong).wrap().selectable(true).w_full()
}

pub fn view(s: &Bubble, cx: &mut Cx<Bubble>) -> El {
    let k = rune_theme_opencode::kit(cx.system_dark());
    let body = col()
        .key("body")
        .w_full()
        .max_h(BODY_MAX_H)
        .px(14.0)
        .pb(14.0)
        .pt(2.0)
        .scroll(ScrollSpec { stick_bottom: matches!(s.status, Status::Streaming) })
        .child(content(s, k));
    let card = k.elevate(
        col()
            .key("card")
            .hit()
            .w_full()
            .radius(14.0)
            .clip_rounded(14.0)
            .fill(k.c.bg_base)
            .border(1.0, k.c.border_weak)
            .animate_layout()
            .child(header(s, k))
            .child(body),
        &k.elevation.overlay,
    );
    let stack = col().w_full().h_full().padding(INSET).hover_motion_within(Anim::INSTANT, Anim::INSTANT);
    if s.above { stack.child(spacer()).child(card) } else { stack.child(card).child(spacer()) }
}

#[cfg(test)]
mod tests {
    use super::{group_digits, reading_label};

    #[test]
    fn counts_read_like_numbers() {
        assert_eq!(group_digits(7), "7");
        assert_eq!(group_digits(1234), "1,234");
        assert_eq!(group_digits(1234567), "1,234,567");
        assert_eq!(reading_label(0), "Reading…");
    }
}

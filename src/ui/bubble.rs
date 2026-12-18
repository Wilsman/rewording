//! The bubble that explains highlighted text outside text boxes: a summary,
//! an answer, a definition, an explanation or a translation, streamed in as
//! the model writes it. A summary can be written again in another style or
//! turned into an answer, an answer can be looked up on the web, and any of
//! them can draft a reply to the text, in a choice of styles, and reroll it.
//! Read aloud speaks the highlighted text or the text in the box. Like the
//! pill, it never takes focus.

use std::sync::mpsc::Sender;

use rune::{Anim, Cursor, Cx, El, Icon, Phase, ScrollSpec, Tx, col, el, icon, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Spinner};

use crate::ai::{Insight, ReplyStyle, SummaryStyle};
use crate::engine::Job;
use crate::speech::{self, Speech};

/// The overlay's size in points; the card grows to its content inside it.
pub const SIZE: (f32, f32) = (440.0, 420.0);
pub const INSET: f32 = 10.0;
const BODY_MAX_H: f32 = 300.0;
/// The read bar's height, taken from the body so the card still fits.
const READ_BAR_H: f32 = 37.0;
/// How far the dice tips each way while a reply is drafting, in radians.
const SHAKE: f32 = 0.35;

static DICE: Icon = Icon {
    name: "rewording-dice",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="2.5" stroke="currentColor" fill="none"/><circle cx="5.6" cy="5.6" r="1.1" fill="currentColor"/><circle cx="8" cy="8" r="1.1" fill="currentColor"/><circle cx="10.4" cy="10.4" r="1.1" fill="currentColor"/>"#,
};

static SPEAKER: Icon = Icon {
    name: "rewording-speaker",
    view: 16.0,
    body: r#"<path d="M2.5 6.25H4.75L8 3.5V12.5L4.75 9.75H2.5Z" stroke="currentColor" stroke-linejoin="round" fill="none"/><path d="M10.25 6C11.35 7.1 11.35 8.9 10.25 10" stroke="currentColor" stroke-linecap="round" fill="none"/><path d="M12 4.25C14.1 6.35 14.1 9.65 12 11.75" stroke="currentColor" stroke-linecap="round" fill="none"/>"#,
};

static STOP: Icon = Icon {
    name: "rewording-stop",
    view: 16.0,
    body: r#"<rect x="4" y="4" width="8" height="8" rx="1.5" fill="currentColor"/>"#,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Reading { chars: usize },
    Streaming,
    Done,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadTarget {
    #[default]
    Original,
    Result,
}

pub struct Bubble {
    pub status: Status,
    pub insight: Option<Insight>,
    pub text: String,
    pub above: bool,
    pub copied: bool,
    /// Only text captured from a window can be reworded in place.
    pub can_reword: bool,
    /// The explanation, kept while a suggested reply shows, to go back to.
    pub summary: Option<(Option<Insight>, String)>,
    /// The style of the summary showing; each new bubble starts at Summary.
    pub summary_style: SummaryStyle,
    /// What the model opened the bubble with, kept once a chip replaces it.
    pub opened_with: Option<Insight>,
    /// The highlighted text, for a web search.
    pub source: String,
    /// Which text Read aloud speaks: the original highlight or the box below.
    pub read_target: ReadTarget,
    /// The last reply style picked; it sticks for later bubbles.
    pub style: ReplyStyle,
    /// While a reply drafts, which way the dice tips; the engine flips it.
    pub shake: Option<bool>,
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
            summary: None,
            summary_style: SummaryStyle::default(),
            opened_with: None,
            source: String::new(),
            read_target: ReadTarget::default(),
            style: ReplyStyle::default(),
            shake: None,
            jobs,
        }
    }

    fn send(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }

    fn replying(&self) -> bool {
        self.insight == Some(Insight::Reply)
    }

    fn answering(&self) -> bool {
        self.insight == Some(Insight::Answer)
    }

    /// What Read aloud speaks: either the box text or the original highlight
    /// (falling back to the completed translation when the source isn't English).
    fn spoken(&self) -> Option<&str> {
        if self.read_target == ReadTarget::Result {
            return (self.status == Status::Done && !self.text.trim().is_empty()).then_some(&self.text);
        }
        let (insight, text) = match &self.summary {
            Some((insight, text)) => (*insight, text),
            None => (self.insight, &self.text),
        };
        if self.opened_with.or(insight) != Some(Insight::Translation) {
            return Some(&self.source);
        }
        (self.summary.is_some() || self.status == Status::Done).then_some(text)
    }

    fn read_aloud(&mut self) {
        if speech::state().is_on() {
            speech::stop();
        } else if let Some(text) = self.spoken() {
            speech::speak(text.to_owned());
        }
    }

    /// Changes which text Read aloud speaks without starting it.
    fn select_read_target(&mut self, target: ReadTarget) {
        self.read_target = target;
    }

    /// Reads the chosen text; picking the one already reading stops it.
    fn pick_read_target(&mut self, target: ReadTarget) {
        let stop = self.read_target == target && speech::state().is_on();
        self.select_read_target(target);
        if stop {
            speech::stop();
        } else if let Some(text) = self.spoken() {
            speech::speak(text.to_owned());
        } else {
            speech::stop();
        }
    }

    fn draft_reply(&mut self, style: ReplyStyle, avoid: Option<String>) {
        if !self.replying() {
            self.summary = Some((self.insight, self.text.clone()));
        }
        self.style = style;
        self.send(Job::ReplyFromBubble { style, avoid });
    }

    /// A new reply in `style`; the style already showing rolls a different one.
    fn pick_style(&mut self, style: ReplyStyle) {
        let avoid = (style == self.style && matches!(self.status, Status::Done)).then(|| self.text.clone());
        self.draft_reply(style, avoid);
    }

    /// Writes the summary again in `style`. The style already showing does
    /// nothing, unless it failed and is being tried again.
    fn pick_summary(&mut self, style: SummaryStyle) {
        if style == self.summary_style && !self.answering() && !matches!(self.status, Status::Failed(_)) {
            return;
        }
        let from_answer = self.keep_opening() == Some(Insight::Answer);
        self.summary_style = style;
        self.send(Job::SummarizeFromBubble { style, from_answer });
    }

    /// Answers the question in the text. Does nothing while an answer shows,
    /// unless it failed and is being tried again.
    fn pick_answer(&mut self) {
        if self.answering() && !matches!(self.status, Status::Failed(_)) {
            return;
        }
        self.keep_opening();
        self.send(Job::AnswerFromBubble);
    }

    fn keep_opening(&mut self) -> Option<Insight> {
        self.opened_with = self.opened_with.or(self.insight);
        self.opened_with
    }

    fn back_to_summary(&mut self) {
        if let Some((insight, text)) = self.summary.take() {
            self.send(Job::StopBubbleStream);
            self.insight = insight;
            self.text = text;
            self.status = Status::Done;
            self.copied = false;
        }
    }
}

fn small_button(k: &Kit, label: &'static str, help: &'static str, key: &'static str, press: fn(&mut Bubble)) -> El {
    Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help(help)
        .on_press(press)
        .build(k)
        .key(key)
}

fn header(s: &Bubble, k: &Kit) -> El {
    let title = match (&s.status, s.insight) {
        (Status::Failed(_), Some(Insight::Reply)) => "Couldn't draft a reply",
        (Status::Failed(_), Some(Insight::Answer)) => "Couldn't answer that",
        (Status::Failed(_), _) => "Couldn't explain that",
        // It's from the model's memory, with nothing looked up.
        (_, Some(Insight::Answer)) => "Answer \u{b7} unverified",
        (_, Some(insight)) => insight.label(),
        _ => "Reading",
    };
    let mut bar = row()
        // Its buttons take their own presses; a press anywhere else drags.
        .on_drag(|_: &mut Bubble, drag, _| {
            if drag.phase == Phase::Down {
                crate::drag::start();
            }
        })
        .h(32.0)
        .pl(14.0)
        .pr(6.0)
        // An answer has the longest title and the most buttons; they only just fit.
        .gap(if s.answering() { 0.0 } else { 4.0 })
        .center_y()
        .child(text(title).font(k.ty.small_medium).color(k.c.text_weak))
        .child(spacer());
    let done = matches!(s.status, Status::Done);
    bar = bar.child(read_aloud(s, k));
    if s.replying() {
        let back = s.summary.as_ref().and_then(|(insight, _)| *insight).unwrap_or(Insight::Summary).label();
        bar = bar.child(
            Button::new(back)
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Back to what the text says")
                .on_press(Bubble::back_to_summary)
                .build(k)
                .key("back"),
        );
        bar = bar.child(dice(s, k));
    }
    if done {
        let copy = if s.copied { "Copied" } else { "Copy" };
        bar = bar.child(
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
        );
    }
    if done && s.answering() {
        bar = bar.child(
            Button::new("Search")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Search for the question in your browser")
                .on_press_tx(|s: &mut Bubble, tx: &mut Tx| {
                    if let Err(error) = tx.open_url(&crate::ai::search_url(&s.source)) {
                        eprintln!("rewording: web search: {error}");
                    }
                })
                .build(k)
                .key("search"),
        );
    }
    if done && !s.replying() {
        bar = bar
            .child(small_button(k, "Reply", "Suggest a reply to the highlighted message", "reply", |s| s.draft_reply(s.style, None)))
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

/// Speaks the chosen text (original highlight or the box below), or stops.
fn read_aloud(s: &Bubble, k: &Kit) -> El {
    let on = speech::state().is_on();
    let target_label = match s.read_target {
        ReadTarget::Original => "the highlighted text",
        ReadTarget::Result => "this text",
    };
    let help = match on {
        true => "Stop reading",
        false if speech::is_downloaded() => match s.read_target {
            ReadTarget::Original => "Read the highlighted text aloud",
            ReadTarget::Result => "Read this text aloud",
        },
        false => "Read aloud. The first time downloads a 65 MB voice.",
    };
    IconButton::new(if on { &STOP } else { &SPEAKER })
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .label(if on { "Stop reading".to_owned() } else { format!("Read {target_label} aloud") })
        .help(help)
        .disabled(!on && s.spoken().is_none())
        .on_press(Bubble::read_aloud)
        .build(k)
        .key("read-aloud")
}

/// Lets the user choose whether Read aloud speaks the original highlight or the
/// generated text shown above.
fn read_bar(s: &Bubble, k: &Kit) -> El {
    let result_label = s.insight.map_or("Result", Insight::label);
    let source_on = s.read_target == ReadTarget::Original;
    let result_on = s.read_target == ReadTarget::Result;
    row()
        .key("read-bar")
        .w_full()
        .px(14.0)
        .py(6.0)
        .gap(6.0)
        .center_y()
        .child(text("Read:").font(k.ty.small).color(k.c.text_faint))
        .child(
            chip(k, "read-original".into(), "Original", source_on)
                .help("Read the highlighted text aloud")
                .on_press(|s: &mut Bubble| s.pick_read_target(ReadTarget::Original)),
        )
        .child(
            chip(k, "read-result".into(), result_label, result_on)
                .help("Read the text in the box aloud")
                .on_press(|s: &mut Bubble| s.pick_read_target(ReadTarget::Result)),
        )
}

/// A line under the header while the voice downloads, or why it can't speak.
fn speech_note(k: &Kit) -> Option<El> {
    let (words, color) = match speech::state() {
        Speech::Downloading { percent } => (format!("Getting the voice, one time only… {percent}%"), k.c.text_weak),
        Speech::Failed(error) => (error, k.c.danger.fg),
        Speech::Off | Speech::Starting | Speech::Speaking => return None,
    };
    Some(row().key("speech-note").w_full().px(14.0).pb(6.0).child(text(words).font(k.ty.small).color(color).wrap()))
}

/// Rolls a different reply; it shakes while one is drafting.
fn dice(s: &Bubble, k: &Kit) -> El {
    let tilt = match s.shake {
        Some(true) => SHAKE,
        Some(false) => -SHAKE,
        None => 0.0,
    };
    row()
        .key("reroll")
        .role("button")
        .label("Reroll")
        .help("Suggest a different reply")
        .focusable(false)
        .size(28.0, 28.0)
        .center()
        .radius(k.radius.md)
        .hover(k.c.hover)
        .cursor(Cursor::Pointer)
        .child(icon(&DICE, 16.0).color(k.c.text_weak).rotate(tilt).rotate_motion(Anim::INSTANT))
        .on_press(|s: &mut Bubble| s.pick_style(s.style))
}

/// One style in a strip of chips like the pill's.
fn chip(k: &Kit, key: String, label: &'static str, current: bool) -> El {
    let chip = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(false)
        .h(24.0)
        .px(8.0)
        .center_y()
        .radius(k.radius.md)
        .cursor(Cursor::Pointer);
    let chip = if current { chip.fill(k.c.surface_raised_hover).checked(true) } else { chip.hover(k.c.hover) };
    chip.child(text(label).font(k.ty.small_medium).color(if current { k.c.text_strong } else { k.c.text_weak }))
}

fn strip(key: &'static str) -> El {
    row().key(key).gap(2.0).px(8.0).pb(4.0).center_y()
}

fn reply_styles(s: &Bubble, k: &Kit) -> El {
    strip("styles").children(ReplyStyle::ALL.map(|style| {
        chip(k, format!("style-{}", style.label()), style.label(), style == s.style).on_press(move |s: &mut Bubble| s.pick_style(style))
    }))
}

fn summary_styles(s: &Bubble, k: &Kit) -> El {
    let answering = s.answering();
    strip("summary-styles")
        .children(SummaryStyle::ALL.map(|style| {
            chip(k, format!("summary-{}", style.label()), style.label(), !answering && style == s.summary_style)
                .on_press(move |s: &mut Bubble| s.pick_summary(style))
        }))
        .child(chip(k, "summary-Answer".into(), "Answer", answering).on_press(Bubble::pick_answer))
}

fn content(s: &Bubble, k: &Kit) -> El {
    match &s.status {
        Status::Reading { chars } => row()
            .gap(10.0)
            .center_y()
            .child(Spinner::new().size(14.0).build(k))
            .child(
                text(if s.insight == Some(Insight::Reply) { "Drafting a reply…".into() } else { reading_label(*chars) })
                    .font(k.ty.ui)
                    .color(k.c.text_weak),
            ),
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

/// Starts of lines that get a muted lead.
const LEADS: [&str; 3] = ["Why:", "Fix:", "Tip:"];

/// The reply's lines. A "Why:", "Fix:" or "Tip:" that a small model left mid-line
/// starts its own line, so it gets its muted lead.
fn reply_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut rest = line;
        while let Some(cut) = LEADS.iter().filter_map(|lead| rest.find(&format!(" {lead}"))).filter(|&i| i > 0).min() {
            out.push(&rest[..cut]);
            rest = &rest[cut + 1..];
        }
        out.push(rest);
    }
    out
}

/// One line of the reply: bullets get a hanging dot, and [`LEADS`] a muted one.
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
    for lead in LEADS {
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
    // A translation's original may not be English, the only language the voice
    // speaks, so its Read aloud already falls back to the translation.
    let read_bar_shown = s.status == Status::Done
        && !s.text.trim().is_empty()
        && s.insight != Some(Insight::Translation);
    let body = col()
        .key("body")
        .w_full()
        .max_h(if read_bar_shown { BODY_MAX_H - READ_BAR_H } else { BODY_MAX_H })
        .px(14.0)
        .pb(14.0)
        .pt(2.0)
        .scroll(ScrollSpec { stick_bottom: matches!(s.status, Status::Streaming) })
        .child(content(s, k));
    let mut top = col().w_full().child(header(s, k)).children(speech_note(k));
    match s.insight {
        Some(Insight::Reply) => top = top.child(reply_styles(s, k)),
        // Small models mix these up, so a wrong label mustn't hide the styles.
        Some(Insight::Summary | Insight::Explanation | Insight::Translation | Insight::Answer) => top = top.child(summary_styles(s, k)),
        Some(Insight::Definition) | None => {}
    }
    let footer = read_bar_shown.then(|| {
        col().w_full().child(el().h(1.0).w_full().fill(k.c.border_weak)).child(read_bar(s, k))
    });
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
            .child(top)
            .child(body)
            .children(footer),
        &k.elevation.overlay,
    );
    let stack = col().w_full().h_full().padding(INSET).hover_motion_within(Anim::INSTANT, Anim::INSTANT);
    if s.above { stack.child(spacer()).child(card) } else { stack.child(card).child(spacer()) }
}

#[cfg(test)]
mod tests {
    use super::{Bubble, ReadTarget, Status, group_digits, reading_label};
    use crate::ai::{Insight, SummaryStyle};
    use crate::engine::Job;

    #[test]
    fn the_summary_style_showing_is_only_asked_for_again_after_it_failed() {
        let (jobs, sent) = std::sync::mpsc::channel();
        let mut bubble = Bubble::new(Some(jobs));
        bubble.status = Status::Done;
        bubble.pick_summary(SummaryStyle::Standard);
        assert!(sent.try_recv().is_err());
        bubble.pick_summary(SummaryStyle::Todos);
        assert!(matches!(sent.try_recv(), Ok(Job::SummarizeFromBubble { style: SummaryStyle::Todos, .. })));
        bubble.status = Status::Failed("offline".into());
        bubble.pick_summary(SummaryStyle::Todos);
        assert!(matches!(sent.try_recv(), Ok(Job::SummarizeFromBubble { style: SummaryStyle::Todos, .. })));
    }

    #[test]
    fn standard_leads_back_from_an_answer() {
        // Opened with a summary: Standard asks for the same again. Opened with an
        // answer: that would only answer again, so it asks for a summary.
        for (opened, summarized) in [(Insight::Summary, false), (Insight::Answer, true)] {
            let (jobs, sent) = std::sync::mpsc::channel();
            let mut bubble = Bubble::new(Some(jobs));
            bubble.status = Status::Done;
            bubble.insight = Some(opened);
            bubble.pick_answer();
            assert_eq!(matches!(sent.try_recv(), Ok(Job::AnswerFromBubble)), opened != Insight::Answer);
            for _ in 0..2 {
                bubble.insight = Some(Insight::Answer);
                bubble.pick_summary(SummaryStyle::Standard);
                assert!(matches!(sent.try_recv(), Ok(Job::SummarizeFromBubble { from_answer, .. }) if from_answer == summarized));
                bubble.insight = Some(Insight::Summary);
                bubble.pick_answer();
                assert!(matches!(sent.try_recv(), Ok(Job::AnswerFromBubble)));
            }
        }
    }

    #[test]
    fn reading_aloud_speaks_the_highlighted_text_or_its_translation() {
        let mut bubble = Bubble::new(None);
        bubble.source = "Guten Tag".into();
        // Before the model has said what the text is.
        assert_eq!(bubble.spoken(), Some("Guten Tag"));
        bubble.insight = Some(Insight::Summary);
        bubble.text = "A greeting.".into();
        bubble.status = Status::Done;
        assert_eq!(bubble.spoken(), Some("Guten Tag"));
        bubble.insight = Some(Insight::Translation);
        bubble.text = "Good day".into();
        bubble.status = Status::Streaming;
        assert_eq!(bubble.spoken(), None);
        bubble.status = Status::Done;
        assert_eq!(bubble.spoken(), Some("Good day"));
        // A reply to it may be in German, so the translation is still what's read.
        bubble.draft_reply(Default::default(), None);
        bubble.insight = Some(Insight::Reply);
        bubble.text = "Danke!".into();
        assert_eq!(bubble.spoken(), Some("Good day"));
    }

    #[test]
    fn reading_aloud_can_speak_the_box_text_instead_of_the_original() {
        let mut bubble = Bubble::new(None);
        bubble.source = "Full original paragraph.".into();
        bubble.insight = Some(Insight::Summary);
        bubble.text = "Short summary.".into();
        bubble.status = Status::Streaming;
        bubble.select_read_target(ReadTarget::Result);
        assert_eq!(bubble.spoken(), None);
        bubble.status = Status::Done;
        assert_eq!(bubble.spoken(), Some("Short summary."));
        bubble.select_read_target(ReadTarget::Original);
        assert_eq!(bubble.spoken(), Some("Full original paragraph."));
        assert_eq!(SummaryStyle::Standard.label(), "Summary");
    }

    #[test]
    fn counts_read_like_numbers() {
        assert_eq!(group_digits(7), "7");
        assert_eq!(group_digits(1234), "1,234");
        assert_eq!(group_digits(1234567), "1,234,567");
        assert_eq!(reading_label(0), "Reading…");
    }
}

//! The pipeline: copy the selection, ask the model, paste the result, and keep
//! the popups in step. It runs on one worker thread, fed by `Job`s from the
//! hotkey, the popups and the tray, so the UI thread never waits on Win32
//! input, the clipboard or the network.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rune::{DisplayTarget, OverlayHandle, OverlayPlacement};

use crate::ai::{self, RewriteRequest};
use crate::automation::{self, ScreenPoint, UserActivity};
use crate::local;
use crate::models::{Engine, Mode, OutputFormat, Settings, Venue};
use crate::screen::{self, Placement, PxRect};
use crate::speech;
use crate::targets;
use crate::ui::bubble::{self, Bubble};
use crate::ui::pill::{self, Phase, Pill};
use crate::ui::settings::SettingsUi;
use crate::voice;

/// A version the switcher can put in place of the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Choice {
    Mode(Mode),
    Original,
}

/// A try in the playground (in Settings or the first-run tour). The shortcut
/// works in Rewording's own window only there, and the playground says which
/// part was used, since its sample paragraph is read-only text, not a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Practice {
    Reword,
    Swap,
    Explain,
}

pub enum Job {
    /// The hotkey fired over `target` (the foreground window then).
    /// `practice` is set for a press in the playground.
    Hotkey { target: Option<String>, practice: Option<Practice> },
    Swap(Choice),
    RewordFromBubble,
    /// Write the bubble's summary again in another style. Standard goes back to
    /// the kind of help the bubble opened with, unless that was an answer
    /// (`from_answer`): then it's a summary.
    SummarizeFromBubble { style: ai::SummaryStyle, from_answer: bool },
    /// Answer the question in the bubble's text.
    AnswerFromBubble,
    /// Swap the bubble's explanation for a suggested reply to the same text.
    /// `avoid` is the suggestion being rerolled.
    ReplyFromBubble { style: ai::ReplyStyle, avoid: Option<String> },
    /// Back from a suggested reply to the explanation; stops a reply mid-stream.
    StopBubbleStream,
    DismissBubble,
    DismissPill,
}

/// Set while a run owns the clipboard and keyboard; the hotkey is ignored meanwhile.
pub static BUSY: AtomicBool = AtomicBool::new(false);
/// Esc while busy: a local rewrite stops at the next token, an online one's answer is dropped.
pub static CANCELLED: AtomicBool = AtomicBool::new(false);
/// Set while Rewording sends its own keys, so the watcher doesn't take them for typing.
static SENDING: AtomicBool = AtomicBool::new(false);

const POLL: Duration = Duration::from_millis(10);
const COPY_TIMEOUT: Duration = Duration::from_millis(900);
const PASTE_SETTLE: Duration = Duration::from_millis(150);
const ACCESSIBILITY_WARMUP: Duration = Duration::from_millis(200);
const PILL_IDLE: Duration = Duration::from_secs(12);
const MESSAGE_IDLE: Duration = Duration::from_secs(5);

/// The last reword, kept so the switcher can swap in another version.
struct Session {
    target: Option<String>,
    original: String,
    /// The text sitting in the target now, which a swap has to reselect.
    current: String,
    choice: Choice,
    /// Started in the playground, so a swap counts as practice too.
    practice: bool,
    format: OutputFormat,
    venue: Venue,
    cache: HashMap<Choice, String>,
}

/// What the watcher thread needs to dismiss a popup.
#[derive(Clone, Copy)]
struct Shown {
    rect: PxRect,
    since: Instant,
    /// Hide after this long without the pointer over it.
    idle: Option<Duration>,
}

#[derive(Default)]
struct Popups {
    pill: Option<(Shown, Option<isize>)>,
}

#[derive(Clone)]
pub struct Shared {
    pub settings: Arc<Mutex<Settings>>,
    pub pill: OverlayHandle<Pill>,
    pub bubble: OverlayHandle<Bubble>,
    pub jobs: Sender<Job>,
    /// Ticks off what the playground has been used for.
    pub window: rune::AppHandle<SettingsUi>,
}

impl Shared {
    fn practiced(&self, practice: Practice) {
        self.window.update(move |s, _| s.practiced(practice));
    }
}

pub fn settings(shared: &Shared) -> Settings {
    shared.settings.lock().unwrap_or_else(|poison| poison.into_inner()).clone()
}

pub fn start(shared: Shared, jobs: Receiver<Job>) {
    let popups = Arc::new(Mutex::new(Popups::default()));
    let watcher = (shared.clone(), popups.clone());
    thread::Builder::new().name("rewording-watch".into()).spawn(move || watch(watcher.0, watcher.1)).ok();
    thread::Builder::new()
        .name("rewording-worker".into())
        .spawn(move || {
            let mut worker = Worker { shared, popups, session: None, bubble_source: None, generation: Arc::default() };
            for job in jobs {
                worker.handle(job);
            }
        })
        .ok();
}

/// What the model is asked to write into the bubble.
enum Ask {
    /// The kind of help that fits, chosen by the model.
    Explain,
    /// A summary in a style picked from the bubble.
    Summary(ai::SummaryStyle),
    /// An answer to the question in the text, asked for from the bubble.
    Answer,
    /// A suggested reply; `avoid` is the suggestion being rerolled.
    Reply { style: ai::ReplyStyle, avoid: Option<String> },
}

impl Ask {
    /// The kind of help and body in a (possibly partial) model reply.
    fn read<'a>(&self, raw: &'a str) -> (Option<ai::Insight>, &'a str) {
        match self {
            Self::Explain => ai::split_insight(raw),
            // No tag is asked for, but a small model may still write one.
            Self::Summary(_) => (Some(ai::Insight::Summary), ai::split_insight(raw).1),
            Self::Answer => (Some(ai::Insight::Answer), ai::answer_body(raw)),
            Self::Reply { .. } => (Some(ai::Insight::Reply), raw),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Explain => "explain",
            Self::Summary(_) => "summary",
            Self::Answer => "answer",
            Self::Reply { .. } => "reply",
        }
    }
}

/// What the bubble is about.
#[derive(Clone)]
struct Source {
    target: Option<String>,
    text: String,
    /// The window's title, a hint at what a question is about.
    window: Option<String>,
}

struct Worker {
    shared: Shared,
    popups: Arc<Mutex<Popups>>,
    session: Option<Session>,
    /// What the bubble is explaining, kept to ask about it again or reword it.
    bubble_source: Option<Source>,
    /// Bumped for each bubble, so a stale stream can't write into a newer one.
    generation: Arc<AtomicU64>,
}

fn handle_value(handle: &Option<String>) -> Option<isize> {
    handle.as_deref().and_then(|h| h.parse().ok())
}

impl Worker {
    fn handle(&mut self, job: Job) {
        match job {
            Job::Hotkey { target, practice } => {
                BUSY.store(true, Ordering::Release);
                self.hotkey(target, practice);
                BUSY.store(false, Ordering::Release);
            }
            Job::Swap(choice) => {
                BUSY.store(true, Ordering::Release);
                self.swap(choice);
                BUSY.store(false, Ordering::Release);
            }
            Job::RewordFromBubble => {
                if let Some(Source { target, text, .. }) = self.bubble_source.clone() {
                    BUSY.store(true, Ordering::Release);
                    let snapshot = automation::save_clipboard().ok();
                    // The bubble outlives clicks and typing, so the highlight may
                    // be gone, and pasting would land somewhere else.
                    let highlighted = automation::is_foreground_window(target.as_deref())
                        && copy_selection(target.as_deref()).is_ok_and(|now| same_text(&now, &text));
                    if let Some(snapshot) = &snapshot {
                        let _ = automation::restore_clipboard(snapshot);
                    }
                    if highlighted {
                        self.hide_bubble();
                        self.reword(target, text, None, snapshot, false);
                    } else {
                        self.fail_near(None, None, "Highlight the text again and press the shortcut to reword it.".into());
                    }
                    BUSY.store(false, Ordering::Release);
                }
            }
            Job::SummarizeFromBubble { style: ai::SummaryStyle::Standard, from_answer: false } => {
                self.ask_again(ai::Insight::Summary, Ask::Explain)
            }
            Job::SummarizeFromBubble { style, .. } => self.ask_again(ai::Insight::Summary, Ask::Summary(style)),
            Job::AnswerFromBubble => self.ask_again(ai::Insight::Answer, Ask::Answer),
            Job::ReplyFromBubble { style, avoid } => self.ask_again(ai::Insight::Reply, Ask::Reply { style, avoid }),
            Job::StopBubbleStream => {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
            Job::DismissBubble => self.hide_bubble(),
            Job::DismissPill => self.hide_pill(),
        }
    }

    // -- popups ------------------------------------------------------------

    fn show_pill(&self, at: Placement, phase: Phase, idle: Option<Duration>, target: &Option<String>) {
        let above = at.above;
        self.shared.pill.update(move |pill, _| {
            pill.phase = phase;
            pill.above = above;
        });
        place(&self.shared.pill, at, pill::SIZE, pill::INSET);
        self.shared.pill.show();
        self.popups.lock().unwrap().pill = Some((Shown { rect: at.px, since: Instant::now(), idle }, handle_value(target)));
    }

    fn set_pill(&self, phase: Phase, idle: Option<Duration>) {
        self.shared.pill.update(move |pill, _| pill.phase = phase);
        if let Some((shown, _)) = &mut self.popups.lock().unwrap().pill {
            shown.since = Instant::now();
            shown.idle = idle;
        }
    }

    fn hide_pill(&mut self) {
        self.session = None;
        self.popups.lock().unwrap().pill = None;
        self.shared.pill.hide();
    }

    fn hide_bubble(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        // Its Stop button goes with it.
        speech::stop();
        self.shared.bubble.hide();
    }

    fn pill_message(&mut self, at: Option<Placement>, text: String, error: bool) {
        if error {
            eprintln!("rewording: error: {text}");
        }
        let phase = Phase::Message { text, error };
        match at {
            Some(at) => self.show_pill(at, phase, Some(MESSAGE_IDLE), &None),
            None => self.set_pill(phase, Some(MESSAGE_IDLE)),
        }
        self.session = None;
    }

    // -- the hotkey --------------------------------------------------------

    fn hotkey(&mut self, target: Option<String>, practice: Option<Practice>) {
        if practice.is_none() && automation::is_own_window(target.as_deref()) {
            return;
        }
        self.hide_pill();
        self.hide_bubble();
        let settings = settings(&self.shared);
        let blocker = match settings.engine {
            Engine::Local => local::status().blocker(),
            Engine::OpenRouter if settings.api_key.trim().is_empty() => {
                Some("Add your OpenRouter API key in Settings (tray icon) first.".into())
            }
            Engine::OpenRouter => None,
        };
        if let Some(blocker) = blocker {
            let anchor = automation::capture_text_anchor(target.as_deref()).unwrap_or(ScreenPoint { x: 200, y: 200 });
            let at = screen::place(None, anchor, pill::SIZE, 4.0, true);
            self.pill_message(Some(at), blocker, true);
            return;
        }
        if settings.engine == Engine::OpenRouter {
            // Opens the TLS connection while the selection is copied.
            let key = settings.api_key.clone();
            thread::spawn(move || ai::warm(&key));
        }

        if wait_for_release().is_err() {
            return;
        }
        let editable = match practice {
            Some(practice) => practice == Practice::Reword,
            None => !settings.summarize_outside_inputs || accepts_text(target.as_deref()),
        };
        let anchor = automation::capture_text_anchor(target.as_deref());
        let top = automation::capture_selection_top(target.as_deref());
        let snapshot = match automation::save_clipboard() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.fail_near(anchor, top, error);
                return;
            }
        };
        let started = Instant::now();
        let text = match copy_selection(target.as_deref()) {
            Ok(text) => text,
            Err(error) => {
                let _ = automation::restore_clipboard(&snapshot);
                self.fail_near(anchor, top, error);
                return;
            }
        };
        eprintln!("rewording: copied {} chars in {} ms (editable: {editable})", text.chars().count(), started.elapsed().as_millis());
        if editable {
            self.reword(target, text, top, Some(snapshot), practice.is_some());
        } else {
            let _ = automation::restore_clipboard(&snapshot);
            self.explain(target, text, anchor, top, practice.is_some());
        }
    }

    fn fail_near(&mut self, anchor: Option<ScreenPoint>, top: Option<ScreenPoint>, error: String) {
        let anchor = anchor.or_else(automation::cursor_position).unwrap_or(ScreenPoint { x: 200, y: 200 });
        let at = screen::place(top, anchor, pill::SIZE, 4.0, true);
        self.pill_message(Some(at), error, true);
    }

    // -- rewording ---------------------------------------------------------

    fn reword(
        &mut self,
        target: Option<String>,
        text: String,
        top: Option<ScreenPoint>,
        snapshot: Option<automation::ClipboardSnapshot>,
        practice: bool,
    ) {
        let settings = settings(&self.shared);
        let mode = settings.default_mode;
        let anchor = automation::capture_text_anchor(target.as_deref())
            .or_else(automation::cursor_position)
            .unwrap_or(ScreenPoint { x: 200, y: 200 });
        let at = screen::place(top, anchor, pill::SIZE, 4.0, true);
        self.show_pill(at, Phase::Working(mode.working().into()), None, &target);

        let app = automation::target_app(target.as_deref());
        let format = targets::output_format_for(&app.exe, &app.title);
        let venue = targets::venue_for(&app.exe, &app.title);
        let started = Instant::now();
        CANCELLED.store(false, Ordering::Release);
        let result = ai::rewrite(&RewriteRequest {
            engine: settings.engine,
            api_key: &settings.api_key,
            model: &settings.model,
            mode,
            custom_prompt: &settings.custom_prompt,
            text: &text,
            format,
            venue,
            avoid: None,
            voice: own_voice(&settings, mode, &text),
        })
        .and_then(|output| {
            if CANCELLED.swap(false, Ordering::AcqRel) {
                return Err(String::new());
            }
            paste(target.as_deref(), &output).map(|pasted| (output, pasted))
        });

        eprintln!("rewording: {:?} via {} ({format:?}, {venue:?}) took {} ms, ok: {}", mode, engine_name(&settings), started.elapsed().as_millis(), result.is_ok());
        // A result that couldn't be pasted stays on the clipboard for the user.
        let pasted = matches!(result, Ok((_, true)));
        if let Some(snapshot) = &snapshot
            && ((settings.restore_clipboard && pasted) || result.is_err())
        {
            let _ = automation::restore_clipboard(snapshot);
        }
        match result {
            Err(cancelled) if cancelled.is_empty() => self.hide_pill(),
            Ok((_, false)) => self.pill_message(
                None,
                "You switched windows, so the result is on your clipboard instead.".into(),
                false,
            ),
            Ok((output, true)) => {
                if settings.learn_voice && mode == Mode::Rewrite && !practice {
                    voice::observe(&text, &output);
                }
                let choice = Choice::Mode(mode);
                let mut cache = HashMap::new();
                cache.insert(choice, output.clone());
                cache.insert(Choice::Original, text.clone());
                self.session = Some(Session { target, original: text, current: output, choice, format, venue, cache, practice });
                if practice {
                    self.shared.practiced(Practice::Reword);
                }
                if settings.show_switcher {
                    self.set_pill(Phase::Ready { current: choice, pending: None }, Some(PILL_IDLE));
                } else {
                    self.hide_pill();
                }
            }
            Err(error) => self.pill_message(None, error, true),
        }
    }

    fn swap(&mut self, choice: Choice) {
        let Some(session) = self.session.as_mut() else { return };
        // Picking the mode already showing asks for another rewrite in it.
        let reroll = session.choice == choice;
        if reroll && choice == Choice::Original {
            return;
        }
        let from = session.choice;
        CANCELLED.store(false, Ordering::Release);
        self.shared.pill.update(move |pill, _| pill.phase = Phase::Ready { current: from, pending: Some(choice) });
        let settings = settings(&self.shared);
        let cached = if reroll { None } else { session.cache.get(&choice) };
        let replacement = match (cached, choice) {
            (Some(text), _) => Ok(text.clone()),
            (None, Choice::Original) => Ok(session.original.clone()),
            (None, Choice::Mode(mode)) => ai::rewrite(&RewriteRequest {
                engine: settings.engine,
                api_key: &settings.api_key,
                model: &settings.model,
                mode,
                custom_prompt: &settings.custom_prompt,
                text: &session.original,
                format: session.format,
                venue: session.venue,
                avoid: reroll.then_some(session.current.as_str()),
                voice: own_voice(&settings, mode, &session.original),
            }),
        };
        let replacement = match replacement {
            Ok(text) => text,
            // Cancelled with Esc; the pill is already gone.
            Err(error) if error.is_empty() => return,
            Err(error) => {
                self.pill_message(None, error, true);
                return;
            }
        };
        if settings.learn_voice && choice == Choice::Mode(Mode::Rewrite) && !session.practice {
            voice::observe(&session.original, &replacement);
        }
        session.cache.insert(choice, replacement.clone());
        // The pill may have been dismissed while the model worked.
        if self.popups.lock().unwrap().pill.is_none() {
            self.session = None;
            return;
        }
        let session = self.session.as_mut().expect("checked above");
        match replace_pasted(session.target.as_deref(), &session.current, &replacement, settings.restore_clipboard) {
            Ok(true) => {
                session.current = replacement;
                session.choice = choice;
                if session.practice {
                    self.shared.practiced(Practice::Swap);
                }
                self.set_pill(Phase::Ready { current: choice, pending: None }, Some(PILL_IDLE));
            }
            Ok(false) => self.pill_message(
                None,
                "The text moved, so the new version is on your clipboard instead.".into(),
                false,
            ),
            Err(error) => self.pill_message(None, error, true),
        }
    }

    // -- explaining --------------------------------------------------------

    fn explain(&mut self, target: Option<String>, text: String, anchor: Option<ScreenPoint>, top: Option<ScreenPoint>, practice: bool) {
        let anchor = anchor.or_else(automation::cursor_position).unwrap_or(ScreenPoint { x: 200, y: 200 });
        let at = screen::place(top, anchor, bubble::SIZE, 2.0, false);
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let chars = text.chars().count();
        let above = at.above;
        // The playground's paragraph is read-only, so there is nothing to reword.
        let can_reword = target.is_some() && !practice;
        // Rewording's own title says nothing about the text.
        let app = automation::target_app(target.as_deref());
        let window = if practice { None } else { targets::subject_hint(&app.exe, &app.title) };
        let source = Source { target: target.clone(), text: text.clone(), window };
        self.shared.bubble.update(move |b, _| {
            b.status = bubble::Status::Reading { chars };
            b.insight = None;
            b.text.clear();
            b.above = above;
            b.copied = false;
            b.can_reword = can_reword;
            b.summary = None;
            b.summary_style = ai::SummaryStyle::default();
            b.opened_with = None;
            b.source = text;
            b.read_target = bubble::ReadTarget::default();
        });
        place(&self.shared.bubble, at, bubble::SIZE, bubble::INSET);
        self.shared.bubble.show();
        self.bubble_source = Some(source.clone());
        speech::prepare();
        self.stream_bubble(generation, source, Ask::Explain, practice);
    }

    /// Replaces what the bubble shows with the model's answer to `ask` about the same text.
    fn ask_again(&self, insight: ai::Insight, ask: Ask) {
        let Some(source) = self.bubble_source.clone() else { return };
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let chars = source.text.chars().count();
        self.shared.bubble.update(move |b, _| {
            b.status = bubble::Status::Reading { chars };
            b.insight = Some(insight);
            b.text.clear();
            b.copied = false;
        });
        self.stream_bubble(generation, source, ask, false);
    }

    /// Streams the model's answer to `ask` about `source` into the bubble until
    /// a newer `generation` takes over.
    fn stream_bubble(&self, generation: u64, source: Source, ask: Ask, practice: bool) {
        let Source { text, window, .. } = source;
        let settings = settings(&self.shared);
        let overlay = self.shared.bubble.clone();
        let live = self.generation.clone();
        let shared = self.shared.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let replying = matches!(ask, Ask::Reply { .. });
        if replying {
            shake_dice(self.shared.bubble.clone(), self.generation.clone(), generation, finished.clone());
        }
        thread::spawn(move || {
            let current = |live: &AtomicU64| live.load(Ordering::Acquire) == generation;
            let mut last_push = Instant::now() - Duration::from_secs(1);
            let started = Instant::now();
            let mut first: Option<u128> = None;
            let on_text = |so_far: &str| {
                first.get_or_insert_with(|| started.elapsed().as_millis());
                // A dismissed or replaced bubble stops the model.
                if !current(&live) {
                    return false;
                }
                // About 30 updates a second is plenty for reading along.
                if last_push.elapsed() < Duration::from_millis(33) {
                    return true;
                }
                last_push = Instant::now();
                let (insight, body) = ask.read(so_far);
                if insight.is_none() {
                    return true;
                }
                let body = ai::clean_output(body, OutputFormat::PlainText);
                overlay.update(move |b, _| {
                    // Gone back to the explanation while this reply streamed.
                    if replying && b.insight != Some(ai::Insight::Reply) {
                        return;
                    }
                    b.insight = insight;
                    b.text = body;
                    b.status = bubble::Status::Streaming;
                });
                true
            };
            let result = match &ask {
                Ask::Explain => ai::explain(settings.engine, &settings.api_key, &settings.model, &text, window.as_deref(), on_text),
                Ask::Summary(style) => ai::summarize(settings.engine, &settings.api_key, &settings.model, &text, *style, on_text),
                Ask::Answer => ai::answer(settings.engine, &settings.api_key, &settings.model, &text, window.as_deref(), on_text),
                Ask::Reply { style, avoid } => {
                    ai::suggest_reply(settings.engine, &settings.api_key, &settings.model, &text, *style, avoid.as_deref(), on_text)
                }
            };
            eprintln!(
                "rewording: {} via {} first text at {:?} ms, done in {} ms, ok: {}",
                ask.name(),
                engine_name(&settings),
                first,
                started.elapsed().as_millis(),
                result.is_ok()
            );
            finished.store(true, Ordering::Release);
            if let Err(error) = &result {
                eprintln!("rewording: error: {error}");
            }
            if !current(&live) {
                return;
            }
            match result {
                Ok(text) => {
                    if practice {
                        shared.practiced(Practice::Explain);
                    }
                    let (insight, body) = ask.read(&text);
                    let body = body.to_owned();
                    overlay.update(move |b, _| {
                        if replying && b.insight != Some(ai::Insight::Reply) {
                            return;
                        }
                        b.insight = insight.or(Some(ai::Insight::Summary));
                        b.text = body;
                        b.status = bubble::Status::Done;
                        b.shake = None;
                    });
                }
                Err(error) => overlay.update(move |b, _| {
                    if !replying || b.insight == Some(ai::Insight::Reply) {
                        b.status = bubble::Status::Failed(error);
                        b.shake = None;
                    }
                }),
            }
        });
    }
}

/// Rocks the bubble's dice until the reply for `generation` is finished or replaced.
fn shake_dice(overlay: OverlayHandle<Bubble>, live: Arc<AtomicU64>, generation: u64, finished: Arc<AtomicBool>) {
    thread::spawn(move || {
        let mut tip = true;
        while live.load(Ordering::Acquire) == generation && !finished.load(Ordering::Acquire) {
            overlay.update(move |b, _| b.shake = Some(tip));
            tip = !tip;
            thread::sleep(Duration::from_millis(90));
        }
        // A newer reply's own shaker takes over from here.
        overlay.update(|b, _| {
            let drafting = b.insight == Some(ai::Insight::Reply) && matches!(b.status, bubble::Status::Reading { .. } | bubble::Status::Streaming);
            if !drafting {
                b.shake = None;
            }
        });
    });
}

/// The writer's own words to keep, for the actions that should still sound like
/// them. Friendlier, Professional and the rest change the tone on purpose, and
/// told to keep words, the on-device model hardly shortens anything.
fn own_voice(settings: &Settings, mode: Mode, text: &str) -> Option<String> {
    (settings.learn_voice && matches!(mode, Mode::Rewrite | Mode::Expand)).then(|| voice::rule(text)).flatten()
}

fn engine_name(settings: &Settings) -> &str {
    match settings.engine {
        Engine::Local => local::MODEL.name,
        Engine::OpenRouter => &settings.model,
    }
}

fn place<T>(overlay: &OverlayHandle<T>, at: Placement, size: (f32, f32), inset: f32) {
    overlay.set_display(DisplayTarget::Primary);
    overlay.set_placement(Some(OverlayPlacement::Rect {
        x: at.x - inset,
        y: at.y - inset,
        width: size.0,
        height: size.1,
    }));
}

// -- Win32 steps ---------------------------------------------------------

fn wait_for_release() -> Result<(), ()> {
    let start = Instant::now();
    while automation::shortcut_modifiers_are_pressed() {
        if start.elapsed() > Duration::from_secs(3) {
            return Err(());
        }
        thread::sleep(POLL);
    }
    Ok(())
}

/// Asks whether the focused control takes typed text. Chromium and Electron
/// build their accessibility tree on the first query, so a "no" from them is
/// asked once more.
fn accepts_text(target: Option<&str>) -> bool {
    if automation::focus_accepts_text_input(target) {
        return true;
    }
    if !automation::target_app(target).is_chromium {
        return false;
    }
    thread::sleep(ACCESSIBILITY_WARMUP);
    automation::focus_accepts_text_input(target)
}

fn focus(target: Option<&str>) {
    if !automation::is_foreground_window(target) {
        automation::focus_window(target);
        thread::sleep(Duration::from_millis(60));
    }
}

/// Copies the selection and returns it, polling the clipboard instead of
/// waiting a fixed time.
fn copy_selection(target: Option<&str>) -> Result<String, String> {
    focus(target);
    let before = automation::clipboard_sequence_number();
    automation::send_copy_shortcut()?;
    let start = Instant::now();
    while start.elapsed() < COPY_TIMEOUT {
        thread::sleep(POLL);
        if automation::clipboard_sequence_number() != before {
            // The app may write several formats; give it a beat to finish.
            thread::sleep(Duration::from_millis(15));
            let text = automation::read_clipboard_text().unwrap_or_default();
            if !text.trim().is_empty() {
                return Ok(text);
            }
        }
    }
    Err("Highlight some text first, then press the shortcut.".into())
}

/// Pastes `text` into `target`, but only while it's still the window in front:
/// after a slow reply the user may be typing somewhere else, and a paste there
/// would land in the wrong place. Returns false when it left the text on the
/// clipboard instead. It never pulls the old window back to the front.
fn paste(target: Option<&str>, text: &str) -> Result<bool, String> {
    automation::write_clipboard_text(text)?;
    if target.is_some() && !automation::is_foreground_window(target) {
        return Ok(false);
    }
    SENDING.store(true, Ordering::Release);
    let sent = automation::send_paste_shortcut();
    thread::sleep(PASTE_SETTLE);
    SENDING.store(false, Ordering::Release);
    sent.map(|()| true)
}

fn same_text(a: &str, b: &str) -> bool {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    squash(a) == squash(b)
}

/// In the playground the text box is Rewording's own window, and clicking the
/// pill can bring another of its windows to the front. Brings the text box's
/// window back in that case only; a different app in front still means the
/// user moved on.
fn refocus_own(target: Option<&str>) -> bool {
    let front = automation::capture_foreground_window_handle();
    if !automation::is_own_window(target) || !automation::is_own_window(front.as_deref()) {
        return false;
    }
    let back = automation::focus_window(target);
    eprintln!("rewording: swap: brought the playground back from window {front:?}: {back}");
    back
}

/// Reselects `pasted` (the caret sits at its end), checks the selection really
/// is that text, and only then pastes `replacement` over it. Returns false when
/// the text moved; the replacement is then left on the clipboard.
fn replace_pasted(target: Option<&str>, pasted: &str, replacement: &str, restore: bool) -> Result<bool, String> {
    if target.is_some() && !automation::is_foreground_window(target) && !refocus_own(target) {
        let front = automation::capture_foreground_window_handle();
        eprintln!(
            "rewording: swap skipped: wanted window {target:?} in front, found {front:?} (ours: {})",
            automation::is_own_window(front.as_deref())
        );
        automation::write_clipboard_text(replacement)?;
        return Ok(false);
    }
    let snapshot = automation::save_clipboard()?;
    SENDING.store(true, Ordering::Release);
    let outcome = (|| {
        automation::select_left(automation::caret_steps(pasted))?;
        // The window can still be working through the Shift+Left presses, so
        // copy again with longer waits until the selection settles (~0.7 s at most).
        let mut selected = String::new();
        for wait in [40, 60, 80, 120, 160, 240] {
            thread::sleep(Duration::from_millis(wait));
            selected = copy_selection(target).unwrap_or_default();
            if same_text(&selected, pasted) {
                break;
            }
        }
        if !same_text(&selected, pasted) {
            // Counts only in release; debug builds also show where they differ.
            eprintln!(
                "rewording: swap reselect mismatch: wanted {} chars ({} steps), got {} chars",
                pasted.chars().count(),
                automation::caret_steps(pasted),
                selected.chars().count()
            );
            #[cfg(debug_assertions)]
            eprintln!("rewording:   wanted {pasted:?}\nrewording:   got    {selected:?}");
            automation::collapse_selection_right()?;
            automation::write_clipboard_text(replacement)?;
            return Ok(false);
        }
        automation::write_clipboard_text(replacement)?;
        automation::send_paste_shortcut()?;
        thread::sleep(PASTE_SETTLE);
        Ok(true)
    })();
    SENDING.store(false, Ordering::Release);
    if restore && matches!(outcome, Ok(true)) {
        let _ = automation::restore_clipboard(&snapshot);
    }
    outcome
}

// -- dismissal -------------------------------------------------------------

/// Hides the pill once the user moves on: Esc, a click elsewhere, typing,
/// another window in front, or a while without the pointer. The bubble stays
/// until its close button, so it can be read or listened to meanwhile.
fn watch(shared: Shared, popups: Arc<Mutex<Popups>>) {
    let jobs = shared.jobs;
    let mut quiet_until = Instant::now();
    // Keys already down before a popup showed don't count as typing until
    // they're let go, so a key another app left stuck down can't close it.
    let mut held_before: Vec<u16> = Vec::new();
    loop {
        let pill = popups.lock().unwrap().pill;
        if pill.is_none() {
            held_before = automation::held_keys();
            thread::sleep(Duration::from_millis(80));
            continue;
        }
        thread::sleep(Duration::from_millis(20));
        let held_now = automation::held_keys();
        held_before.retain(|key| held_now.contains(key));
        if SENDING.load(Ordering::Acquire) {
            quiet_until = Instant::now() + Duration::from_millis(250);
            continue;
        }
        if BUSY.load(Ordering::Acquire) {
            if automation::current_user_activity(&held_before) == UserActivity::Escape && !CANCELLED.swap(true, Ordering::AcqRel) {
                // A local model stops; an online request's answer is dropped.
                popups.lock().unwrap().pill = None;
                shared.pill.hide();
            }
            quiet_until = Instant::now() + Duration::from_millis(250);
            continue;
        }
        if Instant::now() < quiet_until {
            continue;
        }
        let activity = automation::current_user_activity(&held_before);
        let foreground = automation::capture_foreground_window_handle();
        let foreground_value = handle_value(&foreground);
        let own_foreground = automation::is_own_window(foreground.as_deref());
        let pointer = automation::cursor_position();
        let dismiss = |popup: Option<(Shown, Option<isize>)>| -> bool {
            let Some((shown, target)) = popup else { return false };
            let over = pointer.is_some_and(|p| shown.rect.contains(p));
            let age = shown.since.elapsed().as_millis();
            match activity {
                UserActivity::Escape => {
                    eprintln!("rewording: dismiss after {age} ms: escape");
                    return true;
                }
                UserActivity::MouseDown(point) if !shown.rect.contains(point) => {
                    eprintln!("rewording: dismiss after {age} ms: click outside at {point:?}");
                    return true;
                }
                UserActivity::Typing => {
                    eprintln!("rewording: dismiss after {age} ms: typing");
                    return true;
                }
                _ => {}
            }
            if target.is_some() && foreground_value != target && !own_foreground {
                eprintln!("rewording: dismiss after {age} ms: foreground {foreground_value:?} is not target {target:?}");
                return true;
            }
            let idle = shown.idle.is_some_and(|idle| !over && shown.since.elapsed() > idle);
            if idle {
                eprintln!("rewording: dismiss after {age} ms: idle");
            }
            idle
        };
        if dismiss(pill) {
            popups.lock().unwrap().pill = None;
            let _ = jobs.send(Job::DismissPill);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::same_text;

    #[test]
    fn selections_compare_like_editors_return_them() {
        assert!(same_text("a\r\nb  c", "a\nb c"));
        assert!(!same_text("a b", "a c"));
    }
}

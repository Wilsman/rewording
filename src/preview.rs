//! Fixture scenes for each view, rendered headless with Rune's `--snap`, so
//! the UI can be checked in light and dark without the tray, hotkey or network.

use std::sync::{Arc, Mutex};

use rune::{App, AppSpec};

use crate::ai::Insight;
use crate::engine::Choice;
use crate::local::{self, Status as ModelStatus};
use crate::models::{Engine, Mode, Settings};
use crate::ui::bubble::{self, Bubble, Status};
use crate::ui::pill::{self, Phase, Pill};
use crate::engine::Practice;
use crate::speech::{self, Speech};
use crate::ui::settings::{self, SettingsUi};
use crate::ui::tour::Step;

const PILL_SCENES: &[(&str, fn(&mut Pill))] = &[
    ("working", |p| p.phase = Phase::Working("Rewriting".into())),
    ("ready", |p| p.phase = Phase::Ready { current: Choice::Mode(Mode::Rewrite), pending: None }),
    ("swapping", |p| p.phase = Phase::Ready { current: Choice::Mode(Mode::Rewrite), pending: Some(Choice::Mode(Mode::Concise)) }),
    ("error", |p| p.phase = Phase::Message { text: "OpenRouter rejected the API key. Check it in Settings.".into(), error: true }),
];

const SUMMARY: &str = "The council approved the new bike lanes on Main Street, starting construction in March.\n- Budget is $2.4M, funded by the state transport grant\n- Parking drops from 120 to 86 spaces\n- Work finishes by September";

const BUBBLE_SCENES: &[(&str, fn(&mut Bubble))] = &[
    ("reading", |b| b.status = Status::Reading { chars: 4821 }),
    ("summary", |b| {
        b.status = Status::Done;
        b.insight = Some(Insight::Summary);
        b.text = SUMMARY.into();
    }),
    ("explanation", |b| {
        b.status = Status::Done;
        b.insight = Some(Insight::Explanation);
        b.text = "The code called map on a value that was undefined.\nFix: Give the list a default of [] before App renders it.".into();
    }),
    ("answer", |b| {
        b.status = Status::Done;
        b.insight = Some(Insight::Answer);
        b.text = "B. Canberra\nWhy: It was purpose-built as the capital in 1913 as a compromise between Sydney and Melbourne.".into();
    }),
    ("answer-tip", |b| {
        b.copied = true;
        b.status = Status::Done;
        b.insight = Some(Insight::Answer);
        b.text = "That depends on which game it is.\nTip: Start with the faction whose early tasks unlock the gear you use most.".into();
    }),
    ("reply", |b| {
        b.status = Status::Done;
        b.insight = Some(Insight::Reply);
        b.summary = Some((Some(Insight::Summary), SUMMARY.into()));
        b.text = "Thanks for the update. Glad the bike lanes got approved; I'll plan around the March start. Do you know yet which blocks lose parking first?".into();
    }),
    ("speaking", |b| {
        speech::preview(Speech::Speaking);
        b.status = Status::Done;
        b.insight = Some(Insight::Summary);
        b.text = SUMMARY.into();
    }),
    ("voice-downloading", |b| {
        speech::preview(Speech::Downloading { percent: 42 });
        b.status = Status::Done;
        b.insight = Some(Insight::Summary);
        b.text = SUMMARY.into();
    }),
    ("voice-failed", |b| {
        speech::preview(Speech::Failed("Couldn't get the voice. Couldn't download the model: connection timed out".into()));
        b.status = Status::Done;
        b.insight = Some(Insight::Answer);
        b.text = "B. Canberra".into();
    }),
    ("error", |b| b.status = Status::Failed("Couldn't reach OpenRouter: connection timed out.".into())),
];

const SETTINGS_SCENES: &[(&str, fn(&mut SettingsUi))] = &[
    ("default", |_| local::set_status(ModelStatus::Ready)),
    ("downloading", |_| local::set_status(ModelStatus::Downloading { done: 1_320_000_000, total: local::MODEL.size })),
    ("missing", |_| local::set_status(ModelStatus::Missing)),
    ("unloaded", |s| {
        local::set_status(ModelStatus::Unloaded);
        s.unload_idle_minutes = 15;
    }),
    ("failed", |_| local::set_status(ModelStatus::Failed("Not enough free space for the model: it needs 3.1 GB and C:\\Users\\you\\AppData\\Local\\Rewording\\models has 1.2 GB.".into()))),
    ("openrouter", |s| {
        s.engine = Engine::OpenRouter;
        s.pane = settings::Pane::Model;
    }),
    ("model", |s| {
        local::set_status(ModelStatus::Ready);
        crate::stats::preview();
        s.pane = settings::Pane::Model;
    }),
    ("model-empty", |s| {
        local::set_status(ModelStatus::Ready);
        crate::stats::preview_empty();
        s.pane = settings::Pane::Model;
    }),
    ("playground", |s| {
        local::set_status(ModelStatus::Ready);
        s.pane = settings::Pane::Playground;
        s.practiced(Practice::Reword);
    }),
    ("voice", |s| {
        local::set_status(ModelStatus::Ready);
        crate::voice::preview(&["cheers", "class", "fussed", "loads", "minted", "proper", "reckon", "tbf", "tbh"]);
        s.learn_voice = true;
    }),
    ("voice-empty", |s| {
        local::set_status(ModelStatus::Ready);
        crate::voice::preview(&[]);
        s.learn_voice = true;
    }),
    ("tour-welcome", |s| s.tour = Some(Step::Welcome)),
    ("tour-setup", |s| {
        local::set_status(ModelStatus::Downloading { done: 1_320_000_000, total: local::MODEL.size });
        s.tour = Some(Step::Setup);
    }),
    ("tour-try", |s| {
        local::set_status(ModelStatus::Ready);
        s.tour = Some(Step::Try);
        s.practiced(Practice::Reword);
    }),
    ("tour-try-waiting", |s| {
        local::set_status(ModelStatus::Downloading { done: 1_320_000_000, total: local::MODEL.size });
        s.tour = Some(Step::Try);
    }),
    ("tour-done", |s| s.tour = Some(Step::Done)),
    ("update-ready", |_| {
        let notes = crate::updater::Notes {
            url: "https://github.com/Wilsman/rewording/releases/tag/v0.3.1".into(),
            items: vec![
                "The bubble now stays open when you click away, scroll, type or switch windows.".into(),
                "Esc no longer closes the bubble.".into(),
                "Reword asks you to highlight the text again if it's gone.".into(),
                "A fourth change that stays hidden.".into(),
            ],
        };
        crate::updater::preview(crate::updater::Status::Ready { version: "0.3.1".into() }, Some(notes))
    }),
    ("update-restarting", |_| crate::updater::preview(crate::updater::Status::Restarting { version: "0.3.1".into() }, None)),
    ("update-downloading", |_| {
        crate::updater::preview(crate::updater::Status::Downloading { version: "0.3.1".into(), done: 9_400_000, total: 25_500_000 }, None)
    }),
];

fn kit_spec<S>(title: &'static str, size: (f32, f32), init: fn() -> S, view: fn(&S, &mut rune::Cx<S>) -> rune::El) -> AppSpec<S> {
    AppSpec {
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        min_size: Some((0.0, 0.0)),
        ..AppSpec::new(title, size, init, view)
    }
}

pub fn run(which: &str, args: Vec<String>) {
    match which {
        "pill" => App::new(AppSpec { scenes: PILL_SCENES, ..kit_spec("Pill", pill::SIZE, || Pill::new(None), pill::view) }).args(args).run(),
        "bubble" => App::new(AppSpec {
            scenes: BUBBLE_SCENES,
            ..kit_spec("Bubble", bubble::SIZE, || Bubble::new(None), bubble::view)
        })
        .args(args)
        .run(),
        _ => App::new(AppSpec {
            scenes: SETTINGS_SCENES,
            ..kit_spec("Rewording", settings::SIZE, || {
                let saved = Settings { api_key: "sk-or-v1-example".into(), model: "openrouter/free".into(), onboarded: true, ..Settings::default() };
                SettingsUi::new(Arc::new(Mutex::new(saved)), None, None)
            }, settings::view)
        })
        .args(args)
        .run(),
    }
}

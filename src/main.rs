//! Rewording: highlight text anywhere on Windows and press one shortcut. In a
//! text box it's rewritten in place; anywhere else a bubble explains it.
//!
//! The UI is Rune (a native GPU UI, no web view): a settings window that stays
//! hidden in the tray, and two overlays (the pill and the bubble) that never
//! take focus from the app holding the text.
//!
//! `rewording --preview pill|bubble|settings -- <rune args>` renders a view with
//! fixture scenes, e.g. `-- --snap pill.png --scene ready`, without the tray,
//! hotkey or worker.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
#[cfg(windows)]
mod automation;
#[cfg(target_os = "macos")]
#[path = "automation_macos.rs"]
mod automation;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "automation_stub.rs"]
mod automation;
mod drag;
mod engine;
mod local;
mod models;
mod preview;
mod screen;
mod speech;
mod stats;
mod store;
mod targets;
mod tray;
mod ui;
mod updater;
mod voice;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use rune::{Align, App, AppSpec, OverlayInput, OverlayOptions, OverlaySpec, ScreenEdge};

use crate::engine::Shared;
use crate::models::Engine;
use crate::ui::bubble::{self, Bubble};
use crate::ui::pill::{self, Pill};
use crate::ui::settings::{self, SettingsUi};

/// A popup that never takes focus. It's placed next to the text each time it shows.
fn popup<T: 'static>(name: &'static str, size: (f32, f32), view: fn(&T, &mut rune::Cx<T>) -> rune::El) -> rune::ConfiguredOverlay<T> {
    OverlaySpec { name, size, edge: ScreenEdge::Top, margin: 0.0, align: Align::Center, inset: 0.0, interactive: true, view }.options(
        OverlayOptions {
            // Only the pill or card takes clicks; the clear margin around it passes them through.
            input: OverlayInput::Regions,
            prewarm: true,
            ..Default::default()
        },
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--preview") {
        preview::run(args.get(2).map(String::as_str).unwrap_or("settings"), args.iter().skip(3).filter(|a| *a != "--").cloned().collect());
        return;
    }
    if args.get(1).map(String::as_str) == Some("--key-limits") {
        println!("{}", ai::key_limits(&store::load().api_key));
        return;
    }
    if args.get(1).map(String::as_str) == Some("--bench") {
        bench(args.get(2).cloned());
        return;
    }
    if args.get(1).map(String::as_str) == Some("--local-bench") {
        local_bench();
        return;
    }
    // A downloaded update installing itself over the copy that just quit.
    if args.get(1).map(String::as_str) == Some(updater::INSTALL_UPDATE) {
        updater::finish_install(&args);
        return;
    }
    if !rune::single_instance("dev.rewording.native") {
        return;
    }

    let shared_settings = Arc::new(Mutex::new(store::load()));
    let (jobs, job_queue) = mpsc::channel();

    let spec = AppSpec {
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        poll: Some(settings::poll),
        min_size: Some((640.0, 460.0)),
        ..AppSpec::new("Rewording", settings::SIZE, || unreachable!("built by App::init"), settings::view)
    };
    let mut app = App::new(spec)
        .windowless()
        // Like Hex: quitting with an update waiting installs it for the next launch.
        .on_quit(|_, _| updater::install_on_quit());
    let window = app.handle();

    let pill = app.overlay(popup("Rewording", pill::SIZE, pill::view), Pill::new(Some(jobs.clone())));
    let bubble = app.overlay(popup("Rewording explanation", bubble::SIZE, bubble::view), Bubble::new(Some(jobs.clone())));

    // The bubble's Read aloud button follows the voice: downloading, reading, done.
    let redraw = Mutex::new(bubble.clone());
    speech::on_change(move || redraw.lock().unwrap_or_else(|p| p.into_inner()).update(|_, _| {}));

    engine::start(Shared { settings: shared_settings.clone(), pill, bubble, jobs: jobs.clone(), window: window.clone() }, job_queue);

    let (init_settings, me, init_jobs) = (shared_settings.clone(), window.clone(), jobs.clone());
    app = app.init(move || SettingsUi::new(init_settings, Some(me), Some(init_jobs)));
    window.update(|s, _| s.register_startup_hotkey());

    // Settings shows the model's download and load progress.
    let redraw = Mutex::new(window.clone());
    local::on_change(move || {
        redraw.lock().unwrap_or_else(|p| p.into_inner()).update(|_, _| {});
        // The tray offers to free the model only while it's loaded.
        tray::refresh_model();
    });
    let has_tray = tray::install(&shared_settings, window.clone());
    let redraw = Mutex::new(window.clone());
    let quitter = Mutex::new(window.clone());
    updater::start(
        move || {
            redraw.lock().unwrap_or_else(|p| p.into_inner()).update(|_, _| {});
            tray::refresh_updates();
        },
        move || quitter.lock().unwrap_or_else(|p| p.into_inner()).quit(),
    );
    let saved = shared_settings.lock().unwrap().clone();
    local::set_unload_after(saved.unload_after());
    let needs_setup = match saved.engine {
        Engine::Local => {
            // Like Hex: the model downloads on first launch, then loads from disk.
            let first_run = !local::is_downloaded();
            local::start(true);
            first_run
        }
        Engine::OpenRouter => saved.api_key.trim().is_empty(),
    };
    // Settings opens on every launch, including the restart after an update,
    // except a start at login, which stays in the tray. A first run opens on
    // the tour (like Hex), even at login.
    store::add_login_arg();
    let at_login = args.iter().any(|arg| arg == store::LOGIN_ARG);
    if !at_login || !has_tray || needs_setup || !saved.onboarded {
        window.open();
    }
    app.run();
}

/// `rewording --bench [model]`: times a short rewrite with the saved key,
/// with and without the speed hints. Prints timings only, never the key.
fn bench(model: Option<String>) {
    let saved = store::load();
    let model = model.unwrap_or(saved.model.clone());
    let text = "hey so i was thinking we shoud maybe move the meeting to thursday becuase alot of people cant make it on monday";
    for plain in [false, true, false, true] {
        ai::PLAIN_REQUESTS.store(plain, std::sync::atomic::Ordering::Relaxed);
        let started = std::time::Instant::now();
        let result = ai::rewrite(&ai::RewriteRequest {
            engine: Engine::OpenRouter,
            api_key: &saved.api_key,
            model: &model,
            mode: models::Mode::Rewrite,
            custom_prompt: "",
            text,
            format: models::OutputFormat::PlainText,
            venue: models::Venue::Chat,
            avoid: None,
            voice: None,
        });
        let outcome = match &result {
            Ok(output) => format!("ok, {} chars", output.chars().count()),
            Err(error) => format!("error: {error}"),
        };
        println!("{model} {:<6} {:>6} ms  {outcome}", if plain { "plain" } else { "hinted" }, started.elapsed().as_millis());
    }
    // A question with a window title takes two requests: one finds it is a question.
    ai::PLAIN_REQUESTS.store(false, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let question = "rivermoth: how do you beat the first boss?";
    let reply = ai::explain(Engine::OpenRouter, &saved.api_key, &model, question, Some("Elden Ring - Twitch"), |_| true);
    println!("{model} question {:>6} ms  {}", started.elapsed().as_millis(), reply.unwrap_or_else(|error| format!("error: {error}")));
    let passage = "The Treaty of Westphalia, signed in 1648, ended the Thirty Years' War and established the principle of state sovereignty, which became a cornerstone of modern international law.";
    for plain in [false, true, false, true] {
        ai::PLAIN_REQUESTS.store(plain, std::sync::atomic::Ordering::Relaxed);
        let started = std::time::Instant::now();
        let mut first = None;
        let result = ai::explain(Engine::OpenRouter, &saved.api_key, &model, passage, None, |_| {
            first.get_or_insert_with(|| started.elapsed().as_millis());
            true
        });
        let outcome = match &result {
            Ok(output) => format!("ok, {} chars", output.chars().count()),
            Err(error) => format!("error: {error}"),
        };
        println!(
            "{model} explain {:<6} first {:>6?} ms, done {:>6} ms  {outcome}",
            if plain { "plain" } else { "hinted" },
            first,
            started.elapsed().as_millis()
        );
    }
}

/// `rewording --local-bench`: loads the on-device model (downloading it if
/// needed) and times the real rewrite and explain paths on fixture text.
fn local_bench() {
    let started = std::time::Instant::now();
    local::start(true);
    loop {
        match local::status() {
            local::Status::Ready => break,
            local::Status::Failed(error) => return eprintln!("{error}"),
            _ => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    println!("ready in {} ms", started.elapsed().as_millis());
    let samples = [
        (models::Mode::Rewrite, models::Venue::Chat, "hey so i was thinking we shoud maybe move the meeting to thursday becuase alot of people cant make it on monday, @sam can u check https://cal.example.com/team"),
        (models::Mode::Professional, models::Venue::Email, "hi tom, the report is gonna be late again cuz the data from finance came in wrong, should have it by fri 3pm"),
        (models::Mode::Concise, models::Venue::Unknown, "I just wanted to reach out and let you know that I think it might be a good idea for us to possibly consider looking into whether we could maybe reduce the number of meetings we have each week."),
        (models::Mode::Friendlier, models::Venue::Chat, "Send me the file by 5. I need it."),
        (models::Mode::Rewrite, models::Venue::Document, "we need to do three things before launch first fix the login bug then update the pricing page and finally email the 40 beta users about the new plan"),
    ];
    for (mode, venue, text) in samples {
        let request = ai::RewriteRequest { engine: Engine::Local, api_key: "", model: "", mode, custom_prompt: "", text, format: models::OutputFormat::PlainText, venue, avoid: None, voice: None };
        let started = std::time::Instant::now();
        let reply = ai::rewrite(&request);
        println!("--- {} {} ms\n{}", mode.label(), started.elapsed().as_millis(), reply.unwrap_or_else(|e| e));
    }
    let passages = [
        "The Treaty of Westphalia, signed in 1648, ended the Thirty Years' War and established the principle of state sovereignty, which became a cornerstone of modern international law.",
        "The Treaty of Westphalia, signed in 1648, ended the Thirty Years' War and established the principle of state sovereignty, which became a cornerstone of modern international law. It recognised the independence of the Dutch Republic and the Swiss Confederation, and weakened the Holy Roman Emperor's authority over German princes.",
        "Which planet is known as the Red Planet? A. Venus B. Mars C. Jupiter D. Saturn",
        "idempotent",
        // Guide text: prose, so a summary rather than an explanation.
        "fire tools used to burn away fungus, clear blocked paths when you do not have a flamethrower.\nWhere to Find Thermal Igniters\nFire Equipment Cabinets: Check red wall boxes or cabinets near points of interest (POIs), including on the second floor behind the Reservoir tanks and on the staircase near the Burrows entrance.",
        "How to reset your router\nHold the button on the back for 10 seconds until the light blinks amber, then wait two minutes before you reconnect. Your Wi-Fi name and password go back to the ones on the sticker.",
        "git rebase --onto main feature~3 feature",
        "TypeError: Cannot read properties of undefined (reading 'map') at App.render (App.jsx:42)",
        "Die Sitzung wurde auf Donnerstag verschoben, weil viele am Montag nicht können.",
    ];
    for text in passages {
        let started = std::time::Instant::now();
        let mut first = None;
        let reply = ai::explain(Engine::Local, "", "", text, None, |_| {
            first.get_or_insert_with(|| started.elapsed().as_millis());
            true
        });
        println!("--- explain first {:?} ms, done {} ms\n{}", first, started.elapsed().as_millis(), reply.unwrap_or_else(|e| e));
    }
    // Which kind of help chat questions get, next to messages that only look like them.
    let kinds = [
        ("Answer", "rivermoth: im totally new to this, is there one faction I should do contracts for first?"),
        ("Answer", "whats the best starter pokemon in red and blue?"),
        ("Answer", "Kova_99: does anyone know how to get rid of rust on a cast iron pan"),
        ("Answer", "Is it worth learning Rust in 2026 if I already know Go?"),
        ("Answer", "how many moons does mars have"),
        ("Answer", "10:14 mossy: why do you need to let steak rest before cutting it?"),
        ("Summary", "hey can you send me the Q3 deck before 4pm? also the door code changed to 4471, and dont forget to book the van for saturday"),
        ("Summary", "What makes a city livable? For the council it came down to trees: 4,000 were planted along 60 streets last year, and summer temperatures on those streets fell by 2 degrees."),
        ("Summary", "rivermoth: that last raid was brutal, we lost all three keys and had to run back from the dam"),
        ("Summary", "The survey asked 1,200 residents whether they would pay more for night buses. 64% said yes, and the first routes start in May."),
        ("Definition", "faction reputation"),
        ("Summary", "Sam: did you get my email?"),
        ("Answer", "are you free for a call at 3?"),
        ("Answer", "mossy: what time are you live tomorrow?"),
        ("Translation", "Können wir das Treffen auf Freitag verschieben?"),
    ];
    for (wanted, text) in kinds {
        let reply = ai::explain(Engine::Local, "", "", text, None, |_| true).unwrap_or_else(|e| e);
        let (kind, body) = ai::split_insight(&reply);
        let got = kind.map_or("none", ai::Insight::label);
        println!("--- kind {} wanted {wanted}, got {got}: {text}\n{body}", if got == wanted { "ok" } else { "WRONG" });
    }
    // The right option with its own letter, both found to be a question and asked for.
    let quizzes = [
        ("B", "Which planet is known as the Red Planet? A. Venus B. Mars C. Jupiter D. Saturn"),
        ("B", "What year did the Berlin Wall fall? A) 1987 B) 1989 C) 1991"),
        ("C", "What's the capital of Australia?\nA. Sydney\nB. Melbourne\nC. Canberra\nD. Perth"),
        ("D", "Which gas do plants take in for photosynthesis? a) oxygen b) nitrogen c) helium d) carbon dioxide"),
        ("A", "Who wrote Hamlet?\n(A) William Shakespeare\n(B) Charles Dickens\n(C) Jane Austen"),
    ];
    for (letter, text) in quizzes {
        let found = ai::explain(Engine::Local, "", "", text, None, |_| true).unwrap_or_else(|e| e);
        let asked = ai::answer(Engine::Local, "", "", text, Some("Quiz night - Twitch"), |_| true).unwrap_or_else(|e| e);
        for reply in [ai::split_insight(&found).1, ai::answer_body(&asked)] {
            let ok = reply.trim_start_matches('(').to_uppercase().starts_with(letter);
            println!("--- quiz {} wanted {letter}: {}", if ok { "ok" } else { "WRONG" }, reply.replace('\n', " / "));
        }
    }
    let questions = [
        (kinds[0].1, None),
        (kinds[0].1, Some("SomeStreamer - Twitch")),
        (kinds[0].1, Some("ARC Raiders: new player guide - Twitch")),
        (kinds[1].1, Some("r/pokemon")),
        (kinds[2].1, None),
        (kinds[3].1, Some("Elden Ring Wiki")),
        (kinds[4].1, Some("SomeStreamer - Twitch")),
        (kinds[6].1, None),
        (kinds[8].1, Some("SomeStreamer - Twitch")),
        (passages[2], None),
        ("when do we get the new patch?", Some("Discord | #general")),
        ("mossy: how do you beat the first boss?", Some("Elden Ring - Twitch")),
        ("is it bad to leave a laptop plugged in all the time", Some("SomeStreamer - Twitch")),
        ("what time are you live tomorrow?", Some("SomeStreamer - Twitch")),
        ("are you free for a call at 3?", None),
    ];
    for (text, window) in questions {
        let started = std::time::Instant::now();
        let reply = ai::answer(Engine::Local, "", "", text, window, |_| true).unwrap_or_else(|e| e);
        println!("--- answer {} ms, window {window:?}: {text}\n{reply}", started.elapsed().as_millis());
    }
    let meeting = "Notes from the launch sync. The beta has 412 users and crash-free sessions rose from 97.1% to 99.4% after the caching fix. Priya said the pricing page still shows the old $12 plan and will update it by Wednesday. Legal approved the new terms on Monday. Tom needs to email the 40 enterprise customers about the API rate limit, which drops from 1,000 to 600 requests a minute on 3 March. We agreed to skip the Android widget for this release because its OAuth token refresh is still flaky. Sam will book the retro once the launch date is confirmed.";
    let news = "The council approved the new bike lanes on Main Street on Tuesday by 7 votes to 2. The project costs $2.4M, paid for by the state transport grant, and parking drops from 120 to 86 spaces.";
    let message = "hey can you send me the Q3 deck before 4pm? also the door code changed to 4471, and dont forget to book the van for saturday";
    for text in [meeting, passages[1], news, message, passages[4], passages[6]] {
        for style in ai::SummaryStyle::ALL {
            let started = std::time::Instant::now();
            let reply = ai::summarize(Engine::Local, "", "", text, style, |_| true);
            println!("--- summary {} {} ms\n{}", style.label(), started.elapsed().as_millis(), reply.unwrap_or_else(|e| e));
        }
    }
    // Long selections: a cut explanation is fine; a rewrite must fail, never paste part.
    let report = |name: &str, started: std::time::Instant, result: Result<String, String>| {
        let shown = match result {
            Ok(text) => format!("ok, {} chars: {}", text.chars().count(), text.chars().take(160).collect::<String>().replace('\n', " / ")),
            Err(error) => format!("error: {error}"),
        };
        println!("--- {name} {} ms\n{shown}", started.elapsed().as_millis());
    };
    let section = |n: usize| format!("Item {n}: the council approved {n} new bus stops on route {n}, costing ${n},400 and opening in week {n}. ");
    let words_3000: String = (1..=200).map(section).collect();
    let words_12000: String = (1..=800).map(section).collect();
    let started = std::time::Instant::now();
    report("explain ~3,000 words", started, ai::explain(Engine::Local, "", "", &words_3000, None, |_| true));
    let started = std::time::Instant::now();
    report("explain over 8,192 tokens (cut)", started, ai::explain(Engine::Local, "", "", &words_12000, None, |_| true));
    fn long(mode: models::Mode, text: &str) -> ai::RewriteRequest<'_> {
        ai::RewriteRequest { engine: Engine::Local, api_key: "", model: "", mode, custom_prompt: "", text, format: models::OutputFormat::PlainText, venue: models::Venue::Unknown, avoid: None, voice: None }
    }
    let started = std::time::Instant::now();
    report("rewrite over 12,000 chars", started, ai::rewrite(&long(models::Mode::Rewrite, &words_12000)));
    let near_limit: String = words_3000.chars().take(3_900).collect();
    let started = std::time::Instant::now();
    report("Longer rewrite near the cap", started, ai::rewrite(&long(models::Mode::Expand, &near_limit)));
    // Stopping early: the bubble closing mid-reply.
    let started = std::time::Instant::now();
    let mut pieces = 0;
    let _ = ai::explain(Engine::Local, "", "", passages[0], None, |_| {
        pieces += 1;
        pieces < 3
    });
    println!("--- stopped after {pieces} pieces in {} ms", started.elapsed().as_millis());
}

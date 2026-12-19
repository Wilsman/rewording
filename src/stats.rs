//! A history of the on-device model's runs and loads, for the Model page's
//! charts. It's one JSON line per event in `Rewording\stats.jsonl` next to the
//! model, trimmed to the newest `KEEP` events. Only numbers are kept (counts
//! and timings): never what was highlighted or what the model wrote.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Events kept on disk and in memory.
const KEEP: usize = 2000;
/// Runs the speed chart shows.
pub const SPEED_BARS: usize = 30;
/// Days the activity chart shows.
pub const DAYS: usize = 14;
const DAY_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "lowercase")]
pub enum Entry {
    /// One reply: input and output tokens, the wait for the first word, and the writing time.
    Run { t: u64, prompt: u32, tokens: u32, first_ms: u32, gen_ms: u32 },
    /// The model going into graphics memory, at launch or after it was freed.
    Load { t: u64, ms: u32 },
}

static HISTORY: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();

fn path() -> Option<PathBuf> {
    crate::local::models_dir().and_then(|dir| dir.parent().map(|parent| parent.join("stats.jsonl")))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn history() -> &'static Mutex<Vec<Entry>> {
    HISTORY.get_or_init(|| {
        let mut entries: Vec<Entry> = path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|raw| raw.lines().filter_map(|line| serde_json::from_str(line).ok()).collect())
            .unwrap_or_default();
        if entries.len() > KEEP {
            entries.drain(..entries.len() - KEEP);
            rewrite(&entries);
        }
        Mutex::new(entries)
    })
}

fn rewrite(entries: &[Entry]) {
    let Some(path) = path() else { return };
    let lines: String = entries.iter().filter_map(|entry| serde_json::to_string(entry).ok()).map(|line| line + "\n").collect();
    let _ = std::fs::write(path, lines);
}

fn push(entry: Entry) {
    let mut entries = history().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(path) = path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let line = serde_json::to_string(&entry).unwrap_or_default();
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{line}");
        }
    }
    entries.push(entry);
    if entries.len() > KEEP + KEEP / 4 {
        let extra = entries.len() - KEEP;
        entries.drain(..extra);
        rewrite(&entries);
    }
}

pub fn record_run(prompt: usize, tokens: usize, first_ms: u128, gen_ms: u128) {
    if tokens == 0 {
        return;
    }
    let clamp = |ms: u128| ms.min(u32::MAX as u128) as u32;
    push(Entry::Run { t: now(), prompt: prompt as u32, tokens: tokens as u32, first_ms: clamp(first_ms), gen_ms: clamp(gen_ms) });
}

pub fn record_load(ms: u128) {
    push(Entry::Load { t: now(), ms: ms.min(u32::MAX as u128) as u32 });
}

/// Everything the Model page shows, worked out from the history.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub runs: usize,
    pub tokens: u64,
    /// Tokens a second over every run.
    pub speed: Option<f32>,
    /// The quickest run.
    pub best_speed: Option<f32>,
    /// The typical wait for the first word.
    pub first_ms: Option<u32>,
    /// The typical time to load the model.
    pub load_ms: Option<u32>,
    /// Tokens a second for the newest runs, oldest first.
    pub speeds: Vec<f32>,
    /// Runs in each of the last `DAYS` spans of 24 hours, the newest last.
    pub per_day: [u32; DAYS],
    pub last_day: u32,
    /// When the first run happened, in seconds since 1970.
    pub since: Option<u64>,
}

fn speed(tokens: u32, gen_ms: u32) -> f32 {
    tokens as f32 * 1000.0 / gen_ms.max(1) as f32
}

fn median(mut values: Vec<u32>) -> Option<u32> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

pub fn summary() -> Summary {
    summarize(&history().lock().unwrap_or_else(|p| p.into_inner()), now())
}

fn summarize(entries: &[Entry], now: u64) -> Summary {
    let mut summary = Summary::default();
    let (mut gen_ms_total, mut firsts, mut loads) = (0u64, Vec::new(), Vec::new());
    let mut speeds = Vec::new();
    for entry in entries {
        match *entry {
            Entry::Run { t, tokens, first_ms, gen_ms, .. } => {
                summary.runs += 1;
                summary.tokens += tokens as u64;
                gen_ms_total += gen_ms as u64;
                firsts.push(first_ms);
                // A one-token reply says nothing about speed.
                if tokens >= 4 {
                    speeds.push(speed(tokens, gen_ms));
                }
                summary.since = Some(summary.since.map_or(t, |since| since.min(t)));
                let ago = now.saturating_sub(t) / DAY_SECS;
                if (ago as usize) < DAYS {
                    summary.per_day[DAYS - 1 - ago as usize] += 1;
                }
            }
            Entry::Load { ms, .. } => loads.push(ms),
        }
    }
    summary.last_day = summary.per_day[DAYS - 1];
    summary.speed = (!speeds.is_empty()).then(|| summary.tokens as f32 * 1000.0 / gen_ms_total.max(1) as f32);
    summary.best_speed = speeds.iter().copied().reduce(f32::max);
    summary.first_ms = median(firsts);
    summary.load_ms = median(loads);
    let from = speeds.len().saturating_sub(SPEED_BARS);
    summary.speeds = speeds.split_off(from);
    summary
}

/// No history, for the preview scenes (the real file isn't touched).
pub fn preview_empty() {
    history().lock().unwrap_or_else(|p| p.into_inner()).clear();
}

/// Made-up history for the preview scenes.
pub fn preview() {
    let now = now();
    let mut entries = vec![Entry::Load { t: now.saturating_sub(9 * DAY_SECS), ms: 4120 }, Entry::Load { t: now.saturating_sub(DAY_SECS), ms: 1380 }];
    for i in 0..96u64 {
        let ago = (95 - i) * DAY_SECS * 13 / 96 + (i * 37 % 7) * 3600;
        let tokens = 20 + (i * 53 % 160) as u32;
        let rate = 150.0 + ((i * 29 % 40) as f32) - 10.0 + if i > 60 { 25.0 } else { 0.0 };
        entries.push(Entry::Run {
            t: now.saturating_sub(ago),
            prompt: 60 + (i * 41 % 400) as u32,
            tokens,
            first_ms: 70 + (i * 17 % 90) as u32,
            gen_ms: (tokens as f32 * 1000.0 / rate) as u32,
        });
    }
    *history().lock().unwrap_or_else(|p| p.into_inner()) = entries;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(t: u64, tokens: u32, gen_ms: u32) -> Entry {
        Entry::Run { t, prompt: 50, tokens, first_ms: 100, gen_ms }
    }

    #[test]
    fn summary_of_nothing_is_empty() {
        assert_eq!(summarize(&[], 1000), Summary::default());
    }

    #[test]
    fn summary_counts_speed_and_days() {
        let now = 100 * DAY_SECS;
        let entries = [
            Entry::Load { t: now - 5, ms: 2000 },
            run(now - 1, 100, 1000),
            run(now - 2 * DAY_SECS, 50, 1000),
            run(now - 30 * DAY_SECS, 10, 1000),
        ];
        let s = summarize(&entries, now);
        assert_eq!(s.runs, 3);
        assert_eq!(s.tokens, 160);
        assert_eq!(s.load_ms, Some(2000));
        assert_eq!(s.best_speed, Some(100.0));
        assert_eq!(s.speed.map(|v| v.round()), Some(53.0));
        assert_eq!(s.per_day[DAYS - 1], 1);
        assert_eq!(s.per_day[DAYS - 3], 1);
        assert_eq!(s.per_day.iter().sum::<u32>(), 2);
        assert_eq!(s.speeds.len(), 3);
    }

    #[test]
    fn speed_chart_keeps_the_newest_runs() {
        let entries: Vec<Entry> = (0..50).map(|i| run(1000 + i, 10 + i as u32, 1000)).collect();
        let s = summarize(&entries, 2000);
        assert_eq!(s.speeds.len(), SPEED_BARS);
        assert_eq!(s.speeds.last().copied(), Some(59.0));
    }
}

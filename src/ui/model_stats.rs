//! The Model page's story of the on-device model: a few numbers, two small
//! bar charts (speed per request, requests per day) and what it is. All of it
//! comes from `stats`, which keeps counts and timings only.

use rune::{El, TextStyle, col, el, row, spacer, text};
use rune_kit::Kit;

use crate::local::{self, Status};
use crate::stats::{self, DAYS, SPEED_BARS, Summary};
use crate::ui::settings::{card, section, setting};

const CHART_HEIGHT: f32 = 64.0;

/// "1,234" or "12.4k": counts that stay short.
fn count(n: u64) -> String {
    match n {
        0..=9_999 => {
            let digits = n.to_string();
            let mut grouped = String::new();
            for (i, c) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i) % 3 == 0 {
                    grouped.push(',');
                }
                grouped.push(c);
            }
            grouped
        }
        10_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn seconds(ms: u32) -> String {
    if ms < 1000 { format!("{ms} ms") } else { format!("{:.1} s", ms as f32 / 1000.0) }
}

fn ago(secs: u64) -> String {
    match secs / 86_400 {
        0 => "today".to_owned(),
        1 => "yesterday".to_owned(),
        days => format!("{days} days ago"),
    }
}

/// One headline number with its label and a line of context.
fn tile(k: &Kit, value: String, label: &str, note: String) -> El {
    let big = TextStyle { size: 22.0, line_height: 28.0, ..k.ty.ui_medium };
    col()
        .grow(1.0)
        .shrink()
        .gap(1.0)
        .child(text(label.to_owned()).font(k.ty.text_xsmall).color(k.c.text_weak))
        .child(text(value).font(big).color(k.c.text_strong))
        .child(text(note).font(k.ty.text_xsmall).color(k.c.text_weak))
}

/// Bars along a baseline. `None` is an empty slot, so a short history sits at
/// the right, the way it will fill up. The last slot is the strongest.
fn bars(k: &Kit, values: &[Option<f32>], tip: impl Fn(f32) -> String) -> El {
    let top = values.iter().flatten().copied().fold(0.0_f32, f32::max).max(f32::EPSILON);
    let newest = values.len().checked_sub(1);
    let mut chart = row().w_full().h(CHART_HEIGHT).gap(3.0).items_end();
    for (i, value) in values.iter().enumerate() {
        let bar = match value {
            Some(v) => {
                let strong = Some(i) == newest;
                el()
                    .w_full()
                    .h((v / top * CHART_HEIGHT).max(3.0))
                    .radius(2.0)
                    .fill(k.c.icon_accent)
                    .opacity(if strong { 1.0 } else { 0.45 })
                    .help(tip(*v))
                    .help_above()
            }
            None => el().w_full().h(3.0).radius(2.0).fill(k.c.border_weak),
        };
        chart = chart.child(col().grow(1.0).shrink().h_full().justify_end().child(bar));
    }
    chart
}

/// A titled chart: the headline on the right, the bars, and what each end means.
fn chart(k: &Kit, title: &str, headline: String, chart: El, from: &str, to: &str) -> El {
    col()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(text(title.to_owned()).font(k.ty.ui_medium).color(k.c.text_strong))
                .child(spacer())
                .child(text(headline).font(k.ty.text_xsmall).color(k.c.text_weak)),
        )
        .child(chart)
        .child(
            row()
                .w_full()
                .child(text(from.to_owned()).font(k.ty.text_xsmall).color(k.c.text_weak))
                .child(spacer())
                .child(text(to.to_owned()).font(k.ty.text_xsmall).color(k.c.text_weak)),
        )
}

fn about_value(k: &Kit, value: String) -> El {
    text(value).font(k.ty.text_small).color(k.c.text_weak)
}

fn memory_line(status: &Status) -> String {
    let gb = local::MODEL.size as f64 / 1e9;
    match status {
        Status::Ready => format!("{gb:.1} GB, loaded on your graphics card"),
        Status::Loading => "Loading…".to_owned(),
        Status::Unloaded => "Freed, loads again on your next request".to_owned(),
        _ => "Not loaded".to_owned(),
    }
}

/// The sections below the model card: numbers, history charts, and facts.
pub fn view(k: &Kit) -> Vec<El> {
    let s = stats::summary();
    let status = local::status();
    vec![numbers(k, &s), history(k, &s), about(k, &s, &status)]
}

fn numbers(k: &Kit, s: &Summary) -> El {
    let dash = || "–".to_owned();
    let tiles = row()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .child(tile(
            k,
            if s.runs == 0 { dash() } else { count(s.runs as u64) },
            "Requests",
            if s.runs == 0 { "None yet".to_owned() } else { format!("{} in the last 24 h", count(s.last_day as u64)) },
        ))
        .child(tile(
            k,
            s.speed.map_or_else(dash, |v| format!("{v:.0}")),
            "Tokens a second",
            s.best_speed.map_or("Not measured yet".to_owned(), |v| format!("Best {v:.0}")),
        ))
        .child(tile(
            k,
            s.first_ms.map_or_else(dash, seconds),
            "First word",
            if s.first_ms.is_some() { "Typical wait".to_owned() } else { "Not measured yet".to_owned() },
        ))
        .child(tile(
            k,
            if s.runs == 0 { dash() } else { count(s.tokens) },
            "Tokens written",
            if s.runs == 0 { String::new() } else { format!("About {} words", count(s.tokens * 3 / 4)) },
        ));
    section(k, "Performance", card(k, vec![tiles]))
}

fn history(k: &Kit, s: &Summary) -> El {
    if s.runs == 0 {
        let empty = col()
            .w_full()
            .px(16.0)
            .py(20.0)
            .child(text("Highlight some text and press your shortcut. Speed and activity show up here.".to_owned()).font(k.ty.text_xsmall).color(k.c.text_weak).wrap());
        return section(k, "History", card(k, vec![empty]));
    }
    let mut speeds: Vec<Option<f32>> = vec![None; SPEED_BARS.saturating_sub(s.speeds.len())];
    speeds.extend(s.speeds.iter().copied().map(Some));
    let speed_chart = chart(
        k,
        "Speed",
        s.speed.map_or(String::new(), |v| format!("{v:.0} tokens a second on average")),
        bars(k, &speeds, |v| format!("{v:.0} tokens a second")),
        &format!("{} requests ago", SPEED_BARS),
        "Latest",
    );
    // A day with nothing shows as an empty slot rather than a bar.
    let days: Vec<Option<f32>> = s.per_day.iter().map(|n| (*n > 0).then_some(*n as f32)).collect();
    let busiest = s.per_day.iter().copied().max().unwrap_or(0);
    let activity_chart = chart(
        k,
        "Activity",
        format!("Busiest day: {busiest}"),
        bars(k, &days, |v| format!("{} request{}", v as u32, if v as u32 == 1 { "" } else { "s" })),
        &format!("{DAYS} days ago"),
        "Last 24 h",
    );
    section(k, "History", card(k, vec![speed_chart, activity_chart]))
}

fn about(k: &Kit, s: &Summary, status: &Status) -> El {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut rows = vec![
        setting(k, "Model", None, about_value(k, format!("{}, 4-bit (Q4_K_M)", local::MODEL.name))),
        setting(k, "Memory", None, about_value(k, memory_line(status))),
        setting(
            k,
            "Reads up to",
            None,
            about_value(k, format!("{} tokens, about 6,000 words", count(local::MAX_INPUT_TOKENS as u64))),
        ),
        setting(k, "Licence", None, about_value(k, "Apache 2.0".to_owned())),
        setting(k, "Privacy", None, about_value(k, "Nothing you highlight leaves this PC".to_owned())),
    ];
    if let Some(ms) = s.load_ms {
        rows.insert(2, setting(k, "Load time", None, about_value(k, format!("{} to load, typically", seconds(ms)))));
    }
    if let Some(since) = s.since {
        rows.push(setting(k, "Tracking since", None, about_value(k, ago(now.saturating_sub(since)))));
    }
    section(k, "About", card(k, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_stay_short() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1234), "1,234");
        assert_eq!(count(12_345), "12.3k");
        assert_eq!(count(2_500_000), "2.5M");
    }

    #[test]
    fn times_read_naturally() {
        assert_eq!(seconds(120), "120 ms");
        assert_eq!(seconds(1500), "1.5 s");
    }
}

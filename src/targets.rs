//! Decisions that depend on which app the text is pasted into.

use crate::models::{OutputFormat, Venue};

/// Desktop apps whose message boxes render Markdown.
const MARKDOWN_APPS: [&str; 5] = ["discord.exe", "discordcanary.exe", "discordptb.exe", "slack.exe", "element.exe"];

const CHAT_APPS: [&str; 9] = [
    "discord.exe",
    "discordcanary.exe",
    "discordptb.exe",
    "slack.exe",
    "element.exe",
    "ms-teams.exe",
    "teams.exe",
    "telegram.exe",
    "whatsapp.exe",
];

const EMAIL_APPS: [&str; 3] = ["outlook.exe", "olk.exe", "thunderbird.exe"];

const DOCUMENT_APPS: [&str; 5] = ["winword.exe", "notion.exe", "obsidian.exe", "onenote.exe", "powerpnt.exe"];

const CODE_APPS: [&str; 6] = ["code.exe", "cursor.exe", "devenv.exe", "rider64.exe", "zed.exe", "windowsterminal.exe"];

const BROWSERS: [&str; 8] =
    ["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe", "zen.exe"];

fn title_has(title: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| title.contains(needle))
}

/// Browser tab titles of sites that render Markdown in their text boxes.
fn title_renders_markdown(title: &str) -> bool {
    title_has(title, &["github", "discord", "slack", "reddit"]) || title.contains(" r/")
}

/// Picks Markdown for apps and sites that render it, and plain text elsewhere
/// so asterisks never show up literally.
pub fn output_format_for(exe: &str, title: &str) -> OutputFormat {
    let exe = exe.to_ascii_lowercase();
    let title = title.to_lowercase();
    if MARKDOWN_APPS.contains(&exe.as_str()) || (BROWSERS.contains(&exe.as_str()) && title_renders_markdown(&title)) {
        OutputFormat::Markdown
    } else {
        OutputFormat::PlainText
    }
}

/// Where the text is being written, from the app and (in a browser) the tab title.
pub fn venue_for(exe: &str, title: &str) -> Venue {
    let exe = exe.to_ascii_lowercase();
    let title = title.to_lowercase();
    let exe = exe.as_str();
    if CHAT_APPS.contains(&exe) {
        return Venue::Chat;
    }
    if EMAIL_APPS.contains(&exe) {
        return Venue::Email;
    }
    if DOCUMENT_APPS.contains(&exe) {
        return Venue::Document;
    }
    if CODE_APPS.contains(&exe) {
        return Venue::Code;
    }
    if BROWSERS.contains(&exe) {
        if title_has(&title, &["gmail", "outlook", "inbox", "proton mail", "fastmail"]) {
            return Venue::Email;
        }
        if title_has(&title, &["discord", "slack", "whatsapp", "messenger", "telegram", "teams", " r/", "reddit", "x.com", "twitter"]) {
            return Venue::Chat;
        }
        if title_has(&title, &["google docs", "notion", "confluence", "word", "medium"]) {
            return Venue::Document;
        }
        if title_has(&title, &["github", "gitlab", "stack overflow"]) {
            return Venue::Code;
        }
    }
    Venue::Unknown
}

/// The window title as a hint at what a question is about ("Elden Ring - Wiki"),
/// without the browser's name. Email titles and any with an address in them are
/// left out: with OpenRouter the hint leaves this PC.
pub fn subject_hint(exe: &str, title: &str) -> Option<String> {
    const MAX_CHARS: usize = 120;
    if venue_for(exe, title) == Venue::Email || title.contains('@') {
        return None;
    }
    let mut title = title.trim();
    if BROWSERS.contains(&exe.to_ascii_lowercase().as_str())
        && let Some(cut) = [" - ", " \u{2014} "].iter().filter_map(|dash| title.rfind(dash)).max()
    {
        title = title[..cut].trim();
    }
    // Quotes would end the title early in the prompt it goes into.
    let hint: String = title.chars().filter(|c| !c.is_control() && *c != '"').take(MAX_CHARS).collect();
    (!hint.trim().is_empty()).then_some(hint)
}

#[cfg(test)]
mod tests {
    use super::{output_format_for, subject_hint, venue_for};
    use crate::models::OutputFormat::{Markdown, PlainText};
    use crate::models::Venue;

    #[test]
    fn chat_apps_get_markdown() {
        assert_eq!(output_format_for("Discord.exe", "#general"), Markdown);
        assert_eq!(output_format_for("slack.exe", "anything"), Markdown);
    }

    #[test]
    fn browsers_get_markdown_only_on_markdown_sites() {
        assert_eq!(output_format_for("chrome.exe", "Fix crash · Issue #12 · owner/repo · GitHub - Google Chrome"), Markdown);
        assert_eq!(output_format_for("msedge.exe", "Best builds? : r/Diablo - Microsoft Edge"), Markdown);
        assert_eq!(output_format_for("chrome.exe", "Gmail - Inbox - Google Chrome"), PlainText);
    }

    #[test]
    fn other_apps_get_plain_text() {
        assert_eq!(output_format_for("notepad.exe", "GitHub notes.txt"), PlainText);
        assert_eq!(output_format_for("", ""), PlainText);
    }

    #[test]
    fn subject_hints_drop_the_browser_and_anything_private() {
        assert_eq!(subject_hint("chrome.exe", "Elden Ring - Twitch - Google Chrome").as_deref(), Some("Elden Ring - Twitch"));
        assert_eq!(subject_hint("firefox.exe", "Rust \u{2014} Mozilla Firefox").as_deref(), Some("Rust"));
        assert_eq!(subject_hint("notepad.exe", "a - b").as_deref(), Some("a - b"));
        assert_eq!(subject_hint("chrome.exe", "Inbox (3) - Gmail - Google Chrome"), None);
        assert_eq!(subject_hint("acrobat.exe", "me@example.com.pdf"), None);
        assert_eq!(subject_hint("x.exe", "the \"best\" one").as_deref(), Some("the best one"));
        assert_eq!(subject_hint("", ""), None);
    }

    #[test]
    fn venues_follow_the_app_and_tab() {
        assert_eq!(venue_for("Slack.exe", ""), Venue::Chat);
        assert_eq!(venue_for("OUTLOOK.EXE", "Inbox"), Venue::Email);
        assert_eq!(venue_for("chrome.exe", "Inbox (3) - me@example.com - Gmail - Google Chrome"), Venue::Email);
        assert_eq!(venue_for("msedge.exe", "Project plan - Google Docs - Microsoft Edge"), Venue::Document);
        assert_eq!(venue_for("notepad.exe", "notes.txt"), Venue::Unknown);
    }
}

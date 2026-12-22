//! Shared types: rewrite modes, output formats and the saved settings.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Rewrite,
    Proofread,
    Concise,
    Friendlier,
    Professional,
    Expand,
    Simplify,
    Code,
    Custom,
}

impl Mode {
    pub const ALL: [Self; 9] = [
        Self::Rewrite,
        Self::Proofread,
        Self::Concise,
        Self::Friendlier,
        Self::Professional,
        Self::Expand,
        Self::Simplify,
        Self::Code,
        Self::Custom,
    ];

    /// The modes the switcher offers after a reword (Custom stays in settings).
    pub const SWITCHER: [Self; 8] = [
        Self::Rewrite,
        Self::Proofread,
        Self::Concise,
        Self::Friendlier,
        Self::Professional,
        Self::Expand,
        Self::Simplify,
        Self::Code,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rewrite => "Rewrite",
            Self::Proofread => "Proofread",
            Self::Concise => "Shorter",
            Self::Friendlier => "Friendlier",
            Self::Professional => "Professional",
            Self::Expand => "Longer",
            Self::Simplify => "Simpler",
            Self::Code => "Code",
            Self::Custom => "Custom",
        }
    }

    /// The present participle shown while a run is in flight.
    pub fn working(self) -> &'static str {
        match self {
            Self::Rewrite => "Rewriting",
            Self::Proofread => "Proofreading",
            Self::Concise => "Tightening",
            Self::Friendlier => "Warming up",
            Self::Professional => "Polishing",
            Self::Expand => "Expanding",
            Self::Simplify => "Simplifying",
            Self::Code => "Compiling",
            Self::Custom => "Rewording",
        }
    }

    /// Stable id used in settings.json and tray menu ids.
    pub fn id(self) -> &'static str {
        match self {
            Self::Rewrite => "rewrite",
            Self::Proofread => "proofread",
            Self::Concise => "concise",
            Self::Friendlier => "friendlier",
            Self::Professional => "professional",
            Self::Expand => "expand",
            Self::Simplify => "simplify",
            Self::Code => "code",
            Self::Custom => "custom",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == id)
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.label() == label)
    }
}

/// How the output may be formatted, based on where it gets pasted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Markdown,
    PlainText,
}

/// What kind of place the text is being written in, so the rewrite keeps a
/// fitting register without being told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Venue {
    Chat,
    Email,
    Document,
    Code,
    Unknown,
}

/// Where the model runs: on this PC (the default, no key needed) or on OpenRouter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Local,
    OpenRouter,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub engine: Engine,
    pub api_key: String,
    pub model: String,
    pub hotkey: String,
    pub default_mode: Mode,
    pub custom_prompt: String,
    pub launch_at_login: bool,
    pub restore_clipboard: bool,
    pub summarize_outside_inputs: bool,
    pub show_switcher: bool,
    /// Keep the writer's own words in rewrites, learned from earlier ones.
    pub learn_voice: bool,
    /// Minutes the on-device model may sit unused before it's freed; 0 keeps it loaded.
    pub unload_idle_minutes: u32,
    /// The first-run tour was finished or skipped.
    pub onboarded: bool,
}

/// Installs from before quality-focused defaults move off this model on load.
pub const LEGACY_DEFAULT_MODEL: &str = "liquid/lfm-2.5-2.6b:free";
pub const DEFAULT_HOTKEY: &str = "ctrl+shift+space";
/// The quickest free model in a December 2026 bench (about 1.3 s for a short rewrite).
pub const FAST_MODEL: &str = "nvidia/nemotron-3.5-lightning:free";

impl Settings {
    /// How long the on-device model may sit unused before it's freed.
    pub fn unload_after(&self) -> Option<std::time::Duration> {
        (self.unload_idle_minutes > 0).then(|| std::time::Duration::from_secs(u64::from(self.unload_idle_minutes) * 60))
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: Engine::Local,
            api_key: String::new(),
            model: FAST_MODEL.into(),
            hotkey: DEFAULT_HOTKEY.into(),
            default_mode: Mode::Rewrite,
            custom_prompt: "Rewrite the text for clarity and flow while preserving intent.".into(),
            launch_at_login: false,
            restore_clipboard: true,
            summarize_outside_inputs: true,
            show_switcher: true,
            learn_voice: false,
            unload_idle_minutes: 0,
            onboarded: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Mode;

    #[test]
    fn ids_and_labels_round_trip() {
        for mode in Mode::ALL {
            assert_eq!(Mode::from_id(mode.id()), Some(mode));
            assert_eq!(Mode::from_label(mode.label()), Some(mode));
        }
    }

    #[test]
    fn saved_mode_ids_match_the_tauri_app() {
        assert_eq!(serde_json::to_string(&Mode::Concise).unwrap(), "\"concise\"");
        assert_eq!(serde_json::from_str::<Mode>("\"professional\"").unwrap(), Mode::Professional);
    }
}

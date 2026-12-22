//! Learns the writer's own words, so rewrites keep sounding like them.
//!
//! After a rewrite, what was typed is compared with what the model wrote. A
//! word the model swapped for another ("tbh" for "to be honest") is one of the
//! writer's own; once that has happened in `LEARN_AFTER` messages, later
//! rewrites are told to keep it. Typos, contractions and names don't count.
//!
//! Only those words and how often they came up are saved, in
//! `Rewording\voice.json` on this PC: never the messages.

use std::collections::{BTreeMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

/// Messages a word has to be swapped out of before it's kept.
const LEARN_AFTER: u32 = 2;
/// Words kept on disk; ones seen only once go first.
const KEEP: usize = 300;

/// Everyday words a rewrite may freely change; keeping them would only stop it
/// from untangling a sentence.
const COMMON: &[&str] = &[
    "about", "after", "again", "all", "also", "always", "and", "another", "any", "anyone", "anything", "are", "around", "back", "bad",
    "because", "been", "before", "being", "best", "better", "big", "both", "bring", "but", "came", "can", "come", "comes", "coming", "could",
    "day", "did", "does", "doing", "done", "down", "each", "else", "even", "ever", "every", "everyone", "everything", "feel", "feels", "few",
    "find", "first", "for", "from", "gave", "get", "gets", "getting", "give", "gives", "goes", "going", "gone", "good", "got", "had", "happen",
    "happened", "happens", "has", "have", "having", "her", "here", "him", "his", "how", "into", "its", "just", "keep", "kind", "knew", "know",
    "last", "later", "less", "let", "like", "little", "long", "look", "looking", "looks", "made", "make", "makes", "making", "many", "maybe",
    "mean", "means", "might", "more", "most", "much", "must", "need", "needs", "never", "new", "next", "not", "nothing", "now", "off", "often",
    "once", "one", "ones", "only", "other", "our", "out", "over", "own", "part", "people", "please", "put", "quite", "really", "said", "same",
    "saw", "say", "says", "see", "seem", "seems", "seen", "send", "sent", "she", "should", "since", "some", "someone", "something",
    "sometimes", "soon", "still", "stuff", "such", "sure", "take", "takes", "than", "that", "the", "their", "them", "then", "there", "these",
    "they", "thing", "things", "think", "this", "those", "though", "thought", "through", "time", "times", "told", "too", "took", "tried", "try",
    "two", "under", "until", "use", "used", "using", "very", "want", "wanted", "wants", "was", "way", "well", "went", "were", "what", "when",
    "where", "which", "while", "who", "why", "will", "with", "without", "work", "works", "would", "yes", "yet", "you", "your",
];

/// Contractions typed without their apostrophe: mistakes to fix, not style.
const CONTRACTIONS: &[&str] = &[
    "arent", "cant", "couldnt", "didnt", "doesnt", "dont", "hadnt", "hasnt", "havent", "hes", "isnt", "ive", "lets", "shes", "shouldnt",
    "thats", "theres", "theyll", "theyre", "theyve", "wasnt", "werent", "weve", "whats", "wont", "wouldnt", "youll", "youre", "youve",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Word {
    /// Messages it was swapped out of.
    seen: u32,
    /// Removed in Settings, so it isn't learned again.
    #[serde(default)]
    removed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Voice {
    words: BTreeMap<String, Word>,
    /// Messages whose British spelling was made American.
    british: u32,
}

#[derive(Default)]
struct Store {
    voice: Voice,
    path: Option<PathBuf>,
    /// Hashes of the latest messages, so rewriting one twice counts once.
    recent: VecDeque<u64>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn with<T>(f: impl FnOnce(&mut Store) -> T) -> T {
    let store = STORE.get_or_init(|| {
        let path = crate::store::local_data().map(|dir| dir.join("Rewording").join("voice.json"));
        let voice = path.as_ref().and_then(|path| std::fs::read_to_string(path).ok()).and_then(|raw| serde_json::from_str(&raw).ok());
        Mutex::new(Store { voice: voice.unwrap_or_default(), path, recent: VecDeque::new() })
    });
    f(&mut store.lock().unwrap_or_else(|p| p.into_inner()))
}

impl Store {
    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(path, serde_json::to_string_pretty(&self.voice).unwrap_or_default()) {
            eprintln!("voice: couldn't save: {error}");
        }
    }

    fn observe(&mut self, typed: &str, written: &str) {
        let mut hasher = DefaultHasher::new();
        typed.trim().hash(&mut hasher);
        let hash = hasher.finish();
        if self.recent.contains(&hash) {
            return;
        }
        self.recent.push_back(hash);
        if self.recent.len() > 50 {
            self.recent.pop_front();
        }
        if self.voice.learn(typed, written) {
            self.save();
        }
    }
}

impl Voice {
    /// Takes in one rewrite. Returns whether anything changed.
    fn learn(&mut self, typed: &str, written: &str) -> bool {
        let swapped = swapped(typed, written);
        for word in &swapped.words {
            self.words.entry(word.clone()).or_default().seen += 1;
        }
        self.british += u32::from(swapped.british);
        if self.words.len() > KEEP {
            self.words.retain(|_, word| word.removed || word.seen > 1);
        }
        swapped.british || !swapped.words.is_empty()
    }

    fn learned(&self) -> Vec<String> {
        self.words.iter().filter(|(_, word)| !word.removed && word.seen >= LEARN_AFTER).map(|(word, _)| word.clone()).collect()
    }

    fn rule(&self, text: &str) -> Option<String> {
        let used = words(text);
        let own: Vec<String> = self.learned().into_iter().filter(|word| used.contains(word)).collect();
        let mut rules = Vec::new();
        if !own.is_empty() {
            rules.push(format!(
                "These are this writer's own words: {}. Keep each one exactly where the text uses it; never swap it for a more formal word or spell it out.",
                own.join(", ")
            ));
        }
        if self.british >= LEARN_AFTER {
            rules.push("This writer uses British spelling: keep it.".into());
        }
        (!rules.is_empty()).then(|| rules.join(" "))
    }
}

/// Learns from a rewrite of the writer's own text.
pub fn observe(typed: &str, written: &str) {
    with(|store| store.observe(typed, written));
}

/// What a rewrite of `text` should keep, naming only words that are in it.
pub fn rule(text: &str) -> Option<String> {
    with(|store| store.voice.rule(text))
}

/// The learned words, for Settings.
pub fn learned() -> Vec<String> {
    with(|store| store.voice.learned())
}

/// Whether British spelling was learned.
pub fn british() -> bool {
    with(|store| store.voice.british >= LEARN_AFTER)
}

/// Stops keeping a word, for good.
pub fn remove(word: &str) {
    with(|store| {
        if let Some(word) = store.voice.words.get_mut(word) {
            word.removed = true;
            store.save();
        }
    });
}

pub fn forget_all() {
    with(|store| {
        store.voice = Voice::default();
        store.recent.clear();
        store.save();
    });
}

/// Made-up words for the preview scenes (the real file isn't touched).
pub fn preview(words: &[&str]) {
    let british = if words.is_empty() { 0 } else { LEARN_AFTER };
    let words = words.iter().map(|word| ((*word).to_owned(), Word { seen: LEARN_AFTER, removed: false })).collect();
    let _ = STORE.set(Mutex::new(Store { voice: Voice { words, british }, ..Store::default() }));
}

#[derive(Debug, Default, PartialEq)]
struct Swapped {
    words: Vec<String>,
    british: bool,
}

/// Lowercase words of plain letters, without their apostrophes. Links, handles,
/// code and anything with a digit are left out.
fn words(text: &str) -> Vec<String> {
    text.split_whitespace().filter_map(|token| word(token).map(|word| word.to_lowercase())).collect()
}

fn word(token: &str) -> Option<String> {
    if token.starts_with(['@', '#', '/', '\\', '`']) {
        return None;
    }
    let word: String = token.trim_matches(|c: char| !c.is_alphanumeric()).chars().filter(|c| !matches!(c, '\'' | '\u{2019}')).collect();
    (!word.is_empty() && word.chars().all(char::is_alphabetic)).then_some(word)
}

/// The writer's words the rewrite replaced with different ones.
fn swapped(typed: &str, written: &str) -> Swapped {
    let kept = words(written);
    // "alot" is still there in "a lot".
    let run_together = kept.concat();
    let before = words(typed);
    let new: Vec<&String> = kept.iter().filter(|word| !before.contains(word)).collect();
    let mut found = Swapped::default();
    for token in typed.split_whitespace() {
        let Some(original) = word(token) else { continue };
        let own = original.to_lowercase();
        if kept.contains(&own) {
            continue;
        }
        if american(&own).is_some_and(|us| kept.contains(&us)) {
            found.british = true;
            continue;
        }
        let length = own.chars().count();
        // A capital means a name, unless the word opens a sentence, which can't be told here.
        if !(3..=15).contains(&length)
            || original.chars().any(char::is_uppercase)
            || token.contains(['\'', '\u{2019}'])
            || COMMON.contains(&own.as_str())
            || CONTRACTIONS.contains(&own.as_str())
            || found.words.contains(&own)
            || run_together.contains(&own)
            || new.iter().any(|new| same_word(&own, new))
        {
            continue;
        }
        found.words.push(own);
    }
    found
}

/// Whether `new` is `own` with its spelling or ending corrected.
fn same_word(own: &str, new: &str) -> bool {
    let (short, long) = if own.len() < new.len() { (own, new) } else { (new, own) };
    if short.chars().count() >= 4 && long.starts_with(short) {
        return true;
    }
    let slips = if own.chars().count() >= 6 { 2 } else { 1 };
    own.chars().next() == new.chars().next() && distance(own, new) <= slips
}

/// Letters added, dropped, changed or swapped with their neighbour.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            rows[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let mut best = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1).min(rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    best = best.min(rows[i - 2][j - 2] + 1);
                }
                best
            };
        }
    }
    rows[a.len()][b.len()]
}

/// The American spelling of a word written the British way.
fn american(word: &str) -> Option<String> {
    const SPELLINGS: &[(&str, &str)] =
        &[("our", "or"), ("isation", "ization"), ("ising", "izing"), ("ised", "ized"), ("ise", "ize"), ("yse", "yze"), ("ence", "ense"), ("ogue", "og"), ("grey", "gray")];
    if let Some(stem) = word.strip_suffix("tre") {
        return Some(format!("{stem}ter"));
    }
    SPELLINGS.iter().find(|(british, _)| word.len() > 3 && word.contains(british)).map(|(british, us)| word.replacen(british, us, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swaps(typed: &str, written: &str) -> Vec<String> {
        swapped(typed, written).words
    }

    #[test]
    fn a_swapped_word_is_the_writers_own() {
        assert_eq!(
            swaps(
                "cheers for the invite but im not fussed about going tbh, got loads to do tomorow",
                "Cheers for the invite, but I'm not keen on going, to be honest. I've got a lot to do tomorrow."
            ),
            ["fussed", "tbh", "loads"]
        );
        assert_eq!(swaps("its proper expensive unless your minted", "It's really expensive unless you're super rich."), ["proper", "minted"]);
    }

    #[test]
    fn mistakes_and_names_are_not_style() {
        assert_eq!(swaps("we shoud becuase alot of people dont know, theres no pint", "We should, because a lot of people do not know; there is no point."), [""; 0]);
        assert_eq!(swaps("ask Dave or @sam at https://x.dev/abc about v2build", "Ask them."), [""; 0]);
        assert_eq!(swaps("he finish it definately", "He finished it definitely."), [""; 0]);
    }

    #[test]
    fn british_spelling_is_noticed() {
        assert!(swapped("the armour is a nice colour", "The armor is a nice color.").british);
        assert!(swapped("meet at the centre", "Meet at the center.").british);
        assert!(!swapped("the armour is nice", "The armour is nice.").british);
        assert!(!swapped("your turn", "Your turn.").british);
    }

    #[test]
    fn a_word_is_kept_after_two_messages_and_only_where_it_is_used() {
        let mut voice = Voice::default();
        voice.learn("tbh its fine", "To be honest, it's fine.");
        assert_eq!(voice.rule("tbh no"), None);
        voice.learn("not sure tbh", "I'm not sure, to be honest.");
        assert!(voice.rule("Tbh, no").unwrap().contains("own words: tbh."));
        assert_eq!(voice.rule("Dear Sarah, thanks."), None);
        voice.words.get_mut("tbh").unwrap().removed = true;
        voice.learn("tbh maybe", "To be honest, maybe.");
        assert_eq!(voice.learned(), [""; 0]);
    }

    #[test]
    fn rewriting_a_message_again_counts_once() {
        let mut store = Store::default();
        store.observe("tbh its fine", "To be honest, it's fine.");
        store.observe("tbh its fine ", "Honestly, it's fine.");
        assert_eq!(store.voice.words["tbh"].seen, 1);
    }

    #[test]
    fn what_is_saved_holds_no_message() {
        let mut voice = Voice::default();
        voice.learn("tbh the launch code is hidden in the shed", "To be honest, the launch code is hidden in the shed.");
        let saved = serde_json::to_string(&voice).unwrap();
        assert_eq!(saved, r#"{"words":{"tbh":{"seen":1,"removed":false}},"british":0}"#);
        assert_eq!(serde_json::from_str::<Voice>(&saved).unwrap(), voice);
    }
}

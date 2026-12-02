//! The language ARIA hears, speaks and shows.
//!
//! **One setting for everything**, decided with the user on 2026-12-02: the
//! screen, the ear, the voice and the agents follow the same language. It is
//! stored as `voice.language` in `aria.toml`, a tag such as `fr` or `en`, and
//! read here through [`Lang::from_tag`].
//!
//! # Two kinds of text, and only one of them is translated
//!
//! - **What a model reads** — the system prompt, the tool catalogue, a tool's
//!   answer, the journal replayed into a new session — is written **in
//!   English, once**, and the model is told which language to speak by
//!   [`Lang::directive`]. Chosen by the user on the same day, over one copy
//!   of every prompt per language.
//! - **What the user reads or hears** — a waiting phrase, a line on screen,
//!   the words that put ARIA to sleep — is written per language, in a
//!   `match` on [`Lang`]. Exhaustive on purpose: a new language does not
//!   compile until every one of those places has its text.
//!
//! # Why a process-wide value
//!
//! The setting is global and changes while ARIA runs, and the text that
//! depends on it is spread over the core, from a waiting phrase to an error
//! read on screen. Threading a parameter through every one of those calls
//! would carry the same value everywhere; [`current`] is that value, set by
//! `app/` when the settings are read and when they change.

use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// A language ARIA can work in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    Fr,
    En,
}

impl Lang {
    /// Every language on offer, in the order the settings screen lists them.
    pub const ALL: [Lang; 2] = [Lang::Fr, Lang::En];

    /// The language of a tag — `fr`, `fr-FR`, `EN_us` — or `None` for one ARIA
    /// does not speak.
    pub fn from_tag(tag: &str) -> Option<Lang> {
        match tag.trim().to_lowercase().split(['-', '_']).next()? {
            "fr" => Some(Lang::Fr),
            "en" => Some(Lang::En),
            _ => None,
        }
    }

    /// The language of a tag, or French — ARIA's first language, and what a
    /// settings file written before this setting meant.
    pub fn from_tag_or_default(tag: &str) -> Lang {
        Lang::from_tag(tag).unwrap_or_default()
    }

    /// The tag stored in the settings file.
    pub fn tag(self) -> &'static str {
        match self {
            Lang::Fr => "fr",
            Lang::En => "en",
        }
    }

    /// The language's own name for itself, as the settings screen lists it.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::Fr => "Français",
            Lang::En => "English",
        }
    }

    /// Its name in English, for text a model reads.
    pub fn english_name(self) -> &'static str {
        match self {
            Lang::Fr => "French",
            Lang::En => "English",
        }
    }

    /// The line that tells a model which language to speak.
    ///
    /// French keeps the familiar « tu » the prompts used before they were
    /// written in English: ARIA has always addressed her user that way.
    pub fn directive(self) -> &'static str {
        match self {
            Lang::Fr => "Always answer in French, addressing the user as « tu ».",
            Lang::En => "Always answer in English.",
        }
    }
}

/// A text the user reads or hears, in ARIA's current language.
///
/// ```
/// let said = aria_core::tr!(fr: "Je n'ai pas pu répondre.", en: "I couldn't answer.");
/// ```
///
/// Every language is a required argument, so adding one to [`Lang`] fails
/// the build at each text still missing it. A text with arguments is written
/// as a `match` on [`current`] instead, since `format!` needs a literal.
#[macro_export]
macro_rules! tr {
    (fr: $fr:expr, en: $en:expr $(,)?) => {
        match $crate::lang::current() {
            $crate::lang::Lang::Fr => $fr,
            $crate::lang::Lang::En => $en,
        }
    };
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// The language ARIA works in now.
pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Fr,
    }
}

/// Switch ARIA's language. Called by `app/` when the settings are read and
/// whenever they are saved.
pub fn set(lang: Lang) {
    let code = match lang {
        Lang::Fr => 0,
        Lang::En => 1,
    };
    CURRENT.store(code, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_is_read_whatever_its_region_or_case() {
        assert_eq!(Lang::from_tag("fr"), Some(Lang::Fr));
        assert_eq!(Lang::from_tag("fr-FR"), Some(Lang::Fr));
        assert_eq!(Lang::from_tag("EN_us"), Some(Lang::En));
        assert_eq!(Lang::from_tag(" en "), Some(Lang::En));
        assert_eq!(Lang::from_tag("de"), None);
        assert_eq!(Lang::from_tag(""), None);
        assert_eq!(Lang::from_tag_or_default("klingon"), Lang::Fr);
    }

    #[test]
    fn every_language_round_trips_through_its_tag() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_tag(lang.tag()), Some(lang));
            assert_eq!(
                serde_json::to_string(&lang).unwrap(),
                format!("\"{}\"", lang.tag())
            );
        }
    }

    #[test]
    fn every_directive_names_its_language() {
        for lang in Lang::ALL {
            assert!(lang.directive().contains(lang.english_name()));
        }
    }
}

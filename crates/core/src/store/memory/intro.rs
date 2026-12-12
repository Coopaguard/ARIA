//! What the first-run screen learns about the user, as memory facts.
//!
//! Asked for on 2026-12-12: walk someone through a few basics so the memory is
//! not empty on the first sentence. The fault it answers was heard the same
//! day — « la météo pour demain » could not be answered at all, because ARIA
//! had no city for its user and had to stop and ask. Everything here is one
//! page the user can open, correct or delete.
//!
//! # Why the wording lives in the core
//!
//! The window collects three answers; it does not decide what is written. A
//! fact is product knowledge — it has to read as a sentence months later, to
//! the user and to a model doing `recall` — and a sentence composed in
//! TypeScript is a sentence nobody will find when it needs changing.
//!
//! # Why so little is asked
//!
//! Three fields, all optional, and no age. The original request mentions one;
//! a birth date is the kind of fact that is wrong within a year and that
//! nobody expects a voice assistant to hold, and the memory's own guards say
//! to correct a page rather than stack versions. If the user wants ARIA to
//! know it, they will say it, and `remember` is there for that — which is
//! strictly better than a field that was filled in once.

use crate::lang::Lang;

use super::page::{PageId, slug};

/// The folder a person's page goes in. The same one the memory's own tests
/// have used since it was written: `profil/louis`.
const FOLDER: &str = "profil";

/// What the first-run screen asked, as the user typed it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Introduction {
    /// What ARIA should call them.
    pub name: String,
    /// Where they are, for everything local: the weather, times, what is open.
    pub city: String,
    /// Anything else, in their own words.
    pub about: String,
}

impl Introduction {
    /// The page these facts go to, or `None` when there is no name to hold it.
    ///
    /// Named after the person rather than fixed at `profil/moi`: the folder is
    /// theirs to read, and a file called `moi.md` says less than one called
    /// `jeanne.md`. A name that slugs to nothing — punctuation, an emoji —
    /// has no page, and [`Self::facts`] then has nothing to write either.
    pub fn page(&self) -> Option<PageId> {
        let name = self.name.trim();
        if name.is_empty() || slug(name).is_empty() {
            return None;
        }
        PageId::from_title(FOLDER, name).ok()
    }

    /// One fact per answer that was actually given, in the user's language.
    ///
    /// Separate facts and not one paragraph, because the memory appends and
    /// corrects **by fact**: `str_replace` on « habite à Lyon » has to find a
    /// line, and a user who moves should not have their name rewritten with
    /// their city.
    pub fn facts(&self, lang: Lang) -> Vec<String> {
        let mut facts = Vec::new();
        let name = self.name.trim();
        if !name.is_empty() {
            facts.push(match lang {
                Lang::Fr => format!("Son prénom est {name}, et c'est ainsi qu'il faut l'appeler."),
                Lang::En => format!("Their name is {name}, and that is what to call them."),
            });
        }
        let city = self.city.trim();
        if !city.is_empty() {
            // Says what it is *for*, which is the difference between a fact a
            // model uses and one it reads past: without this line the weather
            // question of 2026-12-12 stops to ask for a city.
            facts.push(match lang {
                Lang::Fr => format!(
                    "Il habite à {city} : c'est le lieu à prendre par défaut pour la météo, \
                     les horaires et ce qui est ouvert près de lui."
                ),
                Lang::En => format!(
                    "They live in {city}: that is the place to assume for the weather, \
                     opening times and anything nearby."
                ),
            });
        }
        let about = self.about.trim();
        if !about.is_empty() {
            facts.push(about.to_string());
        }
        facts
    }

    /// Whether there is anything at all to write.
    pub fn is_empty(&self) -> bool {
        self.name.trim().is_empty()
            && self.city.trim().is_empty()
            && self.about.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_named_after_the_person() {
        let intro = Introduction { name: "Jeanne-Aël".into(), ..Introduction::default() };
        assert_eq!(intro.page().unwrap().as_str(), "profil/jeanne-ael");
    }

    /// No name, no page — and nothing is written anywhere else instead. A
    /// dated page in `journal/` is what `remember` does with a fact that has
    /// no home, and « the user's city » is not a thing that happened today.
    #[test]
    fn without_a_name_there_is_no_page() {
        assert_eq!(Introduction::default().page(), None);
        let city_only = Introduction { city: "Lyon".into(), ..Introduction::default() };
        assert_eq!(city_only.page(), None);
        let unslugs = Introduction { name: "🙂".into(), ..Introduction::default() };
        assert_eq!(unslugs.page(), None);
    }

    /// One fact per answer, and the city says what it is for.
    #[test]
    fn each_answer_is_its_own_fact() {
        let intro = Introduction {
            name: "Jeanne".into(),
            city: "Lyon".into(),
            about: "Elle est sage-femme et travaille de nuit.".into(),
        };
        let facts = intro.facts(Lang::Fr);
        assert_eq!(facts.len(), 3);
        assert!(facts[0].contains("Jeanne"));
        assert!(facts[1].contains("Lyon"));
        assert!(facts[1].contains("météo"), "the city says what it is for: {}", facts[1]);
        assert_eq!(facts[2], "Elle est sage-femme et travaille de nuit.");

        // Answers left blank write nothing: a page saying « habite à  » is
        // worse than a page that does not mention it.
        let partial = Introduction { name: "  ".into(), city: "Lyon".into(), about: String::new() };
        assert_eq!(partial.facts(Lang::Fr).len(), 1);
        assert!(!partial.is_empty());
        assert!(Introduction::default().is_empty());
    }

    #[test]
    fn the_facts_follow_the_language() {
        let intro = Introduction {
            name: "Jeanne".into(),
            city: "Lyon".into(),
            ..Introduction::default()
        };
        let english = intro.facts(Lang::En);
        assert!(english[0].contains("Their name is Jeanne"), "{:?}", english);
        assert!(english[1].contains("They live in Lyon"), "{:?}", english);
    }
}

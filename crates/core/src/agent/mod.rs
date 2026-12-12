//! The main voice agent: the one that holds the conversation.
//!
//! Not a delegated session. Those are epics 01 to 05 and live under
//! [`crate::providers`]; this is the post that listens all day, answers
//! directly when it can, and hands work over when it cannot.
//!
//! ```text
//!        transcript
//!            │
//!            ▼
//!   MAIN AGENT — a persistent CLI session, `claude-haiku-5-5`
//!            │
//!    ┌───────┼────────────────────┐
//!    ▼       ▼                    ▼
//!  answer  run_action      delegate_task
//!    │     (short path)           │
//!    │                            ▼
//!    │                   a session (epics 01–05)
//!    ▼                            │
//!   TTS ◄──── spoken, verbatim ◄──┘
//! ```
//!
//! # The rule that shapes everything here
//!
//! **The main agent is never billed per token** (decision of 2026-10-24). It
//! runs on the machine, or it goes through the CLI that is already installed.
//! A machine that listens all day and answers every sentence cannot be a meter
//! running: at that price one may as well buy a turnkey voice service, which
//! this project ruled out.
//!
//! **Reopened on 2026-12-12**, by the user, and narrowly: [`api`] holds this
//! post on a completion API, the Anthropic one or any other. The rule above
//! still decides the **default** — no API engine is ever selected for anyone
//! who has not chosen it by hand, and the settings screen says what it costs —
//! so what changed is that the choice exists, not what ARIA does unasked. The
//! argument for allowing it, and the two things that hold the bill down, are in
//! that module's header.
//!
//! Tier A, the persistent CLI session, was the only one implemented. Tier B is
//! [`local`], a model on this machine; [`api`] is the third shape.
//!
//! # Three mechanisms, each written because measuring said so
//!
//! | | Where | Why it is not the obvious design |
//! |---|---|---|
//! | the waiting phrase is **local** | [`filler`] | the model's first text lands at 1113 ms median — three times too slow for a first syllable |
//! | a late result re-enters as a **user** message | [`journal`] | an orphan tool message fails the E4B template outright, and is a guess on any other |
//! | the agent **repeats**, never paraphrases | below | a 4B model that paraphrases a payload corrupts it — above all numbers, above all aloud |
//!
//! # Repeating rather than paraphrasing
//!
//! The scenario the project was sketched from carried the fault in itself: the
//! session finds **23 °C** and the main agent announces **24 °C**. So the
//! session returns a `spoken` field, ready to say, and the core pushes it
//! **straight to the TTS** before writing it into the history as an assistant
//! turn that has already been said.
//!
//! No generation, so no drift, no tokens and no latency. [`speak_verbatim`]
//! is the whole of it, and it is one line because that is the point: anything
//! longer would be a chance to rephrase something.

pub mod acp;
pub mod api;
pub mod codex;
pub mod vibe;
pub mod clock;
pub mod conversation;
pub mod delegation;
pub mod filler;
pub mod instructions;
pub mod journal;
pub mod local;
pub mod marks;
pub mod pilot;
pub mod sentences;
pub mod session;
pub mod skills;
pub mod tools;

/// What the user wants by default: a spoken answer, or something on screen.
///
/// Asked for on 2026-12-12. ARIA decided this per answer and decided it alone,
/// which is right often enough to be the default and wrong in two opposite
/// ways: someone working from the keyboard wants the table, and someone
/// cooking with their hands full wants the sentence and nothing else.
///
/// **A default, not a decree**, like [`crate::permissions::Profile`]: a user
/// who asks for a tile gets one whatever this says, and a task that plainly
/// wants one — « compare these three » — still gets one. What this moves is
/// the silent case.
///
/// It is read where the decision is actually taken: `delegate_task`'s own
/// description, which [`tools::catalogue_for`] rebuilds every turn. Not in the
/// system prompt, which is frozen at the first request and would need the post
/// relaunched to change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answers {
    /// ARIA judges, answer by answer. What it did before this existed.
    #[default]
    AsNeeded,
    /// Spoken, unless the user asks to be shown.
    Spoken,
    /// Shown whenever there is anything to show.
    Shown,
}

impl Answers {
    /// The line `delegate_task` carries about tiles.
    ///
    /// One of three, never an addition: the catalogue is at its budget, and
    /// a setting that cost bytes on every turn of speech to say what ARIA
    /// should do *less* of would be a poor trade.
    pub fn tile_rule(self) -> &'static str {
        match self {
            Answers::AsNeeded => {
                "If the answer is better shown than said — a statement, a table, figures to \
                 compare — ask for it IN the task: \"... and show the result in a tile\"."
            }
            Answers::Spoken => {
                "The user wants answers spoken: ask for a tile only when they ask to be shown, \
                 or when the answer is a diagram or an image."
            }
            Answers::Shown => {
                "The user wants to be shown: ask for it IN the task — \"... and show the result \
                 in a tile\" — whenever there is anything to put on screen."
            }
        }
    }
}

/// What the core says out loud for a returned result.
///
/// The session's own wording, optionally after a lead-in that the **core**
/// chooses — never the model. A lead-in is a nicety; regenerating the sentence
/// to add one would risk the numbers inside it.
pub fn speak_verbatim(spoken: &str, lead_in: Option<&str>) -> String {
    match lead_in {
        Some(lead) if !lead.is_empty() => format!("{lead} {spoken}"),
        _ => spoken.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The defect the reference scenario carried: 23 becomes 24.
    #[test]
    fn the_numbers_come_through_untouched() {
        let from_session = "Il fera 23 °C ce matin et 27 °C cet après-midi.";
        assert_eq!(speak_verbatim(from_session, None), from_session);
        assert!(speak_verbatim(from_session, Some("Alors —")).contains("23 °C"));
        assert!(speak_verbatim(from_session, Some("Alors —")).starts_with("Alors —"));
    }

    #[test]
    fn an_empty_lead_in_adds_nothing() {
        assert_eq!(
            speak_verbatim("Trois factures.", Some("")),
            "Trois factures."
        );
    }
}

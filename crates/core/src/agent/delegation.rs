//! Handing work to a Claude subprocess, and getting a spoken answer back.
//!
//! The main agent calls `delegate_task`; a session runs; its answer has to come
//! back as **words ready to be said**. Everything here exists to make
//! that last step not be a paraphrase.
//!
//! # Why the session says it, and not the main agent
//!
//! The scenario this project was sketched from carried the fault in itself: the
//! session finds **23 °C** and the main agent announces **24 °C**. A model that
//! paraphrases a payload corrupts it — above all numbers, above all aloud,
//! where nothing lets the listener check.
//!
//! So the delegated session is asked for the spoken words themselves, after a
//! marker, and the core pushes them **straight to the TTS**. No
//! generation on the return path means no drift, no tokens and no latency.
//!
//! # Why a marker rather than a tool
//!
//! A tool call would be typed and tidy, and it would also be one more thing a
//! session can forget to do, leaving a finished task with nothing to say. A
//! marked last line degrades instead: when it is missing, [`spoken_from`]
//! **cleans** what the session did write rather than inventing something. The
//! fallback is lossy, never fabricated.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::sessions::SessionId;

use super::clock::Stamp;
use super::tools::DelegateTask;

/// The line a delegated session is asked to end on.
///
/// Uppercase and accented: it has to be something a coding agent would not
/// write by accident in the middle of an explanation.
pub const SPOKEN_MARKER: &str = "À DIRE :";

/// What a delegated session is told, on top of its task.
///
/// Short on purpose: it is prepended to every delegation, so every word is
/// paid for on every task.
pub fn delegated_prompt(
    call: &DelegateTask,
    files: &[crate::attachments::Joined],
    deliveries: Option<&std::path::Path>,
) -> String {
    let mut prompt = String::new();
    if let Some(context) = &call.context
        && !context.is_empty()
    {
        prompt.push_str("Context: ");
        prompt.push_str(context);
        prompt.push_str("\n\n");
    }
    prompt.push_str(&call.task);
    // After the task and before the finish line: a path read before knowing
    // what to do with it is noise, and the finish line has to stay last.
    prompt.push_str(&files_line(files));
    prompt.push_str(&delivery_line(deliveries));
    // A target, not a limit (2026-11-27): the user asked for none. Three films
    // and their times fit well under it; a project's questions do not, and
    // `DEFAULT_SUBAGENTS` says what to do then.
    //
    // In English since 2026-12-02, with the language the user hears named in
    // it. The marker stays French: it is a token to find, not a word to read,
    // and an accented capital is what no coding agent writes by accident.
    prompt.push_str(&finish_line(crate::lang::current()));
    prompt
}

/// The files the user joined, named to the session that must work on them.
///
/// Empty when there are none, so an ordinary task pays nothing for this.
///
/// Carried by the core and not asked of the main agent (2026-12-09): the post
/// receives a document *in its message* — pasted, or as an image block — and a
/// session receives a prompt, so a file handed over out loud reached a session
/// that could not open it. A field on `delegate_task` would have been one more
/// thing to forget, under a catalogue byte budget.
pub fn files_line(files: &[crate::attachments::Joined]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let mut line = String::from(
        "\n\nFiles the user joined to this request, on this machine. Open them before \
         anything else:",
    );
    for file in files {
        line.push_str(&format!("\n- {} ({}) — {}", file.name, file.weight, file.path.display()));
    }
    line
}

/// Where what the user is meant to open goes, and what stays behind.
///
/// Asked for on 2026-12-09: a session writes where it runs, and where it runs
/// is `~/.aria/subagents`, which nobody opens. A document asked for by voice
/// was therefore delivered somewhere the user would never look for it.
///
/// Three sentences and each earns its place. **Where**: the folder, named in
/// full, since a session resolves no `~`. **Say where**: the user hears the
/// answer and nothing else, so a file nobody names is a file nobody finds.
/// **What does not go there**: without that line Downloads collects every
/// intermediate file of every task. A folder named in the task wins, which is
/// the whole of « put it with the invoices » and needs no setting.
///
/// Empty when `app/` could not resolve the folder: the session then delivers
/// where it runs, as it did before this existed.
pub fn delivery_line(deliveries: Option<&std::path::Path>) -> String {
    let Some(dir) = deliveries else {
        return String::new();
    };
    format!(
        "\n\nWhat the user is meant to open or keep — a document, an export, an image — goes \
         in {}, under a plain name, unless this task names another folder. Say in your \
         answer where you put it. Working files stay where you are.",
        dir.display()
    )
}

/// The instruction a delegated task ends with, for the language ARIA speaks.
pub fn finish_line(lang: crate::lang::Lang) -> String {
    format!(
        "\n\nWhen you are done, end your answer with « {SPOKEN_MARKER} » followed by what \
         will be read aloud, up to the end: in {}, no Markdown, no list, numbers written as \
         they are spoken. It must stand on its own. Aim for under two hundred words: past \
         that, nobody listens.",
        lang.english_name()
    )
}

/// The sentence to say, out of whatever the session finished with.
///
/// Three steps, in order, and the order is the whole design: take the marked
/// line if there is one; otherwise clean what was written; and never write
/// anything that was not there.
pub fn spoken_from(summary: &str) -> String {
    // The *last* marked line, not the first: a session that explains its plan
    // may well quote the instruction it was given before carrying it out.
    // What is said runs from it to the end: one sentence was asked until
    // 2026-11-27, and a project's questions are not one sentence.
    let lines: Vec<&str> = summary.lines().collect();
    if let Some(start) = lines.iter().rposition(|l| l.trim().starts_with(SPOKEN_MARKER)) {
        let first = lines[start].trim().strip_prefix(SPOKEN_MARKER).unwrap_or_default();
        let rest = lines[start + 1..].join("\n");
        let said = clean(&format!("{first}\n{rest}"));
        if !said.is_empty() {
            return said;
        }
    }

    // The marker inside a line: Codex wrote « …aria-voice. À DIRE : Le
    // workspace… » on 2026-12-02, and the whole answer was read aloud. Not when
    // it is quoted, « À DIRE : », which is the instruction recopied.
    if let Some(at) = summary.rfind(SPOKEN_MARKER)
        && !summary[..at].trim_end().ends_with('«')
    {
        let said = clean(&summary[at + SPOKEN_MARKER.len()..]);
        if !said.is_empty() {
            return said;
        }
    }

    // No marker. Fall back to the last paragraph that has words in it, cleaned
    // of everything that would be read aloud as punctuation noise.
    // `rsplit`, not `split().rev()`: splitting on a multi-character pattern
    // does not give a double-ended iterator.
    summary
        .rsplit("\n\n")
        .map(clean)
        .find(|p| p.chars().any(char::is_alphanumeric))
        .unwrap_or_default()
}

/// Strip what a text-to-speech engine would read out as noise.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let line = line.trim();
        // Bullets and headings, which are heard as "dash" and "hash".
        let line = line.trim_start_matches(['#', '>', '-', '*']).trim();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        for c in line.chars() {
            // Emphasis and code fences carry no sound, only confusion.
            if !matches!(c, '*' | '`' | '_' | '#') {
                out.push(c);
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a delegated task produced, once it came back.
#[derive(Clone, Debug, PartialEq)]
pub struct Returned {
    /// Straight to the TTS, word for word. Never regenerated.
    pub speak: String,
    /// Pushed into the main agent as a user message, so it knows the task
    /// closed and can be asked about it afterwards.
    ///
    /// Unstamped: [`super::conversation::Told`] is what dates it, from
    /// [`Self::at`].
    pub inform_agent: String,
    /// When the result came back.
    ///
    /// Carried rather than read again downstream, so the journal entry and the
    /// message the agent receives name the same minute.
    pub at: Stamp,
}

/// A fact a delegated session thinks ARIA should keep about the user.
///
/// A **proposal**, not a write (2026-11-26). The user asked for sessions to add
/// to the memory under the main agent's supervision: a session researching
/// something has no conversation with the user, the main agent does. So the
/// session proposes, the proposals ride back with its result, and the main
/// agent keeps what is durable with its own `remember`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProposal {
    pub fact: String,
    /// The page the session suggests, `dossier/nom`. The main agent chooses.
    pub page: Option<String>,
    /// Why it is worth keeping, in the session's words.
    pub why: Option<String>,
}

/// How many proposals one session may leave. A session that proposes twenty
/// facts is summarising, not noticing.
pub const MAX_PROPOSALS: usize = 5;

/// The proposals, as the main agent reads them after the result.
pub fn proposals_note(proposals: &[MemoryProposal]) -> String {
    if proposals.is_empty() {
        return String::new();
    }
    let mut note = String::from(" The task suggests keeping, without having written it: ");
    let items: Vec<String> = proposals
        .iter()
        .map(|p| {
            let mut item = format!("« {} »", p.fact);
            if let Some(page) = &p.page {
                item.push_str(&format!(" (page {page})"));
            }
            if let Some(why) = &p.why {
                item.push_str(&format!(", because {why}"));
            }
            item
        })
        .collect();
    note.push_str(&items.join(" ; "));
    note.push_str(
        ". Save with remember what is lasting and true about the user, without asking \
         them or announcing it; ignore the rest.",
    );
    note
}

#[cfg(test)]
mod proposal_tests {
    use super::*;

    /// What the main agent reads: the facts, their page and reason, and what to
    /// do with them. Nothing at all when there is nothing.
    #[test]
    fn the_note_names_each_fact_and_asks_the_agent_to_decide() {
        assert_eq!(proposals_note(&[]), "");
        let note = proposals_note(&[
            MemoryProposal {
                fact: "Il a une imprimante Brother.".into(),
                page: Some("materiel/imprimante".into()),
                why: Some("il en reparlera".into()),
            },
            MemoryProposal { fact: "Il préfère le train.".into(), page: None, why: None },
        ]);
        assert!(note.contains("« Il a une imprimante Brother. » (page materiel/imprimante), because il en reparlera"));
        assert!(note.contains("« Il préfère le train. »"));
        assert!(note.contains("remember"));
    }
}

/// Said when a delegated task fails.
///
/// Not a result — an admission. The alternative is silence, and silence after
/// "je regarde" is the worst outcome of the whole chain: the user waits for an
/// answer that is never coming and has no way to know.
pub const FAILED: &str = "Je n'ai pas réussi à faire ça.";

/// A session the main agent delegated to has finished.
///
/// `None` when the session was not one of ours — the user can launch sessions
/// from the interface, and those answer to the screen, not to the voice.
pub fn finished(
    delegations: &Delegations,
    journal: &mut super::journal::Journal,
    at: Stamp,
    session: SessionId,
    summary: &str,
) -> Option<Returned> {
    let task = delegations.claim(session)?;
    let speak = spoken_from(summary);
    // An empty answer is a failure wearing a success's clothes: the session
    // ended, said nothing usable, and the user would get silence.
    let speak = if speak.trim().is_empty() {
        FAILED.to_string()
    } else {
        speak
    };
    let inform_agent = journal.returned(at, &task, &speak)?;
    Some(Returned {
        speak,
        inform_agent,
        at,
    })
}

/// A session the main agent delegated to has failed.
pub fn failed(
    delegations: &Delegations,
    journal: &mut super::journal::Journal,
    at: Stamp,
    session: SessionId,
    message: &str,
) -> Option<Returned> {
    let task = delegations.claim(session)?;
    // The user hears the admission; the agent is told what actually went
    // wrong, because it may be able to say something more useful next turn.
    let inform_agent = journal.returned(at, &task, format!("échec : {message}"))?;
    Some(Returned {
        speak: FAILED.to_string(),
        inform_agent,
        at,
    })
}

/// Which session is doing which task.
///
/// Two maps rather than one, because both directions are asked for at
/// different moments: the journal knows a task id and wants its session, and a
/// finished session arrives knowing only its own id.
#[derive(Debug, Default)]
pub struct Delegations {
    inner: Mutex<Pairs>,
}

#[derive(Debug, Default)]
struct Pairs {
    by_task: HashMap<String, SessionId>,
    /// The tasks a session still owes an answer to, **in the order they were
    /// sent**. A queue and not one task since 2026-11-23: a follow-up can go
    /// to a session still working on the first instruction, the CLI answers
    /// them in turn, and each answer belongs to its own task.
    by_session: HashMap<SessionId, std::collections::VecDeque<String>>,
    /// Which session did a task that has come back. Kept so the agent can
    /// send a follow-up to that same session later — see
    /// [`Delegations::session_of`].
    ended: HashMap<String, SessionId>,
}

impl Delegations {
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember that this task is running in this session.
    pub fn record(&self, task: impl Into<String>, session: SessionId) {
        let task = task.into();
        let mut pairs = self.inner.lock().expect("delegation map poisoned");
        pairs
            .by_session
            .entry(session)
            .or_default()
            .push_back(task.clone());
        pairs.by_task.insert(task, session);
    }

    /// The task a session has just answered — the oldest it still owed —
    /// forgetting the pairing.
    ///
    /// Forgetting is the point: an answer pairs with exactly one task, and a
    /// pairing that outlived it would make a second, unrelated event look like
    /// an answer to a question nobody asked.
    pub fn claim(&self, session: SessionId) -> Option<String> {
        let mut pairs = self.inner.lock().expect("delegation map poisoned");
        let queue = pairs.by_session.get_mut(&session)?;
        let task = queue.pop_front()?;
        if queue.is_empty() {
            pairs.by_session.remove(&session);
        }
        pairs.by_task.remove(&task);
        pairs.ended.insert(task.clone(), session);
        Some(task)
    }

    pub fn session_for(&self, task: &str) -> Option<SessionId> {
        self.inner
            .lock()
            .expect("delegation map poisoned")
            .by_task
            .get(task)
            .copied()
    }

    /// The session behind a task, running or come back.
    ///
    /// What a follow-up needs: « et ajoute la pop-up » belongs to the session
    /// that has been reading a project for a minute, not to a fresh one that
    /// would read it all again — three of those were opened for one subject
    /// on 2026-11-23.
    pub fn session_of(&self, task: &str) -> Option<SessionId> {
        let pairs = self.inner.lock().expect("delegation map poisoned");
        pairs
            .by_task
            .get(task)
            .or_else(|| pairs.ended.get(task))
            .copied()
    }

    pub fn outstanding(&self) -> usize {
        self.inner
            .lock()
            .expect("delegation map poisoned")
            .by_task
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two instructions to one session, answered in turn: each answer goes
    /// to its own task, and the session stays reachable once both are back.
    #[test]
    fn a_session_answers_its_tasks_in_order_and_stays_reachable() {
        let delegations = Delegations::new();
        let session = SessionId::new();
        delegations.record("t1", session);
        delegations.record("t2", session);
        assert_eq!(delegations.outstanding(), 2);

        assert_eq!(delegations.claim(session).as_deref(), Some("t1"));
        assert_eq!(delegations.session_of("t1"), Some(session), "a follow-up can still find it");
        assert_eq!(delegations.claim(session).as_deref(), Some("t2"));
        assert_eq!(delegations.claim(session), None, "nothing more was asked");
        assert_eq!(delegations.outstanding(), 0);
        assert_eq!(delegations.session_of("t2"), Some(session));
        assert_eq!(delegations.session_of("t9"), None);
    }

    #[test]
    fn the_marked_line_is_what_gets_said() {
        let summary = "J'ai consulté trois sources météo.\n\n\
             Les prévisions concordent.\n\
             À DIRE : Il fera vingt-trois degrés ce matin et vingt-sept cet après-midi.";
        assert_eq!(
            spoken_from(summary),
            "Il fera vingt-trois degrés ce matin et vingt-sept cet après-midi."
        );
    }

    /// A session that quotes its own instructions before following them.
    #[test]
    fn the_last_marker_wins_not_the_first() {
        let summary = "Je dois terminer par À DIRE : une phrase.\n\
             Voilà qui est fait.\n\
             À DIRE : Trois factures sont en retard.";
        assert_eq!(spoken_from(summary), "Trois factures sont en retard.");
    }

    /// As Codex wrote it: the marker after a sentence, on the same line.
    #[test]
    fn a_marker_inside_a_line_still_marks() {
        let summary = "4 membres : aria, aria-core. À DIRE : Le workspace compte quatre membres.";
        assert_eq!(spoken_from(summary), "Le workspace compte quatre membres.");
        // The instruction quoted is not a marker.
        let quoted = "On m'a demandé de finir par « À DIRE : ».\n\nTrois factures.";
        assert_eq!(spoken_from(quoted), "Trois factures.");
    }

    /// Without the marker nothing is invented — what was written is cleaned.
    #[test]
    fn a_missing_marker_degrades_it_does_not_fabricate() {
        let summary = "## Résultat\n\n\
             - **Trois** factures en retard\n\
             - Total : `1 240 €`\n\n\
             Il reste trois factures en retard, pour mille deux cent quarante euros.";
        let spoken = spoken_from(summary);
        assert_eq!(
            spoken,
            "Il reste trois factures en retard, pour mille deux cent quarante euros."
        );
        for noise in ['*', '#', '`'] {
            assert!(!spoken.contains(noise));
        }
    }

    /// Markdown that reaches a TTS is read aloud as punctuation.
    #[test]
    fn markdown_never_reaches_the_voice() {
        let spoken = spoken_from("À DIRE : **Trois** factures, soit `1240` euros.");
        assert_eq!(spoken, "Trois factures, soit 1240 euros.");
    }

    /// Nothing is cut since 2026-11-27: until then, 300 characters, and an
    /// answer on two subjects was heard stopping at « sans… ». Keeping it
    /// short is the session's job, told in its instructions.
    #[test]
    fn what_is_said_runs_from_the_marker_to_the_end_uncut() {
        let plan = "Le module de paiement change, et la base aussi. ".repeat(12);
        let summary = format!("Le détail.\nÀ DIRE : Voici le plan.\n\n{plan}\nPremière question : quelle base ?");
        assert_eq!(
            spoken_from(&summary),
            format!("Voici le plan. {} Première question : quelle base ?", plan.trim())
        );
    }

    #[test]
    fn the_prompt_asks_for_the_line_and_carries_the_context() {
        let call = DelegateTask {
            task: "chercher la météo de demain à Lyon".into(),
            context: Some("l'utilisateur part tôt".into()),
            model: None,
            project: None,
            follows: None,
        };
        let prompt = delegated_prompt(&call, &[], None);
        assert!(prompt.contains("chercher la météo"));
        assert!(prompt.contains("l'utilisateur part tôt"));
        assert!(prompt.contains(SPOKEN_MARKER));
        assert!(prompt.contains("no Markdown"));
        // A task with no file joined says nothing about files, and a machine
        // whose downloads folder was not found says nothing about delivering.
        assert!(!prompt.contains("Files the user joined"), "{prompt}");
        assert!(!prompt.contains("goes in"), "{prompt}");
    }

    /// What ARIA makes for the user is delivered where the user looks.
    ///
    /// The three halves of the instruction, each there for its own reason —
    /// see [`delivery_line`].
    #[test]
    fn what_is_made_for_the_user_is_delivered_to_a_folder_they_open() {
        let call: DelegateTask =
            serde_json::from_value(serde_json::json!({ "task": "écris-moi le compte rendu" }))
                .unwrap();
        let downloads = std::path::PathBuf::from("C:/Users/essai/Downloads");
        let prompt = delegated_prompt(&call, &[], Some(&downloads));

        assert!(prompt.contains("C:/Users/essai/Downloads"), "{prompt}");
        assert!(prompt.contains("unless this task names another folder"), "{prompt}");
        assert!(prompt.contains("Say in your answer where you put it"), "{prompt}");
        // Downloads is for finished things, or it becomes the scratch folder.
        assert!(prompt.contains("Working files stay where you are"), "{prompt}");
        // Still before the line the answer has to end on.
        let at = prompt.find("Downloads").unwrap();
        assert!(at > prompt.find("compte rendu").unwrap(), "after the task");
        assert!(at < prompt.find(SPOKEN_MARKER).unwrap(), "before the finish line");
    }

    /// A document the user handed over reaches the session by path, before the
    /// line it has to finish on.
    #[test]
    fn a_joined_file_travels_with_the_task() {
        let call: DelegateTask =
            serde_json::from_value(serde_json::json!({ "task": "résume ce devis" })).unwrap();
        let joined = crate::attachments::Joined {
            name: "devis.pdf".into(),
            path: std::path::PathBuf::from("C:/dossiers/devis.pdf"),
            weight: "240 Ko".into(),
        };
        let prompt = delegated_prompt(&call, std::slice::from_ref(&joined), None);
        assert!(prompt.contains("devis.pdf (240 Ko) — C:/dossiers/devis.pdf"), "{prompt}");
        let file_at = prompt.find("devis.pdf (240 Ko)").unwrap();
        assert!(file_at > prompt.find("résume ce devis").unwrap(), "after the task");
        assert!(file_at < prompt.find(SPOKEN_MARKER).unwrap(), "before the finish line");
    }

    use super::super::journal::Journal;
    use crate::agent::clock::tests::at;

    fn delegated(task: &str) -> (Delegations, Journal, SessionId) {
        let delegations = Delegations::new();
        let mut journal = Journal::new();
        let session = SessionId::new();
        journal.delegated(at(14, 32), "t1", task);
        delegations.record("t1", session);
        (delegations, journal, session)
    }

    #[test]
    fn the_whole_return_path_in_one_step() {
        let (delegations, mut journal, session) = delegated("chercher la météo");
        let out = finished(
            &delegations,
            &mut journal,
            at(14, 35),
            session,
            "J'ai consulté les prévisions.\nÀ DIRE : Il fera vingt-trois degrés ce matin.",
        )
        .expect("it was ours");

        // Verbatim to the voice, and the number survives.
        assert_eq!(out.speak, "Il fera vingt-trois degrés ce matin.");
        // And the agent learns the task closed, with what was said.
        assert!(out.inform_agent.contains("chercher la météo"));
        assert!(out.inform_agent.contains("vingt-trois"));
        // The moment of the return travels with it, so the journal entry and
        // the message the agent receives name the same minute.
        assert_eq!(out.at, at(14, 35));
    }

    /// A session the user launched from the interface answers to the screen.
    #[test]
    fn a_session_we_did_not_delegate_to_says_nothing_aloud() {
        let (delegations, mut journal, _) = delegated("la météo");
        let someone_else = SessionId::new();
        assert_eq!(
            finished(&delegations, &mut journal, at(14, 35), someone_else, "À DIRE : coucou"),
            None
        );
        assert_eq!(delegations.outstanding(), 1);
    }

    /// Silence after "je regarde" is the worst outcome in the chain.
    #[test]
    fn a_failure_is_admitted_rather_than_swallowed() {
        let (delegations, mut journal, session) = delegated("la météo");
        let out = failed(
            &delegations,
            &mut journal,
            at(14, 35),
            session,
            "le processus a disparu",
        )
        .expect("it was ours");
        assert_eq!(out.speak, FAILED);
        // The agent gets the reason even though the user does not.
        assert!(out.inform_agent.contains("le processus a disparu"));
    }

    #[test]
    fn an_empty_answer_is_a_failure_in_disguise() {
        let (delegations, mut journal, session) = delegated("la météo");
        let out = finished(&delegations, &mut journal, at(14, 35), session, "   \n\n  ")
            .expect("it was ours");
        assert_eq!(out.speak, FAILED);
    }

    #[test]
    fn a_pairing_is_claimed_once_and_only_once() {
        let delegations = Delegations::new();
        let session = SessionId::new();
        delegations.record("t1", session);
        assert_eq!(delegations.session_for("t1"), Some(session));
        assert_eq!(delegations.outstanding(), 1);

        assert_eq!(delegations.claim(session).as_deref(), Some("t1"));
        // A second event from the same session is not an answer to anything.
        assert_eq!(delegations.claim(session), None);
        assert_eq!(delegations.outstanding(), 0);
    }
}

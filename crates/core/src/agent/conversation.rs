//! The orchestration: a request becomes a session, and a session becomes speech.
//!
//! Everything else in [`super`] is a piece; this is what holds them in a line.
//! It owns the journal, the delegations and the waiting phrase, and it does its
//! work **over channels** rather than against a process:
//!
//! ```text
//!   delegate_task ──► launch a session ──► PENDING to the model
//!                                             │
//!                     broker: task.done ──────┘
//!                             │
//!                 ┌───────────┴───────────┐
//!                 ▼                       ▼
//!          speech channel          to-agent channel
//!          (T4 plugs the TTS)      (the main agent is told)
//! ```
//!
//! # Why channels and not calls
//!
//! There is no TTS yet — that is T4 — and the main agent is a subprocess that a
//! test should not have to start. Both are therefore ends of a channel. The
//! consequence is that **the whole of this module tests without a CLI, without
//! a model and without a sound card**, which is the difference between a
//! scenario that can be run on every commit and one that is run once.
//!
//! It is also the right shape for the product: what ARIA says and what ARIA is
//! told are two different streams, and they are allowed to move at different
//! speeds.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::Core;
use crate::agent::clock::{self, Stamp};
use crate::attachments::{self, Attachment, Media};
use crate::agent::delegation::{self, Delegations};
use crate::agent::journal::Journal;
use crate::agent::sentences;
use crate::agent::tools::DelegateTask;
use crate::events::Event;
use crate::providers::{AgentProvider, LaunchSpec};
use crate::permissions::Profile;
use crate::sessions::supervisor::{ReadyKey, Supervisor};

/// How many messages may queue before a slow consumer is a problem worth
/// noticing. Speech is the narrower of the two: nobody listens to a backlog.
const DEPTH: usize = 64;

/// The ends a caller wires up.
pub struct Channels {
    /// What to say, word for word. T4 attaches the TTS here.
    pub speech: mpsc::Receiver<String>,
    /// What to tell the main agent, as a user message.
    pub to_agent: mpsc::Receiver<Told>,
}

/// A user message for the main agent, and whether its answer is ours to say.
///
/// The distinction cost a sentence spoken **twice** on 2026-10-27, 830 ms
/// apart, in the first live run with a voice:
///
/// 1. a session returns, its line is spoken verbatim — which is the whole
///    point of [`super::speak_verbatim`]: no generation, so no drift on the
///    numbers;
/// 2. the agent is told, so it knows the task closed;
/// 3. the agent **answers** — and the system prompt tells it to repeat a
///    returned payload exactly, so it repeats the sentence;
/// 4. the pilot speaks every finished turn.
///
/// Step 3 is correct and step 4 was indiscriminate. A turn the agent took
/// because a *session* came back has already been said; anything it adds is a
/// paraphrase of numbers, which is the one thing this epic exists to prevent.
///
/// # Why it carries the time
///
/// Added on 2026-11-12, for the scenario in [`super::clock`]: the agent could
/// be asked *about* a returned task and answer, and could not be asked **when**
/// and answer anything but a guess. Every message it receives now says when it
/// arrived, which is both halves of a duration — the model subtracts two stamps
/// rather than being told one and asked to remember the other.
///
/// The stamp is taken when the message is **made**, not when it is sent. The
/// channel is where a message can wait: a second utterance inside the filler's
/// grace period sits in the queue, and stamping on the way out would date it to
/// the moment the agent got free rather than the moment the user spoke.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// The user spoke. ARIA answers out loud.
    Said {
        at: Stamp,
        text: String,
        /// The files joined to the turn. See [`crate::attachments`].
        attached: Vec<Attachment>,
    },
    /// The user spoke, and what reaches the agent is the **sound** — epic 10.
    ///
    /// Only a local model that hears is ever sent one. Its text, for the
    /// journal and for an engine that cannot hear, is a placeholder.
    Heard {
        at: Stamp,
        audio: Audio,
        attached: Vec<Attachment>,
    },
    /// A session returned. Context, not a cue to speak.
    Returned { at: Stamp, text: String },
    /// A saved thread, replayed into a fresh session. Context, not a cue.
    ///
    /// Its own variant and not a [`Self::Returned`], although both are silent:
    /// a returned result answers something the agent asked for, and a replay is
    /// a past it is being handed. Collapsing them would make the one place that
    /// tells them apart a comment.
    Resumed { at: Stamp, text: String },
    /// A session is blocked on the user's permission. **A cue to speak**, and
    /// the only one that does not come from the user.
    ///
    /// Its own variant, for the reason [`Self::Resumed`] has one. The three
    /// silent kinds carry something that has already been said or already
    /// happened; this one carries a question nobody has asked yet, and the
    /// agent's answer to it is spoken.
    ///
    /// Nothing is said before it, which is the difference from a returned
    /// result: a card's detail is written to be **read** — `to: …, subject: …`
    /// — and reading that out loud is not an option. So the agent is given the
    /// detail and asks in its own words. That is generation on the way out,
    /// which [`super::delegation`] forbids for a *payload*; a question is not
    /// one, and there is no figure in it to corrupt.
    Asked { at: Stamp, text: String },
}

/// The samples of one turn, 16 kHz mono.
///
/// Its own type so a [`Told`] in a log line prints a length rather than
/// sixteen thousand floats a second.
#[derive(Clone)]
pub struct Audio(pub Arc<[f32]>);

impl std::fmt::Debug for Audio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Audio({} samples)", self.0.len())
    }
}

impl PartialEq for Audio {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0[..] == other.0[..]
    }
}

impl std::ops::Deref for Audio {
    type Target = [f32];
    fn deref(&self) -> &[f32] {
        &self.0
    }
}

impl Told {
    /// The user spoke, now, and the agent hears the sound.
    pub fn heard(audio: Vec<f32>) -> Self {
        Told::Heard {
            at: clock::now(),
            audio: Audio(audio.into()),
            attached: Vec::new(),
        }
    }

    /// The user spoke, now.
    pub fn said(text: impl Into<String>) -> Self {
        Told::Said {
            at: clock::now(),
            text: text.into(),
            attached: Vec::new(),
        }
    }

    /// The same, with files joined.
    pub fn with(mut self, files: Vec<Attachment>) -> Self {
        if let Told::Said { attached, .. } | Told::Heard { attached, .. } = &mut self {
            *attached = files;
        }
        self
    }

    /// The files joined to it. None but on a user's turn.
    pub fn attached(&self) -> &[Attachment] {
        match self {
            Told::Said { attached, .. } | Told::Heard { attached, .. } => attached,
            _ => &[],
        }
    }

    /// A session returned, at a moment its caller already read off the clock.
    pub fn returned(at: Stamp, text: impl Into<String>) -> Self {
        Told::Returned {
            at,
            text: text.into(),
        }
    }

    /// A thread being handed back to a fresh session, now.
    pub fn resumed(text: impl Into<String>) -> Self {
        Told::Resumed {
            at: clock::now(),
            text: text.into(),
        }
    }

    /// A session is blocked on the user, now.
    pub fn asked(text: impl Into<String>) -> Self {
        Told::Asked {
            at: clock::now(),
            text: text.into(),
        }
    }

    pub fn text(&self) -> &str {
        match self {
            Told::Said { text, .. }
            | Told::Returned { text, .. }
            | Told::Resumed { text, .. }
            | Told::Asked { text, .. } => text,
            Told::Heard { .. } => crate::agent::local::HEARD_PLACEHOLDER,
        }
    }

    pub fn at(&self) -> Stamp {
        match self {
            Told::Said { at, .. }
            | Told::Heard { at, .. }
            | Told::Returned { at, .. }
            | Told::Resumed { at, .. }
            | Told::Asked { at, .. } => *at,
        }
    }

    /// The message as the main agent receives it, stamp and all.
    ///
    /// One of the two places a stamp is ever added — see [`super::clock`]. The
    /// pilot sends **this** and never [`Self::text`], and the test below is
    /// what notices if that is ever undone, because the symptom is silent: the
    /// agent keeps working and simply stops knowing what time it is.
    pub fn for_agent(&self) -> String {
        self.for_agent_as(Media::Text)
    }

    /// [`Self::for_agent`], for an engine that takes `media` as blocks: the
    /// files' words follow the user's. The blocks are
    /// [`crate::attachments::blocks`].
    pub fn for_agent_as(&self, media: Media) -> String {
        let mut text = clock::stamped(self.at(), self.text());
        text.push_str(&attachments::prose(self.attached(), media));
        text
    }

    /// Whether the agent's answer to this is ours to say out loud.
    pub fn answer_is_spoken(&self) -> bool {
        matches!(
            self,
            Told::Said { .. } | Told::Heard { .. } | Told::Asked { .. }
        )
    }
}

/// One running conversation.
pub struct Conversation {
    core: Arc<Core>,
    supervisor: Arc<Supervisor>,
    delegations: Arc<Delegations>,
    journal: Mutex<Journal>,
    speech: mpsc::Sender<String>,
    to_agent: mpsc::Sender<Told>,
    /// The waiting phrase just spoken, waiting to be told to the model.
    ///
    /// See [`Conversation::note_waiting`].
    said_while_waiting: Mutex<Option<String>>,
    /// Task identifiers. A counter, not a UUID: it exists to pair a result with
    /// a call inside one conversation, and a short one is legible in a log.
    next_task: AtomicU64,
    /// The user cut ARIA off. Read by the pilot, which owns the turn.
    ///
    /// A [`tokio::sync::Notify`] and not a flag: the pilot waits on it beside
    /// the next message, and a permit kept while it is busy writing one is
    /// exactly right — the cut then lands on the newest turn.
    interrupt: tokio::sync::Notify,
    /// A returned result waits for a turn that only has delegating left to
    /// do. Read by the pilot, which ends that turn. See [`Self::release`].
    release: tokio::sync::Notify,
}

impl Conversation {
    /// Ask the pilot to end the turn a returned result is waiting for.
    ///
    /// Asked for on 2026-11-28 (option B): after `delegate_task`, Antigravity
    /// went on thinking 12 s, once over a minute, and the result waited for
    /// it. What a turn writes after a delegation is never said, so ending it
    /// loses nothing. The pilot only does it for a turn that delegated.
    pub fn release(&self) {
        self.release.notify_one();
    }

    /// Resolves when [`Self::release`] has been called.
    pub async fn released(&self) {
        self.release.notified().await;
    }

    /// Ask the pilot to stop the answer in progress. See [`Core::interrupt_agent`].
    pub fn interrupt(&self) {
        self.interrupt.notify_one();
    }

    /// Resolves when [`Self::interrupt`] has been called.
    pub async fn interrupted(&self) {
        self.interrupt.notified().await;
    }

    pub fn new(core: Arc<Core>) -> (Arc<Self>, Channels) {
        // The core's own, never a fresh one: a session opened by
        // `delegate_task` has to be in the registry `stop_all_sessions` walks,
        // or `STOP` leaves it running with nothing on screen to stop it with.
        let supervisor = Arc::clone(core.supervisor());
        let (speech, speech_rx) = mpsc::channel(DEPTH);
        let (to_agent, to_agent_rx) = mpsc::channel(DEPTH);
        let mut journal = Journal::new();
        // Attached here and not by the caller: the journal is mutated from four
        // places inside this module, and persistence that has to be remembered
        // at a call site is persistence that is eventually forgotten. A core
        // with no `aria.db` makes this a no-op rather than an error.
        journal.attach(Arc::new(ToHistory {
            core: Arc::clone(&core),
        }));
        let conversation = Arc::new(Self {
            core,
            supervisor,
            delegations: Arc::new(Delegations::new()),
            journal: Mutex::new(journal),
            speech,
            to_agent,
            said_while_waiting: Mutex::new(None),
            next_task: AtomicU64::new(1),
            interrupt: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        });
        (
            conversation,
            Channels {
                speech: speech_rx,
                to_agent: to_agent_rx,
            },
        )
    }

    /// What the user said: written down, and handed to the agent.
    ///
    /// Both, through one method, because they are one thing — and the channel
    /// is the same one a returned result travels on, which is also right: a
    /// transcript and a result are both **user messages** to the agent, and
    /// [`super::journal`] already models them that way.
    ///
    /// Synchronous and non-blocking, because the caller is the voice thread —
    /// no runtime, and nothing it may wait on. A full channel means the agent
    /// is wedged; that is worth a line in the log and not worth losing the
    /// capture thread over.
    pub fn heard(&self, text: &str) {
        self.heard_with(text, Vec::new());
    }

    /// [`Self::heard`], with files joined. The journal keeps their names.
    pub fn heard_with(&self, text: &str, attached: Vec<Attachment>) {
        // One read of the clock for both, so the journal and the wire cannot
        // disagree by a minute over a message that straddled the boundary.
        let names = attachments::names(&attached);
        let told = Told::said(text).with(attached);
        self.journal
            .lock()
            .expect("journal poisoned")
            .said(told.at(), format!("{text}{names}"));
        if let Err(e) = self.to_agent.try_send(told) {
            tracing::warn!("the main agent did not receive « {text} »: {e}");
        }
    }

    /// The user spoke, and the agent hears the sound itself — epic 10.
    ///
    /// The journal gets the placeholder: there are no words yet, and a thread
    /// reopened later is replayed as text. Same non-blocking rule as
    /// [`Self::heard`], for the same caller.
    pub fn heard_audio(&self, audio: Vec<f32>) {
        self.heard_audio_with(audio, Vec::new());
    }

    /// [`Self::heard_audio`], with files joined.
    pub fn heard_audio_with(&self, audio: Vec<f32>, attached: Vec<Attachment>) {
        let names = attachments::names(&attached);
        let told = Told::heard(audio).with(attached);
        self.journal
            .lock()
            .expect("journal poisoned")
            .said(told.at(), format!("{}{names}", told.text()));
        if let Err(e) = self.to_agent.try_send(told) {
            tracing::warn!("the main agent did not receive a voice message: {e}");
        }
    }


    /// Put a saved thread back, and hand it to the agent as context.
    ///
    /// What clicking an old conversation in the left-hand menu does, **in a
    /// freshly started pilot**. That part matters and is not this function's to
    /// enforce: the CLI keeps its own history for the life of its process, so
    /// replaying a thread into the session that just held another one would
    /// leave both in its context and let it answer a question from the thread
    /// the user left. `app/` therefore drops the pilot and starts a new one,
    /// which is exactly what dropping it is built to do.
    ///
    /// The agent is told, and its answer is **not** spoken: a replay is a past
    /// being handed over, not a cue. Whatever it says back — an acknowledgement,
    /// most likely — stays inside the session.
    pub async fn resume(&self, entries: Vec<crate::agent::journal::Entry>) {
        self.restore_sessions();
        let replay = {
            let mut journal = self.journal.lock().expect("journal poisoned");
            journal.restore(entries);
            journal.replay()
        };
        let Some(replay) = replay else {
            // An empty thread is a new conversation by another name. Sending a
            // header with nothing under it would only puzzle the model.
            return;
        };
        if self.to_agent.send(Told::resumed(replay)).await.is_err() {
            tracing::warn!("the main agent did not receive the resumed thread");
        }
    }

    /// Put the reopened conversation's sessions back within reach.
    ///
    /// # What this is, and what it deliberately is not
    ///
    /// Closing ARIA loses its sessions, and that is the behaviour asked for on
    /// 2026-12-12: a new run starts on a new thread, and whatever the user
    /// asks for next is done by a new session. Nothing here changes that.
    ///
    /// What it changes is **clicking an old conversation**. Until now that
    /// replayed the words and nothing else: the rows were kept in `aria.db`,
    /// listed in the panel, and no part of the agent could name them — so
    /// « et la météo à Lyon ? » on a reopened thread opened a third session to
    /// learn again what the second one already knew.
    ///
    /// The sessions are put back as **reachable**, not as running: nothing is
    /// resumed here. The CLI is only started again if a follow-up actually
    /// goes to one ([`crate::Core::deliver_to_session`]), and if it cannot be,
    /// that call opens a fresh session and marks the row expired, as it
    /// already did.
    fn restore_sessions(&self) {
        let Some(conversation) = self.core.current_conversation() else {
            return;
        };
        let kept = self.core.project_sessions(conversation);
        // Oldest first: `Delegations::reachable` hands them back reversed, and
        // the one used last is the subject the user is most likely returning
        // to.
        for session in kept.iter().rev() {
            // A row marked expired has already failed a resume once. Offering
            // it again would send the agent to a session that cannot answer,
            // and the fallback — a new session — is what it would get anyway,
            // after a wasted turn.
            if session.expired {
                continue;
            }
            let id = format!("t{}", self.next_task.fetch_add(1, Ordering::Relaxed));
            self.delegations.restore(&id, session.id, &session.title);
        }
        let restored = kept.iter().filter(|s| !s.expired).count();
        if restored > 0 {
            tracing::info!(%conversation, restored, "the thread's sessions are reachable again");
        }
    }

    /// A session of ours is blocked on the user: tell the agent to ask.
    ///
    /// Three conditions, and each one removes a way for ARIA to talk when it
    /// should not:
    ///
    /// - **still waiting.** The registry's auto-approvals publish the same
    ///   event and are never filed at the desk, so asking the desk is what
    ///   tells a question from a decision already taken. Without it every
    ///   recognised command would be announced out loud.
    /// - **ours.** A session the user started in the window is in front of
    ///   them, with its card under it; ARIA speaking over that is noise.
    /// - **once.** The event is published once per request, and a request
    ///   never expires, so nothing here repeats itself.
    fn permission_waiting(&self, request: &crate::permissions::PermissionRequest) {
        if !self.delegations.knows(request.session) {
            return;
        }
        if !self
            .core
            .pending_permissions()
            .iter()
            .any(|open| open.id == request.id)
        {
            return;
        }
        let told = Told::asked(delegation::waiting_note(request));
        if let Err(e) = self.to_agent.try_send(told) {
            // Not fatal, and the card is still on screen: the user can always
            // answer in the window. Worth a line, because the symptom is a
            // session that waits in silence.
            tracing::warn!("the main agent was not told a request is waiting: {e}");
        }
    }

    /// The sessions the agent may come back to, newest first, for the
    /// catalogue it is served each turn.
    ///
    /// Read from here rather than from the store: this is the live pairing,
    /// and a session the agent can actually reach is the only one worth
    /// offering it. The store's rows are the interface's business.
    pub fn reachable(&self, most: usize) -> Vec<delegation::Reachable> {
        self.delegations.reachable(most)
    }

    /// How many entries the live journal holds.
    ///
    /// The count `Pilot::conversation` has promised a caller since it was
    /// written. It reads the **live** journal and not the store, which is the
    /// distinction that matters when there is nowhere to write: the thread is
    /// still a thread.
    pub fn turns(&self) -> usize {
        self.journal
            .lock()
            .expect("journal poisoned")
            .entries()
            .len()
    }

    /// What ARIA said on its own, for the record.
    pub fn answered(&self, text: &str) {
        self.journal
            .lock()
            .expect("journal poisoned")
            .answered(clock::now(), text);
    }

    /// The entry point the MCP tool handler calls.
    ///
    /// Answers **immediately** with [`crate::agent::journal::PENDING`], whatever
    /// the task turns out to cost: a tool call is a question that wants an
    /// answer now, and holding it open would stall the turn of speech behind a
    /// session that may run for minutes.
    pub async fn delegate(
        &self,
        provider: &dyn AgentProvider,
        call: DelegateTask,
    ) -> anyhow::Result<String> {
        let id = format!("t{}", self.next_task.fetch_add(1, Ordering::Relaxed));
        // The files the user last joined. Read here, where a delegation starts,
        // because the post has the document *in its message* and the session
        // has only this prompt — see `crate::attachments`.
        let files = self.core.joined_files();
        // And where what the session makes for the user goes: a folder they
        // open, rather than the one the session happens to run in.
        let deliveries = self.core.home().deliveries;
        let prompt = delegation::delegated_prompt(&call, &files, deliveries.as_deref());

        // A follow-up goes to the session that already holds the subject —
        // live, or resumed from its id. Only when that cannot be done does it
        // fall through to a new session, and the log says why: an unknown id,
        // or a session that cannot be reached any more.
        if let Some(previous) = call.follows.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            match self.delegations.session_of(previous) {
                Some(session) => match self
                    .core
                    .deliver_to_session(session, &with_its_tiles(prompt.clone(), &self.core.tiles().shown_by(session)))
                    .await
                {
                    Ok(reached) => {
                        tracing::info!(task = %call.task, follows = previous, "follow-up sent to the same session");
                        // Whatever this session was waiting on, the agent has
                        // just decided this is the answer. Cleared for **this**
                        // session only: another one's question is still
                        // standing, and must go on saying so.
                        self.delegations.answered(reached);
                        self.delegations.record(&id, reached, &call.task);
                        let pending = self
                            .journal
                            .lock()
                            .expect("journal poisoned")
                            .delegated(clock::now(), id.as_str(), call.task);
                        return Ok(format!("Task {id}, follows {previous}. {pending}"));
                    }
                    Err(e) => tracing::warn!(
                        follows = previous,
                        "the task's session no longer answers, a new one is opened: {e:#}"
                    ),
                },
                None => tracing::warn!(
                    follows = previous,
                    "unknown task for a follow-up: a new session is opened"
                ),
            }
        }

        // The tier becomes a model **here**, because this is the one place that
        // holds both: the voice agent asked for `rapide` or `expert`, and only
        // the provider knows which of its models that is. A tier the engine has
        // no model for falls back rather than refusing — see
        // `providers::model_for`; an engine with no list at all names nothing,
        // and the session runs on that engine own default, which is what every
        // delegated session did until 2026-11-12.
        let tier = call.tier();
        let model = crate::providers::model_for(&provider.models(), tier).map(|m| m.id.clone());
        tracing::info!(
            task = %call.task,
            tier = tier.word(),
            model = ?model,
            "task delegated"
        );

        // An ordinary task goes to the session kept ready, whose connectors
        // are already up: about seven seconds saved (2026-11-29). Only one
        // launched exactly as this one would be — see `ReadyKey`.
        let profile = self.core.default_profile();
        // A task carrying files is not one of those: the ready session was
        // launched before the files existed, and `--add-dir` is a launch flag.
        // Seven seconds against a session that cannot open the document it was
        // handed is not a trade worth making.
        let ordinary = tier == crate::providers::ModelTier::Standard
            && call.project.as_deref().is_none_or(|p| p.trim().is_empty())
            && files.is_empty();
        let key = ReadyKey { engine: provider.id(), model: model.clone(), profile };
        let taken = if ordinary {
            self.supervisor.take_ready(&self.core, &key, call.task.clone(), &prompt).await
        } else {
            None
        };
        let session = match taken {
            Some(session) => session,
            None => {
                self.supervisor
                    .launch(
                        &self.core,
                        provider,
                        call.task.clone(),
                        session_spec(&self.core, prompt, profile, model, granted_dirs(&self.core)),
                    )
                    .await?
            }
        };
        // The next one, launched while this one works.
        keep_one_ready(&self.core);

        // Recorded only once the session exists. A pairing made before the
        // launch would survive a failed launch and wait for a result from a
        // process that never started.
        self.delegations.record(&id, session, &call.task);
        // Every session, since 2026-12-12, and `Core::remember_session` holds
        // the argument: a thread reopened has to be able to reach the session
        // that already knows the subject, and the agent naming a project was
        // not a reliable way to decide which those are. `project` keeps its
        // own meaning — several sessions under one name — and stays the
        // agent's to set. Written here and not in the supervisor because this
        // is where the agent's answer is.
        let project = call.project.as_deref().map(str::trim).unwrap_or_default();
        self.core.remember_session(session, project);
        let pending = self
            .journal
            .lock()
            .expect("journal poisoned")
            .delegated(clock::now(), id.as_str(), call.task);
        // The id comes first: it is what `follows` takes, and the model reads
        // it here, at the moment it may want to add to the task.
        Ok(format!("Task {id}. {pending}"))
    }

    /// Turn one broker event into speech, if it is ours to speak.
    ///
    /// Public and synchronous on purpose: the scenario test drives it directly,
    /// which is what lets the whole return path be exercised without a runtime
    /// full of tasks.
    pub fn on_event(&self, event: &Event) -> Option<delegation::Returned> {
        // Read here rather than in `emit`, because this is the moment the
        // result exists. `emit` awaits two channels, and a stamp taken after
        // that would date the result to whenever the queue drained.
        let at = clock::now();
        let mut journal = self.journal.lock().expect("journal poisoned");
        match event {
            Event::TaskDone { session, summary } => {
                let mut returned =
                    delegation::finished(&self.delegations, &mut journal, at, *session, summary)?;
                // Said so the agent ties « montre-moi la carte » to this task
                // and sends it with `follows`, instead of opening a session
                // that would draw a second tile.
                if !self.core.tiles().shown_by(*session).is_empty() {
                    returned.inform_agent.push_str(" (Its tile is on screen.)");
                }
                // A session that needs answers asks them one at a time
                // (2026-11-27), and the answer must reach that session, not
                // open another. Said here, where it applies, rather than in
                // the system prompt, which pays for it on every turn.
                if let Some(question) = sentences::question_asked(&returned.speak) {
                    returned.inform_agent.push_str(" (The answer goes to this task, with follows.)");
                    // And held, so it outlives this one message. On 2026-12-12
                    // two sessions asked a question a second apart; the note
                    // above said « this task » to each of them, which names
                    // nothing once there are two. The catalogue lists them by
                    // id from now on — see `Delegations::asked`.
                    self.delegations.asked(*session, question);
                }
                let proposals = self.core.take_memory_proposals(*session);
                returned
                    .inform_agent
                    .push_str(&delegation::proposals_note(&proposals));
                Some(returned)
            }
            Event::TaskError { session, message } => {
                // A failed task's proposals are not worth more than its result.
                self.core.take_memory_proposals(*session);
                delegation::failed(&self.delegations, &mut journal, at, *session, message)
            }
            _ => None,
        }
    }

    /// Send a returned result down both channels.
    pub async fn emit(&self, returned: delegation::Returned) {
        // Speech first. The agent being told is bookkeeping; the user waiting
        // is not.
        let _ = self.speech.send(returned.speak).await;
        let _ = self
            .to_agent
            .send(Told::returned(returned.at, returned.inform_agent))
            .await;
    }

    /// Say something that did not come from a session — a waiting phrase, or
    /// the main agent's own answer.
    pub async fn say(&self, text: impl Into<String>) {
        let _ = self.speech.send(text.into()).await;
    }

    /// Remember that ARIA has just covered a wait out loud.
    ///
    /// # Why the model is told, and not merely silenced
    ///
    /// Muting its words after a delegation stops the stutter but leaves the
    /// model writing into a void: it believes it is announcing something, and
    /// spends tokens and a turn's worth of latency doing it. Telling it what
    /// was already said lets it **adapt** instead of being overruled — which
    /// is what the user asked for on 2026-10-30, and the better shape: a
    /// mechanism that informs beats one that only forbids.
    ///
    /// The channel is the tool's own result. `delegate_task` already answers
    /// immediately with [`super::journal::PENDING`]; naming the phrase there
    /// costs no extra round trip and arrives exactly when it is useful.
    pub fn note_waiting(&self, phrase: &str) {
        *self.said_while_waiting.lock().expect("filler poisoned") = Some(phrase.to_string());
    }

    /// Take that phrase, once.
    ///
    /// Taken rather than read, so it cannot leak into a later turn and tell
    /// the model about a sentence spoken a minute ago.
    pub fn waiting_phrase(&self) -> Option<String> {
        self.said_while_waiting
            .lock()
            .expect("filler poisoned")
            .take()
    }

    pub fn outstanding(&self) -> usize {
        self.delegations.outstanding()
    }

    /// Watch the broker and speak what comes back.
    ///
    /// Spawned once per conversation. It survives a lagged subscription rather
    /// than ending: dropping out here would mean a delegation that silently
    /// never answers, which is the failure this whole module exists to avoid.
    ///
    /// # Never in the middle of an answer
    ///
    /// Fixed on 2026-11-27. A result used to go to the speech channel the
    /// moment it came back, and the agent's sentences travel on that same
    /// channel as they are written: a result that came back while an answer
    /// was streaming was said **between two of its sentences**. It now waits in
    /// [`hold_returns`] for the answer to end and its speech to be out.
    pub fn watch(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let conversation = Arc::clone(self);
        let mut events = conversation.core.broker().subscribe();
        let (returns, held) = mpsc::unbounded_channel();
        tokio::spawn(hold_returns(Arc::clone(self), held));
        keep_one_ready(&conversation.core);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(envelope) => {
                        // Off is ARIA at her minimum: the session kept ready
                        // goes, and comes back when she leaves it.
                        if let Event::AudioMode { mode, .. } = &envelope.event {
                            if *mode == crate::audio::AudioMode::Off {
                                conversation.core.supervisor().drop_ready();
                            } else {
                                keep_one_ready(&conversation.core);
                            }
                        }
                        // Not a `Returned`: nothing is said before it, and the
                        // agent's answer to it *is* spoken. See
                        // `permission_waiting`.
                        if let Event::PermissionRequest { request } = &envelope.event {
                            conversation.permission_waiting(request);
                        }
                        if let Some(returned) = conversation.on_event(&envelope.event) {
                            // Unbounded, and that is safe: one entry per
                            // delegated task, and waiting here would stall
                            // the event stream behind an answer.
                            let _ = returns.send(returned);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        // A missed event may have been a result. Say so loudly:
                        // the symptom is a task that answers nothing, and
                        // nothing else would explain it.
                        tracing::warn!(
                            missed,
                            "the conversation fell behind the stream — a result may have been missed"
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        })
    }
}

/// Longest a returned result waits for the floor. Past it, it is said anyway:
/// a stale `Listening` — a fragment heard and never ended — must not keep a
/// result unsaid, and silence after « je regarde » is the worst outcome.
pub const MAX_HOLD: std::time::Duration = std::time::Duration::from_secs(60);

/// How long a result waits for a silent turn before that turn is asked to
/// end. Long enough for a turn that was about to finish to do so by itself.
pub const RELEASE_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether a returned result may be said now.
///
/// Not while the main agent is writing an answer, not while anyone is
/// speaking. Unlike a hook's news, it does not wait for a question to be
/// answered: the user asked for this result.
pub fn may_return(answering: bool, quiet: bool, waited: std::time::Duration) -> bool {
    waited >= MAX_HOLD || (!answering && quiet)
}

/// Say returned results, in order, once the floor is free.
///
/// The marks are read all the time, not only while something waits: a
/// `TurnBegan` missed while idle would leave an answer looking finished.
async fn hold_returns(
    conversation: Arc<Conversation>,
    mut held: mpsc::UnboundedReceiver<delegation::Returned>,
) {
    use std::collections::VecDeque;
    use std::time::Instant;

    let mut marks = conversation.core.marks();
    let mut watch = crate::hooks::live::Watch::default();
    let mut waiting: VecDeque<(Instant, delegation::Returned)> = VecDeque::new();
    let mut release_asked = false;
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
    loop {
        tokio::select! {
            mark = marks.recv() => match mark {
                Ok(marked) => watch.saw(&marked.mark, marked.at),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            },
            returned = held.recv() => match returned {
                Some(returned) => waiting.push_back((Instant::now(), returned)),
                None => return,
            },
            _ = tick.tick() => {
                let now = Instant::now();
                let voice = conversation.core.voice_state();
                watch.note_voice(voice, now);
                if waiting.is_empty() {
                    continue;
                }
                let oldest = now.duration_since(waiting[0].0);
                let (answering, quiet) = (watch.answering(now), watch.quiet(voice, now));
                if !may_return(answering, quiet, oldest) {
                    // Held by a turn nobody hears: ask once for it to end.
                    // The pilot ends it only if it delegated.
                    if answering && quiet && oldest >= RELEASE_AFTER && !release_asked {
                        release_asked = true;
                        conversation.release();
                    }
                    continue;
                }
                release_asked = false;
                if oldest >= MAX_HOLD {
                    tracing::warn!("a result waited {} s: said anyway", oldest.as_secs());
                }
                // All of them: nothing is being answered, so they follow one
                // another and nothing else comes between.
                while let Some((_, returned)) = waiting.pop_front() {
                    conversation.emit(returned).await;
                }
            }
        }
    }
}

/// A follow-up, told which of its tiles are still on screen.
///
/// Asked for on 2026-11-23: « la durée d'un trajet », then
/// « affiche-moi la carte », gave two tiles where the user wanted the first one
/// completed. The session has the URI somewhere in its history; this puts it
/// next to the request, where it is read.
fn with_its_tiles(mut prompt: String, tiles: &[(String, String)]) -> String {
    if tiles.is_empty() {
        return prompt;
    }
    let list = tiles
        .iter()
        .map(|(uri, title)| {
            if title.is_empty() {
                uri.clone()
            } else {
                format!("{uri} « {title} »")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    prompt.push_str(&format!(
        "\n\nYour tiles still on screen: {list}. If this adds to or changes one, \
         refresh it with refresh_tile instead of showing a new one."
    ));
    prompt
}

/// Writes every journal entry into `aria.db`, under whichever thread is live.
///
/// It asks the core which thread that is on **each** entry rather than holding
/// one: the user can click another line in the left-hand menu at any moment,
/// and a sink that captured an identifier would keep filing new turns under the
/// conversation they left.
struct ToHistory {
    core: Arc<Core>,
}

impl crate::agent::journal::Sink for ToHistory {
    fn append(&self, entry: &crate::agent::journal::Entry) {
        let Some(thread) = self.core.current_conversation() else {
            // No thread open — a unit test, or a run with nowhere to write.
            // The conversation goes on; only the saving is lost.
            return;
        };
        self.core
            .with_history("writing a turn", |history| {
                history.append(thread, entry)
            });
    }
}

/// Every folder a session is granted beyond the one it runs in: the files the
/// user joined, and where what it makes for them is delivered.
fn granted_dirs(core: &Core) -> Vec<PathBuf> {
    let mut dirs = core.joined_dirs();
    if let Some(dir) = core.home().deliveries
        && !dirs.contains(&dir)
    {
        dirs.push(dir);
    }
    dirs
}

/// How a delegated session is launched: the same for one launched cold and one
/// kept ready, or the ready one would not be the session the task asked for.
fn session_spec(
    core: &Core,
    prompt: String,
    profile: Profile,
    model: Option<String>,
    granted: Vec<PathBuf>,
) -> LaunchSpec {
    LaunchSpec {
        prompt,
        profile,
        granted,
        // Decision 108: `~/.aria/subagents` unless something says otherwise.
        // `None` was not "nowhere" — it was "wherever the application was
        // launched from", which in development is this repository, and which
        // no task asked for.
        //
        // A task about a project still belongs in that project's folder; this
        // is the floor, not the rule. Naming one per task is the open half —
        // see `docs/todos/task-working-directory.md`.
        cwd: core.home().subagents_dir,
        resume: None,
        max_turns: None,
        max_budget_usd: None,
        model,
        relay: None,
        asker: None,
        mcp_servers: Vec::new(),
        policy: None,
        // Both filled by the supervisor, which is the one place that knows
        // the session's token and the user's paths.
        instructions_file: None,
    }
}

/// Keep one session ready for the next ordinary task: the default engine, tier
/// `standard`, the current profile. In the background; nothing while ARIA is
/// off, where she is at her minimum.
pub fn keep_one_ready(core: &Arc<Core>) {
    if core.audio_mode() == crate::audio::AudioMode::Off {
        return;
    }
    let Some(provider) = core.provider() else { return };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let core = Arc::clone(core);
    runtime.spawn(async move {
        let model = crate::providers::model_for(&provider.models(), crate::providers::ModelTier::Standard)
            .map(|m| m.id.clone());
        let profile = core.default_profile();
        let key = ReadyKey { engine: provider.id(), model: model.clone(), profile };
        // The delivery folder, and only that: it is the same whatever the task
        // turns out to be, so a session kept ready can be granted it in
        // advance. The folders of joined files cannot — they are not known yet,
        // which is why a task carrying one is launched fresh instead of taken
        // from here. See `Conversation::delegate`.
        let granted = core.home().deliveries.into_iter().collect();
        let spec = session_spec(&core, String::new(), profile, model, granted);
        core.supervisor().prepare(&core, provider.as_ref(), key, spec).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::clock::tests::at;

    /// The invariant the pilot depends on, and the reason it is asserted here
    /// rather than trusted: the symptom of losing it is silent. The agent keeps
    /// answering and simply stops knowing what time it is, which shows up weeks
    /// later as a confidently wrong duration said out loud.
    #[test]
    fn what_leaves_for_the_agent_carries_the_date_and_the_minute() {
        let told = Told::returned(at(14, 47), "Résultat de la tâche « l'heure » : ...");
        assert_eq!(
            told.for_agent(),
            "[2026-11-12 14:47] Résultat de la tâche « l'heure » : ..."
        );
        // And the text alone is still the text alone, because the journal and
        // the log want it unstamped.
        assert!(!told.text().contains('['));
    }

    /// A message is dated when it is **made**, not when the channel drains.
    ///
    /// The channel is where a message waits — a second utterance inside the
    /// filler's grace period sits in the queue — so stamping on the way out
    /// would date it to the moment the agent got free rather than the moment
    /// the user spoke. Here: a stamp taken before the two sends still survives
    /// them.
    #[test]
    fn the_stamp_is_the_moment_of_the_message_and_not_of_the_send() {
        let told = Told::returned(at(9, 5), "revenu");
        let travelled = told.clone();
        assert_eq!(travelled.at(), at(9, 5));
        assert_eq!(travelled.for_agent(), "[2026-11-12 09:05] revenu");
    }

    /// The follow-up names the tile to refresh, and says nothing when there is
    /// none.
    #[test]
    fn a_follow_up_is_told_which_tile_to_refresh() {
        assert_eq!(with_its_tiles("affiche la carte".into(), &[]), "affiche la carte");
        let told = with_its_tiles(
            "affiche la carte".into(),
            &[("ui://aria/tile/3".into(), "Trajet".into())],
        );
        assert!(told.starts_with("affiche la carte"));
        assert!(told.contains("ui://aria/tile/3 « Trajet »"));
        assert!(told.contains("refresh_tile"));
    }

    /// The rule, alone: free floor, or held long enough.
    #[test]
    fn a_result_waits_for_the_answer_and_the_voice_but_not_forever() {
        use std::time::Duration;
        let soon = Duration::from_secs(1);
        assert!(may_return(false, true, soon));
        assert!(!may_return(true, true, soon), "an answer is being written");
        assert!(!may_return(false, false, soon), "someone is speaking");
        assert!(may_return(true, false, MAX_HOLD), "never left unsaid");
    }

    /// The fault, end to end: a result that comes back while the agent is
    /// answering is not said between two of its sentences, but after them.
    #[tokio::test]
    async fn a_result_is_never_said_in_the_middle_of_an_answer() {
        use crate::agent::marks::Mark;
        use std::time::Duration;

        let core = Core::new();
        let (conversation, mut channels) = Conversation::new(Arc::clone(&core));
        conversation.watch();
        let session = core.open_session("météo", None);
        conversation
            .journal
            .lock()
            .unwrap()
            .delegated(clock::now(), "t1", "la météo");
        conversation.delegations.record("t1", session, "la météo");
        // Subscribed: the hold reads the marks from its first tick.
        tokio::time::sleep(Duration::from_millis(50)).await;

        core.mark(Mark::TurnBegan { aloud: true });
        conversation.say("Le fichier markdown est actualisé.").await;
        core.finish_session(session, "À DIRE : Il fera vingt-trois degrés.");
        tokio::time::sleep(Duration::from_millis(400)).await;
        conversation.say("Je relance la compilation.").await;
        core.mark(Mark::TurnFinished { aloud: true, text: "…".into() });

        let mut said = Vec::new();
        for _ in 0..3 {
            said.push(
                tokio::time::timeout(Duration::from_secs(2), channels.speech.recv())
                    .await
                    .expect("said in time")
                    .unwrap(),
            );
        }
        assert_eq!(
            said,
            [
                "Le fichier markdown est actualisé.",
                "Je relance la compilation.",
                "Il fera vingt-trois degrés.",
            ]
        );
    }

    /// Option B, 2026-11-28: a result held by a turn that goes on in silence
    /// asks for that turn to end, after [`RELEASE_AFTER`] and not before.
    #[tokio::test]
    async fn a_result_held_by_a_silent_turn_asks_for_it_to_end() {
        use crate::agent::marks::Mark;
        use std::time::Duration;

        let core = Core::new();
        let (conversation, _channels) = Conversation::new(Arc::clone(&core));
        conversation.watch();
        let session = core.open_session("cargo", None);
        conversation
            .journal
            .lock()
            .unwrap()
            .delegated(clock::now(), "t1", "les membres");
        conversation.delegations.record("t1", session, "les membres");
        tokio::time::sleep(Duration::from_millis(50)).await;

        // The turn delegated and goes on thinking; the result comes back.
        core.mark(Mark::TurnBegan { aloud: true });
        core.finish_session(session, "À DIRE : Quatre membres.");
        let early = tokio::time::timeout(RELEASE_AFTER / 2, conversation.released()).await;
        assert!(early.is_err(), "asked before the turn had a chance to end");
        tokio::time::timeout(Duration::from_secs(2), conversation.released())
            .await
            .expect("the silent turn is asked to end");
    }

    /// Only a turn the **user** opened is answered out loud. A session's result
    /// has already been spoken verbatim; the agent is told for context.
    #[test]
    fn only_the_users_own_turn_is_answered_aloud() {
        assert!(Told::said("bonjour").answer_is_spoken());
        assert!(!Told::returned(at(9, 5), "revenu").answer_is_spoken());
        // The one cue that does not come from the user: a session blocked on
        // a permission. The agent's answer to it is a question, and a question
        // nobody hears is a session that waits for ever.
        assert!(Told::asked("a session is blocked").answer_is_spoken());
        assert!(!Told::resumed("un fil").answer_is_spoken());
    }

    /// The files leave with the turn: their words on the wire, their names in
    /// the journal, never their content.
    #[tokio::test]
    async fn a_turn_carries_its_files_and_the_journal_their_names() {
        let core = Core::new();
        let (conversation, mut channels) = Conversation::new(Arc::clone(&core));
        let image = Attachment::png("capture.png", b"\x89PNG");
        let on_disk = image.path.clone().expect("a capture is written down");
        conversation.heard_with("tu vois ?", vec![image]);

        let told = channels.to_agent.recv().await.unwrap();
        assert_eq!(told.attached().len(), 1);
        assert!(told.for_agent_as(Media::Blocks).contains("« capture.png »: the image follows"));
        // An engine that takes no blocks is given the file instead, which it
        // can hand to a session: the capture is on disk since 2026-12-09.
        assert!(told.for_agent().contains(&on_disk.display().to_string()));
        let _ = std::fs::remove_file(on_disk);

        let journal = conversation.journal.lock().unwrap();
        let said = format!("{:?}", journal.entries());
        assert!(said.contains("attachments: capture.png"), "{said}");
        assert!(!said.contains("iVBO"), "no base64 in the journal: {said}");
    }
}

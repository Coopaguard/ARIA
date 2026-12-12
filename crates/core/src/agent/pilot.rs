//! What marries the agent's process to the conversation.
//!
//! Everything else under [`super`] is a piece that can be tested on its own.
//! This is the wiring, and it is deliberately thin: three tasks, no decisions.
//! Every judgement it could have made is somewhere else — [`super::filler`]
//! decides whether to cover a wait, [`super::delegation`] decides what is worth
//! saying out loud, [`crate::mcp::voice`] decides what the agent may call.
//!
//! ```text
//!    core.heard_turn ──► Conversation::heard ──► to_agent ──► Speaker::say
//!                                                                  │
//!                                              Speech ◄────────── process
//!                                                 │
//!                          ┌──────────────────────┤
//!                          ▼                      ▼
//!                    Delta / Finished         ToolUse
//!                          │                (the MCP server
//!                     speech channel         already handled it)
//!                          │
//!                   Core::spoke ──► the window
//!                          └──────► the TTS, when T4 exists
//! ```
//!
//! # Why the speech channel is drained here and not by the TTS
//!
//! Because there is no TTS yet, and the alternative would be a channel nobody
//! reads — which fills, and then wedges the conversation. So the pilot drains
//! it into the event stream, where the window shows it. When T4 arrives it
//! takes the same channel and the pilot stops publishing from it; the event
//! stays, because a window that reconnects has to see what was said and an
//! audio pipeline cannot be re-read.
//!
//! # What this does not do
//!
//! It does not restart the agent. A CLI that dies takes the post with it and
//! says so in the log; bringing it back is a decision about state — what the
//! journal holds, whether the user is told — and nothing here is equipped to
//! make it.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;

use super::conversation::{Channels, Conversation, Told};
use super::filler::{self, Filler, Waiting};
use super::api::{self, ApiAgent, ApiConfig};
use super::local::{self, LocalAgent, LocalConfig};
use super::marks::Mark;
use super::sentences;
use super::session::{Config, MainAgent, Speaker, Speech};
use crate::Core;
use crate::audio::VoiceState;

/// What the window says when the main agent cannot answer, from the error.
///
/// A login that ran out is singled out: it is the one failure the user fixes
/// alone, in a terminal, and Claude Code's own message says it in English at
/// the bottom of a log. Seen on 2026-11-27, with a window that said nothing.
pub fn agent_fault(error: &str) -> String {
    if needs_login(error) {
        return crate::tr!(
            fr: "Claude Code demande une nouvelle connexion : lance « claude auth login » \
                 dans un terminal, puis Réessayer.",
            en: "Claude Code asks for a new login: run « claude auth login » in a \
                 terminal, then Retry.",
        )
        .into();
    }
    let first = error.lines().next().unwrap_or(error).trim();
    let mut short: String = first.chars().take(160).collect();
    if short.len() < first.len() {
        short.push('…');
    }
    match crate::lang::current() {
        crate::lang::Lang::Fr => format!("L'agent principal ne répond pas : {short}"),
        crate::lang::Lang::En => format!("The main agent is not answering: {short}"),
    }
}

/// The CLI's login ran out, or was never made.
pub fn needs_login(error: &str) -> bool {
    let lower = error.to_lowercase();
    lower.contains("auth login") || lower.contains("failed to authenticate")
}

/// The half of the agent the pilot speaks through, whichever engine it is.
///
/// An enum and not a trait object: there are five, the pilot is the only
/// caller, and a `match` says plainly what differs — which is very little.
enum Mouth {
    Cli(Speaker),
    Local(local::Input),
    /// An ACP engine — Antigravity CLI. See [`super::acp`].
    Acp(super::acp::Voice),
    /// Codex CLI, through its app server. See [`super::codex`].
    Codex(super::codex::Voice),
    /// Mistral Vibe, over ACP. See [`super::vibe`].
    Vibe(super::vibe::Voice),
    /// A completion API over HTTP. See [`super::api`].
    Api(api::Input),
}

impl Mouth {
    async fn say(&mut self, told: &Told) -> Result<()> {
        match self {
            // `for_agent`, never `text`: this is where the date and time are
            // put on the message. See `super::clock`.
            Mouth::Cli(speaker) => {
                if matches!(told, Told::Heard { .. }) {
                    // Nothing in the chain sends sound to the CLI; if it ever
                    // does, the placeholder goes rather than nothing.
                    tracing::warn!("a voice message sent to the CLI, which does not hear");
                }
                // Joined images and PDFs go as blocks: Claude Code sees them.
                let blocks = crate::attachments::blocks(told.attached());
                speaker
                    .say_with(&told.for_agent_as(crate::attachments::Media::Blocks), blocks)
                    .await
            }
            // The local engine stamps the message itself, because a heard
            // turn carries its stamp beside the audio rather than in a string.
            Mouth::Local(input) => input.say(told).await,
            // The API post stamps nothing itself: a message reaches it as the
            // text every engine but the local one gets.
            Mouth::Api(input) => input.say(told).await,
            Mouth::Acp(voice) => voice.say(&told.for_agent()).await,
            Mouth::Codex(voice) => voice.say(&told.for_agent()).await,
            Mouth::Vibe(voice) => voice.say(&told.for_agent()).await,
        }
    }

    /// Stop the answer being written. The CLI only: the local engine has no
    /// such request, and its turn is muted instead — the voice is what the
    /// user hears, and that part is already silent.
    async fn interrupt(&mut self) -> Result<()> {
        match self {
            Mouth::Cli(speaker) => speaker.interrupt().await,
            Mouth::Local(_) => Ok(()),
            // Nor has the API post: a request already sent is read to its end
            // and its turn muted, which is what the user hears.
            Mouth::Api(_) => Ok(()),
            Mouth::Acp(voice) => voice.interrupt().await,
            Mouth::Codex(voice) => voice.interrupt().await,
            Mouth::Vibe(voice) => voice.interrupt().await,
        }
    }

    async fn stderr(&self) -> String {
        match self {
            Mouth::Cli(speaker) => speaker.stderr().await,
            Mouth::Local(input) => input.stderr().await,
            Mouth::Api(input) => input.stderr().await,
            Mouth::Acp(voice) => voice.stderr(),
            Mouth::Codex(voice) => voice.stderr(),
            Mouth::Vibe(voice) => voice.stderr(),
        }
    }

    async fn stop(&mut self) {
        match self {
            Mouth::Cli(speaker) => {
                speaker.stop().await.ok();
            }
            // Dropping the input kills `llama-server`; nothing to wait for.
            // Nothing to wait for on the API post either: there is no process.
            Mouth::Local(_) | Mouth::Api(_) => {}
            Mouth::Acp(voice) => voice.stop().await,
            Mouth::Codex(voice) => voice.stop().await,
            Mouth::Vibe(voice) => voice.stop().await,
        }
    }
}

/// A running main agent, wired to the core.
///
/// Dropping it ends the agent: the tasks stop when their channels close, and
/// the process is killed on drop of the [`Speaker`].
pub struct Pilot {
    conversation: Arc<Conversation>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Pilot {
    /// Start the agent, warm it up, and wire it in.
    ///
    /// Returns once the post is ready to be spoken to — which includes the
    /// warm-up turn, because without it the first real utterance is answered
    /// by a model whose MCP servers are still connecting. See
    /// [`MainAgent::warm_up`].
    pub async fn start(core: Arc<Core>, config: Config) -> Result<Self> {
        let mut agent = MainAgent::start(config).await?;
        agent.warm_up().await?;
        tracing::info!(
            "main agent ready{}",
            agent
                .native_id()
                .map(|id| format!(" ({id})"))
                .unwrap_or_default()
        );
        let (speaker, speech) = agent.split();
        Ok(Self::wire(core, Mouth::Cli(speaker), speech, None))
    }

    /// The same post on a local model that hears — epic 10.
    ///
    /// Returns once the model is loaded **and warm**: `llama-server` has
    /// answered `/health`, and a first request with the prompt, the tools and a
    /// second of audio has gone through. The user's rule for this epic: when
    /// the loading bar ends, the model answers at full speed.
    pub async fn start_local(core: Arc<Core>, config: LocalConfig) -> Result<Self> {
        let model = config.model.display_name;
        let mut agent = LocalAgent::start(Arc::clone(&core), config).await?;
        agent.warm_up().await?;
        tracing::info!("main agent ready (local model {model})");
        let (input, speech, task) = agent.split();
        Ok(Self::wire(core, Mouth::Local(input), speech, Some(task)))
    }

    /// The same post on a completion API. See [`super::api`].
    ///
    /// Returns once the endpoint has answered a real request: a wrong key, an
    /// address nobody is listening on, or a model the provider does not know
    /// are caught here, before the user has spoken, rather than as a silence
    /// after their first sentence.
    pub async fn start_api(core: Arc<Core>, config: ApiConfig) -> Result<Self> {
        let model = config.model.clone();
        let mut agent = ApiAgent::start(Arc::clone(&core), config).await?;
        agent.warm_up().await?;
        tracing::info!("main agent ready (API, {model})");
        let (input, speech, task) = agent.split();
        Ok(Self::wire(core, Mouth::Api(input), speech, Some(task)))
    }

    /// The same post on Antigravity CLI, over ACP. See [`super::acp`].
    pub async fn start_acp(core: Arc<Core>, config: super::acp::Config) -> Result<Self> {
        let (voice, speech) = super::acp::start(config).await?;
        tracing::info!("main agent ready (Antigravity)");
        Ok(Self::wire(core, Mouth::Acp(voice), speech, None))
    }

    /// The same post on Codex CLI, through its app server. See [`super::codex`].
    pub async fn start_codex(core: Arc<Core>, config: super::codex::Config) -> Result<Self> {
        let (voice, speech) = super::codex::start(config).await?;
        tracing::info!("main agent ready (Codex)");
        Ok(Self::wire(core, Mouth::Codex(voice), speech, None))
    }

    /// The same post on Mistral Vibe, over ACP. See [`super::vibe`].
    pub async fn start_vibe(core: Arc<Core>, config: super::vibe::Config) -> Result<Self> {
        let (voice, speech) = super::vibe::start(config).await?;
        tracing::info!("main agent ready (Vibe)");
        Ok(Self::wire(core, Mouth::Vibe(voice), speech, None))
    }

    fn wire(
        core: Arc<Core>,
        speaker: Mouth,
        speech: tokio::sync::mpsc::Receiver<Speech>,
        engine: Option<tokio::task::JoinHandle<()>>,
    ) -> Self {
        let (conversation, channels) = Conversation::new(Arc::clone(&core));
        // Attached before the tasks start, so a `delegate_task` arriving on the
        // very first turn finds a conversation to land in.
        core.attach_conversation(&conversation);

        let Channels {
            speech: to_say,
            to_agent,
        } = channels;

        let turn = Arc::new(Turn::new());
        // Shared, because both tasks may now cover a wait — the tool call from
        // one, the backstop timer from the other — and the rotation has to be
        // one rotation. A phrase heard twice running is exactly what makes a
        // machine sound like a machine.
        let filler = Arc::new(Mutex::new(Filler::new()));
        let mut tasks = vec![
            conversation.watch(),
            tokio::spawn(read(
                Arc::clone(&core),
                Arc::clone(&conversation),
                Arc::clone(&turn),
                Arc::clone(&filler),
                speech,
            )),
            tokio::spawn(write(
                Arc::clone(&core),
                Arc::clone(&conversation),
                turn,
                filler,
                speaker,
                to_agent,
            )),
            tokio::spawn(drain(Arc::clone(&core), to_say)),
        ];
        // The local engine's conversation task, aborted with the rest: it owns
        // the history and the HTTP client, and a pilot that is dropped must not
        // leave it answering into a closed channel.
        tasks.extend(engine);

        Self {
            conversation,
            tasks,
        }
    }

    /// The conversation, for a caller that wants the journal or the count.
    pub fn conversation(&self) -> &Arc<Conversation> {
        &self.conversation
    }
}

impl Drop for Pilot {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Which turn is in flight, and whether the model has spoken in it yet.
///
/// Two numbers rather than a lock, because both are read from a timer that
/// must not be able to block the turn it is timing. The counter is what makes
/// a late filler harmless: a timer for turn 3 firing during turn 4 sees the
/// mismatch and says nothing.
struct Turn {
    id: AtomicU64,
    /// The turn the model has already spoken in.
    spoken_in: AtomicU64,
    /// Whether the current turn's answer is ours to say out loud.
    ///
    /// False for a turn the agent took because a *session* came back: its line
    /// has already been spoken verbatim, and what the model adds is a
    /// paraphrase of numbers. See [`super::conversation::Told`].
    aloud: std::sync::atomic::AtomicBool,
    /// The turn a waiting phrase has already gone out in.
    ///
    /// Two things can cover a wait — the tool call and the backstop timer —
    /// and they must not both do it. "Je regarde. Une seconde." is two
    /// machines talking.
    covered_in: AtomicU64,
    /// The turn the user cut off. Nothing more of it is said out loud.
    cut_in: AtomicU64,
    /// The turn that reached for a tool. Such a turn is muted on a cut but
    /// never stopped at the CLI — see [`Turn::may_stop`].
    tool_in: AtomicU64,
    /// The last turn whose `result` came back.
    done_in: AtomicU64,
    /// The turn that called `delegate_task`. Only such a turn is ended for a
    /// result waiting on it — see [`Conversation::release`].
    delegated_in: AtomicU64,
    /// The turn ended that way: it finishes as an answer, not as a cut.
    released_in: AtomicU64,
    /// When the current turn was handed to the agent — the zero of the one
    /// figure epic 10 compares between engines: the first text.
    started: Mutex<std::time::Instant>,
}

impl Turn {
    fn new() -> Self {
        Self {
            id: AtomicU64::new(0),
            spoken_in: AtomicU64::new(0),
            aloud: std::sync::atomic::AtomicBool::new(true),
            covered_in: AtomicU64::new(0),
            cut_in: AtomicU64::new(0),
            tool_in: AtomicU64::new(0),
            done_in: AtomicU64::new(0),
            delegated_in: AtomicU64::new(0),
            released_in: AtomicU64::new(0),
            started: Mutex::new(std::time::Instant::now()),
        }
    }

    /// The user spoke over the current turn. Returns false, and marks
    /// nothing, when that turn is already over: its last words may still be
    /// playing, but the voice drops those itself, and a mark left here would
    /// land on whatever the agent writes next.
    fn cut(&self) -> bool {
        let id = self.current();
        if id == 0 || self.done_in.load(Ordering::SeqCst) >= id {
            return false;
        }
        self.cut_in.store(id, Ordering::SeqCst);
        true
    }

    /// The last turn the user cut off.
    ///
    /// Read by the stream reader as a number it compares with the last one it
    /// acted on, **not** against [`Self::current`]: the next message bumps the
    /// current turn as soon as it is sent, while the old turn's `result` may
    /// still be on its way.
    fn last_cut(&self) -> u64 {
        self.cut_in.load(Ordering::SeqCst)
    }

    fn is_cut(&self) -> bool {
        let id = self.current();
        id != 0 && self.cut_in.load(Ordering::SeqCst) == id
    }

    fn called_tool(&self) {
        self.tool_in.store(self.current(), Ordering::SeqCst);
    }

    fn delegated(&self) {
        self.delegated_in.store(self.current(), Ordering::SeqCst);
    }

    /// A result is waiting on the current turn: whether it may be ended.
    ///
    /// Only a turn still running that has delegated, and not one the user cut
    /// off. Its `delegate_task` was answered long ago — the result is back —
    /// so the case [`Self::may_stop`] guards against cannot happen, and what
    /// it writes after the delegation is muted anyway. Marks it, so its end
    /// reads as an answer rather than an interruption.
    fn release(&self) -> bool {
        let id = self.current();
        if id == 0
            || self.done_in.load(Ordering::SeqCst) >= id
            || self.delegated_in.load(Ordering::SeqCst) != id
            || self.is_cut()
        {
            return false;
        }
        self.released_in.store(id, Ordering::SeqCst);
        true
    }

    fn was_released(&self, id: u64) -> bool {
        id != 0 && self.released_in.load(Ordering::SeqCst) == id
    }

    /// A `result` came back for turn `id` — or for the current one with `None`.
    fn finished(&self, id: Option<u64>) {
        self.done_in
            .fetch_max(id.unwrap_or_else(|| self.current()), Ordering::SeqCst);
    }

    /// Whether a cut may also stop the turn at the CLI, rather than only
    /// mute it.
    ///
    /// Not once it is over: there is nothing to stop. And **not once it has
    /// called a tool**, which is the case that matters. `delegate_task` starts
    /// the session on our side before the CLI has the answer; interrupted in
    /// between, the model never learns the work left and may send it again —
    /// two sessions, two answers. Muting is enough there: the text after a
    /// delegation is a second announcement nobody wants anyway.
    fn may_stop(&self) -> bool {
        let id = self.current();
        id != 0
            && self.done_in.load(Ordering::SeqCst) < id
            && self.tool_in.load(Ordering::SeqCst) < id
    }

    /// Milliseconds since the current turn was handed over.
    fn elapsed_ms(&self) -> u128 {
        self.started.lock().expect("turn clock poisoned").elapsed().as_millis()
    }

    /// Claim the right to cover this turn, once.
    ///
    /// Returns false if the turn is over, if the model has already spoken, if
    /// this turn is not ours to speak for, or if something has already
    /// covered it. Atomic because the tool call and the timer race, and they
    /// do so on different tasks.
    fn claim_cover(&self, id: u64) -> bool {
        if !self.is_aloud() || !self.still_waiting(id) || self.is_cut() {
            return false;
        }
        // `fetch_max` returns what was there. Below `id` means this turn had
        // not been covered and we have just claimed it; equal means something
        // else got there first.
        self.covered_in.fetch_max(id, Ordering::SeqCst) < id
    }

    fn current(&self) -> u64 {
        self.id.load(Ordering::SeqCst)
    }

    /// A new turn begins. Returns its number.
    fn begin(&self, aloud: bool) -> u64 {
        self.aloud.store(aloud, Ordering::SeqCst);
        *self.started.lock().expect("turn clock poisoned") = std::time::Instant::now();
        self.id.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn is_aloud(&self) -> bool {
        self.aloud.load(Ordering::SeqCst)
    }

    fn model_spoke(&self) {
        self.spoken_in
            .store(self.id.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// Whether turn `id` is still the current one and still silent.
    fn still_waiting(&self, id: u64) -> bool {
        self.id.load(Ordering::SeqCst) == id && self.spoken_in.load(Ordering::SeqCst) < id
    }
}

/// Everything the agent says, turned into something the core knows about.
async fn read(
    core: Arc<Core>,
    conversation: Arc<Conversation>,
    turn: Arc<Turn>,
    filler: Arc<Mutex<Filler>>,
    mut speech: tokio::sync::mpsc::Receiver<Speech>,
) {
    // The answer as it is being written, so it can be spoken before it is
    // finished. One task owns it, so a plain local is the whole of the
    // synchronisation. See [`sentences`].
    let mut aloud = sentences::Pending::default();
    // Whether this turn handed work to a session. A delegation is an answer
    // even when nothing follows it aloud — the agent judged the turn was for
    // it — so it counts for decision 119 like a spoken sentence.
    let mut delegated = false;
    // The turn being read was cut off by the user — its number, so `result`
    // can be booked against the right one. See [`Turn::last_cut`] for why
    // this is followed here rather than read off the current turn.
    let mut cut: Option<u64> = None;
    let mut cuts_seen = turn.last_cut();

    while let Some(event) = speech.recv().await {
        // Checked before every event, so the delta that arrives a millisecond
        // after the cut is already silent. Muting keeps accumulating — the
        // journal gets the answer as far as it went — and drops what had not
        // reached the voice yet. Without it the next batch of the old answer
        // came out right after the cut, and the orb showed ARIA speaking over
        // the user (2026-11-23).
        let latest = turn.last_cut();
        if latest > cuts_seen {
            cuts_seen = latest;
            cut = Some(latest);
            aloud.mute();
        }
        match event {
            Speech::Started { tools, .. } => {
                // `init` comes back every turn with the same session id, so
                // this is not "the session started" — it is the CLI repeating
                // itself. Only the surprising case is worth a line, and the
                // surprise is a tool nobody asked for: `--tools` is the only
                // thing standing between a voice dispatcher and a coding
                // agent, and a mistake there is otherwise silent.
                let asked = crate::mcp::voice::allowed_tools();
                let extra: Vec<&str> = tools
                    .iter()
                    .filter(|tool| !asked.contains(tool))
                    .map(String::as_str)
                    .collect();
                if !extra.is_empty() {
                    tracing::warn!(
                        "the voice post carries tools it was not given: {}",
                        extra.join(", ")
                    );
                }
            }

            // Spoken as they arrive, a whole sentence at a time, which is what
            // `--include-partial-messages` was turned on for. The note here
            // used to say this had to wait for a TTS that could be fed in
            // pieces; decision 56 provided it, and until it was wired the
            // window filled with the answer while ARIA stayed silent until the
            // model had finished writing.
            //
            // Only ever a **complete** sentence, never a fragment: the words
            // already streamed are append-only, so one that has reached its
            // full stop is not going to be rewritten. [`sentences`] carries
            // the rest of the reasoning, including why the pieces stop being
            // small after the first one.
            Speech::Delta(text) => {
                // The figure epic 10 compares between the two engines, logged
                // the same way for both: from the turn handed over to the
                // first word written. Grep « premier texte ».
                if turn.still_waiting(turn.current()) {
                    core.mark(Mark::FirstText {
                        aloud: turn.is_aloud(),
                    });
                    if turn.is_aloud() {
                        tracing::info!(ms = turn.elapsed_ms(), "premier texte de l'agent");
                    } else {
                        tracing::info!(ms = turn.elapsed_ms(), "premier texte de l'agent (reformulation d'un retour)");
                    }
                }
                turn.model_spoke();
                if turn.is_aloud()
                    && let Some(phrase) = aloud.push(&text)
                    // `…` — the agent staying out of a conversation that was
                    // not addressed to it (decision 119). Nothing to say.
                    && !sentences::is_silence(&phrase)
                {
                    conversation.say(phrase).await;
                }
            }

            Speech::ToolUse { name, input } => {
                // The call itself reached `crate::mcp::voice` over MCP and was
                // answered there; this is the trace of it, and the one place
                // the two halves can be seen to agree.
                tracing::info!("l'agent appelle {name} : {input}");
                core.mark(Mark::ToolCalled { name: name.clone() });
                turn.called_tool();

                // And it is the moment to cover the wait — because it is the
                // moment ARIA *knows* there will be one. Work has just gone to
                // a session that takes seconds or minutes.
                //
                // On a timer instead, the phrase fired on every turn,
                // including the ones answered from what the model already
                // knows: « Quel jour est-on ? », « Je regarde. », « On est le
                // mercredi 28 octobre 2026. » Nothing was looked up, and the
                // phrase was a lie about a wait that did not happen.
                let id = turn.current();
                if name.ends_with(crate::agent::tools::DELEGATE_TASK) {
                    delegated = true;
                    turn.delegated();
                    // The work has left. Whatever the model writes from here
                    // is a second announcement of a departure already
                    // announced — heard on 2026-10-30 as « Je regarde. » then
                    // « Je recherche en ligne, le résultat arrive dans
                    // quelques secondes. » The prompt asks for silence; this
                    // is what makes it one.
                    //
                    // Only on a delegation, and that is not caution for its
                    // own sake: `run_action` answers in its own result, so
                    // muting after it would throw away the answer rather than
                    // a stutter.
                    aloud.mute();

                    if turn.claim_cover(id) {
                        let phrase = {
                            let mut filler = filler.lock().expect("filler poisoned");
                            filler.grace_expired()
                        };
                        if let Waiting::Say(phrase) = phrase {
                            // Noted before it is said: `delegate_task`'s
                            // answer is being built on another task right now,
                            // and it reads this to tell the model what the
                            // user has already heard.
                            conversation.note_waiting(phrase);
                            conversation.say(phrase).await;
                        }
                    }
                }
            }

            Speech::Finished { text, usage } => {
                let text = text.trim().to_string();
                tracing::debug!(?usage, "tour fini");
                core.mark(Mark::TurnFinished {
                    aloud: turn.is_aloud(),
                    text: text.clone(),
                });
                let silent = sentences::is_silence(&text) && !delegated;
                // Decision 119: an answer to the user's turn — spoken, or a
                // delegation — restarts the wake window and counts against a
                // wake ARIA gave itself. A silence does neither.
                if turn.is_aloud() && !silent {
                    core.answer_spoken();
                }
                if silent && !text.is_empty() {
                    // Not written down either: a « … » in the thread is noise
                    // to whoever reopens it, and the agent loses nothing — the
                    // turn it stayed out of is in the journal as heard.
                    tracing::debug!("the agent stays silent: the turn was not meant for it");
                } else if !text.is_empty() {
                    // Always written down — the journal is the conversation's
                    // memory whether or not anyone heard it — and said only
                    // when the turn was the user's.
                    conversation.answered(&text);
                    if cut.is_some() {
                        tracing::debug!("turn cut by the user: the end is not spoken");
                    } else if turn.is_aloud() {
                        // Only the tail: the sentences already spoken are not
                        // said again, and a final text that is not a
                        // continuation of them is not spoken at all. The
                        // reasoning for that silence is in [`sentences`].
                        match aloud.rest_of(&text) {
                            Some(rest) if !rest.is_empty() => conversation.say(rest).await,
                            Some(_) => {}
                            None => tracing::warn!(
                                "the final answer does not extend what was already said — \
                                 the end is not spoken, so as not to repeat it all: « {text} »"
                            ),
                        }
                    } else {
                        tracing::debug!(
                            "answer to a session result, not spoken: « {text} »"
                        );
                    }
                }
                // Every turn ends here or in `Failed`, including one the user
                // spoke over, so this is the one place the accumulator has to
                // be cleared. Resetting it when a turn *starts* would be worse:
                // a stray `init` mid-turn would set the spoken length back to
                // zero and the whole answer would be read out a second time.
                aloud.reset();
                delegated = false;
                turn.finished(cut);
                // A cut turn leaves the state to whoever cut it: the user is
                // speaking, and `Idle` here would put the orb to rest under
                // them.
                if cut.take().is_none() {
                    core.set_voice_state(VoiceState::Idle);
                }
            }

            // Ended by us for a result waiting on it: finished as an answer.
            // Everything after its delegation was muted, so nothing is said.
            Speech::Interrupted(text) if turn.was_released(turn.current()) => {
                tracing::info!("turn ended after its delegation: the result can be said");
                let text = text.trim().to_string();
                core.mark(Mark::TurnFinished {
                    aloud: turn.is_aloud(),
                    text: text.clone(),
                });
                if turn.is_aloud() {
                    core.answer_spoken();
                }
                if !text.is_empty() && !sentences::is_silence(&text) {
                    conversation.answered(&text);
                }
                aloud.reset();
                delegated = false;
                turn.finished(None);
                core.set_voice_state(VoiceState::Idle);
            }

            Speech::Interrupted(text) => {
                tracing::info!("turn interrupted at the CLI");
                core.mark(Mark::TurnFinished {
                    aloud: turn.is_aloud(),
                    text: format!("interrompu : {text}"),
                });
                // Written down as far as it got, and marked: the CLI keeps the
                // same partial answer in its own context, and a thread reopened
                // later must not read it as something ARIA finished saying.
                let text = text.trim();
                if !text.is_empty() && !sentences::is_silence(text) {
                    conversation.answered(&format!("{text} [interrompue]"));
                }
                aloud.reset();
                delegated = false;
                turn.finished(cut.take());
            }

            Speech::Failed(message) => {
                tracing::error!("the main agent failed: {message}");
                // Only a login is a lasting fault; a turn that failed once may
                // well succeed the next time, and is already said aloud below.
                if needs_login(&message) {
                    core.set_fault(crate::events::Part::Agent, Some(agent_fault(&message)));
                }
                core.mark(Mark::TurnFinished {
                    aloud: turn.is_aloud(),
                    text: crate::tr!(fr: format!("échec : {message}"), en: format!("failed: {message}")),
                });
                // Said out loud, because the alternative is a user waiting for
                // an answer that will never come. Not the reason — that is a
                // CLI error string, and reading one aloud is worse than
                // useless.
                if cut.is_none() {
                    conversation
                        .say(if needs_login(&message) {
                            crate::tr!(
                                fr: "Je n'ai pas pu répondre : Claude Code demande une nouvelle connexion.",
                                en: "I couldn't answer: Claude Code asks for a new login.",
                            )
                        } else {
                            crate::tr!(fr: "Je n'ai pas pu répondre.", en: "I couldn't answer.")
                        })
                        .await;
                }
                aloud.reset();
                delegated = false;
                turn.finished(cut.take());
                core.set_voice_state(VoiceState::Idle);
            }

            Speech::Quota {
                utilization,
                window,
                warning,
            } => {
                let percent = utilization * 100.0;
                if warning {
                    tracing::warn!("quota {window} at {percent:.0} %");
                } else {
                    tracing::debug!("quota {window} at {percent:.0} %");
                }
            }

            Speech::Unknown(line) => tracing::debug!("unmodelled line: {line}"),
        }
    }
    tracing::warn!("the main agent's stream closed");
}

/// Everything the agent is told, plus the waiting phrase it cannot be fast
/// enough to cover itself.
async fn write(
    core: Arc<Core>,
    conversation: Arc<Conversation>,
    turn: Arc<Turn>,
    filler: Arc<Mutex<Filler>>,
    mut speaker: Mouth,
    mut to_agent: tokio::sync::mpsc::Receiver<Told>,
) {
    loop {
        let told = tokio::select! {
            told = to_agent.recv() => match told {
                Some(told) => told,
                None => break,
            },
            () = conversation.interrupted() => {
                stop_turn(&turn, &mut speaker).await;
                continue;
            }
            () = conversation.released() => {
                release_turn(&turn, &mut speaker).await;
                continue;
            }
        };
        let aloud = told.answer_is_spoken();
        let id = turn.begin(aloud);
        core.mark(Mark::TurnBegan { aloud });
        if aloud {
            core.set_voice_state(VoiceState::Thinking);
        }
        // Stamped on the way out — `Told::for_agent` for the CLI, the engine
        // itself for a local model. See `super::clock`.
        if let Err(e) = speaker.say(&told).await {
            tracing::error!(
                "cannot talk to the main agent: {e} — {}",
                speaker.stderr().await
            );
            return;
        }

        // The waiting phrase, on a timer rather than in reaction to the model:
        // T0 measured the model's first text at 1113 ms median, so by the time
        // it arrives the moment the phrase was for is already gone. A timer is
        // the only thing that can be early enough.
        //
        // Awaited rather than spawned, which looks wrong and is not: the loop
        // only turns again when the user says something else, and holding the
        // `Filler` here is what keeps its rotation honest — a phrase heard
        // twice running is exactly what makes a machine sound like a machine.
        // A second utterance inside the grace period waits in the channel.
        //
        // Not for a turn the agent took because a session came back: nobody is
        // waiting on that one, and "Je regarde." after the answer has already
        // been given is the machine talking to itself.
        if !aloud {
            continue;
        }
        tokio::select! {
            () = tokio::time::sleep(filler::PATIENCE) => {}
            // The patience is the one stretch this task is not listening, and
            // it is exactly when a user who changed their mind speaks up.
            () = conversation.interrupted() => {
                stop_turn(&turn, &mut speaker).await;
                continue;
            }
            () = conversation.released() => {
                release_turn(&turn, &mut speaker).await;
                continue;
            }
        }
        if turn.claim_cover(id) {
            let phrase = {
                let mut filler = filler.lock().expect("filler poisoned");
                filler.grace_expired()
            };
            if let Waiting::Say(phrase) = phrase {
                conversation.say(phrase).await;
            }
        }
    }
    tracing::info!("nothing more to tell the main agent, stopping");
    speaker.stop().await;
}

/// The user cut ARIA off: mute the rest of the turn, and stop it at the CLI
/// when that cannot lose work.
///
/// Stopping is what makes the next sentence fast. Without it, a message sent
/// while the old answer is still being written waits in the CLI's queue
/// behind it; measured on 2026-11-23, with the interrupt the next turn starts
/// a few milliseconds later and the model still sees what it had begun to say.
async fn stop_turn(turn: &Turn, speaker: &mut Mouth) {
    if !turn.cut() {
        tracing::debug!("cut after the turn ended: nothing to stop on the agent's side");
        return;
    }
    if !turn.may_stop() {
        tracing::info!("cut during a tool call: the turn is silenced, not stopped");
        return;
    }
    match speaker.interrupt().await {
        Ok(()) => tracing::info!("cut: the running turn is stopped"),
        Err(e) => tracing::warn!("the turn's stop could not be sent: {e}"),
    }
}

/// A returned result waits on the current turn: end it, if it delegated.
///
/// A local engine has no such request: its turn runs out and
/// [`super::conversation::MAX_HOLD`] still bounds the wait.
async fn release_turn(turn: &Turn, speaker: &mut Mouth) {
    if matches!(speaker, Mouth::Local(_)) || !turn.release() {
        return;
    }
    match speaker.interrupt().await {
        Ok(()) => tracing::info!("a result is waiting: the turn that delegated is ended"),
        Err(e) => tracing::warn!("the end of the turn could not be sent: {e}"),
    }
}

/// What ARIA says, on its way to the window — and to the TTS, when there is
/// one.
async fn drain(core: Arc<Core>, mut to_say: tokio::sync::mpsc::Receiver<String>) {
    while let Some(text) = to_say.recv().await {
        tracing::info!("ARIA : {text}");
        core.spoke(text);
    }
}

/// How to launch the post, with its own tools attached.
///
/// Here rather than at the call site because the three parts have to agree and
/// the disagreement would be silent: a config pointing at one endpoint, a
/// `--tools` list naming another server, and a relay that is never asked.
pub fn config(core: &Core) -> Config {
    let home = core.home();
    Config {
        mcp_config: Some(crate::transport::agent_mcp_config(core.agent_token())),
        allowed_tools: crate::mcp::voice::allowed_tools(),
        permission_tool: Some(crate::mcp::voice::permission_tool_name()),
        // Decision 106. `None` until `app/` has resolved it, which is the
        // state in every test here: no file, no flag.
        instructions_file: home.main,
        // Decision 108: `~/.aria`, the folder the user's own ARIA files are
        // already in. Falling back to the throwaway directory rather than
        // refusing to start, because a home directory that cannot be resolved
        // must cost a path and not the assistant.
        cwd: home.dir.unwrap_or_else(Config::fallback_cwd),
        ..Config::default()
    }
}

/// The same, with what the user set over it.
///
/// Separate from [`config`] rather than a parameter, so the three parts that
/// have to agree — endpoint, tool list, relay — stay in one place and a caller
/// overriding the binary cannot accidentally drop them.
///
/// `persona` is **added** to the shipped prompt, never substituted for it. The
/// shipped lines are what make the mechanism work; a setting that replaced
/// them would be a setting that breaks the product silently.
pub fn config_with(core: &Core, command: &str, model: &str, persona: &str) -> Config {
    let mut config = config(core);
    if !command.trim().is_empty() {
        config.command = command.trim().to_string();
    }
    if !model.trim().is_empty() {
        config.model = model.trim().to_string();
    }
    config.persona = persona.trim().to_string();
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three parts of the launch that have to agree, and would fail
    /// silently if they did not: the model would simply have no tools.
    #[test]
    fn the_launch_points_every_part_at_the_same_server() {
        let core = Core::new();
        let config = config(&core);
        let mcp = config.mcp_config.expect("the endpoint is configured");
        assert!(mcp.contains(core.agent_token()), "{mcp}");
        assert!(mcp.contains(crate::transport::AGENT_PATH), "{mcp}");
        assert_eq!(
            config.allowed_tools,
            vec![
                "mcp__aria__delegate_task",
                "mcp__aria__recall",
                "mcp__aria__deep_recall",
                "mcp__aria__remember",
                "mcp__aria__str_replace",
                "mcp__aria__rename_page",
                "mcp__aria__answer_request",
                "mcp__aria_screen__capture_screen",
            ],
            "the memory tools joined the catalogue on 2026-11-11 (decision 91), \
             and this list is derived from it"
        );
        assert_eq!(
            config.permission_tool.as_deref(),
            Some("mcp__aria__approve")
        );
    }

    /// A wait is covered **once**, by whichever of the two gets there first.
    ///
    /// The tool call and the backstop timer race, on different tasks. Both
    /// speaking gives "Je regarde. Une seconde." — two machines talking.
    #[test]
    fn a_wait_is_covered_once_and_only_once() {
        let turn = Turn::new();
        let id = turn.begin(true);
        assert!(turn.claim_cover(id), "the first claimant covers it");
        assert!(!turn.claim_cover(id), "the second finds it already covered");

        // A new turn is a new chance.
        let next = turn.begin(true);
        assert!(turn.claim_cover(next));
    }

    /// Nothing covers a turn the model has already answered, nor one that was
    /// never ours to speak for.
    #[test]
    fn a_turn_that_needs_no_cover_gets_none() {
        let turn = Turn::new();
        let id = turn.begin(true);
        turn.model_spoke();
        assert!(
            !turn.claim_cover(id),
            "the model got there first — this is the date question, and \
             « Je regarde. » before an answer it already knew is a lie about a \
             wait that did not happen"
        );

        // And a turn taken because a session came back is not spoken for at
        // all: its line has already been said verbatim.
        let returned = turn.begin(false);
        assert!(!turn.claim_cover(returned));
    }

    /// A cut stops the turn at the CLI only while that cannot lose work.
    ///
    /// The case this guards: « la météo à Paris », the model calls
    /// `delegate_task`, the user says « et le trajet aussi » over it. Stopped
    /// between the call and its answer, the model never learns the weather
    /// left and may send it again. Muted, nothing is lost.
    #[test]
    fn a_turn_that_called_a_tool_is_muted_and_never_stopped() {
        let turn = Turn::new();
        turn.begin(true);
        assert!(turn.cut(), "a running turn can be cut");
        assert!(turn.may_stop(), "and, having called nothing, stopped");

        turn.begin(true);
        turn.called_tool();
        assert!(turn.cut(), "still cut — the voice goes quiet");
        assert!(!turn.may_stop(), "but the CLI is left to finish");
    }

    /// A cut that lands after the `result` marks nothing, or it would mute
    /// whatever the agent writes next.
    #[test]
    fn a_cut_after_the_turn_ended_marks_nothing() {
        let turn = Turn::new();
        let id = turn.begin(true);
        turn.finished(None);
        assert!(!turn.cut());
        assert!(turn.last_cut() < id);
        assert!(!turn.may_stop());
    }

    /// The result of a cut turn is booked against that turn even when the
    /// next one has already been sent — the case where a tool turn is muted
    /// and left to finish while the user's new sentence goes out.
    #[test]
    fn a_cut_turn_is_booked_against_itself() {
        let turn = Turn::new();
        let first = turn.begin(true);
        assert!(turn.cut());
        let second = turn.begin(true);
        turn.finished(Some(first));
        assert!(turn.may_stop(), "the second turn is still running: {second}");
        assert!(!turn.is_cut(), "and nobody cut it");
    }

    /// No waiting phrase over a turn the user cut off.
    #[test]
    fn a_cut_turn_gets_no_cover() {
        let turn = Turn::new();
        let id = turn.begin(true);
        assert!(turn.cut());
        assert!(!turn.claim_cover(id));
    }

    /// Option B, 2026-11-28: a result waiting ends the turn that delegated,
    /// and only that one.
    #[test]
    fn only_a_turn_that_delegated_is_ended_for_a_result() {
        let turn = Turn::new();
        let id = turn.begin(true);
        assert!(!turn.release(), "it has not delegated: it is answering");

        turn.called_tool();
        turn.delegated();
        assert!(turn.release());
        assert!(turn.was_released(id));

        // Over, or cut by the user: nothing to end, or not ours to.
        let over = turn.begin(true);
        turn.delegated();
        turn.finished(Some(over));
        assert!(!turn.release());
        turn.begin(true);
        turn.delegated();
        assert!(turn.cut());
        assert!(!turn.release());

        // A later turn that did not delegate is left alone.
        let next = turn.begin(true);
        assert!(!turn.release());
        assert!(!turn.was_released(next));
    }

    /// A late timer must not speak into the turn after the one it was timing.
    #[test]
    fn a_waiting_phrase_for_a_turn_that_is_over_is_dropped() {
        let turn = Turn::new();
        let first = turn.begin(true);
        assert!(turn.still_waiting(first));

        // The model answers, so the cover is no longer wanted.
        turn.model_spoke();
        assert!(!turn.still_waiting(first));

        // And a timer from the previous turn stays quiet in the next one.
        let second = turn.begin(true);
        assert!(turn.still_waiting(second));
        assert!(!turn.still_waiting(first));
    }

    /// The CLI's own words on 2026-11-27, at the warm-up: the window must say
    /// what to do, in French.
    #[test]
    fn an_expired_login_says_what_to_run() {
        let cli = "le tour de chauffe a échoué : Failed to authenticate: this login reached \
                   its time limit and cannot be renewed. Run `claude auth login` to sign in again";
        assert!(needs_login(cli));
        assert!(agent_fault(cli).contains("claude auth login"));
        let other = agent_fault("le processus s'est arrêté pendant le tour de chauffe");
        assert!(!needs_login(&other));
        assert!(other.starts_with("L'agent principal ne répond pas"));
    }
}

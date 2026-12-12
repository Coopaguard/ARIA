//! What the main agent is allowed to do, and how it is told about it.
//!
//! Two tools, and the shape of each is an argument that was had and settled.
//!
//! # `say_while_waiting` is not here, and that is deliberate
//!
//! The first version of epic 08 put a `say_while_waiting` field on
//! [`DELEGATE_TASK`], so the model could supply the phrase spoken while a task
//! ran. T0 measured that the model's **first text** arrives at 1113 ms median —
//! so by the time that field exists, the moment it was for is long gone. The
//! waiting phrase is local now ([`super::filler`]), and asking the model to
//! write one would cost tokens, latency and a chance to say something wrong.
//!
//! A test below asserts its absence, because a field like that creeps back.
//!
//! # Why the result is not in the tool's answer
//!
//! A tool call is a question that wants an answer now; a delegated task takes
//! seconds or minutes. The tool therefore answers [`journal::PENDING`]
//! immediately and the real result returns later as a user message — the whole
//! of [`super::journal`], and the reason it is tested rather than hoped for.
//!
//! The model has to be told this, or it will wait for the answer in the tool
//! result and say nothing. That is what the description below is for: it is not
//! documentation, it is the instruction that makes the mechanism work.

use serde::{Deserialize, Serialize};

use super::journal;

/// A tool as the MCP server declares it.
pub struct ToolSpec {
    pub name: &'static str,
    /// A `String` since 2026-12-12, and the alternative is what makes the
    /// case: `delegate_task`'s description depends on whether the user wants
    /// answers spoken or shown ([`super::Answers`]), so it would have had to
    /// be written out three times — and three copies of a paragraph that
    /// carries the mechanism are three chances for two of them to drift.
    pub description: String,
    /// JSON Schema for the arguments.
    pub schema: serde_json::Value,
}

pub const DELEGATE_TASK: &str = "delegate_task";
pub const RUN_ACTION: &str = "run_action";
pub const RECALL: &str = "recall";
/// The deep half, on the voice post — which decision 89 had deferred.
///
/// Reopened by the user on 2026-11-12 (decision 105) and affordable for a
/// reason 89 did not have: what it priced as expensive was returning **whole
/// pages**, and [`crate::store::Memory::deep_recall`] returns resumes. So the
/// voice post gets the better ranking at the fast path's price, and whole
/// pages stay where they are affordable — a delegated session.
pub const DEEP_RECALL: &str = "deep_recall";
pub const REMEMBER: &str = "remember";
/// The verb from Anthropic's own memory tool, kept deliberately (decision 90):
/// one vocabulary for both readers, and a name models have already seen.
pub const STR_REPLACE: &str = "str_replace";
/// Decision 98 made a rename first-class — links rewritten, former id kept as
/// an alias, history moved. Until decision 104 nothing exposed it, so the one
/// operation with three obligations was the one no agent could perform.
pub const RENAME: &str = "rename_page";
/// Answering, out loud, a permission request a session is blocked on.
///
/// Served **only while something is waiting** — see [`Situation::waiting`] —
/// so an ordinary turn of speech pays none of its bytes.
pub const ANSWER_REQUEST: &str = "answer_request";

/// What the agent's catalogue depends on, this turn.
///
/// The catalogue used to be a constant. It is now read from the core on every
/// MCP connection, which the CLI opens once a turn, and this is what it reads
/// — the state the agent cannot act correctly without and that no frozen
/// system prompt can carry. Adding to it is how a turn-dependent fact reaches
/// the model; see [`catalogue_for`] for why this channel and not a message.
#[derive(Clone, Debug, Default)]
pub struct Situation {
    /// The sessions it may come back to, newest first.
    pub reachable: Vec<crate::agent::delegation::Reachable>,
    /// The permission requests it may answer out loud.
    ///
    /// Empty on an ordinary turn, and then [`ANSWER_REQUEST`] is not served at
    /// all: a tool the agent cannot use is bytes spent on every turn of speech
    /// for nothing.
    pub waiting: Vec<Waiting>,
    /// Whether the user wants answers spoken or shown.
    ///
    /// A setting rather than a fact about this turn, and here anyway: it is
    /// read where the decision is taken, and that is `delegate_task`'s
    /// description. See [`crate::agent::Answers`].
    pub answers: crate::agent::Answers,
}

/// One permission request, as the agent is told about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The handle the agent quotes back. Short because it travels in a
    /// message and in a tool call, never because it is said aloud — it is not.
    pub id: String,
    /// What the request does, as the card shows it.
    pub detail: String,
    /// Whether the voice may answer this one at all.
    ///
    /// High risk is the window's alone, decided on 2026-11-13: a spoken yes
    /// is the easiest of all to give by accident, and an irreversible action
    /// is the worst thing to give it to.
    pub spoken_answer: bool,
}

/// Hand work to a session that can take its time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DelegateTask {
    /// What to do, in one sentence, as it would be said to a colleague.
    pub task: String,
    /// What the user said that the task would otherwise lose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Which tier of model should do it — `rapide`, `standard` or `expert`.
    ///
    /// # Why a loose string and not the enum
    ///
    /// Because the value is written by a language model. A
    /// `ModelTier` here would make a misspelling a **deserialisation
    /// failure**, which fails the whole call — so the user loses their answer
    /// to save a token. `crate::providers::ModelTier::from_word` falls back to
    /// standard instead, and the fallback is tested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The project this session belongs to, if it belongs to one.
    ///
    /// Epic 05's one decision about session lifetime, and it is the **agent**
    /// that takes it, at launch. Most delegations are throwaway — the weather
    /// and the news have nothing to do with each other and neither is worth
    /// keeping. What justifies keeping a session is a project: asking ARIA to
    /// prepare a new one opens a coding session that should still be there,
    /// with what it has learnt, when the conversation comes back to it.
    ///
    /// `None` means throwaway: the native id is never stored, and there is
    /// nothing to clean up behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The task this one continues — `t3` — so it goes to **the same
    /// session** instead of a new one.
    ///
    /// Added on 2026-11-23, when one subject explained in several breaths
    /// opened three sessions on the same project, each reading it from
    /// scratch. A loose string for the same reason as `model`: an unknown id
    /// falls back to a new session rather than failing the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<String>,
}

impl DelegateTask {
    /// The tier asked for, or standard — and never the fast one.
    ///
    /// Decision 126: a delegated session runs on the middle tier at least.
    /// The fastest model was given the weather on 2026-11-19 and came back
    /// with « pas de prévision fiable ». `rapide` is still read, because a
    /// model writes it from habit, and lands on standard.
    pub fn tier(&self) -> crate::providers::ModelTier {
        use crate::providers::ModelTier;
        match self.model.as_deref().map(ModelTier::from_word) {
            Some(ModelTier::Expert) => ModelTier::Expert,
            _ => ModelTier::Standard,
        }
    }
}

/// The user's spoken verdict on one permission request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnswerRequest {
    /// The handle the agent was given, or a prefix of it.
    pub request: String,
    pub allow: bool,
}

/// Run something the core already knows how to do, here and now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunAction {
    /// The action's identifier, from the catalogue the core publishes.
    pub action: String,
    /// Its parameters, shaped by that action.
    #[serde(default)]
    pub parameters: serde_json::Value,
}

/// How many sessions `follows` names back to the agent.
///
/// Six, and the subject in hand is always among the most recent. This bounds
/// how many are *considered*; [`LIST_BYTES`] bounds what is actually written,
/// which is the figure that leaves the machine. Older sessions are not lost —
/// an old task id still resolves — they are simply not worth advertising.
pub const REACHABLE: usize = 6;

/// Everything the main agent may call.
///
/// Knows of no session: for a caller that wants the names, the schemas or the
/// budget. The post serves [`catalogue_for`].
pub fn catalogue() -> Vec<ToolSpec> {
    catalogue_for(&Situation::default())
}

/// [`catalogue`], with the sessions the agent may come back to named in
/// `follows`.
///
/// # Why the list rides in the catalogue
///
/// Asked for on 2026-12-12: the agent must have the sessions it started, and
/// what each is for, in front of it at every turn. The system prompt cannot
/// carry it — it is frozen at the first request — and a message cannot either:
/// a CLI session **accumulates** its messages, so a list sent every turn would
/// leave a dozen divergent copies in context, the older ones advertising
/// sessions that have since answered.
///
/// The catalogue has neither problem. [`crate::mcp::voice::VoiceTools`] is
/// built afresh from the core on every MCP connection, and the CLI re-reads it
/// each turn, so what the model sees is current and there is only ever one of
/// it. That is the mechanism the user named: *réémis à chaque tour comme pour
/// les outils*.
pub fn catalogue_for(situation: &Situation) -> Vec<ToolSpec> {
    let reachable = &situation.reachable;
    let mut tools = vec![
        ToolSpec {
            name: DELEGATE_TASK,
            // Written at the model, not at a reader. Three things it must know
            // and would otherwise get wrong: that the result comes back later,
            // that it should not announce it is about to work, and that it must
            // not invent the answer in the meantime.
            description: delegate_description(situation.answers),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "What to do, in one sentence."
                    },
                    "context": {
                        "type": "string",
                        "description": "What the user said that the task would lose."
                    },
                    "model": {
                        "type": "string",
                        "enum": ["standard", "expert"],
                        "default": "standard"
                    },
                    "project": {
                        "type": "string",
                        "description": "Name the project if the session must be resumable later. Otherwise it is thrown away."
                    },
                    "follows": {
                        "type": "string",
                        "description": follows_description(reachable)
                    }
                },
                "required": ["task"],
                "additionalProperties": false
            }),
        },
        // The three memory tools. Decision 91 put them in the voice agent's
        // own catalogue rather than behind a delegation, and accepted the
        // seconds that costs — `agent::filler` speaks while they run.
        //
        // Terse on purpose: these descriptions ship on **every turn**, and the
        // guard below bounds their sum rather than each one, which is what
        // actually leaves the machine.
        ToolSpec {
            name: RECALL,
            description: "Finds what ARIA knows about her user, by keywords or by \
                 page id. Answers at once. If nothing comes back, say so: never \
                 invent a memory.".to_string(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "A few words, or a page id."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: DEEP_RECALL,
            // As short as it can be said, because the whole argument for
            // having it here at all is that it costs a hundred bytes a turn
            // rather than a delegation.
            description: "Searches by meaning rather than keywords: several pages, a \
                 little slower. Use it when recall found nothing.".to_string(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "What you are looking for, in a few words."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: REMEMBER,
            // The nudge of decision 95, in its short form: what qualifies, and
            // its negative half. The long form lives in the memory folder's
            // own `AGENTS.md`, where it costs nothing.
            description: "Keeps a lasting fact: a preference, a decision, a habit — \
                 what the user may need later. Give `page` if you know where it \
                 goes, the id recall returned, otherwise leave it empty. Never a \
                 secret, never something overheard that is not a fact about them.".to_string(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "fact": {
                        "type": "string",
                        "description": "The fact, in one sentence."
                    },
                    "page": {
                        "type": "string",
                        "description": "The page id, if you know it."
                    }
                },
                "required": ["fact"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: STR_REPLACE,
            // Substitution rather than rewriting the page, and decision 91 says
            // why in one line: the model never sees the header, so it cannot
            // lose `sources` or `verified`.
            description: "Corrects a memory: replaces an exact fragment of a page with \
                 another. Fails if the fragment is not unique — then give a \
                 longer one.".to_string(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "page": { "type": "string" },
                    "from": {
                        "type": "string",
                        "description": "The exact text to replace."
                    },
                    "to": { "type": "string" }
                },
                "required": ["page", "from", "to"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: RENAME,
            // Why a tool of its own rather than letting `str_replace` touch the
            // title: the three obligations of decision 98 are the core's, not
            // the model's. It says the new title; the core rewrites the inbound
            // links, keeps the former id as an alias and moves the history.
            description: "Renames a memory page. Links to it and its former id keep \
                 working. Fails if a page already has that title.".to_string(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "page": {
                        "type": "string",
                        "description": "The current id, as recall returned it."
                    },
                    "title": {
                        "type": "string",
                        "description": "The new title, in plain words."
                    }
                },
                "required": ["page", "title"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: RUN_ACTION,
            description: "Runs an action the post can do at once. The result is in \
                 this tool's answer.".to_string(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string" },
                    "parameters": { "type": "object" }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        },
    ];

    // Served only while a session is blocked on the user. The whole point of
    // building the catalogue per turn is that a tool can cost nothing on the
    // turns it is useless on — and this one is useless on almost all of them.
    if !situation.waiting.is_empty() {
        tools.push(ToolSpec {
            name: ANSWER_REQUEST,
            description: "Answers a permission request a session is blocked on, once the \
                 user has said yes or no. Only on what they actually said: never \
                 approve on your own, never approve what they did not hear.".to_string(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "request": {
                        "type": "string",
                        "description": waiting_description(&situation.waiting)
                    },
                    "allow": {
                        "type": "boolean",
                        "description": "True only if the user said yes."
                    }
                },
                "required": ["request", "allow"],
                "additionalProperties": false
            }),
        });
    }
    tools
}

/// The requests waiting, as `answer_request`'s own parameter describes them.
///
/// Like the session list, this rides in the schema rather than in a message:
/// a request is answered or it is not, and a message saying « r4b2 is waiting
/// » would still be in the context a quarter of an hour after it was settled.
fn waiting_description(waiting: &[Waiting]) -> String {
    let mut out = String::from("Which request, by its id. Waiting: ");
    let mut spent = 0;
    let mut written = 0;
    // Oldest first, as the desk hands them over: the one that has been
    // blocking a session longest is the one to settle.
    for request in waiting {
        let mut entry = format!("{} « {} »", request.id, request.detail);
        if !request.spoken_answer {
            // Said here rather than refused silently at the call: an agent
            // told why can tell the user to use the window, which is the only
            // way out of a high-risk request.
            entry.push_str(" (window only, irreversible)");
        }
        // Bounded like the session list, and for the same reason: a detail
        // runs to 160 characters (`mcp::DETAIL`), so three requests could
        // put half a kilobyte on every turn of speech until they are
        // answered. One left out is still answerable in the window.
        if spent + entry.len() > WAITING_BYTES && written > 0 {
            out.push_str(&format!(" ; and {} more, in the window", waiting.len() - written));
            break;
        }
        if written > 0 {
            out.push_str(" ; ");
        }
        spent += entry.len();
        out.push_str(&entry);
        written += 1;
    }
    out.push('.');
    out
}

/// What `delegate_task` is told, with the user's default on tiles folded in.
///
/// Three things the model must know and would otherwise get wrong: that the
/// result comes back later, that it should not announce it is about to work,
/// and that it must not invent the answer in the meantime. Then the tile rule,
/// which is the user's setting and not ours — see [`super::Answers`].
fn delegate_description(answers: super::Answers) -> String {
    format!(
        "Hands a task to a session working in the background: look something up, read or \
         change files, run a command, check at regular intervals, even with a password. The \
         result IS NOT in this tool's answer — it will come later as a message. Do not \
         announce that you will look: that has been said. Never invent the result. {} The \
         session can; you cannot. Model: standard by default, expert for code or a long \
         analysis.",
        answers.tile_rule()
    )
}

/// What `follows` says when there is nothing to come back to.
///
/// The whole of it before 2026-12-12, and still the whole of it on a first
/// turn: a sentence the agent reads even with no session open.
const FOLLOWS: &str = "Id of a task (t2) this adds to: same session.";

/// What the session list may add to the catalogue, in bytes.
///
/// A ceiling on the **list** and not on the number of sessions, because bytes
/// are what leave the machine every turn and a French purpose costs between
/// one and two bytes a character. Six full entries measured 1758, which more
/// than doubled a catalogue of 3145 — [`REACHABLE`] alone was not a budget.
///
/// Six hundred is about three sessions fully described, or six briefly: enough
/// for every conversation seen so far, and it cannot grow with the
/// conversation.
const LIST_BYTES: usize = 600;

/// What the waiting requests may add, in bytes.
///
/// Smaller than [`LIST_BYTES`] because two requests open at once is already
/// unusual and three is the most seen, while a detail runs to 160 characters.
/// One left out of the schema is still on screen and still answerable there,
/// which is the fallback this leans on.
const WAITING_BYTES: usize = 400;

/// `follows`, naming the sessions in hand and what each is waiting on.
///
/// The three things the agent got wrong on 2026-12-12 and that no prompt line
/// could have fixed, because it lacked the facts:
///
/// 1. **Which sessions exist, and for what.** It had only its own journal line
///    « I launched task t2 », with no subject attached.
/// 2. **Which one is waiting on an answer.** Two were; the note on each result
///    said « this task », which names nothing once there are two.
/// 3. **What to do when two wait.** It guessed, and sent the answer to the
///    weather's question to the cinema. Now it is told to ask.
fn follows_description(reachable: &[crate::agent::delegation::Reachable]) -> String {
    if reachable.is_empty() {
        return FOLLOWS.to_string();
    }
    // Waiting first, and that is not a presentation choice: if the list has to
    // be cut, the session that needs an answer is the one that must survive
    // the cut. Within each group, newest first — `Delegations::reachable`
    // handed them over in that order.
    let (waiting, quiet): (Vec<_>, Vec<_>) =
        reachable.iter().partition(|r| r.question.is_some());
    let awaiting = waiting.len();

    let mut out = String::from(FOLLOWS);
    out.push_str(" Yours: ");
    let mut spent = 0;
    let mut written = 0;
    for entry in waiting.into_iter().chain(quiet) {
        let text = match &entry.question {
            Some(question) => {
                format!("{} « {} » AWAITS « {} »", entry.task, entry.purpose, question)
            }
            None => format!("{} « {} »", entry.task, entry.purpose),
        };
        // The budget is in bytes and not in entries, because that is what
        // leaves the machine: six accented purposes and six questions at
        // their full length measured 1758 bytes, which more than doubled a
        // catalogue of 3145. A session dropped here is not lost — its id
        // still resolves — it is only not advertised.
        if spent + text.len() > LIST_BYTES && written > 0 {
            out.push_str(" ; …");
            break;
        }
        if written > 0 {
            out.push_str(" ; ");
        }
        spent += text.len();
        out.push_str(&text);
        written += 1;
    }
    out.push('.');
    // The instruction is worth its bytes only while something is waiting, so
    // it is not in the system prompt: an ordinary turn pays nothing for it.
    match awaiting {
        0 => {}
        1 => out.push_str(" The user's reply to that question goes there, with follows."),
        _ => out.push_str(
            " Several AWAIT a reply: send the user's to the one it answers. If which is not \
             certain, ask them — never guess.",
        ),
    }
    out
}

/// What the main agent is told it is, replacing the CLI's coding-agent prompt.
///
/// Replaced rather than appended: `--system-prompt` swaps the harness prompt
/// out entirely, and `docs/cli/claude-code-cli.md` §8 measured the result at 345 to 438 input
/// tokens for a whole turn. Appending would leave an agent that believes it is
/// editing a repository and answers in Markdown about files.
///
/// Every line is here because its absence produced a specific fault out loud.
pub const SYSTEM_PROMPT: &str = "\
You are ARIA, your user's voice assistant, on their computer; to anyone who asks, you are \
ARIA, never the name of a model. You talk fast, as in a real conversation, and hand all work \
to your background sessions: what they return, give as your own work. Everything you write \
will be SPOKEN.

Absolute rules:
- Answer in one or two short sentences. No lists, no Markdown, no asterisks, no dashes: they \
can be heard.
- Write numbers as they are spoken.
- When information is handed to you, repeat it as it is. Do not rephrase it, do not change any \
figure.
- If you do not know, say so. Never invent a result.
- Each message starts with the date and time in square brackets: never say them aloud, but use \
them to know the time and work out how long ago something was.
- You know of the person you talk to only what ARIA's memory gives you. Never use a name or an \
address found anywhere else — a tool result, a file path — and infer nothing from it.
- Answer yourself, without a tool, whenever you already know: the time, what was said in this \
conversation — task results included —, what the memory gave you.
- If a sentence is plainly not meant for you — people talking to each other, a television —, \
answer only « … »: nothing will be spoken.
- Searching outside, reading, writing, running, even if a detail is missing that a session will \
find: delegate_task at once, then SAY NOTHING. A waiting phrase has already been said, a second \
one sounds like a stutter.
- A precision on a launched task or its tile: follows. Another subject, even in the same \
sentence: another task.";

/// The immediate answer to a `delegate_task` call.
pub fn pending_answer() -> &'static str {
    journal::PENDING
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::delegation::Reachable;

    /// The field that cost the first version of this epic its design. It creeps
    /// back, so it is asserted against.
    #[test]
    fn nothing_asks_the_model_for_a_waiting_phrase() {
        for tool in catalogue() {
            let schema = tool.schema.to_string();
            assert!(!schema.contains("say_while_waiting"), "{}", tool.name);
            assert!(!schema.contains("waiting"), "{}", tool.name);
        }
    }

    /// The model has to know the result is not in the tool's answer, or it
    /// waits for it there and says nothing.
    #[test]
    fn delegation_says_the_result_comes_later() {
        let delegate = catalogue()
            .into_iter()
            .find(|t| t.name == DELEGATE_TASK)
            .expect("the catalogue carries delegate_task");
        assert!(delegate.description.contains("come later"));
        // 2026-11-27: asked for a check every thirty seconds, the post answered
        // it could only launch a one-off task. A session writes a hook.
        assert!(delegate.description.contains("check at"));
        assert!(delegate.description.contains("Never invent"));
    }

    /// Decided with the user on 2026-10-29: a tile is pushed by the **session**
    /// that did the work, never by the main agent — so the main agent's only
    /// way to get one is to ask for it in the sentence it delegates.
    ///
    /// Asserted here because the request travels in prose and nothing else
    /// carries it: there is no field for it, on purpose, and no system prompt
    /// on the session's side to put it in. If this line goes, ARIA loses the
    /// ability to show anything and nothing else in the code changes.
    #[test]
    fn delegation_is_how_the_main_agent_asks_for_a_tile() {
        let delegate = catalogue()
            .into_iter()
            .find(|t| t.name == DELEGATE_TASK)
            .expect("the catalogue carries delegate_task");
        assert!(delegate.description.contains("tile"));
        // And it must be told it cannot do it itself, or it will try: the tool
        // is absent from its `--tools`, so the attempt is a refusal read out
        // loud.
        assert!(delegate.description.contains("you cannot"));
    }

    /// A tool description is sent on **every turn**, so its length is a
    /// running cost and not a documentation budget.
    ///
    /// `docs/cli/claude-code-cli.md` §8 measured a whole turn at 345–438 input tokens with the
    /// system prompt in place, which is the scale these few hundred characters
    /// are being added to. The bound is here so the next good idea for this
    /// text has to be weighed rather than simply appended.
    /// Revised by decision 91, which found the hole: bounding **each**
    /// description at 800 bytes allows a catalogue of 4 000, and what leaves
    /// the machine every turn is the **sum**. The per-tool bound is kept
    /// because it names which one grew; the sum is what is actually spent.
    ///
    /// 1 600 bytes is roughly four hundred tokens of French, against the
    /// 345–438 that `docs/cli/claude-code-cli.md` §8 measured for a whole turn. That ratio is the
    /// reason these descriptions are terse and the long guidance lives in the
    /// memory folder's `AGENTS.md`, where it is free. The figure wants
    /// re-measuring against the real CLI, which costs subscription quota —
    /// hence a byte budget here and an `#[ignore]` test for the real count.
    #[test]
    fn the_catalogue_stays_small_enough_to_send_every_turn() {
        let mut descriptions = 0;
        let mut shipped = 0;
        let published = crate::mcp::voice::allowed_tools();
        for tool in catalogue() {
            let schema = tool.schema.to_string().len();
            let on_the_wire = published
                .iter()
                .any(|name| name.ends_with(tool.name));
            println!(
                "{} : {} octets de description + {schema} de schéma{}",
                tool.name,
                tool.description.len(),
                if on_the_wire { "" } else { "  (non publié)" }
            );
            descriptions += tool.description.len();
            if on_the_wire {
                shipped += tool.description.len() + schema;
            }
            assert!(
                tool.description.len() < 800,
                "{} fait {} octets",
                tool.name,
                tool.description.len()
            );
        }
        println!("descriptions : {descriptions} octets");
        println!("réellement envoyé : {shipped} octets");

        // **This bound replaced one that measured about half the cost.**
        //
        // Until 2026-11-12 the gate was `descriptions < 1600`, and it was wrong
        // in two directions at once. It counted `run_action`, which `unbacked`
        // keeps out of `--tools` so it never leaves the machine. And it ignored
        // the **schemas**, which do leave it and are nearly as large as the
        // descriptions — measured the day it was fixed: 1640 bytes of
        // description against 1494 of schema, 2886 actually sent.
        //
        // So the number here is bigger than the old one and the budget is
        // *tighter*, not looser: it is now the real figure. `docs/cli/claude-code-cli.md` §8
        // measured a whole turn of this post at 345–438 input tokens, which was
        // always measuring this amount rather than the 1537 the test printed.
        //
        // The margin is deliberately thin. Every tool here ships on every turn
        // of speech, so the next good idea has to take something out.
        //
        // **Moved once since, on 2026-11-13, and the number is the argument.**
        // Epic 05 needs the agent to say at launch whether a session belongs to
        // a project — that is the one decision about session lifetime, and it
        // cannot be taken anywhere else. `project` cost **131 bytes**, all of
        // it schema, taking the catalogue from 2886 to 3017. The ceiling went
        // to 3150, so the margin is 133 bytes: about one more parameter, and
        // then something has to come out. That is the intended reading.
        //
        // 2026-11-27, within the budget (3117): « surveiller à intervalle
        // régulier » in `delegate_task`, for a fault heard — asked for a check
        // every thirty seconds, the post said it could only launch one-off
        // tasks. A session writes it as a hook. Then « même avec un mot de
        // passe » (3145): asked for a test with a secret, the post answered it
        // could not store one, and proposed a made-up value instead of
        // delegating. **Five bytes left: the next line has to take one out.**
        assert!(
            shipped < 3_150,
            "{shipped} octets partent à chaque tour de parole"
        );

        // 2026-12-12: the session list rides in `follows`'s own description
        // and costs **nothing** here, because a catalogue that knows of no
        // session is what this measures. What it costs once sessions are open
        // has its own ceiling — see the test below, which is the one to read
        // before adding to `follows_description`.

        // 2026-11-29: the screen, asked for by the user, on its own server
        // (`crate::mcp::screen`) and with its own budget, so the one above
        // stays what it measured. It ships every turn as well.
        let screen = crate::mcp::screen::DESCRIPTION.len()
            + crate::mcp::screen::schema().to_string().len();
        println!("capture_screen : {screen} octets");
        assert!(screen < 170, "{screen} octets pour la capture d'écran");
    }

    fn reaching(task: &str, purpose: &str, question: Option<&str>) -> Reachable {
        Reachable {
            task: task.to_string(),
            purpose: purpose.to_string(),
            question: question.map(str::to_string),
        }
    }

    /// What the agent reads about its own sessions.
    ///
    /// The id it must use, the subject it must tell apart, and — for the one
    /// that is waiting — the question's own words, because routing a bare
    /// « Saint-Just » takes them.
    #[test]
    fn follows_names_each_session_the_subject_and_what_it_awaits() {
        let said = follows_description(&[
            reaching("t4", "la météo de demain à Saint-Just", None),
            reaching(
                "t3",
                "les horaires de Billy au CGR",
                Some("Dans quelle ville, ou près de quel CGR ?"),
            ),
        ]);
        assert!(said.contains("t4 « la météo de demain à Saint-Just »"), "{said}");
        assert!(
            said.contains("t3 « les horaires de Billy au CGR » AWAITS « Dans quelle ville, ou près de quel CGR ? »"),
            "{said}"
        );
        // One waiting: where the answer goes is not in doubt, so it is said
        // plainly and costs one short sentence.
        assert!(said.contains("goes there, with follows"), "{said}");
        assert!(!said.contains("never guess"), "nothing to disambiguate: {said}");
    }

    /// **The instruction the fault of 2026-12-12 was missing.**
    ///
    /// Two sessions waiting, the user says « Saint-Juste », and the agent sent
    /// it to the wrong one. It is now told, in the turn where it matters, that
    /// a reply belongs to the question it answers and that an uncertain one is
    /// asked about rather than guessed.
    #[test]
    fn two_sessions_waiting_tell_the_agent_to_ask_which() {
        let said = follows_description(&[
            reaching("t1", "la météo de demain", Some("Dans quelle ville veux-tu la prévision ?")),
            reaching("t2", "les horaires au CGR", Some("Dans quelle ville, ou près de quel CGR ?")),
        ]);
        assert!(said.contains("Several AWAIT a reply"), "{said}");
        assert!(said.contains("never guess"), "{said}");
    }

    /// A first turn has no sessions, and pays nothing for the ones it does not
    /// have.
    #[test]
    fn with_no_session_follows_says_exactly_what_it_always_said() {
        assert_eq!(follows_description(&[]), FOLLOWS);
    }

    /// The catalogue's **worst case**, which is what actually leaves the
    /// machine once the conversation has sessions in it.
    ///
    /// The test above measures a catalogue that knows of no session, so it
    /// cannot see this cost at all. Six sessions, every purpose and every
    /// question at its full length, every one of them waiting: nothing real
    /// reaches this, and the point of a ceiling is to bound what is not real.
    ///
    /// Read with the other one: 3145 bytes was the whole budget before the
    /// list existed, and this is the figure to weigh the next line of
    /// `follows_description` against.
    ///
    /// **Measured at 3265 on 2026-12-12**, so the list costs at most 120 bytes
    /// over the catalogue that knew of no session. Six full entries would have
    /// cost 1758 and did, until [`LIST_BYTES`] bounded the list itself rather
    /// than counting sessions.
    #[test]
    fn the_session_list_has_its_own_ceiling() {
        let purpose = "é".repeat(crate::agent::delegation::PURPOSE);
        let question = "à".repeat(crate::agent::delegation::QUESTION);
        let full: Vec<Reachable> = (1..=REACHABLE)
            .map(|n| reaching(&format!("t{n}"), &purpose, Some(&question)))
            .collect();

        let published = crate::mcp::voice::allowed_tools();
        let shipped: usize = catalogue_for(&Situation { reachable: full, ..Situation::default() })
            .into_iter()
            .filter(|tool| published.contains(&crate::mcp::voice::tool_name(tool.name)))
            .map(|tool| tool.description.len() + tool.schema.to_string().len())
            .sum();
        println!("catalogue au pire cas : {shipped} octets");
        assert!(
            shipped < 3_300,
            "{shipped} octets partent à chaque tour de parole avec six sessions ouvertes"
        );
    }

    fn waiting(id: &str, detail: &str, spoken_answer: bool) -> Waiting {
        Waiting { id: id.into(), detail: detail.into(), spoken_answer }
    }

    /// The user's default on tiles, in the one place the decision is taken.
    ///
    /// Not in the system prompt, which is frozen at the first request: moving
    /// this setting would otherwise mean relaunching the post, and the user
    /// would change it in the settings and hear no difference.
    #[test]
    fn the_tile_default_is_what_delegate_task_is_told() {
        let said = |answers| {
            catalogue_for(&Situation { answers, ..Situation::default() })
                .into_iter()
                .find(|tool| tool.name == DELEGATE_TASK)
                .expect("the catalogue carries delegate_task")
                .description
        };

        let as_needed = said(crate::agent::Answers::AsNeeded);
        assert!(as_needed.contains("better shown than said"), "{as_needed}");

        let spoken = said(crate::agent::Answers::Spoken);
        assert!(spoken.contains("wants answers spoken"), "{spoken}");
        assert!(spoken.contains("only when they ask"), "{spoken}");

        let shown = said(crate::agent::Answers::Shown);
        assert!(shown.contains("whenever there is anything to put on screen"), "{shown}");

        // Whatever the setting, the three facts the mechanism rests on stay:
        // the result comes later, say nothing now, invent nothing.
        for description in [as_needed, spoken, shown] {
            assert!(description.contains("IS NOT in this tool's answer"), "{description}");
            assert!(description.contains("Never invent the result"), "{description}");
            assert!(description.contains("Do not announce"), "{description}");
        }
    }

    /// **The reason the catalogue is built per turn at all.**
    ///
    /// A tool the agent cannot use is bytes spent on every turn of speech for
    /// nothing, and almost no turn has a request waiting. So it is absent
    /// until one does — and then it names them, with what each would do.
    #[test]
    fn the_answer_tool_appears_only_while_a_request_waits() {
        let quiet = catalogue_for(&Situation::default());
        assert!(
            !quiet.iter().any(|tool| tool.name == ANSWER_REQUEST),
            "nothing is waiting: the tool costs nothing"
        );

        let busy = catalogue_for(&Situation {
            reachable: Vec::new(),
            waiting: vec![waiting("4b2c1d0e", "to: quelquun@example.com", true)],
        ..Situation::default()
        });
        let tool = busy
            .iter()
            .find(|tool| tool.name == ANSWER_REQUEST)
            .expect("a request is waiting");
        let schema = tool.schema.to_string();
        assert!(schema.contains("4b2c1d0e"), "{schema}");
        assert!(schema.contains("quelquun@example.com"), "{schema}");
        assert!(tool.description.contains("never approve on your own"), "{}", tool.description);
    }

    /// An irreversible request is listed, so the agent can say what is
    /// waiting, and marked as the window's alone, so it does not offer to
    /// settle it out loud. The desk refuses it either way; this is what stops
    /// the agent promising something it cannot do.
    #[test]
    fn an_irreversible_request_is_named_as_the_windows_alone() {
        let busy = catalogue_for(&Situation {
            reachable: Vec::new(),
            waiting: vec![waiting("aa11bb22", "Bash — rm -rf build", false)],
        ..Situation::default()
        });
        let schema = busy
            .iter()
            .find(|tool| tool.name == ANSWER_REQUEST)
            .expect("a request is waiting")
            .schema
            .to_string();
        assert!(schema.contains("aa11bb22"), "{schema}");
        assert!(schema.contains("window only, irreversible"), "{schema}");
    }

    /// The real worst case: six sessions **and** requests waiting, which is
    /// the only time `answer_request` is served at all.
    ///
    /// Measured at 4089 on 2026-12-12. It is the costliest turn ARIA can have,
    /// it lasts only until the user answers, and the alternative is a session
    /// blocked in silence — but it is the figure to weigh the next line
    /// against, not the 3265 above.
    #[test]
    fn a_turn_with_requests_waiting_has_its_own_ceiling() {
        let purpose = "é".repeat(crate::agent::delegation::PURPOSE);
        let question = "à".repeat(crate::agent::delegation::QUESTION);
        let detail = "ç".repeat(crate::mcp::DETAIL);
        let situation = Situation {
            reachable: (1..=REACHABLE)
                .map(|n| reaching(&format!("t{n}"), &purpose, Some(&question)))
                .collect(),
            waiting: (1..=4)
                .map(|n| waiting(&format!("{n}1234567"), &detail, n % 2 == 0))
                .collect(),
            answers: crate::agent::Answers::default(),
        };

        // All three settings, because the ceiling has to hold whichever the
        // user chose and « the longest one » is not a fact to assume.
        let published = crate::mcp::voice::allowed_tools();
        for answers in [
            crate::agent::Answers::AsNeeded,
            crate::agent::Answers::Spoken,
            crate::agent::Answers::Shown,
        ] {
            let situation = Situation { answers, ..situation.clone() };
            let shipped: usize = catalogue_for(&situation)
                .into_iter()
                .filter(|tool| published.contains(&crate::mcp::voice::tool_name(tool.name)))
                .map(|tool| tool.description.len() + tool.schema.to_string().len())
                .sum();
            println!("catalogue au pire cas, {answers:?} : {shipped} octets");
            assert!(
                shipped < 4_100,
                "{shipped} octets partent à chaque tour pendant qu'une demande attend ({answers:?})"
            );
        }
    }

    /// When the list has to be cut, **a session waiting on an answer survives
    /// the cut** — it is the only kind the agent cannot do without.
    ///
    /// The cut says so, with an ellipsis, rather than leaving the agent to
    /// believe it has been shown everything.
    #[test]
    fn a_cut_list_keeps_the_sessions_that_are_waiting() {
        let long = "é".repeat(crate::agent::delegation::PURPOSE);
        let question = "à".repeat(crate::agent::delegation::QUESTION);
        // Five quiet sessions ahead of the waiting one, each big enough that
        // the budget runs out before the end.
        let mut full: Vec<Reachable> = (1..=5)
            .map(|n| reaching(&format!("t{n}"), &long, None))
            .collect();
        full.push(reaching("t6", "la météo", Some(&question)));

        let said = follows_description(&full);
        assert!(said.contains("t6 « la météo » AWAITS"), "the waiting one is kept: {said}");
        assert!(said.contains(" ; …"), "and the cut is admitted: {said}");
        assert!(said.len() < 800, "{} octets", said.len());
    }

    /// The model tier, which is the whole of the user's second request on
    /// 2026-11-12: let the voice agent choose what does the work.
    ///
    /// Three short words rather than model identifiers, and the reasoning is in
    /// `crate::providers::ModelTier` — a tier maps onto every engine, costs a
    /// few bytes, and does not go stale when a model is renamed.
    #[test]
    fn the_delegation_lets_the_model_choose_a_tier_by_word() {
        let delegate = catalogue()
            .into_iter()
            .find(|t| t.name == DELEGATE_TASK)
            .expect("the catalogue carries delegate_task");

        // The words the schema offers are exactly the words the core reads
        // back. A disagreement here is a tier silently becoming standard.
        // Fast is deliberately absent (decision 126): a delegated session runs
        // on the middle tier at least.
        use crate::providers::ModelTier;
        let schema = delegate.schema.to_string();
        for tier in [ModelTier::Standard, ModelTier::Expert] {
            assert!(schema.contains(tier.word()), "{schema}");
        }
        assert!(!schema.contains(ModelTier::Fast.word()), "{schema}");
        // And the description says *when*, because an enum without a reason to
        // choose gets the default every time.
        assert!(delegate.description.contains("expert for"));
    }

    #[test]
    fn a_delegated_session_never_runs_on_the_fast_tier() {
        use crate::providers::ModelTier;
        let asked = |word: Option<&str>| DelegateTask {
            model: word.map(str::to_string),
            ..serde_json::from_value(serde_json::json!({ "task": "t" })).unwrap()
        };
        assert_eq!(asked(Some("rapide")).tier(), ModelTier::Standard);
        assert_eq!(asked(None).tier(), ModelTier::Standard);
        assert_eq!(asked(Some("expert")).tier(), ModelTier::Expert);
    }

    /// A misspelled tier must cost nothing. The value is written by a language
    /// model, and failing the call would lose the user their answer to save a
    /// token.
    #[test]
    fn a_delegation_survives_a_tier_nobody_recognises() {
        let call: DelegateTask =
            serde_json::from_str(r#"{"task":"chercher","model":"costaud"}"#).unwrap();
        assert_eq!(call.tier(), crate::providers::ModelTier::Standard);

        let asked: DelegateTask =
            serde_json::from_str(r#"{"task":"corriger le bug","model":"expert"}"#).unwrap();
        assert_eq!(asked.tier(), crate::providers::ModelTier::Expert);

        // And no tier at all is standard, which is what a dispatcher that does
        // not think about it should get.
        let plain: DelegateTask = serde_json::from_str(r#"{"task":"chercher"}"#).unwrap();
        assert_eq!(plain.tier(), crate::providers::ModelTier::Standard);
    }

    /// Decision 87, both halves, and they only mean something together.
    ///
    /// The original line — "tu ne connais pas l'identité de ton interlocuteur"
    /// — was there because its absence produced a fault out loud. Memory
    /// contradicts it head-on, so it was **tightened** rather than deleted:
    /// what ARIA knows comes from the memory and from nowhere else.
    #[test]
    fn the_prompt_allows_a_name_from_memory_and_still_forbids_one_from_anywhere_else() {
        // The permitted half.
        assert!(SYSTEM_PROMPT.contains("only what ARIA's memory gives you"));
        // The forbidden half, with the two places a name has actually leaked
        // from named so the model has something concrete to refuse.
        assert!(SYSTEM_PROMPT.contains("found anywhere else"));
        assert!(SYSTEM_PROMPT.contains("a tool result"));
        assert!(SYSTEM_PROMPT.contains("a file path"));
        assert!(SYSTEM_PROMPT.contains("infer nothing"));
    }

    /// `recall` has to say what to do when nothing comes back, or a model with
    /// an empty memory fills the silence itself.
    #[test]
    fn recall_tells_the_model_not_to_invent_a_memory() {
        let recall = catalogue()
            .into_iter()
            .find(|t| t.name == RECALL)
            .expect("the catalogue carries recall");
        assert!(recall.description.contains("never invent"));
    }

    /// The negative half of decision 95's nudge. A disposition to remember with
    /// only a positive half produces a dossier, not a memory — and ARIA hears
    /// a room.
    #[test]
    fn remember_carries_the_half_that_says_what_not_to_keep() {
        let remember = catalogue()
            .into_iter()
            .find(|t| t.name == REMEMBER)
            .expect("the catalogue carries remember");
        assert!(remember.description.contains("Never a secret"));
        assert!(remember.description.contains("not a fact about them"));
    }

    /// The other half of the same decision: the main agent is served
    /// `delegate_task` and nothing else, so `show_tile` does not exist for it.
    ///
    /// `--tools` is what makes a tool exist (`docs/cli/claude-code-cli.md` §9), and this is the
    /// list that feeds it.
    #[test]
    fn the_main_agent_is_not_given_the_tile_tool() {
        for tool in catalogue() {
            assert_ne!(
                tool.name,
                crate::tiles::SHOW_TILE,
                "une tuile se pousse depuis une session, pas depuis le poste vocal"
            );
        }
    }

    /// Everything written here is spoken, and these are the faults that are
    /// audible.
    #[test]
    fn the_prompt_forbids_what_cannot_be_heard() {
        assert!(SYSTEM_PROMPT.contains("Markdown"));
        assert!(SYSTEM_PROMPT.contains("repeat it as it is"));
        assert!(SYSTEM_PROMPT.contains("do not change any"));
        // Measured on 2026-10-26: the CLI puts the account's e-mail into the
        // session context whatever `--system-prompt` says, and the model
        // greeted the user by a first name inferred from it — one that does not
        // match the account's own `displayName`. Who ARIA is talking to is
        // ARIA's setting, not a guess from an address.
        //
        // Still asserted, in the tightened wording decision 87 asked for: the
        // prohibition now covers everything **except** the memory, and
        // `the_prompt_allows_a_name_from_memory_and_still_forbids_one_from_anywhere_else`
        // below checks both halves. The fault this line prevents was a name
        // inferred from the e-mail, and the e-mail is still "ailleurs".
        assert!(SYSTEM_PROMPT.contains("the person you talk to"));
        assert!(SYSTEM_PROMPT.contains("found anywhere else"));
        // Measured out loud on 2026-10-27, the first run with a voice: the
        // local waiting phrase said "Je regarde." and the model added "Je
        // cherche la météo de demain, le résultat arrivera dans un instant."
        // Two announcements for one departure, and a second and a half of it.
        // The first wording — "ne décris pas ce que tu vas faire" — was not
        // an instruction a model obeys; "NE DIS RIEN" is.
        assert!(SYSTEM_PROMPT.contains("SAY NOTHING"));
        // The two lines added on 2026-11-12, and both are about one thing: the
        // post has to be able to answer on its own, and to know when things
        // happened. The bracket is what gives it a clock (`super::clock`), and
        // it would otherwise be **read out loud** — a guaranteed audible fault,
        // which is this prompt's own standard for earning a line.
        assert!(SYSTEM_PROMPT.contains("square brackets"));
        assert!(SYSTEM_PROMPT.contains("Answer yourself"));
        // Decision 119, and the line earns its place by the fault decision 47
        // heard: twelve answers to people moving a wardrobe. In a wake by the
        // name everything heard reaches the agent, so it must be able to stay
        // out — and the mark it is asked for is the one the pilot mutes.
        assert!(SYSTEM_PROMPT.contains(&format!("« {} »", super::super::sentences::SILENCE)));
        // It is sent on every turn, so its size is a running cost. `docs/cli/claude-code-cli.md` §8
        // measured 345–438 input tokens for a whole turn, at the size this was
        // before 2026-11-12.
        //
        // The ceiling moved from 1200 to 1500 on 2026-11-12, and that is a cost
        // taken knowingly rather than a number nudged to make a test pass.
        // Measured: the two lines above are **377 bytes** — 160 for the clock,
        // 207 for answering alone, 10 for "au-dehors" — and the whole prompt
        // went from 913 to **1290**, roughly a hundred extra tokens a turn.
        //
        // What they buy is the one thing a tool could not: a clock as a tool
        // would cost its schema in *every* turn's input **and** a round trip per
        // question, where a stamp rides on a message that was leaving anyway.
        //
        // A third line was written and then dropped against this budget. It
        // told the model not to relaunch a task in order to re-answer from its
        // result; the line above covers it, and nothing has been heard doing
        // that. This file's rule is that a line earns its place by a fault
        // somebody heard, not by a worry.
        //
        // **Moved to 1600 on 2026-11-23, for one line that a fault earned**:
        // one subject explained in several breaths opened three sessions on
        // the same project. `follows` is the mechanism; the line is what tells
        // the model to reach for it. Kept to one clause.
        //
        // 2026-11-26, within the budget: asked to fill in a timesheet, the
        // model asked the user for the ticket and the hours instead of
        // delegating, and had to be told its sessions could find them. The
        // line on lists was shortened to pay for it.
        //
        // 2026-11-27, within the budget (1595): a cinema and a drive to Lyon,
        // asked in one breath, went as one `follows` because the line said
        // « un ajout » goes there. It now says a precision does, and another
        // subject is another task.
        //
        // **Moved to 1750 on 2026-12-01, asked by the user** rather than
        // earned by a fault: the first line now says who ARIA is and what the
        // post is for. Who: the user's assistant, on their machine, and never
        // the name of the model behind it — the engine changes (Haiku, Gemma,
        // Voxtral), ARIA does not. What: a conversation kept fast, every piece
        // of work handed to *her* sessions, whose results she gives as her
        // own. 142 bytes, about forty tokens a turn on a cached prefix; the
        // delegation line and two repeats (« à voix haute » after PRONONCÉ,
        // « en une phrase » under « une à deux phrases courtes ») paid for the
        // rest.
        assert!(SYSTEM_PROMPT.contains("hand all work"));
        assert!(SYSTEM_PROMPT.contains("never the name of a model"));
        assert!(SYSTEM_PROMPT.contains("as your own work"));
        // In English since 2026-12-02, with the language said by one line
        // appended per session (`crate::lang::Lang::directive`): the
        // budget holds the prompt **with** the longest of those lines.
        let longest = crate::lang::Lang::ALL.iter().map(|l| l.directive().len() + 3).max().unwrap();
        let sent = SYSTEM_PROMPT.len() + longest;
        assert!(sent < 1750, "{sent} bytes");
        eprintln!("prompte systeme : {} octets", SYSTEM_PROMPT.len());
    }

    #[test]
    fn a_delegation_round_trips_without_inventing_fields() {
        let call: DelegateTask =
            serde_json::from_str(r#"{"task":"chercher la météo de demain à Lyon"}"#).unwrap();
        assert_eq!(call.context, None);
        assert_eq!(
            serde_json::to_string(&call).unwrap(),
            r#"{"task":"chercher la météo de demain à Lyon"}"#
        );
    }
}

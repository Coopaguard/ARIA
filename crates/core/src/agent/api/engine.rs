//! The conversation, held by a completion API: history, tool loop, speech.
//!
//! One task owns the history and processes what it is told **in order**, the
//! way every other post does: a second utterance arriving mid-answer waits in
//! the channel. What comes out is the [`Speech`] stream the pilot already
//! reads, so the waiting phrase, the sentence splitting and the verbatim result
//! carry over without a line changed.
//!
//! # The tool loop is ours
//!
//! A bare API has no loop and no MCP client. So the loop is this module: the
//! model answers with calls, each is checked against the post's rule
//! ([`super::callable`]) and run through [`VoiceTools::call`] — the very
//! handlers the MCP server uses, so the two posts cannot behave differently —
//! and the model is asked again with the results, up to [`MAX_ROUNDS`] times.
//!
//! `delegate_task` still answers `PENDING` at once, and the result still comes
//! back later as a user message ([`Told::Returned`]).
//!
//! # What this post pays for, and what it does about it
//!
//! Every turn resends the system prompt and the whole tool catalogue, which on
//! a post billed per token is the bill. Two things hold it down, and both are
//! the reason the engine is usable at all rather than nice-to-haves:
//!
//! - **the prefix is cached.** On the Anthropic wire the request marks the end
//!   of the system prompt with `cache_control`, so the tools and the prompt —
//!   rendered in that order, before the messages — are read from the cache on
//!   every turn after the first. On the OpenAI wire there is no field to ask
//!   for it and most providers do it on their own;
//! - **the prefix never changes.** The system prompt is built once in
//!   [`ApiAgent::start`] and the catalogue once beside it. A timestamp or a
//!   session list in there would invalidate the cache on every single turn,
//!   which is the same reason the CLI post passes
//!   `--exclude-dynamic-system-prompt-sections`. The turn-dependent facts ride
//!   in the message, as they always have (`super::super::clock`).

use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use super::client::{Call, Client, Endpoint};
use super::{ApiConfig, Wire};
use crate::Core;
use crate::agent::clock::strip_stamp;
use crate::agent::conversation::Told;
use crate::agent::session::Speech;
use crate::mcp::voice::VoiceTools;
use crate::providers::Usage;

/// Rounds of tool calls in one turn before the model is cut off. `recall` then
/// `deep_recall` then an answer is three; a fourth is a loop.
const MAX_ROUNDS: usize = 4;

/// The ceiling on one answer.
///
/// Higher than the local engine's four hundred, and not because the answer is
/// longer: on the Anthropic wire **reasoning counts against this same ceiling
/// and cannot be switched off** on the current models, so a tight cap would
/// truncate the sentence after the thinking rather than shorten it. The answer
/// is kept short where it is actually decided — the shipped prompt asks for one
/// or two sentences, because it is spoken.
const MAX_TOKENS: u32 = 1024;

/// How many history messages are kept. Cut on a user message, so no tool result
/// is left without the call it answers — which both wires reject.
const HISTORY_MESSAGES: usize = 80;

/// A loaded API post, before it is wired in.
pub struct ApiAgent {
    brain: Brain,
    fault: Arc<Mutex<String>>,
}

/// The half the pilot speaks through. Dropping it ends the conversation task.
pub struct Input {
    tx: mpsc::Sender<Told>,
    /// The last thing the endpoint said that went wrong, for the window.
    ///
    /// There is no process and therefore no `stderr`: this is the nearest
    /// honest equivalent, and it holds a message the provider wrote — never
    /// the key, which this module never puts in a string.
    fault: Arc<Mutex<String>>,
}

impl Input {
    pub async fn say(&self, told: &Told) -> Result<()> {
        self.tx.send(told.clone()).await.map_err(|_| {
            anyhow!(crate::tr!(
                fr: "la conversation sur l'API est arrêtée",
                en: "the API conversation has stopped",
            ))
        })
    }

    /// What last went wrong, for an error message.
    pub async fn stderr(&self) -> String {
        self.fault.lock().await.clone()
    }
}

struct Brain {
    client: Client,
    wire: Wire,
    model: String,
    system: String,
    tools: Vec<Value>,
    history: Vec<Value>,
    core: Arc<Core>,
    voice_tools: VoiceTools,
    fault: Arc<Mutex<String>>,
}

impl ApiAgent {
    /// Check the configuration, then build the client.
    ///
    /// Nothing is reached over the network here: what can be known without a
    /// request — a missing key, an unusable address, no model named — is said
    /// as a sentence by [`ApiConfig::problem`], and the rest is the warm-up's
    /// business.
    pub async fn start(core: Arc<Core>, config: ApiConfig) -> Result<Self> {
        if let Some(problem) = config.problem() {
            return Err(anyhow!(problem));
        }
        let endpoint = Endpoint::parse(&config.base_url, config.wire)?;
        tracing::info!(
            host = %endpoint.host,
            path = %endpoint.path,
            wire = ?config.wire,
            model = %config.model,
            "API post: billed per token, by the user's own choice"
        );
        let fault = Arc::new(Mutex::new(String::new()));
        // The prompt is built once, before anything of `config` is moved out:
        // it reads the user's instruction file, and the cached prefix depends
        // on it never changing afterwards.
        let system = config.system_prompt();
        let brain = Brain {
            client: Client::new(endpoint, config.wire, config.key),
            wire: config.wire,
            model: config.model,
            system,
            tools: super::catalogue(config.wire),
            history: Vec::new(),
            voice_tools: VoiceTools::new(Arc::clone(&core)),
            core,
            fault: Arc::clone(&fault),
        };
        Ok(Self { brain, fault })
    }

    /// One real request before anyone speaks.
    ///
    /// The same reasoning as every other post's warm-up, with one addition
    /// worth the tokens: it is the **only** place a wrong key, a wrong address
    /// or a model name the provider does not know can be caught before the user
    /// has spoken. Without it the first failure is a silence after the first
    /// sentence. It also writes the cached prefix, so the first real turn pays
    /// for neither the prompt nor the catalogue.
    pub async fn warm_up(&mut self) -> Result<()> {
        let started = std::time::Instant::now();
        let messages = vec![json!({ "role": "user", "content": "…" })];
        // One token: this turn is for the handshake and the cache, not for an
        // answer, and the answer is thrown away.
        let completion = self
            .brain
            .client
            .stream(self.brain.body(&messages, 1), |_| {})
            .await
            .map_err(|e| {
                anyhow!(crate::tr!(
                    fr: format!("le tour de chauffe a échoué : {e:#}"),
                    en: format!("the warm-up turn failed: {e:#}"),
                ))
            })?;
        tracing::info!(
            model = %self.brain.model,
            ms = started.elapsed().as_millis(),
            input_tokens = completion.usage.input_tokens,
            "API post warmed up: the first sentence pays for neither the prompt nor the catalogue"
        );
        Ok(())
    }

    /// Hand the stream out and start the conversation task.
    pub fn split(self) -> (Input, mpsc::Receiver<Speech>, tokio::task::JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(64);
        // Wide: fragments are pushed from inside the stream reader, which
        // cannot wait, and a dropped fragment is a word missing out loud.
        let (out, speech) = mpsc::channel(4096);
        let task = tokio::spawn(self.brain.run(rx, out));
        (
            Input {
                tx,
                fault: self.fault,
            },
            speech,
            task,
        )
    }
}

impl Brain {
    async fn run(mut self, mut told: mpsc::Receiver<Told>, out: mpsc::Sender<Speech>) {
        while let Some(message) = told.recv().await {
            self.turn(message, &out).await;
        }
        tracing::info!("nothing more to tell the API post, stopping");
    }

    /// The request body for this wire.
    ///
    /// The system prompt goes where each wire puts it, and on the Anthropic
    /// wire it is a block carrying `cache_control`: the tools and the prompt
    /// are then read from the cache on every turn after the first. See the
    /// module header.
    fn body(&self, messages: &[Value], max_tokens: u32) -> Value {
        match self.wire {
            Wire::Anthropic => json!({
                "model": self.model,
                "max_tokens": max_tokens,
                "system": [{
                    "type": "text",
                    "text": self.system,
                    "cache_control": { "type": "ephemeral" },
                }],
                "tools": self.tools,
                // Not `temperature`: the pinned API version refuses it on
                // every model. Not `thinking` either — it cannot be switched
                // off on the current models, and the one control that is
                // accepted everywhere is the effort, at its lowest: this post
                // dispatches and answers in a sentence.
                "output_config": { "effort": "low" },
                "messages": messages,
            }),
            Wire::OpenAi => {
                let mut all = Vec::with_capacity(messages.len() + 1);
                all.push(json!({ "role": "system", "content": self.system }));
                all.extend(messages.iter().cloned());
                json!({
                    "model": self.model,
                    "max_tokens": max_tokens,
                    "tools": self.tools,
                    "tool_choice": "auto",
                    "messages": all,
                })
            }
        }
    }

    async fn turn(&mut self, told: Told, out: &mpsc::Sender<Speech>) {
        if matches!(told, Told::Heard { .. }) {
            // Nothing in the chain sends sound here; if it ever does, the
            // placeholder goes rather than nothing. Same as the CLI post.
            tracing::warn!("a voice message sent to the API post, which does not hear");
        }
        let now = json!({ "role": "user", "content": told.for_agent() });
        let mut messages = Vec::with_capacity(self.history.len() + 2);
        messages.extend(self.history.iter().cloned());
        messages.push(now.clone());
        let mut added = vec![now];

        let mut spoken = String::new();
        let mut usage = Usage::default();
        for round in 0..MAX_ROUNDS {
            let mut first_of_round = true;
            let completion = self
                .client
                .stream(self.body(&messages, MAX_TOKENS), |fragment| {
                    emit(&mut spoken, &mut first_of_round, out, fragment);
                })
                .await;
            let completion = match completion {
                Ok(completion) => completion,
                Err(e) => {
                    let said = format!("{e:#}");
                    tracing::error!("the API post could not answer: {said}");
                    *self.fault.lock().await = said.clone();
                    let _ = out.send(Speech::Failed(said)).await;
                    return;
                }
            };
            tracing::info!(
                model = %self.model,
                round = round,
                first_ms = ?completion.first_ms,
                total_ms = completion.total_ms,
                input_tokens = completion.usage.input_tokens,
                cached = completion.usage.cache_read_input_tokens,
                output_tokens = completion.usage.output_tokens,
                calls = completion.calls.len(),
                "API post"
            );
            usage.input_tokens += completion.usage.input_tokens;
            usage.output_tokens += completion.usage.output_tokens;
            usage.cache_read_input_tokens += completion.usage.cache_read_input_tokens;
            usage.cache_creation_input_tokens += completion.usage.cache_creation_input_tokens;

            // Kept without the stamp: a history full of answers that start
            // with one teaches the model to copy it.
            let text = strip_stamp(&completion.text).to_string();
            if completion.calls.is_empty() {
                let answer = self.assistant(&text, &[]);
                added.push(answer);
                break;
            }

            let calls: Vec<Call> = completion
                .calls
                .into_iter()
                .enumerate()
                .map(|(index, mut call)| {
                    if call.id.is_empty() {
                        call.id = format!("call_{round}_{index}");
                    }
                    call
                })
                .collect();
            let assistant = self.assistant(&text, &calls);
            messages.push(assistant.clone());
            added.push(assistant);

            let mut results = Vec::with_capacity(calls.len());
            for call in &calls {
                let _ = out
                    .send(Speech::ToolUse {
                        name: call.name.clone(),
                        input: serde_json::from_str(&call.arguments)
                            .unwrap_or_else(|_| Value::String(call.arguments.clone())),
                    })
                    .await;
                results.push((call, self.execute(&call.name, &call.arguments).await));
            }
            // Both wires want every result of one assistant turn together:
            // the Anthropic wire as one user message of `tool_result` blocks,
            // the other as one `tool` message each, in order.
            match self.wire {
                Wire::Anthropic => {
                    let blocks: Vec<Value> = results
                        .iter()
                        .map(|(call, result)| {
                            json!({
                                "type": "tool_result",
                                "tool_use_id": call.id,
                                "content": result,
                            })
                        })
                        .collect();
                    let message = json!({ "role": "user", "content": blocks });
                    messages.push(message.clone());
                    added.push(message);
                }
                Wire::OpenAi => {
                    for (call, result) in &results {
                        let message = json!({
                            "role": "tool",
                            "tool_call_id": call.id,
                            "content": result,
                        });
                        messages.push(message.clone());
                        added.push(message);
                    }
                }
            }
            if round + 1 == MAX_ROUNDS {
                tracing::warn!("the API post still calls tools after {MAX_ROUNDS} rounds: cut");
            }
        }

        let _ = out.send(Speech::Finished { text: spoken, usage }).await;
        self.history.extend(added);
        trim(&mut self.history);
    }

    /// The assistant turn, in this wire's shape.
    ///
    /// An empty text is dropped rather than sent: both wires refuse an
    /// assistant message whose only content is an empty string, and a model
    /// that calls a tool without saying anything first is the ordinary case.
    fn assistant(&self, text: &str, calls: &[Call]) -> Value {
        match self.wire {
            Wire::Anthropic => {
                let mut blocks = Vec::with_capacity(calls.len() + 1);
                if !text.trim().is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                for call in calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        // The arguments as the model wrote them, or an empty
                        // object: a tool_use block with a string input is
                        // refused, and the tool's own answer is more useful to
                        // the model than a rejected request.
                        "input": serde_json::from_str::<Value>(&call.arguments)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({})),
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "…" }));
                }
                json!({ "role": "assistant", "content": blocks })
            }
            Wire::OpenAi => {
                let mut message = json!({ "role": "assistant" });
                message["content"] = if text.trim().is_empty() {
                    Value::Null
                } else {
                    json!(text)
                };
                if !calls.is_empty() {
                    message["tool_calls"] = calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.arguments,
                                },
                            })
                        })
                        .collect();
                }
                message
            }
        }
    }

    /// Run one call, after the post's rule has had its say.
    ///
    /// The refusal is the whole of this engine's permission story and it is one
    /// line: a name the catalogue never published is refused here, before
    /// anything runs. See this module's parent for why that is the right shape
    /// at this post.
    async fn execute(&self, name: &str, arguments: &str) -> String {
        if !super::callable(name) {
            tracing::warn!(tool = name, "the API post named a tool it has not got: refused");
            return super::refused(name);
        }
        let parsed = if arguments.trim().is_empty() {
            Ok(Value::Object(Default::default()))
        } else {
            serde_json::from_str::<Value>(arguments)
        };
        let arguments = match parsed {
            Ok(Value::Object(map)) => map,
            // Said to the model, which can retry; silence would end its turn.
            _ => return "The call's arguments are not a valid JSON object.".to_string(),
        };
        let _ = &self.core;
        tool_text(&self.voice_tools.call(name, arguments).await)
    }
}

/// Send one fragment to the pilot, and keep it for the final text.
///
/// Two rounds are one answer out loud: a space between them, or « Je
/// regarde.Il fait 23 °C » reaches the TTS.
fn emit(spoken: &mut String, first_of_round: &mut bool, out: &mpsc::Sender<Speech>, fragment: &str) {
    let mut fragment = fragment.to_string();
    if *first_of_round
        && !spoken.is_empty()
        && !spoken.ends_with(char::is_whitespace)
        && !fragment.starts_with(char::is_whitespace)
    {
        fragment.insert(0, ' ');
    }
    *first_of_round = false;
    spoken.push_str(&fragment);
    if out.try_send(Speech::Delta(fragment)).is_err() {
        tracing::warn!("a fragment of the answer could not be passed on");
    }
}

/// The text a tool answered, flattened.
fn tool_text(result: &rmcp::model::CallToolResult) -> String {
    let value = serde_json::to_value(result).unwrap_or_default();
    let text: Vec<&str> = value["content"]
        .as_array()
        .map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect())
        .unwrap_or_default();
    text.join("\n")
}

/// Bound the history, cutting at a user message.
///
/// On the Anthropic wire a user message may be a lot of `tool_result` blocks
/// rather than something the user said, and cutting there is still right: what
/// must not be orphaned is a result without its call, and a `tool_result`
/// message never precedes the `tool_use` it answers.
fn trim(history: &mut Vec<Value>) {
    if history.len() <= HISTORY_MESSAGES {
        return;
    }
    let mut cut = history.len() - HISTORY_MESSAGES;
    while cut < history.len() && history[cut]["role"] != "user" {
        cut += 1;
    }
    history.drain(..cut);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brain(wire: Wire, port: u16) -> Brain {
        let core = Core::new();
        let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{port}"), wire).unwrap();
        Brain {
            client: Client::new(endpoint, wire, "k-test".into()),
            wire,
            model: "m".into(),
            system: "système".into(),
            tools: super::super::catalogue(wire),
            history: Vec::new(),
            voice_tools: VoiceTools::new(Arc::clone(&core)),
            core,
            fault: Arc::new(Mutex::new(String::new())),
        }
    }

    /// The stable prefix is where the cache can reach it, and it holds nothing
    /// that changes from turn to turn — no stamp, no session list. A turn that
    /// invalidated the prefix would pay full price for the catalogue every
    /// time, which is the whole bill on this post.
    #[test]
    fn the_anthropic_body_offers_the_prompt_and_the_tools_as_a_cached_prefix() {
        let brain = brain(Wire::Anthropic, 1);
        let body = brain.body(&[json!({"role": "user", "content": "[2026-12-12 09:00] Bonjour"})], 400);
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["system"][0]["text"], "système");
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["max_tokens"], 400);
        assert!(body.get("temperature").is_none(), "refused by the pinned version");
        assert!(body.get("thinking").is_none(), "not switchable on current models");
        // The stamp rides in the message, never in the prefix.
        assert!(!body["system"].to_string().contains("2026-"));
        assert_eq!(body["tools"][0]["name"], "delegate_task");
        assert_eq!(body["messages"][0]["role"], "user");
    }

    /// The other wire puts the prompt in the messages, which is the one place
    /// it has for it.
    #[test]
    fn the_openai_body_puts_the_prompt_in_front_of_the_messages() {
        let brain = brain(Wire::OpenAi, 1);
        let body = brain.body(&[json!({"role": "user", "content": "Bonjour"})], 400);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][0]["content"], "système");
        assert_eq!(body["messages"][1]["content"], "Bonjour");
        assert!(body.get("system").is_none());
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["tools"][0]["function"]["name"], "delegate_task");
    }

    /// An assistant turn that only calls a tool: no empty text block on
    /// either wire, because both refuse one.
    #[test]
    fn an_assistant_turn_with_no_words_carries_no_empty_text() {
        let call = Call {
            id: "t1".into(),
            name: "recall".into(),
            arguments: r#"{"query":"café"}"#.into(),
        };

        let anthropic = brain(Wire::Anthropic, 1).assistant("", std::slice::from_ref(&call));
        let blocks = anthropic["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "tool_use");
        assert_eq!(blocks[0]["input"]["query"], "café", "the input is an object");

        let openai = brain(Wire::OpenAi, 1).assistant("", std::slice::from_ref(&call));
        assert!(openai["content"].is_null());
        assert_eq!(openai["tool_calls"][0]["function"]["name"], "recall");

        // Said first, then called: both halves travel.
        let both = brain(Wire::Anthropic, 1).assistant("Je regarde.", std::slice::from_ref(&call));
        let blocks = both["content"].as_array().unwrap();
        assert_eq!(blocks[0]["text"], "Je regarde.");
        assert_eq!(blocks[1]["type"], "tool_use");

        // Neither words nor a call is still a valid turn rather than a refused
        // request: the silence of decision 119 reaches the history as one.
        let empty = brain(Wire::Anthropic, 1).assistant("", &[]);
        assert_eq!(empty["content"][0]["text"], "…");
    }

    /// Arguments the model wrote badly do not become a refused request: the
    /// block carries an empty object, and the tool's own answer teaches the
    /// model more than a 400 would.
    #[test]
    fn unreadable_arguments_still_make_a_valid_block() {
        let call = Call {
            id: "t1".into(),
            name: "recall".into(),
            arguments: "{\"query\":".into(),
        };
        let anthropic = brain(Wire::Anthropic, 1).assistant("", &[call]);
        assert_eq!(anthropic["content"][0]["input"], json!({}));
    }

    /// Cutting inside an assistant/tool sequence would leave a result with no
    /// call, which both wires reject.
    #[test]
    fn the_history_is_cut_on_a_user_message() {
        let mut history = Vec::new();
        for i in 0..50 {
            history.push(json!({"role": "user", "content": i}));
            history.push(json!({"role": "assistant", "content": []}));
            history.push(json!({"role": "user", "content": [{"type": "tool_result"}]}));
        }
        trim(&mut history);
        assert!(history.len() <= HISTORY_MESSAGES);
        assert_eq!(history[0]["role"], "user");
    }

    /// A tool the catalogue never published is refused before anything runs,
    /// and the model is told so rather than left in silence. The post's whole
    /// permission story, as a test.
    #[tokio::test]
    async fn a_tool_the_catalogue_never_published_is_refused_and_said_so() {
        let brain = brain(Wire::Anthropic, 1);
        for name in ["Bash", "run_action", "approve", "mcp__aria__delegate_task"] {
            let answered = brain.execute(name, "{}").await;
            assert_eq!(answered, super::super::refused(name), "{name}");
        }
        // And one of ARIA's own is not refused by the rule — it reaches the
        // handlers, which answer on their own terms.
        let answered = brain.execute("recall", r#"{"query":"café"}"#).await;
        assert_ne!(answered, super::super::refused("recall"));
    }

    /// A whole turn against a fake endpoint, on each wire: the model calls
    /// `recall`, is asked again with the result, then answers. What the pilot
    /// sees and what the history keeps are both checked.
    #[tokio::test]
    async fn a_turn_with_a_tool_call_runs_the_loop_on_either_wire() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex as Sync;

        for wire in Wire::ALL {
            let asked = Arc::new(AtomicUsize::new(0));
            let seen = Arc::new(Sync::new(Vec::<Value>::new()));
            let app = {
                let asked = Arc::clone(&asked);
                let seen = Arc::clone(&seen);
                let handler = move |axum::Json(body): axum::Json<Value>| {
                    let round = asked.fetch_add(1, Ordering::SeqCst);
                    seen.lock().unwrap().push(body);
                    async move {
                        let chunks: Vec<String> = if round == 0 {
                            match wire {
                                Wire::Anthropic => vec![
                                    json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}).to_string(),
                                    json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Je regarde."}}).to_string(),
                                    json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"r1","name":"recall"}}).to_string(),
                                    json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"query\":\"café\"}"}}).to_string(),
                                ],
                                Wire::OpenAi => vec![
                                    json!({"choices":[{"delta":{"content":"Je regarde."}}]}).to_string(),
                                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"r1","function":{"name":"recall","arguments":"{\"query\":\"café\"}"}}]}}]}).to_string(),
                                ],
                            }
                        } else {
                            match wire {
                                Wire::Anthropic => vec![
                                    json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Rien sur le café."}}).to_string(),
                                ],
                                Wire::OpenAi => vec![
                                    json!({"choices":[{"delta":{"content":"Rien sur le café."}}]}).to_string(),
                                ],
                            }
                        };
                        let mut body: String =
                            chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
                        body.push_str("data: [DONE]\n\n");
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                            body,
                        )
                    }
                };
                axum::Router::new()
                    .route("/v1/messages", axum::routing::post(handler.clone()))
                    .route("/v1/chat/completions", axum::routing::post(handler))
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

            // The OpenAI wire's path is `/chat/completions` under the base, so
            // the base carries the `/v1` the preset's address does.
            let base = format!("http://127.0.0.1:{port}{}", match wire {
                Wire::Anthropic => "",
                Wire::OpenAi => "/v1",
            });
            let core = Core::new();
            let mut brain = Brain {
                client: Client::new(Endpoint::parse(&base, wire).unwrap(), wire, "k".into()),
                wire,
                model: "m".into(),
                system: "système".into(),
                tools: super::super::catalogue(wire),
                history: Vec::new(),
                voice_tools: VoiceTools::new(Arc::clone(&core)),
                core,
                fault: Arc::new(Mutex::new(String::new())),
            };

            let (out, mut speech) = mpsc::channel(64);
            brain.turn(Told::said("Tu sais quoi sur le café ?"), &out).await;
            drop(out);

            let mut deltas = String::new();
            let mut tools = Vec::new();
            let mut finished = None;
            while let Some(event) = speech.recv().await {
                match event {
                    Speech::Delta(text) => deltas.push_str(&text),
                    Speech::ToolUse { name, .. } => tools.push(name),
                    Speech::Finished { text, .. } => finished = Some(text),
                    other => panic!("{wire:?} : unexpected {other:?}"),
                }
            }
            assert_eq!(asked.load(Ordering::SeqCst), 2, "{wire:?}: asked again after the tool");
            assert_eq!(tools, ["recall"], "{wire:?}");
            assert_eq!(deltas, "Je regarde. Rien sur le café.", "{wire:?}: two rounds, one answer");
            assert_eq!(finished.as_deref(), Some(deltas.as_str()));

            let roles: Vec<&str> = brain
                .history
                .iter()
                .map(|m| m["role"].as_str().unwrap())
                .collect();
            match wire {
                // The result of a call rides in a user message on this wire.
                Wire::Anthropic => assert_eq!(roles, ["user", "assistant", "user", "assistant"]),
                Wire::OpenAi => assert_eq!(roles, ["user", "assistant", "tool", "assistant"]),
            }
            assert!(brain.history[0]["content"].as_str().unwrap().starts_with('['), "stamped");

            // The second request carried the tool's answer.
            let second = &seen.lock().unwrap()[1];
            let last = second["messages"].as_array().unwrap().last().unwrap().clone();
            match wire {
                Wire::Anthropic => {
                    assert_eq!(last["role"], "user");
                    assert_eq!(last["content"][0]["type"], "tool_result");
                    assert_eq!(last["content"][0]["tool_use_id"], "r1");
                }
                Wire::OpenAi => {
                    assert_eq!(last["role"], "tool");
                    assert_eq!(last["tool_call_id"], "r1");
                }
            }
        }
    }

    /// An endpoint that refuses ends the turn with a failure the window can
    /// show, and the fault is kept for the message under the orb.
    #[tokio::test]
    async fn an_endpoint_that_refuses_fails_the_turn_rather_than_hanging() {
        let app = axum::Router::new().route(
            "/v1/messages",
            axum::routing::post(|| async {
                (axum::http::StatusCode::TOO_MANY_REQUESTS, "{\"error\":{\"message\":\"slow down\"}}")
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut brain = brain(Wire::Anthropic, port);
        let fault = Arc::clone(&brain.fault);
        let (out, mut speech) = mpsc::channel(64);
        brain.turn(Told::said("Bonjour"), &out).await;
        drop(out);

        let said = match speech.recv().await {
            Some(Speech::Failed(said)) => said,
            other => panic!("unexpected {other:?}"),
        };
        assert!(said.contains("429"), "{said}");
        assert_eq!(*fault.lock().await, said, "kept for the window");
        assert!(!said.contains("k-test"), "the key is in nothing said");
        assert!(brain.history.is_empty(), "a failed turn leaves no half history");
    }

    /// The configuration is judged before a socket is opened: a missing key
    /// is a sentence, not a 401.
    #[tokio::test]
    async fn a_post_with_no_key_never_starts() {
        let config = ApiConfig {
            base_url: super::super::ANTHROPIC.base_url.into(),
            wire: Wire::Anthropic,
            model: super::super::ANTHROPIC.model.into(),
            key: String::new(),
            persona: String::new(),
            skills: None,
            instructions_file: None,
        };
        let failed = match ApiAgent::start(Core::new(), config).await {
            Ok(_) => panic!("a post with no key must not start"),
            Err(e) => format!("{e:#}").to_lowercase(),
        };
        assert!(failed.contains("clé") || failed.contains("key"), "{failed}");
    }
}

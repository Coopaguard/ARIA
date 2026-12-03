//! A client for the Agent Client Protocol, JSON-RPC 2.0 over stdio.
//!
//! Written against `agy acp` 1.5.19, measured on 2026-11-28
//! (`docs/cli/antigravity-cli.md`); the protocol is in `docs/cli/acp.md`. Gemini
//! CLI, Mistral Vibe and opencode speak it too, so an engine here is a command
//! and a table of modes, see [`Engine`].
//!
//! # Four things that are not obvious
//!
//! **A turn is a request.** `session/prompt` is answered when the turn ends, so
//! turns are queued and run one at a time by a task of their own: a session
//! answers its tasks in order, and [`AgentSession::send`] returns at once.
//!
//! **The engine asks us.** `session/request_permission` is a request *from*
//! the agent. It goes to [`LaunchSpec::asker`], which waits for the user, so it
//! is answered on a task of its own and the reader never blocks on it. No asker
//! means refused.
//!
//! **Only the reader holds the event channel.** The turn task holds a weak
//! sender, so the channel closes when the process does, and the supervisor sees
//! a session that ended.
//!
//! **A resume replays.** `session/load` sends the old conversation back as
//! updates; they are dropped until the load is answered.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, oneshot};

use super::{AgentSession, Asker, LaunchSpec, McpServer, ProviderEvent, Usage};
use crate::permissions::{Decision, Profile};

/// Same bound as Claude Code's session, for the same reason: back-pressure
/// onto the reader rather than unbounded memory.
const CHANNEL_CAPACITY: usize = 256;

/// The protocol version spoken, and the only one `agy` 1.5.19 announced.
const PROTOCOL_VERSION: u64 = 1;

/// What differs from one ACP engine to the next.
#[derive(Clone, Debug)]
pub struct Engine {
    /// For the log and the error messages.
    pub label: &'static str,
    pub command: String,
    /// What makes it speak ACP, `["acp"]` for `agy`.
    pub args: Vec<String>,
    /// The `modeId` for a profile, sent with `session/set_mode`.
    pub mode: fn(Profile) -> &'static str,
    /// Set on the process: Vibe reads its settings from `VIBE_*`, which
    /// changes nothing in the user's own files.
    pub env: Vec<(String, String)>,
    /// How the model is chosen. See [`ModelSetting`].
    pub model: ModelSetting,
    /// Put in front of the first message: instructions, for an engine that
    /// takes no system prompt from its client (Vibe).
    pub preamble: Option<String>,
}

/// How an engine is told its model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelSetting {
    /// `session/set_model`, with the id whole: `agy`'s slugs carry the
    /// thinking level (`gemini-3.8-flash-low`).
    #[default]
    SetModel,
    /// `session/set_config_option`: `model`, then `thinking` from an id
    /// written `model:thinking`. Vibe 3.2.0, measured on 2026-12-02.
    ConfigOptions,
}

pub(super) type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// The write half, shared by the session, the turn task and the reader.
#[derive(Clone)]
pub(super) struct Wire {
    pub(super) stdin: Arc<tokio::sync::Mutex<Option<ChildStdin>>>,
    pub(super) pending: Pending,
    pub(super) next: Arc<AtomicU64>,
}

impl Wire {
    pub(super) async fn write(&self, message: &Value) -> anyhow::Result<()> {
        let mut guard = self.stdin.lock().await;
        let stdin = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!(crate::tr!(fr: "la session est fermée", en: "the session is closed")))?;
        let mut line = message.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    /// A request, and its answer. An error answer becomes an error.
    pub(super) async fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if let Err(e) = self.write(&request).await {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        match rx.await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(message)) => anyhow::bail!("{method} : {message}"),
            Err(_) => anyhow::bail!(
                "{method}{}",
                crate::tr!(fr: " : le processus s'est arrêté avant de répondre", en: ": the process stopped before answering")
            ),
        }
    }

    pub(super) async fn notify(&self, method: &str, params: Value) -> anyhow::Result<()> {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    pub(super) async fn reply(&self, id: Value, result: Value) {
        let message = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        if let Err(e) = self.write(&message).await {
            tracing::debug!("réponse ACP non écrite : {e}");
        }
    }

    pub(super) async fn refuse(&self, id: Value, code: i64, message: &str) {
        let answer = json!({
            "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message }
        });
        if let Err(e) = self.write(&answer).await {
            tracing::debug!("refus ACP non écrit : {e}");
        }
    }
}

/// What the current turn has said so far: its answer, and whether it is
/// thinking, so [`ProviderEvent::Thinking`] goes out once per stretch rather
/// than once per chunk.
#[derive(Default)]
struct Turn {
    text: String,
    thinking: bool,
    /// Each tool call as announced, by id: Vibe's permission request carries
    /// only the id.
    calls: HashMap<String, Value>,
}

pub struct AcpSession {
    label: &'static str,
    child: Option<Child>,
    wire: Wire,
    native_id: String,
    prompts: Option<mpsc::UnboundedSender<String>>,
    /// The engine's error lines, for a failure to explain itself.
    errors: Arc<Mutex<String>>,
}

impl AcpSession {
    /// Cut the turn in progress short; the session stays for the next one.
    ///
    /// Measured: the turn answers `stopReason: "cancelled"` at once, which
    /// becomes [`ProviderEvent::Interrupted`].
    pub async fn interrupt(&self) -> anyhow::Result<()> {
        self.wire
            .notify("session/cancel", json!({ "sessionId": self.native_id }))
            .await
    }

    /// The engine's error lines so far.
    pub fn errors(&self) -> String {
        self.errors.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl AgentSession for AcpSession {
    async fn send(&mut self, text: &str) -> anyhow::Result<()> {
        self.prompts
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!(crate::tr!(fr: "la session est fermée", en: "the session is closed")))?
            .send(text.to_string())
            .map_err(|_| {
                anyhow::anyhow!(
                    "{}",
                    crate::tr!(fr: format!("la session {} est terminée", self.label), en: format!("the session {} has ended", self.label))
                )
            })
    }

    /// Cancel the turn, close stdin, then kill if it lingers.
    ///
    /// Cancelling first: measured, `session/cancel` ends the turn at once and
    /// abandons the permission requests still open.
    async fn stop(&mut self) -> anyhow::Result<()> {
        self.prompts = None;
        let _ = self
            .wire
            .notify("session/cancel", json!({ "sessionId": self.native_id }))
            .await;
        *self.wire.stdin.lock().await = None;

        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        let graceful = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await;
        match graceful {
            Ok(Ok(_)) => Ok(()),
            _ => {
                child.kill().await?;
                Ok(())
            }
        }
    }

    fn native_id(&self) -> Option<String> {
        Some(self.native_id.clone())
    }
}

/// Spawn the engine, open or resume a session, and start pumping it.
pub async fn launch(
    engine: &Engine,
    spec: LaunchSpec,
) -> anyhow::Result<(Box<dyn AgentSession>, mpsc::Receiver<ProviderEvent>)> {
    let (session, events) = open(engine, spec, None).await?;
    Ok((Box::new(session), events))
}

/// The same, as the concrete session, and with text appended to the engine's
/// own system prompt.
///
/// `system_prompt` goes in `_meta.antigravity.systemPrompt.append` of
/// `session/new`: measured on `agy` 1.5.19, the only one of three shapes tried
/// that the model saw. Another engine ignores an unknown `_meta`.
pub async fn open(
    engine: &Engine,
    spec: LaunchSpec,
    system_prompt: Option<String>,
) -> anyhow::Result<(AcpSession, mpsc::Receiver<ProviderEvent>)> {
    // ACP wants an absolute working directory on `session/new`.
    let cwd = match &spec.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    tracing::info!(
        "launching {} {} in {}",
        engine.command,
        engine.args.join(" "),
        cwd.display()
    );

    let mut child = crate::process::tokio_command(&engine.command)
        .args(&engine.args)
        .envs(engine.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            anyhow::anyhow!(
                "{}",
                crate::tr!(fr: format!("`{}` n'a pas pu être lancé : {e}", engine.command), en: format!("`{}` could not be started: {e}", engine.command))
            )
        })?;

    let stdin = child.stdin.take().expect("stdin was piped");
    let stdout = child.stdout.take().expect("stdout was piped");
    let stderr = child.stderr.take().expect("stderr was piped");

    let wire = Wire {
        stdin: Arc::new(tokio::sync::Mutex::new(Some(stdin))),
        pending: Arc::default(),
        next: Arc::new(AtomicU64::new(1)),
    };
    let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
    let turn = Arc::new(Mutex::new(Turn::default()));
    let replaying = Arc::new(AtomicBool::new(false));

    // Drained, or a full pipe blocks the process. `agy` logs a great deal
    // there; only its error lines (`E1128 …`) are worth a warning.
    let label = engine.label;
    let errors = Arc::new(Mutex::new(String::new()));
    let kept = Arc::clone(&errors);
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if is_error_line(&line) {
                tracing::warn!("{label} stderr: {line}");
                let mut kept = kept.lock().unwrap();
                kept.push_str(&line);
                kept.push('\n');
            } else {
                tracing::trace!("{label} stderr: {line}");
            }
        }
    });

    let weak = tx.downgrade();
    tokio::spawn(read(
        stdout,
        wire.clone(),
        tx,
        Arc::clone(&turn),
        Arc::clone(&replaying),
        spec.asker.clone(),
    ));

    let mode = (engine.mode)(spec.profile);
    let native_id = match handshake(&wire, &spec, mode, engine.model, system_prompt, &cwd, &replaying).await {
        Ok(id) => id,
        Err(e) => {
            let _ = child.kill().await;
            return Err(e);
        }
    };
    if let Some(started) = weak.upgrade() {
        let _ = started
            .send(ProviderEvent::Started {
                native_id: native_id.clone(),
                tools: Vec::new(),
                mcp_servers: spec.mcp_servers.iter().map(|s| s.name.clone()).collect(),
            })
            .await;
    }

    let (prompts, queue) = mpsc::unbounded_channel();
    tokio::spawn(run_turns(
        queue,
        wire.clone(),
        weak,
        turn,
        native_id.clone(),
        engine.preamble.clone(),
    ));

    if !spec.prompt.trim().is_empty() {
        let _ = prompts.send(spec.prompt.clone());
    }
    Ok((
        AcpSession {
            label: engine.label,
            child: Some(child),
            wire,
            native_id,
            prompts: Some(prompts),
            errors,
        },
        rx,
    ))
}

/// `initialize`, then `session/new` or `session/load`, then the mode and the
/// model. Returns the engine's session id.
async fn handshake(
    wire: &Wire,
    spec: &LaunchSpec,
    mode: &str,
    setting: ModelSetting,
    system_prompt: Option<String>,
    cwd: &std::path::Path,
    replaying: &AtomicBool,
) -> anyhow::Result<String> {
    wire.call(
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            // Nothing offered: the engine reads and writes files and runs
            // commands itself, under its own permission requests.
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false
            }
        }),
    )
    .await?;

    let servers = mcp_servers(&spec.mcp_servers);
    let cwd = cwd.display().to_string();
    let session_id = match &spec.resume {
        Some(id) => {
            replaying.store(true, Ordering::SeqCst);
            let loaded = wire
                .call(
                    "session/load",
                    json!({ "sessionId": id, "cwd": cwd, "mcpServers": servers }),
                )
                .await;
            replaying.store(false, Ordering::SeqCst);
            loaded?;
            id.clone()
        }
        None => {
            let mut params = json!({ "cwd": cwd, "mcpServers": servers });
            if let Some(text) = system_prompt {
                params["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": text } } });
            }
            let opened = wire.call("session/new", params).await?;
            opened
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("session/new returned no id"))?
                .to_string()
        }
    };

    wire.call(
        "session/set_mode",
        json!({ "sessionId": session_id, "modeId": mode }),
    )
    .await?;

    if let Some(model) = &spec.model {
        // A model refused costs the choice, not the session: it runs on the
        // engine's default.
        for (method, params) in model_calls(setting, &session_id, model) {
            if let Err(e) = wire.call(method, params).await {
                tracing::warn!("modèle {model} refusé, défaut du moteur : {e:#}");
            }
        }
    }
    Ok(session_id)
}

/// The calls that set a model, in the engine's way.
fn model_calls(setting: ModelSetting, session: &str, model: &str) -> Vec<(&'static str, Value)> {
    match setting {
        ModelSetting::SetModel => vec![(
            "session/set_model",
            json!({ "sessionId": session, "modelId": model }),
        )],
        ModelSetting::ConfigOptions => {
            let (slug, thinking) = match model.rsplit_once(':') {
                Some((slug, thinking)) if !slug.is_empty() => (slug, Some(thinking)),
                _ => (model, None),
            };
            let mut calls = vec![(
                "session/set_config_option",
                json!({ "sessionId": session, "configId": "model", "value": slug }),
            )];
            if let Some(thinking) = thinking {
                calls.push((
                    "session/set_config_option",
                    json!({ "sessionId": session, "configId": "thinking", "value": thinking }),
                ));
            }
            calls
        }
    }
}

/// Run queued prompts one at a time.
async fn run_turns(
    mut queue: mpsc::UnboundedReceiver<String>,
    wire: Wire,
    events: mpsc::WeakSender<ProviderEvent>,
    turn: Arc<Mutex<Turn>>,
    session_id: String,
    mut preamble: Option<String>,
) {
    while let Some(text) = queue.recv().await {
        *turn.lock().unwrap() = Turn::default();
        let text = match preamble.take() {
            Some(preamble) => format!("{preamble}\n\n{text}"),
            None => text,
        };
        let answer = wire
            .call(
                "session/prompt",
                json!({
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": text }]
                }),
            )
            .await;
        let said = std::mem::take(&mut turn.lock().unwrap().text);
        let event = match answer {
            Ok(result) => turn_ended(&result, said),
            Err(e) => ProviderEvent::Failed {
                message: format!("{e:#}"),
            },
        };
        let Some(events) = events.upgrade() else {
            return;
        };
        if events.send(event).await.is_err() {
            return;
        }
    }
}

/// The reader: answers, requests from the agent, and updates.
async fn read(
    stdout: tokio::process::ChildStdout,
    wire: Wire,
    events: mpsc::Sender<ProviderEvent>,
    turn: Arc<Mutex<Turn>>,
    replaying: Arc<AtomicBool>,
    asker: Option<Asker>,
) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            if events.send(ProviderEvent::Unknown { raw: line }).await.is_err() {
                break;
            }
            continue;
        };

        match (message.get("method").and_then(Value::as_str), message.get("id")) {
            // An answer to one of ours.
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else { continue };
                let Some(waiting) = wire.pending.lock().unwrap().remove(&id) else {
                    continue;
                };
                let outcome = match message.get("error") {
                    Some(error) => Err(error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or(crate::tr!(fr: "erreur sans message", en: "error without a message"))
                        .to_string()),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = waiting.send(outcome);
            }
            // A request from the agent.
            (Some(method), Some(id)) => {
                let id = id.clone();
                if method == "session/request_permission" {
                    let wire = wire.clone();
                    let asker = asker.clone();
                    let mut params = message.get("params").cloned().unwrap_or(Value::Null);
                    complete_call(&mut params["toolCall"], &turn.lock().unwrap().calls);
                    tokio::spawn(async move {
                        let answer = permission_answer(&params, asker.as_ref()).await;
                        wire.reply(id, answer).await;
                    });
                } else {
                    wire.refuse(id, -32601, "non pris en charge par ARIA").await;
                }
            }
            // A notification.
            (Some("session/update"), None) => {
                if replaying.load(Ordering::SeqCst) {
                    continue;
                }
                let update = &message["params"]["update"];
                // Out of the lock before any await.
                let translated = translate(update, &mut turn.lock().unwrap());
                for event in translated {
                    if events.send(event).await.is_err() {
                        return;
                    }
                }
            }
            _ => {}
        }
    }
    // The process is gone: wake whoever still waits for an answer.
    wire.pending.lock().unwrap().clear();
}

/// One `session/update`, as normalised events.
fn translate(update: &Value, turn: &mut Turn) -> Vec<ProviderEvent> {
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            turn.thinking = false;
            let text = update["content"]["text"].as_str().unwrap_or("");
            if text.is_empty() {
                return vec![];
            }
            turn.text.push_str(text);
            vec![ProviderEvent::TextDelta(text.to_string())]
        }
        "agent_thought_chunk" => {
            if turn.thinking {
                return vec![];
            }
            turn.thinking = true;
            vec![ProviderEvent::Thinking]
        }
        "tool_call" => {
            turn.thinking = false;
            if let Some(id) = update["toolCallId"].as_str() {
                turn.calls.insert(id.to_string(), update.clone());
            }
            vec![ProviderEvent::ToolUse {
                name: tool_name(update),
                command: command_of(update),
            }]
        }
        "tool_call_update" => match update.get("status").and_then(Value::as_str) {
            Some("completed") => vec![ProviderEvent::ToolResult {
                name: tool_name(update),
                ok: true,
            }],
            Some("failed") => vec![ProviderEvent::ToolResult {
                name: tool_name(update),
                ok: false,
            }],
            _ => vec![],
        },
        // Measured and of no use to the core.
        "usage_update"
        | "available_commands_update"
        | "session_info_update"
        | "current_mode_update"
        | "config_option_update"
        | "user_message_chunk"
        | "plan" => vec![],
        _ => vec![ProviderEvent::Unknown {
            raw: update.to_string(),
        }],
    }
}

/// A permission request's call, filled from its announcement when it carries
/// only an id (Vibe 3.2.0).
fn complete_call(call: &mut Value, calls: &HashMap<String, Value>) {
    let Some(known) = call["toolCallId"].as_str().and_then(|id| calls.get(id)) else {
        return;
    };
    let (Some(call), Some(known)) = (call.as_object_mut(), known.as_object()) else {
        return;
    };
    for (key, value) in known {
        call.entry(key.clone()).or_insert_with(|| value.clone());
    }
}

/// The tool's own name. Vibe puts it in `_meta.tool_name` (`bash`,
/// `mcp_aria.ping`), `agy` in `name` (`run_command`, `mcp_aria_ping`);
/// plain ACP has only a `title`.
fn tool_name(call: &Value) -> String {
    call["_meta"]
        .get("tool_name")
        .or_else(|| call.get("name"))
        .or_else(|| call.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("outil")
        .to_string()
}

/// What the registry judges, and what the card shows.
///
/// A command line when there is one. For anything else, the tool and its path
/// together, which no command pattern matches, so the user is asked.
fn command_of(call: &Value) -> Option<String> {
    let input = call.get("rawInput").unwrap_or(&Value::Null);
    if let Some(line) = ["CommandLine", "command"]
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
    {
        return Some(line.to_string());
    }
    let path = ["Path", "path", "AbsolutePath"]
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
        .or_else(|| call["locations"][0]["path"].as_str())?;
    Some(format!("{} {path}", tool_name(call)))
}

/// Ask the core, and answer with the option the engine offered for it.
async fn permission_answer(params: &Value, asker: Option<&Asker>) -> Value {
    let call = &params["toolCall"];
    let decision = match asker {
        Some(asker) => asker.0.ask(&tool_name(call), command_of(call)).await,
        None => {
            tracing::warn!("demande d'autorisation sans personne pour répondre : refusée");
            Decision::Deny
        }
    };
    match choose_option(&params["options"], &decision) {
        Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
        // Nothing to refuse with: cancelling the request refuses it too.
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// The `optionId` whose `kind` says what we decided.
fn choose_option(options: &Value, decision: &Decision) -> Option<String> {
    let wanted: &[&str] = match decision {
        Decision::Allow => &["allow_once", "allow_always"],
        Decision::AllowAlways { .. } => &["allow_always", "allow_once"],
        Decision::Deny => &["reject_once", "reject_always"],
    };
    let options = options.as_array()?;
    wanted.iter().find_map(|kind| {
        options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|option| option.get("optionId").and_then(Value::as_str))
            .map(str::to_string)
    })
}

/// The answer to `session/prompt`, as the end of a turn.
fn turn_ended(result: &Value, said: String) -> ProviderEvent {
    let usage = &result["usage"];
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    match result.get("stopReason").and_then(Value::as_str) {
        Some("cancelled") => ProviderEvent::Interrupted { said },
        Some("refusal") => ProviderEvent::Failed {
            message: crate::tr!(fr: "le modèle a refusé de répondre", en: "the model refused to answer").into(),
        },
        _ => ProviderEvent::Finished {
            summary: said,
            usage: Usage {
                input_tokens: count("inputTokens"),
                output_tokens: count("outputTokens"),
                cache_read_input_tokens: count("cachedReadTokens"),
                cache_creation_input_tokens: count("cachedWriteTokens"),
                total_cost_usd: None,
            },
        },
    }
}

/// Our servers, in ACP's shape: measured, `agy` connects to an HTTP one and
/// keeps the `?s=` token.
fn mcp_servers(servers: &[McpServer]) -> Value {
    Value::Array(
        servers
            .iter()
            .map(|server| {
                json!({ "type": "http", "name": server.name, "url": server.url, "headers": [] })
            })
            .collect(),
    )
}

/// `E1128 10:48:07.169422 …`: glog's error lines.
fn is_error_line(line: &str) -> bool {
    let mut chars = line.chars();
    chars.next() == Some('E') && chars.next().is_some_and(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A permission request as `agy` 1.5.19 sent it on 2026-11-28, abridged.
    fn request(name: &str, input: Value) -> Value {
        json!({
            "sessionId": "s-1",
            "toolCall": { "toolCallId": "c-1", "name": name, "kind": "execute",
                          "status": "pending", "rawInput": input },
            "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
            ]
        })
    }

    #[test]
    fn a_decision_picks_the_option_of_its_kind() {
        let options = &request("run_command", json!({}))["options"];
        assert_eq!(choose_option(options, &Decision::Allow).as_deref(), Some("allow"));
        assert_eq!(choose_option(options, &Decision::Deny).as_deref(), Some("deny"));
        // No `allow_always` offered: once is what the engine can do.
        let always = Decision::AllowAlways { scope: "git".into() };
        assert_eq!(choose_option(options, &always).as_deref(), Some("allow"));
        assert_eq!(choose_option(&Value::Null, &Decision::Allow), None);
    }

    /// The registry needs the command line, as Claude Code's relay gives it.
    #[test]
    fn the_command_line_is_what_gets_judged() {
        let call = &request("run_command", json!({ "CommandLine": "git --version" }))["toolCall"];
        assert_eq!(tool_name(call), "run_command");
        assert_eq!(command_of(call).as_deref(), Some("git --version"));
    }

    /// A write is never a bare path, which a command pattern could match.
    #[test]
    fn a_write_is_judged_with_its_tool_name_in_front() {
        let call = &request("write_file", json!({ "Path": "C:/x/note.txt", "Content": "test" }))
            ["toolCall"];
        assert_eq!(command_of(call).as_deref(), Some("write_file C:/x/note.txt"));
        let bare = json!({ "title": "Run" });
        assert_eq!(command_of(&bare), None);
        assert_eq!(tool_name(&bare), "Run");
    }

    /// Nobody to ask means refused, never allowed.
    #[tokio::test]
    async fn without_an_asker_the_answer_is_no() {
        let answer = permission_answer(&request("run_command", json!({})), None).await;
        assert_eq!(answer["outcome"]["optionId"], "deny");
    }

    /// Vibe 3.2.0: the request carries the id, the announcement the rest.
    #[test]
    fn a_request_with_only_an_id_is_filled_from_its_announcement() {
        let mut turn = Turn::default();
        let announced = json!({ "sessionUpdate": "tool_call", "toolCallId": "e-1",
            "title": "bash: git --version", "kind": "execute", "status": "in_progress",
            "rawInput": { "command": "git --version" }, "_meta": { "tool_name": "bash" } });
        translate(&announced, &mut turn);
        let mut call = json!({ "toolCallId": "e-1" });
        complete_call(&mut call, &turn.calls);
        assert_eq!(tool_name(&call), "bash");
        assert_eq!(command_of(&call).as_deref(), Some("git --version"));
        let mut unknown = json!({ "toolCallId": "e-2" });
        complete_call(&mut unknown, &turn.calls);
        assert_eq!(unknown, json!({ "toolCallId": "e-2" }));
    }

    #[test]
    fn a_model_is_set_the_engines_way() {
        let agy = model_calls(ModelSetting::SetModel, "s", "gemini-3.8-flash-low");
        assert_eq!(agy[0].0, "session/set_model");
        assert_eq!(agy[0].1["modelId"], "gemini-3.8-flash-low");
        let vibe = model_calls(ModelSetting::ConfigOptions, "s", "zai-glm-5-3-flash-vibe-free:low");
        assert_eq!(vibe[0].1["configId"], "model");
        assert_eq!(vibe[0].1["value"], "zai-glm-5-3-flash-vibe-free");
        assert_eq!(vibe[1].1["configId"], "thinking");
        assert_eq!(vibe[1].1["value"], "low");
        assert_eq!(model_calls(ModelSetting::ConfigOptions, "s", "mistral-medium-latest").len(), 1);
    }

    #[test]
    fn chunks_become_text_and_the_turn_keeps_them() {
        let mut turn = Turn::default();
        let chunk = json!({ "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "bonjour" } });
        assert!(matches!(&translate(&chunk, &mut turn)[..], [ProviderEvent::TextDelta(t)] if t == "bonjour"));
        assert_eq!(turn.text, "bonjour");
    }

    /// One `Thinking` per stretch of thoughts, not one per chunk.
    #[test]
    fn thinking_is_said_once_per_stretch() {
        let mut turn = Turn::default();
        let thought = json!({ "sessionUpdate": "agent_thought_chunk", "content": { "text": "…" } });
        assert_eq!(translate(&thought, &mut turn).len(), 1);
        assert!(translate(&thought, &mut turn).is_empty());
        let chunk = json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "x" } });
        translate(&chunk, &mut turn);
        assert_eq!(translate(&thought, &mut turn).len(), 1);
    }

    #[test]
    fn a_tool_call_and_its_completion_are_a_step() {
        let mut turn = Turn::default();
        let call = json!({ "sessionUpdate": "tool_call", "name": "run_command",
                           "status": "in_progress", "rawInput": { "CommandLine": "git --version" } });
        match &translate(&call, &mut turn)[..] {
            [ProviderEvent::ToolUse { name, command }] => {
                assert_eq!(name, "run_command");
                assert_eq!(command.as_deref(), Some("git --version"));
            }
            other => panic!("{other:?}"),
        }
        let pending = json!({ "sessionUpdate": "tool_call_update", "status": "pending" });
        assert!(translate(&pending, &mut turn).is_empty());
        let done = json!({ "sessionUpdate": "tool_call_update", "status": "completed" });
        assert!(matches!(&translate(&done, &mut turn)[..], [ProviderEvent::ToolResult { ok: true, .. }]));
        let failed = json!({ "sessionUpdate": "tool_call_update", "status": "failed" });
        assert!(matches!(&translate(&failed, &mut turn)[..], [ProviderEvent::ToolResult { ok: false, .. }]));
    }

    #[test]
    fn the_updates_seen_and_useless_are_dropped_and_a_new_one_is_reported() {
        let mut turn = Turn::default();
        let usage = json!({ "sessionUpdate": "usage_update", "used": 0, "size": 1048576 });
        assert!(translate(&usage, &mut turn).is_empty());
        let novel = json!({ "sessionUpdate": "something_new" });
        assert!(matches!(&translate(&novel, &mut turn)[..], [ProviderEvent::Unknown { .. }]));
    }

    /// The answer to `session/prompt` as measured, usage included.
    #[test]
    fn the_end_of_a_turn_carries_the_answer_and_the_usage() {
        let result = json!({ "stopReason": "end_turn", "usage": {
            "inputTokens": 4407, "outputTokens": 114, "cachedReadTokens": 17289,
            "cachedWriteTokens": 0, "thoughtTokens": 38, "totalTokens": 21810 } });
        match turn_ended(&result, "fait".into()) {
            ProviderEvent::Finished { summary, usage } => {
                assert_eq!(summary, "fait");
                assert_eq!(usage.input_tokens, 4407);
                assert_eq!(usage.cache_read_input_tokens, 17289);
            }
            other => panic!("{other:?}"),
        }
        // Cut at our request: not a failure, and what was said so far is kept.
        let cancelled = json!({ "stopReason": "cancelled" });
        assert!(matches!(
            turn_ended(&cancelled, "à moi".into()),
            ProviderEvent::Interrupted { said } if said == "à moi"
        ));
    }

    #[test]
    fn our_servers_go_over_http_with_their_token() {
        let servers = mcp_servers(&crate::transport::session_servers("jeton-de-test"));
        let first = &servers[0];
        assert_eq!(first["type"], "http");
        assert_eq!(first["name"], crate::mcp::SERVER_NAME);
        assert!(first["url"].as_str().unwrap().contains("s=jeton-de-test"));
        assert!(first["headers"].as_array().unwrap().is_empty());
    }

    #[test]
    fn only_glog_error_lines_are_warnings() {
        assert!(is_error_line("E1128 10:48:07.169422 52 launcher.go:229] exited"));
        assert!(!is_error_line("I1128 10:48:07.167336 1 serve.go:30] Starting"));
        assert!(!is_error_line("Error: flags provided but not defined"));
    }
}

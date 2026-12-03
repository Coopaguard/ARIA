//! A client for `codex app-server`, JSON-RPC over stdio.
//!
//! Measured on `codex-cli` 0.173.0 on 2026-12-02 (`docs/cli/codex-cli.md`).
//! The JSON-RPC plumbing is [`super::acp`]'s; the protocol is Codex's own.
//!
//! # What differs from ACP
//!
//! **A turn is a request answered at once.** `turn/start` returns the turn's
//! id straight away, and the turn ends with a `turn/completed` notification.
//! Turns are still queued and run one at a time, as on ACP.
//!
//! **Three questions come from the engine.** A command
//! (`item/commandExecution/requestApproval`, with its command line), a file
//! change (`item/fileChange/requestApproval`, the paths are on the item), and
//! an MCP tool call, which is an *elicitation* whose `_meta` says
//! `codex_approval_kind: "mcp_tool_call"`. All go to [`LaunchSpec::asker`];
//! nobody to ask means refused.
//!
//! **The posture is two settings.** A sandbox and an approval policy, given on
//! `thread/start` and again on `thread/resume`: see [`Posture`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
use tokio::sync::{mpsc, oneshot};

use super::acp::Wire;
use super::{AgentSession, Asker, LaunchSpec, McpServer, McpToolNaming, ProviderEvent, Usage};
use crate::permissions::Decision;

const CHANNEL_CAPACITY: usize = 256;

/// How Codex is allowed to act: a sandbox, a policy for asking, and who
/// answers when it asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Posture {
    /// `read-only` or `workspace-write`. Never `danger-full-access`.
    pub sandbox: &'static str,
    /// `untrusted` asks for every command but the few Codex knows to be safe;
    /// `on-request` asks only to leave the sandbox.
    pub approval: &'static str,
    /// `auto_review` hands the questions to Codex's own reviewer model.
    pub reviewer: Option<&'static str>,
}

/// What a launch adds to the [`LaunchSpec`].
#[derive(Clone, Debug)]
pub struct Options {
    pub command: String,
    pub posture: Posture,
    /// Replaces Codex's own system prompt. The voice post's.
    pub base_instructions: Option<String>,
    /// `config` keys beside our MCP servers: the voice post turns Codex's own
    /// tools off with them.
    pub config: Map<String, Value>,
    /// Hold a `commentary` message until what follows it is known. The voice
    /// post's: Codex sometimes writes its answer as commentary and then again
    /// as the `final_answer`, and both were spoken. Measured on 2026-12-03:
    /// the phase comes with `item/started`, before any delta.
    pub hold_commentary: bool,
}

/// A model and its reasoning effort, as one id: `gpt-6-luna:low`.
///
/// One string, because [`LaunchSpec::model`] is one and a model set by hand in
/// `aria.toml` is one. A bare slug keeps the account's default effort.
pub fn split_model(id: &str) -> (Option<&str>, Option<&str>) {
    let id = id.trim();
    if id.is_empty() {
        return (None, None);
    }
    match id.rsplit_once(':') {
        Some((slug, effort)) if !slug.is_empty() && !effort.is_empty() => {
            (Some(slug), Some(effort))
        }
        _ => (Some(id), None),
    }
}

/// What the current turn has said and done so far.
#[derive(Default)]
struct Turn {
    /// Everything written, commentary included: what an interruption keeps.
    text: String,
    /// The `final_answer` messages: what a finished turn reports.
    answer: String,
    thinking: bool,
    usage: Usage,
    /// Woken by `turn/completed`, with its `turn`.
    done: Option<oneshot::Sender<Value>>,
    /// The paths of each file change, by item id: the request does not carry them.
    files: HashMap<String, String>,
    /// [`Options::hold_commentary`].
    hold_commentary: bool,
    /// The message being written is commentary, and is being held.
    in_commentary: bool,
    /// Commentary not said yet: said before a tool or at the end of the turn,
    /// dropped when a `final_answer` follows it.
    held: String,
}

impl Turn {
    /// Text to stream now, or to hold if it is commentary.
    fn emit(&mut self, text: &str) -> Vec<ProviderEvent> {
        if self.in_commentary {
            self.held.push_str(text);
            return vec![];
        }
        vec![ProviderEvent::TextDelta(text.to_string())]
    }

    /// The commentary held so far, to be said now.
    fn release(&mut self) -> Vec<ProviderEvent> {
        let held = std::mem::take(&mut self.held);
        if held.trim().is_empty() {
            return vec![];
        }
        vec![ProviderEvent::TextDelta(held)]
    }
}

pub struct CodexSession {
    child: Option<Child>,
    wire: Wire,
    thread_id: String,
    /// The turn in progress, for `turn/interrupt`.
    current: Arc<Mutex<Option<String>>>,
    prompts: Option<mpsc::UnboundedSender<String>>,
    errors: Arc<Mutex<String>>,
}

impl CodexSession {
    /// Cut the turn in progress short; the thread stays for the next one.
    ///
    /// Measured: the turn completes as `interrupted` within 40 ms.
    pub async fn interrupt(&self) -> anyhow::Result<()> {
        let Some(turn) = self.current.lock().unwrap().clone() else {
            return Ok(());
        };
        self.wire
            .call(
                "turn/interrupt",
                json!({ "threadId": self.thread_id, "turnId": turn }),
            )
            .await
            .map(|_| ())
    }

    /// Codex's error lines so far.
    pub fn errors(&self) -> String {
        self.errors.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl AgentSession for CodexSession {
    async fn send(&mut self, text: &str) -> anyhow::Result<()> {
        self.prompts
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!(crate::tr!(fr: "la session est fermée", en: "the session is closed")))?
            .send(text.to_string())
            .map_err(|_| {
                anyhow::anyhow!(crate::tr!(fr: "la session Codex est terminée", en: "the Codex session has ended"))
            })
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        self.prompts = None;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.interrupt()).await;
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
        Some(self.thread_id.clone())
    }
}

/// Spawn `codex app-server`, start or resume a thread, and pump it.
pub async fn open(
    options: &Options,
    spec: LaunchSpec,
) -> anyhow::Result<(CodexSession, mpsc::Receiver<ProviderEvent>)> {
    let cwd = match &spec.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    tracing::info!("launching {} app-server in {}", options.command, cwd.display());

    let mut child = crate::process::tokio_command(&options.command)
        .arg("app-server")
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            anyhow::anyhow!(
                "{}",
                crate::tr!(fr: format!("`{}` n'a pas pu être lancé : {e}", options.command), en: format!("`{}` could not be started: {e}", options.command))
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

    let errors = Arc::new(Mutex::new(String::new()));
    let kept = Arc::clone(&errors);
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.contains("ERROR") || line.to_lowercase().starts_with("error") {
                tracing::warn!("codex stderr: {line}");
                let mut kept = kept.lock().unwrap();
                kept.push_str(&line);
                kept.push('\n');
            } else {
                tracing::trace!("codex stderr: {line}");
            }
        }
    });

    let weak = tx.downgrade();
    tokio::spawn(read(stdout, wire.clone(), tx, Arc::clone(&turn), spec.asker.clone()));

    let thread_id = match handshake(&wire, options, &spec, &cwd).await {
        Ok(id) => id,
        Err(e) => {
            let _ = child.kill().await;
            return Err(e);
        }
    };
    if let Some(started) = weak.upgrade() {
        let _ = started
            .send(ProviderEvent::Started {
                native_id: thread_id.clone(),
                tools: Vec::new(),
                mcp_servers: spec.mcp_servers.iter().map(|s| s.name.clone()).collect(),
            })
            .await;
    }

    let current = Arc::new(Mutex::new(None));
    let (prompts, queue) = mpsc::unbounded_channel();
    tokio::spawn(run_turns(
        queue,
        wire.clone(),
        weak,
        turn,
        thread_id.clone(),
        Arc::clone(&current),
        options.hold_commentary,
    ));
    if !spec.prompt.trim().is_empty() {
        let _ = prompts.send(spec.prompt.clone());
    }
    Ok((
        CodexSession {
            child: Some(child),
            wire,
            thread_id,
            current,
            prompts: Some(prompts),
            errors,
        },
        rx,
    ))
}

/// The `thread/start` or `thread/resume` parameters, apart from the wire.
fn thread_params(options: &Options, spec: &LaunchSpec, cwd: &std::path::Path) -> Value {
    let mut config = options.config.clone();
    config.insert("mcp_servers".into(), mcp_servers(&spec.mcp_servers));
    let (model, effort) = split_model(spec.model.as_deref().unwrap_or(""));
    if let Some(effort) = effort {
        config.insert("model_reasoning_effort".into(), json!(effort));
    }
    let posture = options.posture;
    let mut params = json!({
        "cwd": cwd.display().to_string(),
        "approvalPolicy": posture.approval,
        "sandbox": posture.sandbox,
        "config": config,
    });
    if let Some(model) = model {
        params["model"] = json!(model);
    }
    if let Some(reviewer) = posture.reviewer {
        params["approvalsReviewer"] = json!(reviewer);
    }
    if let Some(text) = &options.base_instructions {
        params["baseInstructions"] = json!(text);
    }
    if let Some(id) = &spec.resume {
        params["threadId"] = json!(id);
    }
    params
}

/// `initialize`, then `thread/start` or `thread/resume`. Returns the thread id.
async fn handshake(
    wire: &Wire,
    options: &Options,
    spec: &LaunchSpec,
    cwd: &std::path::Path,
) -> anyhow::Result<String> {
    wire.call(
        "initialize",
        json!({
            "clientInfo": { "name": "aria", "title": "ARIA", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true, "requestAttestation": false }
        }),
    )
    .await?;
    let method = if spec.resume.is_some() { "thread/resume" } else { "thread/start" };
    let opened = wire.call(method, thread_params(options, spec, cwd)).await?;
    opened["thread"]["id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("{method} returned no id"))
}

/// Run queued prompts one at a time.
async fn run_turns(
    mut queue: mpsc::UnboundedReceiver<String>,
    wire: Wire,
    events: mpsc::WeakSender<ProviderEvent>,
    turn: Arc<Mutex<Turn>>,
    thread_id: String,
    current: Arc<Mutex<Option<String>>>,
    hold_commentary: bool,
) {
    while let Some(text) = queue.recv().await {
        let (done, completed) = oneshot::channel();
        *turn.lock().unwrap() = Turn {
            done: Some(done),
            hold_commentary,
            ..Turn::default()
        };
        let started = wire
            .call(
                "turn/start",
                json!({
                    "threadId": thread_id,
                    "input": [{ "type": "text", "text": text, "text_elements": [] }]
                }),
            )
            .await;
        let event = match started {
            Err(e) => ProviderEvent::Failed {
                message: format!("{e:#}"),
            },
            Ok(result) => {
                *current.lock().unwrap() = result["turn"]["id"].as_str().map(str::to_string);
                match completed.await {
                    Ok(ended) => turn_ended(&ended, &mut turn.lock().unwrap()),
                    Err(_) => ProviderEvent::Failed {
                        message: crate::tr!(fr: "Codex s'est arrêté pendant le tour", en: "Codex stopped during the turn").into(),
                    },
                }
            }
        };
        *current.lock().unwrap() = None;
        let Some(events) = events.upgrade() else {
            return;
        };
        if events.send(event).await.is_err() {
            return;
        }
    }
}

/// The reader: answers, questions from Codex, and notifications.
async fn read(
    stdout: tokio::process::ChildStdout,
    wire: Wire,
    events: mpsc::Sender<ProviderEvent>,
    turn: Arc<Mutex<Turn>>,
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
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (message.get("method").and_then(Value::as_str), message.get("id")) {
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else { continue };
                let Some(waiting) = wire.pending.lock().unwrap().remove(&id) else {
                    continue;
                };
                let outcome = match message.get("error") {
                    Some(error) => Err(error["message"]
                        .as_str()
                        .unwrap_or(crate::tr!(fr: "erreur sans message", en: "error without a message"))
                        .to_string()),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = waiting.send(outcome);
            }
            (Some(method), Some(id)) => {
                let (id, method) = (id.clone(), method.to_string());
                let paths = params["itemId"]
                    .as_str()
                    .and_then(|item| turn.lock().unwrap().files.get(item).cloned());
                let (wire, asker) = (wire.clone(), asker.clone());
                tokio::spawn(async move {
                    match answer(&method, &params, paths, asker.as_ref()).await {
                        Some(result) => wire.reply(id, result).await,
                        None => wire.refuse(id, -32601, "non pris en charge par ARIA").await,
                    }
                });
            }
            (Some(method), None) => {
                // Out of the lock before any await.
                let translated = translate(method, &params, &mut turn.lock().unwrap());
                for event in translated {
                    if events.send(event).await.is_err() {
                        return;
                    }
                }
                // After the events, so commentary said at the end of a turn
                // arrives before the turn's `Finished`.
                if method == "turn/completed" {
                    complete(&params, &mut turn.lock().unwrap());
                }
            }
            _ => {}
        }
    }
    wire.pending.lock().unwrap().clear();
    // Wakes a turn still waiting: it fails rather than hangs.
    turn.lock().unwrap().done = None;
}

/// One notification, as normalised events.
fn translate(method: &str, params: &Value, turn: &mut Turn) -> Vec<ProviderEvent> {
    let item = &params["item"];
    match method {
        "item/agentMessage/delta" => {
            let delta = params["delta"].as_str().unwrap_or("");
            if delta.is_empty() {
                return vec![];
            }
            turn.thinking = false;
            turn.text.push_str(delta);
            turn.emit(delta)
        }
        "item/started" => match item["type"].as_str().unwrap_or("") {
            "reasoning" if !turn.thinking => {
                turn.thinking = true;
                vec![ProviderEvent::Thinking]
            }
            "agentMessage" => {
                // The answer says it again: what was held is not said.
                if item["phase"] == "final_answer" && !turn.held.is_empty() {
                    tracing::debug!(
                        "commentary followed by the answer, not spoken: « {} »",
                        turn.held.trim()
                    );
                    turn.held.clear();
                }
                turn.in_commentary = turn.hold_commentary && item["phase"] == "commentary";
                // Two messages in a turn (commentary, then the answer) would
                // run together: a line between them.
                if !turn.text.is_empty() && !turn.text.ends_with(char::is_whitespace) {
                    turn.text.push('\n');
                    return turn.emit("\n");
                }
                vec![]
            }
            "fileChange" => {
                turn.thinking = false;
                turn.in_commentary = false;
                let paths = file_paths(item);
                if let Some(id) = item["id"].as_str() {
                    turn.files.insert(id.to_string(), paths.clone());
                }
                let mut events = turn.release();
                events.push(ProviderEvent::ToolUse {
                    name: "apply_patch".into(),
                    command: Some(format!("apply_patch {paths}")),
                });
                events
            }
            _ => match step_name(item) {
                Some(name) => {
                    turn.thinking = false;
                    turn.in_commentary = false;
                    // Commentary before a tool is the cover for its wait.
                    let mut events = turn.release();
                    events.push(ProviderEvent::ToolUse {
                        name,
                        command: step_command(item),
                    });
                    events
                }
                None => vec![],
            },
        },
        "item/completed" => {
            if item["type"] == "agentMessage" && item["phase"] == "final_answer" {
                if !turn.answer.is_empty() {
                    turn.answer.push('\n');
                }
                turn.answer.push_str(item["text"].as_str().unwrap_or(""));
            }
            match step_name(item) {
                Some(name) => vec![ProviderEvent::ToolResult {
                    name,
                    ok: item["status"] == "completed",
                }],
                None => vec![],
            }
        }
        "thread/tokenUsage/updated" => {
            let last = &params["tokenUsage"]["last"];
            let count = |key: &str| last[key].as_u64().unwrap_or(0);
            turn.usage = Usage {
                input_tokens: count("inputTokens"),
                output_tokens: count("outputTokens"),
                cache_read_input_tokens: count("cachedInputTokens"),
                cache_creation_input_tokens: count("cacheWriteInputTokens"),
                total_cost_usd: None,
            };
            vec![]
        }
        "account/rateLimits/updated" => quota(&params["rateLimits"]).into_iter().collect(),
        // Commentary with nothing after it was the answer. The turn itself is
        // woken by [`complete`], once these are sent.
        "turn/completed" => {
            turn.in_commentary = false;
            turn.release()
        }
        "error" => {
            if params["willRetry"] != true {
                tracing::warn!("codex : {}", params["error"]["message"]);
            }
            vec![]
        }
        // Measured and of no use to the core.
        "thread/started"
        | "thread/status/changed"
        | "thread/settings/updated"
        | "thread/name/updated"
        | "turn/started"
        | "turn/diff/updated"
        | "turn/plan/updated"
        | "item/plan/delta"
        | "item/commandExecution/outputDelta"
        | "item/commandExecution/terminalInteraction"
        | "item/fileChange/outputDelta"
        | "item/fileChange/patchUpdated"
        | "item/mcpToolCall/progress"
        | "item/reasoning/summaryTextDelta"
        | "item/reasoning/summaryPartAdded"
        | "item/reasoning/textDelta"
        | "item/autoApprovalReview/started"
        | "item/autoApprovalReview/completed"
        | "serverRequest/resolved"
        | "mcpServer/startupStatus/updated"
        | "account/updated"
        | "hook/started"
        | "hook/completed"
        | "skills/changed"
        | "app/list/updated" => vec![],
        _ => vec![ProviderEvent::Unknown {
            raw: json!({ "method": method, "params": params }).to_string(),
        }],
    }
}

/// The name a step goes by, for the steps that are actions.
fn step_name(item: &Value) -> Option<String> {
    Some(match item["type"].as_str()? {
        "commandExecution" => "shell".into(),
        "fileChange" => "apply_patch".into(),
        "mcpToolCall" => McpToolNaming::DoubleUnderscore
            .render(item["server"].as_str()?, item["tool"].as_str()?),
        "dynamicToolCall" => item["tool"].as_str()?.to_string(),
        "webSearch" => "web_search".into(),
        _ => return None,
    })
}

fn step_command(item: &Value) -> Option<String> {
    match item["type"].as_str()? {
        "commandExecution" => command_line(item),
        "webSearch" => item["query"].as_str().map(str::to_string),
        _ => None,
    }
}

/// The command as the registry should judge it.
///
/// Codex wraps every command in `powershell.exe -Command '…'` on Windows and
/// gives the inner one in `commandActions`: that is the one a pattern such as
/// `git --version` matches.
fn command_line(value: &Value) -> Option<String> {
    let inner: Vec<&str> = value["commandActions"]
        .as_array()
        .map(|actions| {
            actions
                .iter()
                .filter_map(|action| action["command"].as_str())
                .collect()
        })
        .unwrap_or_default();
    if !inner.is_empty() {
        return Some(inner.join(" ; "));
    }
    value["command"].as_str().map(str::to_string)
}

fn file_paths(item: &Value) -> String {
    item["changes"]
        .as_array()
        .map(|changes| {
            changes
                .iter()
                .filter_map(|change| change["path"].as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// The answer to a question from Codex, or `None` for one ARIA does not take.
async fn answer(
    method: &str,
    params: &Value,
    paths: Option<String>,
    asker: Option<&Asker>,
) -> Option<Value> {
    let ask = |tool: String, command: Option<String>| async move {
        match asker {
            Some(asker) => asker.0.ask(&tool, command).await,
            None => {
                tracing::warn!("permission request with nobody to answer: refused");
                Decision::Deny
            }
        }
    };
    match method {
        "item/commandExecution/requestApproval" => {
            let decision = ask("shell".into(), command_line(params)).await;
            Some(json!({ "decision": command_decision(&decision, params) }))
        }
        "item/fileChange/requestApproval" => {
            let paths = paths
                .or_else(|| params["grantRoot"].as_str().map(str::to_string))
                .unwrap_or_default();
            let decision = ask("apply_patch".into(), Some(format!("apply_patch {paths}"))).await;
            Some(json!({ "decision": file_decision(&decision) }))
        }
        "mcpServer/elicitation/request" => {
            let meta = &params["_meta"];
            if meta["codex_approval_kind"] != "mcp_tool_call" {
                // A real form from an MCP server: ARIA has nowhere to show it.
                tracing::info!(server = %params["serverName"], "MCP elicitation refused");
                return Some(json!({ "action": "decline", "content": null, "_meta": null }));
            }
            let tool = McpToolNaming::DoubleUnderscore.render(
                params["serverName"].as_str().unwrap_or(""),
                meta["tool_name"].as_str().unwrap_or(""),
            );
            let action = match ask(tool, None).await {
                Decision::Deny => "decline",
                _ => "accept",
            };
            Some(json!({ "action": action, "content": {}, "_meta": null }))
        }
        "item/permissions/requestApproval" => {
            let reason = params["reason"].as_str().map(str::to_string);
            let granted = match ask("permissions".into(), reason).await {
                Decision::Deny => json!({}),
                _ => {
                    let mut granted = Map::new();
                    for key in ["network", "fileSystem"] {
                        if !params["permissions"][key].is_null() {
                            granted.insert(key.into(), params["permissions"][key].clone());
                        }
                    }
                    Value::Object(granted)
                }
            };
            Some(json!({ "permissions": granted, "scope": "turn" }))
        }
        _ => None,
    }
}

fn command_decision(decision: &Decision, params: &Value) -> &'static str {
    let offered = |wanted: &str| {
        params["availableDecisions"]
            .as_array()
            .is_none_or(|all| all.iter().any(|d| d == wanted))
    };
    match decision {
        Decision::Allow => "accept",
        Decision::AllowAlways { .. } if offered("acceptForSession") => "acceptForSession",
        Decision::AllowAlways { .. } => "accept",
        Decision::Deny => "decline",
    }
}

fn file_decision(decision: &Decision) -> &'static str {
    match decision {
        Decision::Allow => "accept",
        Decision::AllowAlways { .. } => "acceptForSession",
        Decision::Deny => "decline",
    }
}

/// `turn/completed`'s `turn`, as the end of a turn.
/// Wake the turn waiting on `turn/completed`.
fn complete(params: &Value, turn: &mut Turn) {
    if let Some(done) = turn.done.take() {
        let _ = done.send(params["turn"].clone());
    }
}

fn turn_ended(ended: &Value, turn: &mut Turn) -> ProviderEvent {
    let said = std::mem::take(&mut turn.text);
    match ended["status"].as_str() {
        Some("interrupted") => ProviderEvent::Interrupted { said },
        Some("failed") => ProviderEvent::Failed {
            message: ended["error"]["message"]
                .as_str()
                .unwrap_or(crate::tr!(fr: "le tour a échoué", en: "the turn failed"))
                .to_string(),
        },
        _ => {
            let answer = std::mem::take(&mut turn.answer);
            ProviderEvent::Finished {
                summary: if answer.is_empty() { said } else { answer },
                usage: std::mem::take(&mut turn.usage),
            }
        }
    }
}

/// The account's window, when Codex volunteers it.
fn quota(limits: &Value) -> Option<ProviderEvent> {
    let window = &limits["primary"];
    let used = window["usedPercent"].as_f64()?;
    let minutes = window["windowDurationMins"].as_u64().unwrap_or(0);
    let name = match minutes {
        0 => "codex".to_string(),
        m if m % 1440 == 0 => format!("{}_day", m / 1440),
        m if m % 60 == 0 => format!("{}_hour", m / 60),
        m => format!("{m}_minute"),
    };
    Some(ProviderEvent::Quota {
        utilization: used / 100.0,
        window: name,
        warning: used >= 80.0 || !limits["rateLimitReachedType"].is_null(),
    })
}

/// Our servers in `config.mcp_servers`: measured, Codex connects to an HTTP one
/// and keeps the `?s=` token.
fn mcp_servers(servers: &[McpServer]) -> Value {
    Value::Object(
        servers
            .iter()
            .map(|server| (server.name.clone(), json!({ "url": server.url })))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn posture() -> Posture {
        Posture {
            sandbox: "workspace-write",
            approval: "untrusted",
            reviewer: None,
        }
    }

    fn options() -> Options {
        Options {
            command: "codex".into(),
            posture: posture(),
            base_instructions: None,
            config: Map::new(),
            hold_commentary: false,
        }
    }

    #[test]
    fn a_model_id_carries_its_effort() {
        assert_eq!(split_model("gpt-6-luna:low"), (Some("gpt-6-luna"), Some("low")));
        assert_eq!(split_model("gpt-6-luna"), (Some("gpt-6-luna"), None));
        assert_eq!(split_model(" "), (None, None));
        assert_eq!(split_model(":low"), (Some(":low"), None));
    }

    #[test]
    fn a_thread_gets_the_posture_the_model_and_our_servers() {
        let spec = LaunchSpec {
            model: Some("gpt-6-luna:high".into()),
            mcp_servers: crate::transport::session_servers("jeton-de-test"),
            ..LaunchSpec::default()
        };
        let params = thread_params(&options(), &spec, std::path::Path::new("C:/x"));
        assert_eq!(params["sandbox"], "workspace-write");
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["model"], "gpt-6-luna");
        assert_eq!(params["config"]["model_reasoning_effort"], "high");
        let aria = &params["config"]["mcp_servers"][crate::mcp::SERVER_NAME];
        assert!(aria["url"].as_str().unwrap().contains("s=jeton-de-test"));
        assert!(params.get("threadId").is_none());
        assert!(params.get("approvalsReviewer").is_none());
        assert!(params.get("baseInstructions").is_none());

        let resumed = LaunchSpec {
            resume: Some("t-1".into()),
            ..LaunchSpec::default()
        };
        let params = thread_params(&options(), &resumed, std::path::Path::new("C:/x"));
        assert_eq!(params["threadId"], "t-1");
        assert!(params.get("model").is_none(), "le modèle du compte");
    }

    /// The command Codex wraps in PowerShell, unwrapped: what the registry knows.
    #[test]
    fn the_inner_command_is_what_gets_judged() {
        // As 0.173.0 sent it on 2026-12-02, abridged.
        let request = json!({
            "kind": "command",
            "command": "\"C:\\\\WINDOWS\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\" -Command 'git --version'",
            "commandActions": [{ "type": "unknown", "command": "git --version" }],
            "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"]
        });
        assert_eq!(command_line(&request).as_deref(), Some("git --version"));
        let bare = json!({ "command": "ls" });
        assert_eq!(command_line(&bare).as_deref(), Some("ls"));
        assert_eq!(command_decision(&Decision::Deny, &request), "decline");
        let always = Decision::AllowAlways { scope: "git".into() };
        assert_eq!(command_decision(&always, &request), "acceptForSession");
        let narrow = json!({ "availableDecisions": ["accept", "decline"] });
        assert_eq!(command_decision(&always, &narrow), "accept");
    }

    /// Nobody to ask means refused, for each kind of question.
    #[tokio::test]
    async fn without_an_asker_every_answer_is_no() {
        let command = answer(
            "item/commandExecution/requestApproval",
            &json!({ "command": "git --version" }),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(command["decision"], "decline");
        let file = answer("item/fileChange/requestApproval", &json!({}), Some("a.txt".into()), None)
            .await
            .unwrap();
        assert_eq!(file["decision"], "decline");
        let tool = answer(
            "mcpServer/elicitation/request",
            &json!({ "serverName": "aria", "mode": "form",
                     "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_name": "ping" } }),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(tool["action"], "decline");
        assert!(answer("item/tool/requestUserInput", &json!({}), None, None).await.is_none());
    }

    struct Names(Mutex<Vec<(String, Option<String>)>>);

    #[async_trait::async_trait]
    impl super::super::PermissionAsker for Names {
        async fn ask(&self, tool: &str, command: Option<String>) -> Decision {
            self.0.lock().unwrap().push((tool.into(), command));
            Decision::Allow
        }
    }

    /// Our tool asked about under the name the voice policy and the relay use.
    #[tokio::test]
    async fn an_mcp_tool_is_asked_about_by_its_full_name() {
        let names = Arc::new(Names(Mutex::default()));
        let asker = Asker(Arc::clone(&names) as Arc<dyn super::super::PermissionAsker>);
        let answered = answer(
            "mcpServer/elicitation/request",
            &json!({ "serverName": "aria", "mode": "form",
                     "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_name": "show_tile" } }),
            None,
            Some(&asker),
        )
        .await
        .unwrap();
        assert_eq!(answered["action"], "accept");
        let file = answer(
            "item/fileChange/requestApproval",
            &json!({ "itemId": "i-1" }),
            Some("C:/x/a.txt".into()),
            Some(&asker),
        )
        .await
        .unwrap();
        assert_eq!(file["decision"], "accept");
        let asked = names.0.lock().unwrap().clone();
        assert_eq!(asked[0], ("mcp__aria__show_tile".into(), None));
        assert_eq!(asked[1], ("apply_patch".into(), Some("apply_patch C:/x/a.txt".into())));
    }

    /// A real form from an MCP server is declined without asking anyone.
    #[tokio::test]
    async fn a_genuine_elicitation_is_declined() {
        let answered = answer(
            "mcpServer/elicitation/request",
            &json!({ "serverName": "x", "mode": "form", "_meta": null, "message": "Votre nom ?" }),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(answered["action"], "decline");
    }

    #[test]
    fn deltas_become_text_and_two_messages_do_not_run_together() {
        let mut turn = Turn::default();
        let delta = |text: &str| json!({ "delta": text });
        let message = json!({ "item": { "type": "agentMessage", "id": "m" } });
        assert!(translate("item/started", &message, &mut turn).is_empty());
        translate("item/agentMessage/delta", &delta("Je lance."), &mut turn);
        assert!(matches!(&translate("item/started", &message, &mut turn)[..],
            [ProviderEvent::TextDelta(t)] if t == "\n"));
        translate("item/agentMessage/delta", &delta("Fait."), &mut turn);
        assert_eq!(turn.text, "Je lance.\nFait.");
    }

    #[test]
    fn steps_are_tool_uses_with_their_results() {
        let mut turn = Turn::default();
        let shell = json!({ "item": { "type": "commandExecution", "id": "c",
            "command": "powershell.exe -Command 'git --version'",
            "commandActions": [{ "type": "unknown", "command": "git --version" }],
            "status": "inProgress" } });
        match &translate("item/started", &shell, &mut turn)[..] {
            [ProviderEvent::ToolUse { name, command }] => {
                assert_eq!(name, "shell");
                assert_eq!(command.as_deref(), Some("git --version"));
            }
            other => panic!("{other:?}"),
        }
        let tool = json!({ "item": { "type": "mcpToolCall", "id": "t", "server": "aria",
            "tool": "ping", "status": "failed" } });
        assert!(matches!(&translate("item/completed", &tool, &mut turn)[..],
            [ProviderEvent::ToolResult { name, ok: false }] if name == "mcp__aria__ping"));
        let patch = json!({ "item": { "type": "fileChange", "id": "f",
            "changes": [{ "path": "C:/x/a.txt" }], "status": "inProgress" } });
        translate("item/started", &patch, &mut turn);
        assert_eq!(turn.files["f"], "C:/x/a.txt");
    }

    #[test]
    fn thinking_is_said_once_per_stretch() {
        let mut turn = Turn::default();
        let reasoning = json!({ "item": { "type": "reasoning", "id": "r" } });
        assert_eq!(translate("item/started", &reasoning, &mut turn).len(), 1);
        assert!(translate("item/started", &reasoning, &mut turn).is_empty());
    }

    /// The final answer is the summary; commentary is not.
    #[test]
    fn a_finished_turn_reports_its_final_answer() {
        let mut turn = Turn::default();
        translate("item/agentMessage/delta", &json!({ "delta": "Je lance. Fait." }), &mut turn);
        let answer = json!({ "item": { "type": "agentMessage", "phase": "final_answer", "text": "Fait." } });
        translate("item/completed", &answer, &mut turn);
        translate(
            "thread/tokenUsage/updated",
            &json!({ "tokenUsage": { "last": { "inputTokens": 12, "outputTokens": 3,
                     "cachedInputTokens": 5, "cacheWriteInputTokens": 0 } } }),
            &mut turn,
        );
        match turn_ended(&json!({ "status": "completed" }), &mut turn) {
            ProviderEvent::Finished { summary, usage } => {
                assert_eq!(summary, "Fait.");
                assert_eq!(usage.input_tokens, 12);
                assert_eq!(usage.cache_read_input_tokens, 5);
            }
            other => panic!("{other:?}"),
        }
    }

    /// Cut at our request: not a failure, and what was said is kept.
    #[test]
    fn an_interrupted_turn_keeps_what_it_said() {
        let mut turn = Turn {
            text: "Un, deux".into(),
            ..Turn::default()
        };
        assert!(matches!(turn_ended(&json!({ "status": "interrupted" }), &mut turn),
            ProviderEvent::Interrupted { said } if said == "Un, deux"));
        let failed = json!({ "status": "failed", "error": { "message": "quota" } });
        assert!(matches!(turn_ended(&failed, &mut Turn::default()),
            ProviderEvent::Failed { message } if message == "quota"));
    }

    #[test]
    fn turn_completed_wakes_the_turn() {
        let (done, mut completed) = oneshot::channel();
        let mut turn = Turn {
            done: Some(done),
            ..Turn::default()
        };
        complete(&json!({ "turn": { "status": "completed" } }), &mut turn);
        assert_eq!(completed.try_recv().unwrap()["status"], "completed");
    }

    /// What the voice post says of a turn: messages of the given phases, and tools.
    fn spoken(steps: &[(&str, &str)]) -> String {
        let mut turn = Turn { hold_commentary: true, ..Turn::default() };
        let mut said = String::new();
        let mut take = |events: Vec<ProviderEvent>| {
            for event in events {
                match event {
                    ProviderEvent::TextDelta(text) => said.push_str(&text),
                    ProviderEvent::ToolUse { .. } => said.push_str("<tool>"),
                    _ => {}
                }
            }
        };
        for (phase, text) in steps {
            if *phase == "tool" {
                let item = json!({ "item": { "type": "mcpToolCall", "server": "aria", "tool": "recall" } });
                take(translate("item/started", &item, &mut turn));
                continue;
            }
            let item = json!({ "item": { "type": "agentMessage", "phase": phase } });
            take(translate("item/started", &item, &mut turn));
            take(translate("item/agentMessage/delta", &json!({ "delta": text }), &mut turn));
        }
        take(translate("turn/completed", &json!({ "turn": { "status": "completed" } }), &mut turn));
        said
    }

    /// Seen on 2026-12-03: the answer as commentary, then again as the answer.
    /// Only the answer is said.
    #[test]
    fn commentary_said_again_by_the_answer_is_not_spoken() {
        let said = spoken(&[("commentary", "Je n'ai pas pu."), ("final_answer", "Je ne peux pas encore.")]);
        assert_eq!(said.trim(), "Je ne peux pas encore.");
    }

    #[test]
    fn commentary_before_a_tool_is_spoken_before_it() {
        let said = spoken(&[("commentary", "Je regarde."), ("tool", ""), ("final_answer", "Trois.")]);
        assert_eq!(said, "Je regarde.<tool>\nTrois.");
    }

    #[test]
    fn commentary_alone_is_the_answer() {
        assert_eq!(spoken(&[("commentary", "Bonjour.")]), "Bonjour.");
    }

    #[test]
    fn a_session_streams_its_commentary_as_written() {
        let mut turn = Turn::default();
        let item = json!({ "item": { "type": "agentMessage", "phase": "commentary" } });
        translate("item/started", &item, &mut turn);
        let events = translate("item/agentMessage/delta", &json!({ "delta": "Je lance." }), &mut turn);
        assert!(matches!(&events[..], [ProviderEvent::TextDelta(text)] if text == "Je lance."));
    }

    /// As measured on a free account: a thirty-day window.
    #[test]
    fn the_rate_limit_is_a_quota() {
        let limits = json!({ "primary": { "usedPercent": 85, "windowDurationMins": 43200 },
                             "rateLimitReachedType": null });
        match quota(&limits) {
            Some(ProviderEvent::Quota { utilization, window, warning }) => {
                assert!((utilization - 0.85).abs() < 1e-9);
                assert_eq!(window, "30_day");
                assert!(warning);
            }
            other => panic!("{other:?}"),
        }
        assert!(quota(&json!({ "primary": null })).is_none());
    }

    #[test]
    fn the_notifications_seen_and_useless_are_dropped_and_a_new_one_is_reported() {
        let mut turn = Turn::default();
        assert!(translate("mcpServer/startupStatus/updated", &json!({}), &mut turn).is_empty());
        assert!(matches!(&translate("something/new", &json!({}), &mut turn)[..],
            [ProviderEvent::Unknown { .. }]));
    }
}

//! The main agent on an ACP engine: Antigravity CLI.
//!
//! Measured on `agy` 1.5.19 on 2026-11-28 (`docs/cli/antigravity-cli.md`):
//!
//! - ARIA's voice prompt is **appended** to `agy`'s own, through
//!   `_meta.antigravity.systemPrompt.append`. It cannot be replaced;
//! - our tools come over MCP, `mcp_aria_delegate_task`, and the turn streams;
//! - `session/cancel` cuts a turn at once and the session stays;
//! - first text in 1.6 to 2.5 s on `gemini-3.8-flash-low`, against about 1.1 s
//!   for Claude Haiku;
//! - `~/.aria/AGENTS.md` is read by `agy` itself, from the working directory.
//!
//! # What it keeps, and what ARIA refuses
//!
//! `agy` cannot be limited to our tools: a custom agent with `tools: []`
//! drops our MCP tools as well, and an MCP name in that list is refused. So
//! the post holds `agy`'s own tools — web search, files, sub-agents. Chosen by
//! the user on 2026-11-28, with guard rails: every request `agy` asks is
//! refused unless it is one of ARIA's voice tools ([`VoicePolicy`]), and a
//! warning at start says what is left — what `agy` does without asking.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use tokio::sync::mpsc;

use super::session::Speech;
use crate::Core;
use crate::permissions::{Decision, Profile};
use crate::providers::{
    AgentSession, Asker, LaunchSpec, McpToolNaming, PermissionAsker, ProviderEvent,
    acp, antigravity,
};

/// How to launch the post on `agy`.
#[derive(Clone, Debug)]
pub struct Config {
    pub command: String,
    /// `None` leaves `agy` on its own default, which is slow: `app/` passes
    /// the fastest of [`antigravity::Antigravity`]'s models.
    pub model: Option<String>,
    /// `~/.aria`, as for Claude Code (decision 108).
    pub cwd: PathBuf,
    pub persona: String,
    pub skills: Option<String>,
    /// The main agent's endpoint token.
    pub token: String,
}

/// The post's launch, from the core.
pub fn config(core: &Core, command: &str, model: &str, persona: &str) -> Config {
    Config {
        command: command.trim().to_string(),
        model: Some(model.trim().to_string()).filter(|m| !m.is_empty()),
        cwd: core
            .home()
            .dir
            .unwrap_or_else(super::session::Config::fallback_cwd),
        persona: persona.trim().to_string(),
        skills: None,
        token: core.agent_token().to_string(),
    }
}

/// Answers the post's permission requests: ARIA's voice tools, and no others.
///
/// [`crate::mcp::voice::approve`]'s rule in `agy`'s spelling. A shell command,
/// a write `agy` asks about, someone else's MCP tool: refused, since the voice
/// hands work to a session and does not act itself.
struct VoicePolicy;

#[async_trait::async_trait]
impl PermissionAsker for VoicePolicy {
    async fn ask(&self, tool: &str, command: Option<String>) -> Decision {
        if crate::mcp::voice::approve_as(McpToolNaming::SingleUnderscore, tool) {
            Decision::Allow
        } else {
            tracing::info!(outil = tool, ?command, "le poste vocal a voulu agir lui-même : refusé");
            Decision::Deny
        }
    }
}

/// The running post: what the pilot speaks through.
pub struct Voice {
    session: acp::AcpSession,
}

impl Voice {
    pub async fn say(&mut self, text: &str) -> Result<()> {
        self.session.send(text).await
    }

    pub async fn interrupt(&self) -> Result<()> {
        self.session.interrupt().await
    }

    pub fn stderr(&self) -> String {
        self.session.errors()
    }

    pub async fn stop(&mut self) {
        self.session.stop().await.ok();
    }
}

/// The launch, apart from spawning, so it can be asserted on.
fn spec(config: &Config) -> LaunchSpec {
    LaunchSpec {
        // `default`: commands and MCP tools are asked, and refused or allowed
        // by [`VoicePolicy`].
        profile: Profile::Strict,
        cwd: Some(config.cwd.clone()),
        model: config.model.clone(),
        mcp_servers: crate::transport::agent_servers(&config.token),
        asker: Some(Asker(Arc::new(VoicePolicy))),
        ..LaunchSpec::default()
    }
}

/// Start the post. No warm-up turn: `agy` connects the session's MCP servers
/// during `session/new`, which `open` waits for.
pub async fn start(config: Config) -> Result<(Voice, mpsc::Receiver<Speech>)> {
    std::fs::create_dir_all(&config.cwd)?;
    let engine = antigravity::Antigravity::new()
        .with_command(config.command.clone())
        .engine();
    let prompt = super::session::prompt_with(&config.persona, config.skills.as_deref());
    let (session, events) = acp::open(&engine, spec(&config), Some(prompt)).await?;
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(speak(events, tx));
    Ok((Voice { session }, rx))
}

/// Provider events, as the pilot reads them.
pub(super) async fn speak(mut events: mpsc::Receiver<ProviderEvent>, out: mpsc::Sender<Speech>) {
    while let Some(event) = events.recv().await {
        let Some(speech) = speech(event) else { continue };
        if out.send(speech).await.is_err() {
            return;
        }
    }
}

pub(super) fn speech(event: ProviderEvent) -> Option<Speech> {
    Some(match event {
        ProviderEvent::Started { native_id, tools, .. } => Speech::Started { native_id, tools },
        ProviderEvent::TextDelta(text) => Speech::Delta(text),
        ProviderEvent::ToolUse { name, command } => Speech::ToolUse {
            name,
            input: command.map(serde_json::Value::String).unwrap_or_default(),
        },
        ProviderEvent::Finished { summary, usage } => Speech::Finished {
            text: summary,
            usage,
        },
        ProviderEvent::Interrupted { said } => Speech::Interrupted(said),
        ProviderEvent::Failed { message } => Speech::Failed(message),
        ProviderEvent::Quota {
            utilization,
            window,
            warning,
        } => Speech::Quota {
            utilization,
            window,
            warning,
        },
        ProviderEvent::Unknown { raw } => Speech::Unknown(raw),
        ProviderEvent::Thinking | ProviderEvent::ToolResult { .. } => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            command: "agy".into(),
            model: Some("gemini-3.8-flash-low".into()),
            cwd: PathBuf::from("/tmp/aria"),
            persona: String::new(),
            skills: None,
            token: "jeton-de-test".into(),
        }
    }

    /// The main agent's endpoint, not a session's, under the name our tools
    /// are spelled with.
    #[test]
    fn the_post_is_handed_the_main_agents_server() {
        let spec = spec(&config());
        assert_eq!(spec.mcp_servers.len(), 2, "its tools, and the screen");
        assert_eq!(spec.mcp_servers[1].name, crate::mcp::screen::SERVER_NAME);
        assert_eq!(spec.mcp_servers[0].name, crate::mcp::SERVER_NAME);
        assert_eq!(spec.mcp_servers[0].url, crate::transport::agent_url("jeton-de-test"));
        assert!(spec.asker.is_some(), "nobody to ask would refuse even delegate_task");
        assert_eq!(antigravity::mode(spec.profile), "default");
    }

    #[tokio::test]
    async fn the_voice_tools_pass_and_agys_own_are_refused() {
        let policy = VoicePolicy;
        assert!(matches!(policy.ask("mcp_aria_delegate_task", None).await, Decision::Allow));
        // Let through: the tool asks the user itself.
        assert!(matches!(
            policy.ask("mcp_aria_screen_capture_screen", None).await,
            Decision::Allow
        ));
        for tool in ["run_command", "write_file", "mcp_aria_approve", "mcp_other_send"] {
            assert!(matches!(policy.ask(tool, None).await, Decision::Deny), "{tool}");
        }
    }

    /// A cut is an interruption, never a failure: read as one, ARIA would
    /// answer being interrupted with « Je n'ai pas pu répondre ».
    #[test]
    fn a_cancelled_turn_reaches_the_pilot_as_an_interruption() {
        let said = speech(ProviderEvent::Interrupted { said: "Il fait".into() });
        assert!(matches!(said, Some(Speech::Interrupted(text)) if text == "Il fait"));
        assert!(speech(ProviderEvent::Thinking).is_none());
    }
}

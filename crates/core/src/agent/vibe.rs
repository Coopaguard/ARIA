//! The main agent on Mistral Vibe, over ACP.
//!
//! Measured on Vibe 3.2.0 on 2026-12-02 (`docs/cli/mistral-vibe-cli.md`):
//!
//! - no system prompt from an ACP client: ARIA's goes in front of the first
//!   message ([`acp::Engine::preamble`]), and Vibe's own is cut to its
//!   `minimal` one (`VIBE_SYSTEM_PROMPT_ID`);
//! - `VIBE_ENABLED_TOOLS` keeps our tools and refuses `bash`. It matches the
//!   name Vibe **publishes** an MCP tool under, `<server>_<tool>`
//!   (`aria_delegate_task`), not the `mcp_aria.delegate_task` of its events:
//!   filtered on the latter, `delegate_task` could not be found and the voice
//!   said it could not give the weather (2026-12-02). Vibe keeps
//!   internal ones (`process`, `self`, `client`, tool search). So, as on
//!   Antigravity, every request it asks is refused unless it is one of ARIA's
//!   voice tools ([`VoicePolicy`]), and a warning at start says so;
//! - first text in about 2.2 s at `low` thinking, 7 s at `high`;
//! - `session/cancel` cuts a turn within 60 ms and the session stays.
//!
//! All settings go through the environment of the process: nothing is written
//! to the user's `~/.vibe`.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use tokio::sync::mpsc;

use super::session::Speech;
use crate::Core;
use crate::permissions::{Decision, Profile};
use crate::providers::{
    AgentSession, Asker, LaunchSpec, McpToolNaming, PermissionAsker, acp, vibe,
};

/// How to launch the post on Vibe.
#[derive(Clone, Debug)]
pub struct Config {
    pub command: String,
    /// `model:thinking`. `None` leaves Vibe on its default, at `high`
    /// thinking, which is slow: `app/` passes the fastest detected.
    pub model: Option<String>,
    /// `~/.aria`, as for the other engines (decision 108).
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

/// What the main agent on Vibe does without ARIA, said once at start.
pub fn voice_warning() -> String {
    crate::tr!(
        fr: "Mistral Vibe tient la conversation avec des outils internes qu'on ne peut pas lui \
             retirer ; ARIA refuse toutes ses demandes sauf ses propres outils vocaux.",
        en: "Mistral Vibe holds the conversation with built-in tools that cannot be taken \
             away from it; ARIA refuses all its requests except its own voice tools.",
    )
    .into()
}

/// Answers the post's requests: ARIA's voice tools, and no others.
struct VoicePolicy;

#[async_trait::async_trait]
impl PermissionAsker for VoicePolicy {
    async fn ask(&self, tool: &str, command: Option<String>) -> Decision {
        if crate::mcp::voice::approve_as(McpToolNaming::Dotted, tool) {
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

fn spec(config: &Config) -> LaunchSpec {
    LaunchSpec {
        // `ask`: every tool is asked, and [`VoicePolicy`] answers.
        profile: Profile::Strict,
        cwd: Some(config.cwd.clone()),
        model: config.model.clone(),
        mcp_servers: crate::transport::agent_servers(&config.token),
        asker: Some(Asker(Arc::new(VoicePolicy))),
        ..LaunchSpec::default()
    }
}

fn engine(config: &Config) -> acp::Engine {
    let mut engine = vibe::Vibe::new()
        .with_command(config.command.clone())
        .engine();
    // `aria_*` covers `aria` and `aria_screen`, the two servers this post gets.
    let ours = format!("\"{}_*\"", crate::mcp::SERVER_NAME);
    engine.env = vec![
        ("VIBE_ENABLED_TOOLS".into(), format!("[{ours}]")),
        ("VIBE_SYSTEM_PROMPT_ID".into(), "minimal".into()),
        ("VIBE_ENABLE_SUBAGENTS".into(), "false".into()),
        ("VIBE_ENABLE_BACKGROUND_PROCESSES".into(), "false".into()),
    ];
    engine.preamble = Some(format!(
        "<consignes>\n{}\n</consignes>",
        super::session::prompt_with(&config.persona, config.skills.as_deref())
    ));
    engine
}

/// Start the post. Vibe connects the session's MCP servers during
/// `session/new`, which `open` waits for.
pub async fn start(config: Config) -> Result<(Voice, mpsc::Receiver<Speech>)> {
    std::fs::create_dir_all(&config.cwd)?;
    let (session, events) = acp::open(&engine(&config), spec(&config), None).await?;
    let (tx, rx) = mpsc::channel(256);
    // The stamp filter: a model that sees one on each message may copy it.
    tokio::spawn(super::codex::speak(events, tx));
    Ok((Voice { session }, rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            command: "vibe-acp".into(),
            model: Some("zai-glm-5-3-flash-vibe-free:low".into()),
            cwd: PathBuf::from("/tmp/aria"),
            persona: String::new(),
            skills: None,
            token: "jeton-de-test".into(),
        }
    }

    #[test]
    fn the_post_keeps_our_tools_and_gets_its_instructions_first() {
        let engine = engine(&config());
        let env: std::collections::HashMap<_, _> = engine.env.into_iter().collect();
        assert_eq!(env["VIBE_ENABLED_TOOLS"], r#"["aria_*"]"#);
        assert_eq!(env["VIBE_SYSTEM_PROMPT_ID"], "minimal");
        assert!(engine.preamble.unwrap().starts_with("<consignes>"));
        assert_eq!(vibe::mode(spec(&config()).profile), "ask");
    }

    #[tokio::test]
    async fn the_voice_tools_pass_and_the_rest_is_refused() {
        let policy = VoicePolicy;
        assert!(matches!(policy.ask("mcp_aria.delegate_task", None).await, Decision::Allow));
        assert!(matches!(
            policy.ask("mcp_aria_screen.capture_screen", None).await,
            Decision::Allow
        ));
        for tool in ["bash", "write_file", "process", "mcp_aria.approve", "mcp_other.send"] {
            assert!(matches!(policy.ask(tool, None).await, Decision::Deny), "{tool}");
        }
    }
}

//! The main agent on Codex CLI, through `codex app-server`.
//!
//! Measured on `codex-cli` 0.173.0 on 2026-12-02 (`docs/cli/codex-cli.md`):
//!
//! - ARIA's voice prompt **replaces** Codex's own (`baseInstructions`);
//! - Codex's own tools are turned off by [`features`]: what is left is a clock
//!   and reading MCP resources, besides our tools;
//! - our tools come over MCP, each call asked as an elicitation, and the turn
//!   streams;
//! - `turn/interrupt` cuts a turn within 40 ms and the thread stays;
//! - first text in about 2.2 s on `gpt-6-luna` at `low` effort.
//!
//! Every question Codex asks is refused unless it is one of ARIA's voice tools
//! ([`VoicePolicy`]), as on Antigravity.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::session::Speech;
use crate::Core;
use crate::permissions::{Decision, Profile};
use crate::providers::app_server::{self, Posture};
use crate::providers::{AgentSession, Asker, LaunchSpec, McpToolNaming, PermissionAsker};

/// How to launch the post on Codex.
#[derive(Clone, Debug)]
pub struct Config {
    pub command: String,
    /// `model:effort`. `None` leaves Codex on the account's default, which is
    /// slower: `app/` passes the fastest detected.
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

/// Codex's own tools, off: the voice hands work to a session and does not act.
///
/// Measured: with these off the model listed only `clock__curr_time` and the
/// three MCP resource readers besides our tools, and could not run `dir`.
pub fn features() -> Map<String, Value> {
    let off = [
        "shell_tool",
        "unified_exec",
        "apps",
        "plugins",
        "view_image",
        "image_generation",
        "computer_use",
        "browser_use",
        "in_app_browser",
        "sleep_tool",
        "goals",
        "multi_agent",
        "tool_suggest",
        "skill_search",
        "hooks",
    ];
    let mut config = Map::new();
    config.insert(
        "features".into(),
        Value::Object(off.iter().map(|f| (f.to_string(), json!(false))).collect()),
    );
    // Not `include_apply_patch_tool`: 0.173.0 ignores it and says so on every
    // start; the edit tool was absent without it.
    config.insert("web_search".into(), json!("disabled"));
    config
}

/// Answers the post's questions: ARIA's voice tools, and no others.
struct VoicePolicy;

#[async_trait::async_trait]
impl PermissionAsker for VoicePolicy {
    async fn ask(&self, tool: &str, command: Option<String>) -> Decision {
        if crate::mcp::voice::approve_as(McpToolNaming::DoubleUnderscore, tool) {
            Decision::Allow
        } else {
            tracing::info!(tool = tool, ?command, "the voice post tried to act itself: refused");
            Decision::Deny
        }
    }
}

/// The running post: what the pilot speaks through.
pub struct Voice {
    session: app_server::CodexSession,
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
        profile: Profile::Strict,
        cwd: Some(config.cwd.clone()),
        model: config.model.clone(),
        mcp_servers: crate::transport::agent_servers(&config.token),
        asker: Some(Asker(Arc::new(VoicePolicy))),
        ..LaunchSpec::default()
    }
}

fn options(config: &Config) -> app_server::Options {
    app_server::Options {
        command: config.command.clone(),
        // Read-only, everything asked: and [`VoicePolicy`] refuses what is not ours.
        posture: Posture {
            sandbox: "read-only",
            approval: "untrusted",
            reviewer: None,
        },
        base_instructions: Some(super::session::prompt_with(
            &config.persona,
            config.skills.as_deref(),
        )),
        config: features(),
        hold_commentary: true,
    }
}

/// Start the post. No warm-up turn: Codex connects the thread's MCP servers
/// during `thread/start`, measured ready before the first turn.
pub async fn start(config: Config) -> Result<(Voice, mpsc::Receiver<Speech>)> {
    std::fs::create_dir_all(&config.cwd)?;
    let (session, events) = app_server::open(&options(&config), spec(&config)).await?;
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(speak(events, tx));
    Ok((Voice { session }, rx))
}

/// Provider events as the pilot reads them, the copied stamp taken off.
pub(super) async fn speak(
    mut events: mpsc::Receiver<crate::providers::ProviderEvent>,
    out: mpsc::Sender<Speech>,
) {
    let mut unstamp = Unstamp::default();
    while let Some(event) = events.recv().await {
        for speech in unstamp.filter(event) {
            if out.send(speech).await.is_err() {
                return;
            }
        }
    }
}

/// Takes copied stamps out of an answer, wherever they fall.
///
/// Measured on 2026-12-02: `gpt-6-luna` began « [2026-12-02 00:00] Bonjour ! »,
/// and Vibe's GLM wrote « Je regarde ça.[2026-06-13 14:37:12] Désolé… »
/// between two messages of one turn. Text is held only from a `[` until its
/// `]`, at most 24 characters, so an ordinary answer waits for nothing.
#[derive(Default)]
struct Unstamp {
    /// From a `[` on, until it is known to be a stamp or not.
    held: String,
    /// Something was said this turn.
    said: bool,
    /// A stamp was dropped: the spaces after it go, and one is put back
    /// before the next word if the stamp sat between two.
    dropped: bool,
}

/// `[2026-12-02 00:00]` is eighteen characters, with seconds twenty-one.
const LONGEST_STAMP: usize = 24;

impl Unstamp {
    fn filter(&mut self, event: crate::providers::ProviderEvent) -> Vec<Speech> {
        let Some(speech) = super::acp::speech(event) else {
            return vec![];
        };
        match speech {
            Speech::Delta(text) => self.feed(&text).map(Speech::Delta).into_iter().collect(),
            Speech::Finished { text, usage } => {
                let mut said: Vec<Speech> = self.end().map(Speech::Delta).into_iter().collect();
                said.push(Speech::Finished {
                    text: strip_stamps(&text),
                    usage,
                });
                said
            }
            Speech::Interrupted(text) => {
                self.end();
                vec![Speech::Interrupted(strip_stamps(&text))]
            }
            Speech::Failed(message) => {
                self.end();
                vec![Speech::Failed(message)]
            }
            other => vec![other],
        }
    }

    /// What may be said of this fragment now.
    fn feed(&mut self, text: &str) -> Option<String> {
        let mut out = String::new();
        for c in text.chars() {
            if !self.held.is_empty() {
                self.held.push(c);
                if c == ']' {
                    let held = std::mem::take(&mut self.held);
                    if crate::agent::clock::is_stamp(&held[1..held.len() - 1]) {
                        self.dropped = true;
                    } else {
                        self.say(&mut out, &held);
                    }
                } else if self.held.chars().count() > LONGEST_STAMP {
                    let held = std::mem::take(&mut self.held);
                    self.say(&mut out, &held);
                }
            } else if c == '[' {
                self.held.push(c);
            } else if self.dropped && c.is_whitespace() {
            } else {
                self.say(&mut out, &c.to_string());
            }
        }
        Some(out).filter(|out| !out.is_empty())
    }

    fn say(&mut self, out: &mut String, text: &str) {
        if std::mem::take(&mut self.dropped) && self.said && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        out.push_str(text);
        self.said = true;
    }

    /// The end of a turn: what was still held, and a fresh start.
    fn end(&mut self) -> Option<String> {
        let held = std::mem::take(&mut self.held);
        *self = Self::default();
        Some(held).filter(|held| !held.trim().is_empty())
    }
}

/// A whole text without the stamps copied into it.
fn strip_stamps(text: &str) -> String {
    let mut unstamp = Unstamp::default();
    let mut out = unstamp.feed(text).unwrap_or_default();
    out.push_str(&unstamp.end().unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            command: "codex".into(),
            model: Some("gpt-6-luna:low".into()),
            cwd: PathBuf::from("/tmp/aria"),
            persona: String::new(),
            skills: None,
            token: "jeton-de-test".into(),
        }
    }

    #[test]
    fn the_post_replaces_codexs_prompt_and_turns_its_tools_off() {
        let options = options(&config());
        assert!(options.base_instructions.is_some());
        assert_eq!(options.posture.sandbox, "read-only");
        assert_eq!(options.config["features"]["shell_tool"], false);
        assert_eq!(options.config["web_search"], "disabled");
        let spec = spec(&config());
        assert_eq!(spec.mcp_servers[0].url, crate::transport::agent_url("jeton-de-test"));
        assert!(spec.asker.is_some());
    }

    fn deltas(unstamp: &mut Unstamp, parts: &[&str]) -> String {
        parts.iter().filter_map(|part| unstamp.feed(part)).collect()
    }

    /// As `gpt-6-luna` streamed it, in pieces.
    #[test]
    fn a_copied_stamp_is_not_spoken() {
        let mut unstamp = Unstamp::default();
        let said = deltas(&mut unstamp, &["[2026", "-12-02 00:", "00] Bon", "jour !"]);
        assert_eq!(said, "Bonjour !");
        // The next turn is judged afresh.
        unstamp.end();
        assert_eq!(deltas(&mut unstamp, &["[2026-12-02 00:01]", " …"]), "…");
    }

    /// As Vibe's GLM wrote it on 2026-12-02: between two messages, with seconds.
    #[test]
    fn a_stamp_in_the_middle_is_not_spoken_either() {
        let mut unstamp = Unstamp::default();
        let said = deltas(&mut unstamp, &["Je regarde ça.", "[2026-06-13 14:37", ":12] Désolé."]);
        assert_eq!(said, "Je regarde ça. Désolé.");
        assert_eq!(strip_stamps("[2026-12-02 00:00] Oui. [2026-12-02 00:01] Non."), "Oui. Non.");
    }

    #[test]
    fn an_ordinary_answer_is_not_held() {
        let mut unstamp = Unstamp::default();
        assert_eq!(unstamp.feed("Il fait").as_deref(), Some("Il fait"));
        assert_eq!(unstamp.feed(" beau").as_deref(), Some(" beau"));
        let mut bracket = Unstamp::default();
        assert_eq!(deltas(&mut bracket, &["[rire]", " ah"]), "[rire] ah");
        // A bracket never closed is let go rather than held for the whole turn.
        let mut open = Unstamp::default();
        assert_eq!(
            deltas(&mut open, &["[", "une parenthèse bien trop longue"]),
            "[une parenthèse bien trop longue"
        );
    }

    #[test]
    fn the_end_of_a_turn_says_what_was_held_and_strips_the_summary() {
        use crate::providers::{ProviderEvent, Usage};
        let mut unstamp = Unstamp::default();
        assert!(unstamp.filter(ProviderEvent::TextDelta("[2026".into())).is_empty());
        let said = unstamp.filter(ProviderEvent::Finished {
            summary: "[2026-12-02 00:00] Oui.".into(),
            usage: Usage::default(),
        });
        assert!(matches!(&said[..], [Speech::Delta(held), Speech::Finished { text, .. }]
            if held == "[2026" && text == "Oui."));
    }

    #[tokio::test]
    async fn the_voice_tools_pass_and_the_rest_is_refused() {
        let policy = VoicePolicy;
        assert!(matches!(policy.ask("mcp__aria__delegate_task", None).await, Decision::Allow));
        assert!(matches!(
            policy.ask("mcp__aria_screen__capture_screen", None).await,
            Decision::Allow
        ));
        for tool in ["shell", "apply_patch", "mcp__aria__approve", "mcp__other__send"] {
            assert!(matches!(policy.ask(tool, None).await, Decision::Deny), "{tool}");
        }
    }
}

//! Mistral Vibe, driven over ACP (`vibe-acp`).
//!
//! Every fact here was measured on Vibe 3.2.0 on 2026-12-02 and is written
//! down in `docs/cli/mistral-vibe-cli.md`. The driving is [`super::acp`]; this
//! is what is particular to Vibe: its modes, its models, and the instructions
//! it is handed in the first message.
//!
//! # The models depend on the account
//!
//! Vibe's catalogue lists every model, each marked when it needs a higher
//! plan; a session's `model` option lists only those the account may use. On
//! a free account that is `zai-glm-5-3-flash-vibe-free` alone. So the list is
//! **asked of a session** by [`detect_models`], which deletes that session
//! afterwards, and kept for the process.
//!
//! # Instructions
//!
//! Vibe reads `AGENTS.md` only in a folder the user trusted, and takes no
//! system prompt from an ACP client. ARIA's instructions are put in front of
//! the first message instead ([`acp::Engine::preamble`]).

use std::sync::Mutex;

use serde_json::{Value, json};

use super::acp;
use crate::permissions::Profile;
use crate::providers::{
    AgentProvider, AgentSession, Availability, Capabilities, LaunchSpec, McpToolNaming,
    ModelChoice, ModelTier, NativeMode, ProfileSupport, ProviderEvent,
};

pub const ID: &str = "vibe";

/// The ACP entry point, installed beside `vibe` in `~/.local/bin`.
pub const DEFAULT_COMMAND: &str = "vibe-acp";

/// The models a session offered this account, once asked.
static DETECTED: Mutex<Vec<ModelChoice>> = Mutex::new(Vec::new());

pub struct Vibe {
    command: String,
}

impl Default for Vibe {
    fn default() -> Self {
        Self::new()
    }
}

impl Vibe {
    pub fn new() -> Self {
        Self {
            command: DEFAULT_COMMAND.to_string(),
        }
    }

    pub fn with_command(mut self, command: impl Into<String>) -> Self {
        self.command = command.into();
        self
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    /// How Vibe is driven over ACP; the voice post adds its own settings.
    pub fn engine(&self) -> acp::Engine {
        acp::Engine {
            label: "vibe",
            command: self.command.clone(),
            args: Vec::new(),
            mode,
            env: Vec::new(),
            model: acp::ModelSetting::ConfigOptions,
            preamble: None,
        }
    }
}

/// The `modeId` for a profile: Vibe's approval policies. Never `auto-approve`.
pub fn mode(profile: Profile) -> &'static str {
    match profile {
        Profile::Plan | Profile::Strict => "ask",
        Profile::Normal => "accept-edits",
        Profile::Autonomous => "smart-approve",
    }
}

pub fn mapping() -> Vec<ProfileSupport> {
    let row = |profile, explanation: &str| ProfileSupport {
        profile,
        native: Some(NativeMode {
            name: mode(profile).to_string(),
            explanation: explanation.to_string(),
        }),
    };
    vec![
        row(
            Profile::Plan,
            crate::tr!(fr: "Vibe n'a pas de mode plan : comme Strict, chaque action est demandée", en: "Vibe has no plan mode: like Strict, each action is asked"),
        ),
        row(
            Profile::Strict,
            crate::tr!(fr: "commandes, outils et écritures de fichiers sont tous demandés", en: "commands, tools and file writes are all asked"),
        ),
        row(
            Profile::Normal,
            crate::tr!(fr: "les écritures de fichiers passent ; les commandes et les outils sont demandés", en: "file writes pass; commands and tools are asked"),
        ),
        row(
            Profile::Autonomous,
            crate::tr!(fr: "un classifieur de Vibe laisse passer ce qui est sûr et demande le reste", en: "a Vibe classifier lets through what is safe and asks the rest"),
        ),
    ]
}

/// One model as a session's `model` option gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub thinking: Vec<String>,
}

impl Listed {
    fn from_json(option: &Value) -> Option<Self> {
        Some(Self {
            id: option["value"].as_str()?.to_string(),
            name: option["name"].as_str().unwrap_or("").to_string(),
            thinking: option["_meta"]["thinking_levels"]
                .as_array()
                .map(|all| all.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
        })
    }

    fn says(&self, word: &str) -> bool {
        self.id.to_lowercase().contains(word) || self.name.to_lowercase().contains(word)
    }

    /// `want` if the model offers it, else the nearest, the higher on a tie.
    fn thinking(&self, want: &str) -> Option<String> {
        if self.thinking.is_empty() {
            return None;
        }
        if self.thinking.iter().any(|t| t == want) {
            return Some(want.to_string());
        }
        let order = ["none", "off", "minimal", "low", "medium", "high", "xhigh", "max"];
        let rank = |t: &str| order.iter().position(|o| *o == t).unwrap_or(4) as i32;
        // Fast means the shortest there is.
        if want == "low" {
            return self.thinking.iter().min_by_key(|t| rank(t)).cloned();
        }
        self.thinking
            .iter()
            .min_by_key(|t| ((rank(t) - rank(want)).abs(), -rank(t)))
            .cloned()
    }
}

/// The three tiers, out of what the account is offered.
///
/// By name, as Vibe's catalogue had them on 2026-12-02: a *Flash* model for
/// the voice; *Medium* for ordinary work, else GLM, else the fast one; *Large*
/// for code, else GLM, else the standard one. With one model, the tiers
/// differ by how long it thinks.
pub fn tiers(listed: &[Listed]) -> Vec<ModelChoice> {
    let first = |pred: &dyn Fn(&Listed) -> bool| listed.iter().find(|m| pred(m));
    let Some(fast) = first(&|m| m.says("flash")).or_else(|| listed.first()) else {
        return Vec::new();
    };
    let glm = first(&|m| m.says("glm") && !m.says("flash"));
    let standard = first(&|m| m.says("medium")).or(glm).unwrap_or(fast);
    let expert = first(&|m| m.says("large")).or(glm).unwrap_or(standard);

    let choice = |model: &Listed, want: &str, tier: ModelTier, note: &str| {
        let thinking = model.thinking(want);
        let words = match thinking.as_deref() {
            Some("none" | "off" | "minimal" | "low") => crate::tr!(fr: "réflexion courte", en: "short thinking"),
            Some("medium") => crate::tr!(fr: "réflexion moyenne", en: "medium thinking"),
            Some(_) => crate::tr!(fr: "réflexion poussée", en: "deep thinking"),
            None => crate::tr!(fr: "réflexion par défaut", en: "default thinking"),
        };
        let name = if model.name.is_empty() { &model.id } else { &model.name };
        ModelChoice {
            id: match &thinking {
                Some(thinking) => format!("{}:{thinking}", model.id),
                None => model.id.clone(),
            },
            display_name: format!("{name} ({words})"),
            tier,
            note: note.to_string(),
        }
    };
    vec![
        choice(fast, "low", ModelTier::Fast, crate::tr!(fr: "Le plus rapide : le choix du poste vocal.", en: "The fastest: the voice post's choice.")),
        choice(standard, "medium", ModelTier::Standard, crate::tr!(fr: "Le choix par défaut d'une tâche déléguée ordinaire.", en: "The default for an ordinary delegated task.")),
        choice(expert, "max", ModelTier::Expert, crate::tr!(fr: "Pour du code et les analyses longues.", en: "For code and long analyses.")),
    ]
}

/// The `model` option of a fresh session, which is then deleted.
async fn list_models(command: &str, cwd: &std::path::Path) -> anyhow::Result<Vec<Listed>> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    std::fs::create_dir_all(cwd)?;
    let mut child = crate::process::tokio_command(command)
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout was piped")).lines();
    let mut send = async |message: Value| -> anyhow::Result<()> {
        stdin.write_all(format!("{message}\n").as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    };
    send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                 "params": { "protocolVersion": 1, "clientCapabilities": {} } }))
    .await?;
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new",
                 "params": { "cwd": cwd.display().to_string(), "mcpServers": [] } }))
    .await?;
    while let Some(line) = lines.next_line().await? {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        if message["id"] != 2 || message.get("method").is_some() {
            continue;
        }
        if let Some(error) = message.get("error") {
            anyhow::bail!("session/new : {}", error["message"]);
        }
        let result = &message["result"];
        let listed = result["configOptions"]
            .as_array()
            .and_then(|all| all.iter().find(|o| o["id"] == "model"))
            .and_then(|o| o["options"].as_array())
            .map(|all| all.iter().filter_map(Listed::from_json).collect())
            .unwrap_or_default();
        // Measured: deleted, it no longer appears in the user's sessions.
        if let Some(id) = result["sessionId"].as_str() {
            let _ = send(json!({ "jsonrpc": "2.0", "id": 3, "method": "_session/delete",
                                 "params": { "sessionId": id } }))
            .await;
            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while let Ok(Some(line)) = lines.next_line().await {
                    if serde_json::from_str::<Value>(&line).is_ok_and(|m| m["id"] == 3) {
                        break;
                    }
                }
            })
            .await;
        }
        let _ = child.kill().await;
        return Ok(listed);
    }
    anyhow::bail!("Vibe s'est arrêté avant d'ouvrir une session")
}

/// Ask Vibe which models this account has, and keep the answer.
///
/// `cwd` is where the throwaway session opens: a folder under the user's
/// profile, as for the real ones. Bounded to twenty seconds (Vibe starts in
/// about four); a failure keeps what was known. Returns the tiers.
pub async fn detect_models(command: &str, cwd: &std::path::Path) -> Vec<ModelChoice> {
    let asked =
        tokio::time::timeout(std::time::Duration::from_secs(20), list_models(command, cwd)).await;
    match asked {
        Ok(Ok(listed)) => {
            tracing::info!(
                modeles = ?listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                "modèles Vibe de ce compte"
            );
            let found = tiers(&listed);
            if !found.is_empty() {
                *DETECTED.lock().unwrap() = found;
            }
        }
        Ok(Err(e)) => tracing::warn!("modèles Vibe non lus : {e:#}"),
        Err(_) => tracing::warn!("modèles Vibe non lus : pas de réponse en vingt secondes"),
    }
    DETECTED.lock().unwrap().clone()
}

/// The text in front of a delegated session's first message: the standing
/// instructions, which Vibe would not read from an untrusted folder.
fn preamble(spec: &LaunchSpec) -> Option<String> {
    let path = spec.instructions_file.as_ref()?;
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| format!("<consignes>\n{text}\n</consignes>"))
}

#[async_trait::async_trait]
impl AgentProvider for Vibe {
    fn id(&self) -> &'static str {
        ID
    }

    fn display_name(&self) -> &'static str {
        "Mistral Vibe"
    }

    fn profile_mapping(&self) -> Vec<ProfileSupport> {
        mapping()
    }

    /// Measured on 3.2.0: it asks over ACP, takes our servers per session,
    /// and `session/load` resumes in a new process. The instructions go in
    /// the first message, so they count as given.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            relays_permissions: true,
            mcp_per_session: true,
            instructions_flag: true,
            discovers_instructions_in_cwd: false,
            resumes: true,
            naming: McpToolNaming::Dotted,
        }
    }

    fn models(&self) -> Vec<ModelChoice> {
        DETECTED.lock().unwrap().clone()
    }

    async fn availability(&self) -> Availability {
        let output = crate::process::tokio_command(&self.command)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output()
            .await;
        match output {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout);
                match super::codex::parse_version(&text) {
                    Some(version) => Availability::Ready { version },
                    None => Availability::Missing {
                        reason: crate::tr!(
                            fr: format!("version illisible dans « {} »", text.trim()),
                            en: format!("unreadable version in « {} »", text.trim()),
                        ),
                    },
                }
            }
            Ok(output) => Availability::Missing {
                reason: crate::tr!(
                    fr: format!("`{} --version` a échoué : {}", self.command, output.status),
                    en: format!("`{} --version` failed: {}", self.command, output.status),
                ),
            },
            Err(e) => Availability::Missing {
                reason: crate::tr!(
                    fr: format!("`{}` n'a pas pu être lancé : {e}", self.command),
                    en: format!("`{}` could not be started: {e}", self.command),
                ),
            },
        }
    }

    async fn launch(
        &self,
        spec: LaunchSpec,
    ) -> anyhow::Result<(
        Box<dyn AgentSession>,
        tokio::sync::mpsc::Receiver<ProviderEvent>,
    )> {
        let mut engine = self.engine();
        // A resumed session had them on its first message already.
        if spec.resume.is_none() {
            engine.preamble = preamble(&spec);
        }
        acp::launch(&engine, spec).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(id: &str, name: &str, thinking: &[&str]) -> Listed {
        Listed {
            id: id.into(),
            name: name.into(),
            thinking: thinking.iter().map(|t| t.to_string()).collect(),
        }
    }

    /// The free account of 2026-12-02: one model, three thinking levels.
    #[test]
    fn a_free_account_gets_glm_flash_at_three_levels() {
        let free = [listed(
            "zai-glm-5-3-flash-vibe-free",
            "GLM 5.3 Flash (Mistral Hosted)",
            &["low", "high", "max"],
        )];
        let ids: Vec<String> = tiers(&free).into_iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            [
                "zai-glm-5-3-flash-vibe-free:low",
                "zai-glm-5-3-flash-vibe-free:high",
                "zai-glm-5-3-flash-vibe-free:max"
            ]
        );
    }

    /// The whole catalogue, as a higher plan would offer it.
    #[test]
    fn a_paid_account_gets_flash_medium_and_large() {
        let all = [
            listed("mistral-large-4-0", "Mistral Large 4", &["low", "medium", "high"]),
            listed("mistral-medium-latest", "Mistral Medium 3.5", &["none", "high"]),
            listed("zai-glm-5-3", "GLM 5.3 (Mistral Hosted)", &["low", "high", "max"]),
            listed("zai-glm-5-3-flash", "GLM 5.3 Flash (Mistral Hosted)", &["low", "high", "max"]),
            listed("deepseek-v4-1-flash-1017", "DeepSeek V4.1 Flash", &["none", "low", "high", "max"]),
        ];
        let ids: Vec<String> = tiers(&all).into_iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            ["zai-glm-5-3-flash:low", "mistral-medium-latest:high", "mistral-large-4-0:high"]
        );
    }

    #[test]
    fn fast_takes_the_shortest_and_the_rest_the_nearest_higher_on_a_tie() {
        let model = listed("m", "", &["low", "high", "max"]);
        assert_eq!(model.thinking("medium").as_deref(), Some("high"));
        assert_eq!(listed("m", "", &["none", "high"]).thinking("low").as_deref(), Some("none"));
        assert_eq!(listed("m", "", &[]).thinking("low"), None);
        assert!(tiers(&[]).is_empty());
    }

    #[test]
    fn the_option_is_read_as_vibe_sends_it() {
        let option = json!({ "value": "zai-glm-5-3-flash-vibe-free",
            "name": "GLM 5.3 Flash (Mistral Hosted)",
            "description": "zai-glm-5-3-flash-vibe-free",
            "_meta": { "thinking_levels": ["low", "high", "max"] } });
        let model = Listed::from_json(&option).unwrap();
        assert_eq!(model.thinking, ["low", "high", "max"]);
    }

    #[test]
    fn no_profile_approves_everything() {
        for profile in Profile::ALL {
            assert_ne!(mode(profile), "auto-approve");
        }
        assert_eq!(mapping().len(), Profile::ALL.len());
    }

    #[test]
    fn the_instructions_go_in_front_of_the_first_message() {
        let dir = std::env::temp_dir().join("aria-vibe-preamble");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("AGENTS.md");
        std::fs::write(&file, "Réponds en français.\n").unwrap();
        let spec = LaunchSpec {
            instructions_file: Some(file),
            ..LaunchSpec::default()
        };
        assert_eq!(
            preamble(&spec).as_deref(),
            Some("<consignes>\nRéponds en français.\n</consignes>")
        );
        assert!(preamble(&LaunchSpec::default()).is_none());
    }

    #[test]
    fn vibe_spells_our_tools_with_a_dot() {
        assert_eq!(Vibe::new().capabilities().naming, McpToolNaming::Dotted);
    }
}

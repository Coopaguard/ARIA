//! Codex CLI, OpenAI's agent, driven through `codex app-server`.
//!
//! Every fact here was measured on `codex-cli` 0.173.0 on 2026-12-02 and is
//! written down in `docs/cli/codex-cli.md`. The driving is [`super::app_server`];
//! this is what is particular to Codex: its postures and its models.
//!
//! # The models depend on the account
//!
//! A free account is offered `gpt-6-luna` and `gpt-5.6-luna`; others more.
//! So the list is **asked of Codex** (`model/list`) by [`detect_models`] and
//! kept for the process, never written here. Until it is known the list is
//! empty, and a session runs on the account's default.

use std::sync::Mutex;

use serde_json::{Value, json};

use super::app_server::{self, Posture};
use crate::permissions::Profile;
use crate::providers::{
    AgentProvider, AgentSession, Availability, Capabilities, LaunchSpec, McpToolNaming,
    ModelChoice, ModelTier, NativeMode, ProfileSupport, ProviderEvent,
};

pub const ID: &str = "codex";

/// On `PATH` once installed. `app/` resolves the installed binary when ARIA
/// started before that `PATH` reached it.
pub const DEFAULT_COMMAND: &str = "codex";

/// The models Codex offered this account, once asked.
static DETECTED: Mutex<Vec<ModelChoice>> = Mutex::new(Vec::new());

pub struct Codex {
    command: String,
}

impl Default for Codex {
    fn default() -> Self {
        Self::new()
    }
}

impl Codex {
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
}

/// The sandbox and the asking for a profile. Measured, each of the four.
pub fn posture(profile: Profile) -> Posture {
    match profile {
        Profile::Plan => Posture {
            sandbox: "read-only",
            approval: "untrusted",
            reviewer: None,
        },
        Profile::Strict => Posture {
            sandbox: "workspace-write",
            approval: "untrusted",
            reviewer: None,
        },
        Profile::Normal => Posture {
            sandbox: "workspace-write",
            approval: "on-request",
            reviewer: None,
        },
        Profile::Autonomous => Posture {
            sandbox: "workspace-write",
            approval: "on-request",
            reviewer: Some("auto_review"),
        },
    }
}

pub fn mapping() -> Vec<ProfileSupport> {
    let row = |profile, explanation: &str| {
        let posture = posture(profile);
        let mut name = format!("{} · {}", posture.sandbox, posture.approval);
        if let Some(reviewer) = posture.reviewer {
            name.push_str(&format!(" · {reviewer}"));
        }
        ProfileSupport {
            profile,
            native: Some(NativeMode {
                name,
                explanation: explanation.to_string(),
            }),
        }
    };
    vec![
        row(
            Profile::Plan,
            crate::tr!(fr: "lecture seule : chaque commande est demandée, et une commande qui écrit échoue même acceptée", en: "read only: each command is asked, and a command that writes fails even when accepted"),
        ),
        row(
            Profile::Strict,
            crate::tr!(fr: "chaque commande et chaque écriture de fichier sont demandées", en: "each command and each file write is asked"),
        ),
        row(
            Profile::Normal,
            crate::tr!(fr: "commandes et écritures passent sans demande, enfermées dans le dossier de travail et sans réseau ; en sortir est demandé", en: "commands and writes pass without asking, shut in the working folder with no network; leaving it is asked"),
        ),
        row(
            Profile::Autonomous,
            crate::tr!(fr: "comme Normal, mais les demandes de sortie sont jugées par le relecteur automatique de Codex", en: "like Normal, but requests to leave are judged by Codex's automatic reviewer"),
        ),
    ]
}

/// One model as `model/list` gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub hidden: bool,
    pub is_default: bool,
    pub efforts: Vec<String>,
}

impl Listed {
    fn from_json(model: &Value) -> Option<Self> {
        Some(Self {
            id: model["id"].as_str()?.to_string(),
            display_name: model["displayName"].as_str().unwrap_or("").to_string(),
            description: model["description"].as_str().unwrap_or("").to_string(),
            hidden: model["hidden"].as_bool().unwrap_or(false),
            is_default: model["isDefault"].as_bool().unwrap_or(false),
            efforts: model["supportedReasoningEfforts"]
                .as_array()
                .map(|all| {
                    all.iter()
                        .filter_map(|e| e["reasoningEffort"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    fn says(&self, word: &str) -> bool {
        self.description.to_lowercase().contains(word)
    }

    /// `want` if the model offers it, else its nearest offer, else nothing.
    fn effort(&self, want: &str) -> Option<String> {
        if self.efforts.is_empty() || self.efforts.iter().any(|e| e == want) {
            return Some(want.to_string());
        }
        let order = ["minimal", "low", "medium", "high", "xhigh", "max"];
        let rank = |e: &str| order.iter().position(|o| *o == e).unwrap_or(2);
        self.efforts
            .iter()
            .min_by_key(|e| rank(e).abs_diff(rank(want)))
            .cloned()
    }
}

/// The three tiers, out of what the account is offered.
///
/// Hidden models are left out (the reviewer model is one), and so are those
/// Codex calls legacy while something newer is there. The small model is the
/// one described as fast; the large one the first that is not. Each tier is
/// a model **and** an effort: on an account with only a small model, the
/// tiers differ by how long it thinks.
pub fn tiers(listed: &[Listed]) -> Vec<ModelChoice> {
    let visible: Vec<&Listed> = listed.iter().filter(|m| !m.hidden).collect();
    let current: Vec<&Listed> = {
        let fresh: Vec<&Listed> = visible.iter().copied().filter(|m| !m.says("legacy")).collect();
        if fresh.is_empty() { visible.clone() } else { fresh }
    };
    // The default first, when it is a fast one: a paid plan may list another
    // "fast" model ahead of it, built for code rather than for talking.
    let Some(small) = current
        .iter()
        .copied()
        .find(|m| m.says("fast") && m.is_default)
        .or_else(|| current.iter().copied().find(|m| m.says("fast")))
        .or_else(|| current.iter().copied().find(|m| m.is_default))
        .or_else(|| current.first().copied())
    else {
        return Vec::new();
    };
    let other = current
        .iter()
        .copied()
        .find(|m| !m.says("fast"))
        .unwrap_or(small);
    // The families OpenAI names, newest version first: Terra for ordinary
    // work, Sol for code. Astra only without Sol: on Plus it allows 5 to 50
    // messages per five hours against Sol's 15 to 180 (pricing page,
    // 2026-12-02). An unknown family falls back to the first model not
    // described as fast.
    let newest = |name: &str| {
        current
            .iter()
            .copied()
            .filter_map(|m| family(&m.id).filter(|(f, _)| *f == name).map(|(_, v)| (m, v)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(m, _)| m)
    };
    let standard = newest("terra").or_else(|| newest("sol")).unwrap_or(other);
    let expert = newest("sol")
        .or_else(|| newest("astra"))
        .or_else(|| newest("terra"))
        .unwrap_or(other);

    let choice = |model: &Listed, effort: &str, tier: ModelTier, note: &str| {
        let effort = model.effort(effort);
        let words = match effort.as_deref() {
            Some("minimal") | Some("low") => crate::tr!(fr: "réflexion courte", en: "short thinking"),
            Some("medium") => crate::tr!(fr: "réflexion moyenne", en: "medium thinking"),
            Some(_) => crate::tr!(fr: "réflexion poussée", en: "deep thinking"),
            None => crate::tr!(fr: "réflexion par défaut", en: "default thinking"),
        };
        ModelChoice {
            id: match &effort {
                Some(effort) => format!("{}:{effort}", model.id),
                None => model.id.clone(),
            },
            display_name: format!("{} ({words})", display(model)),
            tier,
            note: note.to_string(),
        }
    };
    vec![
        choice(small, "low", ModelTier::Fast, crate::tr!(fr: "Le plus rapide : le choix du poste vocal.", en: "The fastest: the voice post's choice.")),
        choice(standard, "medium", ModelTier::Standard, crate::tr!(fr: "Le choix par défaut d'une tâche déléguée ordinaire.", en: "The default for an ordinary delegated task.")),
        choice(expert, "high", ModelTier::Expert, crate::tr!(fr: "Pour du code et les analyses longues.", en: "For code and long analyses.")),
    ]
}

/// `gpt-6.2-sol` → (`sol`, 6.2). `None` for an id of another shape.
fn family(id: &str) -> Option<(&str, f64)> {
    let rest = id.strip_prefix("gpt-")?;
    let (version, name) = rest.split_once('-')?;
    Some((name, version.parse().ok()?))
}

fn display(model: &Listed) -> &str {
    if model.display_name.is_empty() {
        &model.id
    } else {
        &model.display_name
    }
}

/// `model/list`, answered by a short-lived `codex app-server`.
async fn list_models(command: &str) -> anyhow::Result<Vec<Listed>> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let mut child = crate::process::tokio_command(command)
        .arg("app-server")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout was piped")).lines();
    let requests = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "clientInfo": { "name": "aria", "title": "ARIA", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true, "requestAttestation": false } } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "model/list",
                "params": { "includeHidden": false } }),
    ];
    for request in requests {
        stdin.write_all(format!("{request}\n").as_bytes()).await?;
    }
    stdin.flush().await?;
    while let Some(line) = lines.next_line().await? {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        if message["id"] != 2 {
            continue;
        }
        if let Some(error) = message.get("error") {
            anyhow::bail!("model/list : {}", error["message"]);
        }
        let _ = child.kill().await;
        return Ok(message["result"]["data"]
            .as_array()
            .map(|all| all.iter().filter_map(Listed::from_json).collect())
            .unwrap_or_default());
    }
    anyhow::bail!("Codex stopped before listing its models")
}

/// Ask Codex which models this account has, and keep the answer.
///
/// Bounded to ten seconds; a failure keeps what was known. Returns the tiers.
pub async fn detect_models(command: &str) -> Vec<ModelChoice> {
    let asked = tokio::time::timeout(std::time::Duration::from_secs(10), list_models(command)).await;
    match asked {
        Ok(Ok(listed)) => {
            let found = tiers(&listed);
            tracing::info!(
                models = ?listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                "this account's Codex models"
            );
            if !found.is_empty() {
                *DETECTED.lock().unwrap() = found;
            }
        }
        Ok(Err(e)) => tracing::warn!("Codex models not read: {e:#}"),
        Err(_) => tracing::warn!("Codex models not read: no answer in ten seconds"),
    }
    DETECTED.lock().unwrap().clone()
}

/// `codex-cli 0.173.0` → `0.173.0`.
pub fn parse_version(text: &str) -> Option<String> {
    let token = text.split_whitespace().last()?;
    (token.split('.').count() >= 2 && token.starts_with(|c: char| c.is_ascii_digit()))
        .then(|| token.to_string())
}

#[async_trait::async_trait]
impl AgentProvider for Codex {
    fn id(&self) -> &'static str {
        ID
    }

    fn display_name(&self) -> &'static str {
        "Codex CLI"
    }

    fn profile_mapping(&self) -> Vec<ProfileSupport> {
        mapping()
    }

    /// Measured on 0.173.0: it asks through the app server, takes our servers
    /// per thread, reads `AGENTS.md` in its working directory, and
    /// `thread/resume` continues in a new process.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            relays_permissions: true,
            mcp_per_session: true,
            instructions_flag: false,
            discovers_instructions_in_cwd: true,
            resumes: true,
            naming: McpToolNaming::DoubleUnderscore,
        }
    }

    /// What [`detect_models`] found; empty until it has run.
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
                match parse_version(&text) {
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
        let options = app_server::Options {
            command: self.command.clone(),
            posture: posture(spec.profile),
            base_instructions: None,
            config: serde_json::Map::new(),
            // A session's commentary is its progress on screen: shown as written.
            hold_commentary: false,
        };
        let (session, events) = app_server::open(&options, spec).await?;
        Ok((Box::new(session), events))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(id: &str, description: &str, hidden: bool, is_default: bool) -> Listed {
        Listed {
            id: id.into(),
            display_name: id.to_uppercase(),
            description: description.into(),
            hidden,
            is_default,
            efforts: ["low", "medium", "high", "xhigh", "max"].map(String::from).to_vec(),
        }
    }

    /// The free account of 2026-12-02, hidden models included.
    fn free_account() -> Vec<Listed> {
        vec![
            listed("gpt-reserve", "Fast and affordable agentic coding model.", true, false),
            listed("gpt-6-luna", "Fast and affordable model for easier tasks.", false, true),
            listed("gpt-5.6-terra", "Legacy balanced model for agentic coding.", true, false),
            listed("gpt-5.6-luna", "Legacy fast model for simpler tasks.", false, false),
            listed("codex-auto-review", "Automatic approval review model for Codex.", true, false),
        ]
    }

    #[test]
    fn a_free_account_gets_luna_at_three_efforts() {
        let tiers = tiers(&free_account());
        let ids: Vec<&str> = tiers.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gpt-6-luna:low", "gpt-6-luna:medium", "gpt-6-luna:high"]);
        for tier in ModelTier::ALL {
            assert_eq!(crate::providers::model_for(&tiers, tier).unwrap().tier, tier);
        }
        assert_eq!(crate::providers::fastest(&tiers).unwrap().id, "gpt-6-luna:low");
    }

    /// Plus, Pro and Business as the official pages listed them on 2026-12-02.
    /// Descriptions unknown: only the ids decide.
    #[test]
    fn a_paid_plan_gets_terra_then_sol() {
        let mut models: Vec<Listed> = ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6.1-sol", "gpt-6.1-terra"]
            .into_iter()
            .map(|id| listed(id, "", false, false))
            .collect();
        models.extend(free_account());
        let tiers = tiers(&models);
        let ids: Vec<&str> = tiers.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gpt-6-luna:low", "gpt-6.1-terra:medium", "gpt-6.2-sol:high"]);
    }

    /// Astra only when there is no Sol; Sol for both when there is no Terra.
    #[test]
    fn astra_only_without_sol() {
        let astra = vec![listed("gpt-6.2-astra", "", false, false), listed("gpt-6-luna", "Fast.", false, true)];
        assert_eq!(tiers(&astra)[2].id, "gpt-6.2-astra:high");
        let sol = vec![listed("gpt-6.1-sol", "", false, false), listed("gpt-6-luna", "Fast.", false, true)];
        assert_eq!(tiers(&sol)[1].id, "gpt-6.1-sol:medium");
        assert_eq!(family("gpt-6.2-sol"), Some(("sol", 6.2)));
        assert_eq!(family("codex-auto-review"), None);
    }

    /// A model of an unknown family, when the account has one, takes the two
    /// delegation tiers.
    #[test]
    fn a_larger_model_takes_standard_and_expert() {
        let mut models = free_account();
        models.insert(0, listed("gpt-6", "Frontier model for complex coding.", false, false));
        let tiers = tiers(&models);
        assert_eq!(tiers[0].id, "gpt-6-luna:low");
        assert_eq!(tiers[1].id, "gpt-6:medium");
        assert_eq!(tiers[2].id, "gpt-6:high");
    }

    /// Another fast model listed first does not take the voice from the default.
    #[test]
    fn the_default_fast_model_keeps_the_voice() {
        let mut models = free_account();
        models[0].hidden = false; // gpt-reserve, "Fast and affordable agentic coding model."
        assert_eq!(tiers(&models)[0].id, "gpt-6-luna:low");
    }

    #[test]
    fn an_effort_not_offered_falls_to_the_nearest() {
        let mut model = listed("m", "Fast.", false, true);
        model.efforts = vec!["medium".into(), "high".into()];
        assert_eq!(model.effort("low").as_deref(), Some("medium"));
        model.efforts.clear();
        assert_eq!(model.effort("low").as_deref(), Some("low"));
    }

    #[test]
    fn nothing_listed_is_no_tiers() {
        assert!(tiers(&[]).is_empty());
        assert!(tiers(&[listed("x", "", true, false)]).is_empty());
    }

    #[test]
    fn the_list_is_read_as_codex_sends_it() {
        let model = json!({ "id": "gpt-6-luna", "displayName": "GPT-6-Luna",
            "description": "Fast and affordable model for easier tasks.", "hidden": false,
            "isDefault": true, "supportedReasoningEfforts": [
                { "reasoningEffort": "low", "description": "…" },
                { "reasoningEffort": "medium", "description": "…" } ] });
        let listed = Listed::from_json(&model).unwrap();
        assert_eq!(listed.efforts, ["low", "medium"]);
        assert!(listed.is_default && !listed.hidden);
    }

    #[test]
    fn every_profile_has_a_posture_and_none_leaves_the_sandbox() {
        for profile in Profile::ALL {
            let posture = posture(profile);
            assert_ne!(posture.sandbox, "danger-full-access");
            assert_ne!(posture.approval, "never");
        }
        assert_eq!(posture(Profile::Plan).sandbox, "read-only");
        assert_eq!(mapping().len(), Profile::ALL.len());
    }

    #[test]
    fn the_version_is_the_last_word() {
        assert_eq!(parse_version("codex-cli 0.173.0\n").as_deref(), Some("0.173.0"));
        assert_eq!(parse_version("codex-cli"), None);
    }
}

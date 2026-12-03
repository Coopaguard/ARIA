//! Antigravity CLI (`agy`), Google's agent, driven over ACP.
//!
//! Every fact here was measured on `agy` 1.5.19 on 2026-11-28 and is written
//! down in `docs/cli/antigravity-cli.md`. The driving is [`super::acp`]; this
//! is what is particular to `agy`: its modes, its models, and its trusted
//! workspaces.
//!
//! # The trusted workspace
//!
//! In a folder listed in `trustedWorkspaces` of `agy`'s `settings.json`, file
//! writes are judged by an internal classifier and **never asked**. Shell
//! commands are asked either way. Delegated sessions run in
//! `~/.aria/subagents`, under the user's home, which is the folder `agy`
//! offers to trust at its first launch. So [`Antigravity::warnings`] says so,
//! once, at start. It never blocks, by the user's choice on 2026-11-28, and
//! ARIA does not edit that file.

use std::path::{Path, PathBuf};

use super::acp;
use crate::permissions::Profile;
use crate::providers::{
    AgentProvider, AgentSession, Availability, Capabilities, LaunchSpec, McpToolNaming,
    ModelChoice, ModelTier, NativeMode, ProfileSupport, ProviderEvent,
};

pub const ID: &str = "antigravity";

/// On `PATH` once `agy install` has run. `app/` resolves the installed binary
/// when ARIA started before that `PATH` reached it.
pub const DEFAULT_COMMAND: &str = "agy";

pub struct Antigravity {
    command: String,
    /// `agy`'s own `settings.json`, and the folder delegated sessions run in:
    /// both resolved by `app/`, read here for [`Self::warnings`].
    trust_check: Option<(PathBuf, PathBuf)>,
}

impl Default for Antigravity {
    fn default() -> Self {
        Self::new()
    }
}

impl Antigravity {
    pub fn new() -> Self {
        Self {
            command: DEFAULT_COMMAND.to_string(),
            trust_check: None,
        }
    }

    pub fn with_command(mut self, command: impl Into<String>) -> Self {
        self.command = command.into();
        self
    }

    /// Check at start whether `workdir` lies in a workspace `settings` trusts.
    pub fn with_trust_check(mut self, settings: PathBuf, workdir: PathBuf) -> Self {
        self.trust_check = Some((settings, workdir));
        self
    }

    /// How `agy` is driven over ACP; the voice post uses it too.
    pub fn engine(&self) -> acp::Engine {
        acp::Engine {
            label: "agy",
            command: self.command.clone(),
            args: vec!["acp".into()],
            mode: mode,
            env: Vec::new(),
            model: acp::ModelSetting::SetModel,
            preamble: None,
        }
    }
}

/// The `modeId` for a profile. The four `agy` offers, one each.
pub fn mode(profile: Profile) -> &'static str {
    match profile {
        Profile::Plan => "plan",
        Profile::Strict => "default",
        Profile::Normal => "accept-edits",
        Profile::Autonomous => "auto",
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
        row(Profile::Plan, crate::tr!(fr: "prépare un plan avant d'agir", en: "prepares a plan before acting")),
        row(
            Profile::Strict,
            crate::tr!(fr: "commandes, outils et écritures sont demandés, sauf les écritures dans un dossier de confiance d'Antigravity", en: "commands, tools and writes are asked, except writes in an Antigravity trusted folder"),
        ),
        row(
            Profile::Normal,
            crate::tr!(fr: "les écritures dans le dossier de travail passent ; les commandes sont demandées", en: "writes in the working folder pass; commands are asked"),
        ),
        row(
            Profile::Autonomous,
            crate::tr!(fr: "écritures et commandes sûres passent ; les actions irréversibles sont demandées", en: "writes and safe commands pass; irreversible actions are asked"),
        ),
    ]
}

/// The trusted workspace that covers `dir`, if one does.
///
/// Compared as Windows compares paths: case ignored, either slash. Pure, so it
/// is tested on any system.
pub fn trusted_over(settings: &str, dir: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(settings).ok()?;
    let normal = |path: &str| {
        path.replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    let dir = normal(dir);
    value
        .get("trustedWorkspaces")?
        .as_array()?
        .iter()
        .filter_map(serde_json::Value::as_str)
        .find(|trusted| {
            let trusted = normal(trusted);
            !trusted.is_empty() && (dir == trusted || dir.starts_with(&format!("{trusted}\\")))
        })
        .map(str::to_string)
}

/// The sentence shown under the orb.
pub fn trust_warning(trusted: &str) -> String {
    format!(
        "Antigravity fait confiance au dossier « {trusted} » : les tâches déléguées \
         y écrivent des fichiers sans demander d'autorisation. Retire-le des dossiers \
         de confiance d'Antigravity pour que ces écritures soient demandées."
    )
}

/// The trusted workspace over `workdir`, read from `agy`'s `settings.json`.
pub fn trusted_in(settings: &Path, workdir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(settings).ok()?;
    trusted_over(&text, &workdir.display().to_string())
}

fn check(settings: &Path, workdir: &Path) -> Option<String> {
    trusted_in(settings, workdir).map(|trusted| trust_warning(&trusted))
}

/// What the main agent on `agy` does without asking, said once at start.
///
/// Always said: `agy` cannot be limited to ARIA's tools (`agent::acp`). Its
/// writes are named only when the post's folder is a trusted workspace.
pub fn voice_warning(trusted: Option<&str>) -> String {
    let mut said = String::from(crate::tr!(fr: "Antigravity tient la conversation avec ses propres outils : il cherche sur le web et lit des fichiers sans demander", en: "Antigravity holds the conversation with its own tools: it searches the web and reads files without asking"));
    if let Some(trusted) = trusted {
        said.push_str(&crate::tr!(
            fr: format!(", et y écrit sans demander, car « {trusted} » est un dossier de confiance"),
            en: format!(", and writes there without asking, because « {trusted} » is a trusted folder"),
        ));
    }
    said.push_str(crate::tr!(fr: ". ARIA refuse ses autres demandes.", en: ". ARIA refuses its other requests."));
    said
}

#[async_trait::async_trait]
impl AgentProvider for Antigravity {
    fn id(&self) -> &'static str {
        ID
    }

    fn display_name(&self) -> &'static str {
        "Antigravity CLI"
    }

    fn profile_mapping(&self) -> Vec<ProfileSupport> {
        mapping()
    }

    /// Measured on 1.5.19: it asks over ACP, takes our servers per session,
    /// reads `AGENTS.md` in its working directory, and `session/load` resumes
    /// in a new process.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            relays_permissions: true,
            mcp_per_session: true,
            instructions_flag: false,
            discovers_instructions_in_cwd: true,
            resumes: true,
            naming: McpToolNaming::SingleUnderscore,
        }
    }

    /// Model and thinking level in one id, as `agy models` lists them and as
    /// `session/set_model` took them.
    fn models(&self) -> Vec<ModelChoice> {
        vec![
            ModelChoice {
                id: "gemini-3.8-flash-low".into(),
                display_name: "Gemini 3.8 Flash".into(),
                tier: ModelTier::Fast,
                note: crate::tr!(fr: "Le plus rapide, réflexion courte.", en: "The fastest, short thinking.").into(),
            },
            ModelChoice {
                id: "gemini-4-hydrogen-medium".into(),
                display_name: crate::tr!(fr: "Gemini 4 Hydrogen (moyen)", en: "Gemini 4 Hydrogen (medium)").into(),
                tier: ModelTier::Standard,
                note: crate::tr!(fr: "Le choix par défaut d'une tâche déléguée ordinaire.", en: "The default for an ordinary delegated task.").into(),
            },
            ModelChoice {
                id: "gemini-4-hydrogen-high".into(),
                display_name: crate::tr!(fr: "Gemini 4 Hydrogen (élevé)", en: "Gemini 4 Hydrogen (high)").into(),
                tier: ModelTier::Expert,
                note: crate::tr!(fr: "Pour du code et les analyses longues.", en: "For code and long analyses.").into(),
            },
        ]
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
                match super::claude_code::parse_version(&text) {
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

    fn warnings(&self) -> Vec<String> {
        self.trust_check
            .as_ref()
            .and_then(|(settings, workdir)| check(settings, workdir))
            .into_iter()
            .collect()
    }

    async fn launch(
        &self,
        spec: LaunchSpec,
    ) -> anyhow::Result<(
        Box<dyn AgentSession>,
        tokio::sync::mpsc::Receiver<ProviderEvent>,
    )> {
        acp::launch(&self.engine(), spec).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_has_a_mode_and_none_skips_the_permissions() {
        for profile in Profile::ALL {
            let name = mode(profile);
            assert!(["plan", "default", "accept-edits", "auto"].contains(&name), "{name}");
        }
        assert_eq!(mapping().len(), Profile::ALL.len());
    }

    /// The case measured: the home trusted, the sessions under it.
    #[test]
    fn a_trusted_home_covers_the_subagents_folder() {
        let settings = r#"{ "model": "x", "trustedWorkspaces": ["C:\\Users\\alice"] }"#;
        assert_eq!(
            trusted_over(settings, "C:\\Users\\alice\\.aria\\subagents").as_deref(),
            Some("C:\\Users\\alice")
        );
        // Windows ignores case and takes either slash.
        assert!(trusted_over(settings, "c:/users/ALICE/.aria/subagents").is_some());
        assert!(trusted_over(settings, "C:\\Users\\alice").is_some());
    }

    #[test]
    fn a_neighbour_with_the_same_prefix_is_not_covered() {
        let settings = r#"{ "trustedWorkspaces": ["C:\\Users\\alice"] }"#;
        assert!(trusted_over(settings, "C:\\Users\\alice2\\.aria\\subagents").is_none());
        assert!(trusted_over(r#"{ "trustedWorkspaces": [] }"#, "C:\\Users\\alice").is_none());
        assert!(trusted_over(r#"{}"#, "C:\\Users\\alice").is_none());
        assert!(trusted_over("pas du json", "C:\\Users\\alice").is_none());
    }

    #[test]
    fn the_warning_names_the_folder_and_what_to_do() {
        let said = trust_warning("C:\\Users\\alice");
        assert!(said.contains("C:\\Users\\alice"));
        assert!(said.contains("Retire"));
    }

    #[test]
    fn the_voice_warning_names_the_writes_only_when_they_are_unasked() {
        let plain = voice_warning(None);
        assert!(plain.contains("web") && !plain.contains("écrit"), "{plain}");
        let trusted = voice_warning(Some("C:\\Users\\alice"));
        assert!(trusted.contains("écrit") && trusted.contains("C:\\Users\\alice"), "{trusted}");
    }

    #[test]
    fn antigravity_spells_our_tools_with_one_underscore() {
        assert_eq!(
            Antigravity::new().capabilities().naming,
            McpToolNaming::SingleUnderscore
        );
    }

    /// A delegated session runs at `standard` at least, so the standard tier
    /// must exist on its own.
    #[test]
    fn each_tier_has_its_own_model() {
        let models = Antigravity::new().models();
        for tier in ModelTier::ALL {
            assert_eq!(crate::providers::model_for(&models, tier).unwrap().tier, tier);
        }
    }
}

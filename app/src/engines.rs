//! Which engine each post runs on, built from configuration.
//!
//! The core declares what exists — `aria_core::providers::engine::choices` —
//! and this is where an **id out of a hand-edited TOML file** becomes a running
//! provider. It belongs in `app/` for the same reason the memory root and the
//! two `AGENTS.md` do: the core receives what it is given and never goes
//! looking.
//!
//! # Why a typo costs a setting and never the assistant
//!
//! `aria.toml` is a file a person edits. An id that matches nothing is
//! therefore an ordinary occurrence, not an exceptional one, and the only
//! acceptable outcome is the default engine plus a line in the log saying what
//! was asked for and what was used. The alternative — no provider attached — is
//! an assistant that listens, answers, and silently cannot delegate anything,
//! which is the kind of failure that gets diagnosed an evening later.
//!
//! # Two posts, two selectors
//!
//! Asked for by the user on 2026-11-12: "l'agent principal sur quelle CLI,
//! quel moteur local, quelle API" and the same question again for delegation.
//! The two are separate settings because they are separate jobs — see
//! `crate::config::Delegation` — and only the delegation one reaches a trait
//! today. The voice post is driven by `aria_core::agent::session`, which speaks
//! Claude Code; its second engine was always going to be tier B, a local model
//! behind a sidecar, and that is an `EngineKind::Local` rather than another CLI.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aria_core::providers::antigravity::{self, Antigravity};
use aria_core::providers::claude_code::ClaudeCode;
use aria_core::providers::codex::{self, Codex};
use aria_core::providers::vibe::{self, Vibe};
use aria_core::providers::{
    AgentProvider, EngineChoice, ModelChoice, ModelTier, Post, engine, model_for,
};

use crate::config::Delegation;

/// Attach the delegation engine, and say at start what it warns about.
///
/// A warning goes under the orb and blocks nothing: the user's choice on
/// 2026-11-28, for Antigravity's trusted workspaces. Changing engine clears it.
pub fn attach(core: &aria_core::Core, settings: &Delegation, home: Option<&Path>) {
    let provider = delegation(settings, home);
    let warning = provider.warnings().into_iter().next();
    if let Some(said) = &warning {
        tracing::warn!(engine = provider.id(), "{said}");
    }
    core.set_fault(aria_core::events::Part::Delegation, warning);
    core.attach_provider(provider);
}

/// The provider for delegated sessions.
///
/// `home` is `~`, resolved by Tauri: Antigravity reads its own settings there
/// to see whether `~/.aria/subagents` is a trusted workspace.
pub fn delegation(settings: &Delegation, home: Option<&Path>) -> Arc<dyn AgentProvider> {
    let id = resolve(Post::Delegation, &settings.engine);
    match id.as_str() {
        #[cfg(debug_assertions)]
        aria_core::providers::echo::ID => Arc::new(aria_core::providers::echo::Echo),
        antigravity::ID => {
            let mut provider = Antigravity::new().with_command(agy_command(&settings.command));
            if let Some(home) = home {
                provider = provider.with_trust_check(
                    home.join(".gemini").join("antigravity-cli").join("settings.json"),
                    home.join(aria_core::agent::instructions::DIR)
                        .join(aria_core::agent::instructions::SUBAGENTS_DIR),
                );
            }
            Arc::new(provider)
        }
        codex::ID => Arc::new(Codex::new().with_command(codex_command(&settings.command))),
        vibe::ID => Arc::new(Vibe::new().with_command(vibe_command(&settings.command))),
        // Claude Code, and the arm every unknown id has already been folded
        // into by `resolve`.
        _ => Arc::new(ClaudeCode::new().with_command(claude_command(&settings.command))),
    }
}

/// At first start, the CLI this computer has.
///
/// Claude Code stays the default when it is there. Without it, both posts go to
/// Antigravity when `agy` is there (asked for by the user on 2026-11-28), else
/// to Codex, else to Vibe. The voice gets the engine's fastest model; Codex's
/// and Vibe's are detected at start, so their field is left empty. Returns whether anything changed.
pub async fn first_engine(config: &mut crate::config::Config) -> bool {
    let claude = ClaudeCode::new().with_command(claude_command(&config.agent.command));
    if claude.availability().await.can_launch() {
        return false;
    }
    let agy = Antigravity::new().with_command(agy_command(""));
    let (id, model) = if agy.availability().await.can_launch() {
        let model = aria_core::providers::fastest(&agy.models()).map(|model| model.id.clone());
        (antigravity::ID, model.unwrap_or_default())
    } else if Codex::new()
        .with_command(codex_command(""))
        .availability()
        .await
        .can_launch()
    {
        (codex::ID, String::new())
    } else if Vibe::new()
        .with_command(vibe_command(""))
        .availability()
        .await
        .can_launch()
    {
        (vibe::ID, String::new())
    } else {
        return false;
    };
    tracing::info!(engine = id, "Claude Code missing: chosen for both posts");
    config.agent.engine = id.into();
    config.agent.command.clear();
    config.agent.model = model;
    config.delegation.engine = id.into();
    config.delegation.command.clear();
    true
}

/// The `claude` binary: the command as set, unless it is empty or another
/// engine's left over (`agy`, `codex`, `vibe`).
pub fn claude_command(command: &str) -> String {
    let named_other = Path::new(command.trim())
        .file_stem()
        .is_some_and(|stem| {
            ["agy", "codex", "vibe", "vibe-acp"]
                .iter()
                .any(|other| stem.eq_ignore_ascii_case(other))
        });
    if command.trim().is_empty() || named_other {
        return aria_core::providers::claude_code::DEFAULT_COMMAND.to_string();
    }
    command.trim().to_string()
}

/// The `agy` binary.
///
/// `delegation.command` is one field for whichever engine is chosen, and it
/// says `claude` in every file written before Antigravity existed: anything
/// that is not an `agy` is ignored here. Then the installed binary, because
/// the installer adds its folder to `PATH` for the shells started after it,
/// and ARIA may have started before.
pub fn agy_command(command: &str) -> String {
    let path = Path::new(command.trim());
    let named_agy = path
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("agy"));
    // A path is the user's; a bare `agy` is a `PATH` lookup that fails in an
    // ARIA started before the installer, measured on 2026-11-28.
    if named_agy && path.parent().is_some_and(|dir| !dir.as_os_str().is_empty()) {
        return command.trim().to_string();
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|local| PathBuf::from(local).join("agy").join("bin").join("agy.exe"))
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| antigravity::DEFAULT_COMMAND.to_string())
}

/// The `codex` binary.
///
/// As for `agy`: anything that is not a `codex` is ignored, a path to one is
/// the user's, and a bare name prefers the installed program, which ARIA may
/// have started before its folder reached `PATH`.
pub fn codex_command(command: &str) -> String {
    let path = Path::new(command.trim());
    let named_codex = path
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("codex"));
    if named_codex && path.parent().is_some_and(|dir| !dir.as_os_str().is_empty()) {
        return command.trim().to_string();
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|local| {
            PathBuf::from(local)
                .join("Programs")
                .join("OpenAI")
                .join("Codex")
                .join("bin")
                .join("codex.exe")
        })
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| codex::DEFAULT_COMMAND.to_string())
}

/// The command of whichever post runs on Codex, for detecting its models.
pub fn codex_in_use(config: &crate::config::Config) -> Option<String> {
    if config.agent.engine == codex::ID {
        return Some(codex_command(&config.agent.command));
    }
    (config.delegation.engine == codex::ID).then(|| codex_command(&config.delegation.command))
}

/// The `vibe-acp` binary: Vibe's ACP entry point.
///
/// A `vibe` or `vibe-acp` path is the user's, and a `vibe` becomes the
/// `vibe-acp` beside it. Anything else is another engine's: the installed
/// one in `~/.local/bin`, where its installer puts it.
pub fn vibe_command(command: &str) -> String {
    let path = Path::new(command.trim());
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase());
    if let (Some(stem), Some(dir)) = (stem.as_deref(), path.parent())
        && !dir.as_os_str().is_empty()
    {
        match stem {
            "vibe-acp" => return command.trim().to_string(),
            "vibe" => return dir.join("vibe-acp.exe").display().to_string(),
            _ => {}
        }
    }
    std::env::var_os("USERPROFILE")
        .map(|home| PathBuf::from(home).join(".local").join("bin").join("vibe-acp.exe"))
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| vibe::DEFAULT_COMMAND.to_string())
}

/// The command of whichever post runs on Vibe, for detecting its models.
pub fn vibe_in_use(config: &crate::config::Config) -> Option<String> {
    if config.agent.engine == vibe::ID {
        return Some(vibe_command(&config.agent.command));
    }
    (config.delegation.engine == vibe::ID).then(|| vibe_command(&config.delegation.command))
}

/// Ask Codex and Vibe which models the account has, for the posts that run on
/// them, both at once.
///
/// `only_missing` skips an engine whose models are already known: what the
/// settings screen and a change of engine want. The start of the main agent
/// asks again, since the account may have changed plan.
pub async fn detect_models(
    config: &crate::config::Config,
    subagents: Option<PathBuf>,
    only_missing: bool,
) {
    let codex = codex_in_use(config).filter(|_| !only_missing || Codex::new().models().is_empty());
    let vibe = vibe_in_use(config).filter(|_| !only_missing || Vibe::new().models().is_empty());
    let codex = async {
        if let Some(command) = codex {
            codex::detect_models(&command).await;
        }
    };
    let vibe = async {
        if let (Some(command), Some(dir)) = (vibe, subagents) {
            vibe::detect_models(&command, &dir).await;
        }
    };
    tokio::join!(codex, vibe);
}

/// An id this build can honour, falling back to the first choice.
fn resolve(post: Post, asked: &str) -> String {
    if engine::is_known(post, asked) {
        return asked.to_string();
    }
    let fallback = engine::choices(post)
        .first()
        .map(|choice| choice.id.clone())
        .unwrap_or_else(|| aria_core::providers::claude_code::ID.to_string());
    if !asked.trim().is_empty() {
        tracing::warn!(
            asked = asked,
            using = %fallback,
            "unknown engine in the configuration"
        );
    }
    fallback
}

/// Both dropdowns and what is selected in each, for the settings screen.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Engines {
    pub voice: PostEngines,
    pub delegation: PostEngines,
    /// What the completion-API group offers, when the voice post is on it.
    ///
    /// Serialised whatever is selected, like the dropdowns themselves: the
    /// screen draws the group when the engine is `api`, and asking for a
    /// second round trip at that moment would make the group appear late.
    pub api: ApiChoices,
}

/// The providers and the wires the API post can be pointed at.
///
/// Declared by the core (`aria_core::agent::api`) and only passed on here, for
/// the reason decision 5 exists: a second table in the window is the table that
/// disagrees with the one that decides.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ApiChoices {
    pub presets: Vec<aria_core::agent::api::Preset>,
    /// Offered for a hand-typed address only — a preset declares its own.
    pub wires: Vec<WireChoice>,
    /// The id of the one preset whose address the user types.
    pub custom: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct WireChoice {
    pub wire: aria_core::agent::api::Wire,
    pub label: String,
}

impl Default for ApiChoices {
    fn default() -> Self {
        Self {
            presets: aria_core::agent::api::presets().to_vec(),
            wires: aria_core::agent::api::Wire::ALL
                .into_iter()
                .map(|wire| WireChoice {
                    wire,
                    label: wire.label().to_string(),
                })
                .collect(),
            custom: aria_core::agent::api::CUSTOM.id.to_string(),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct PostEngines {
    /// The id actually in use — resolved, so a typo in the file shows the
    /// engine that is running rather than the one that is not.
    pub selected: String,
    pub choices: Vec<EngineChoice>,
    /// The models that engine offers, cheapest first.
    ///
    /// Asked of the provider, never listed here. Serves the two jobs the user
    /// named on 2026-11-12: the dropdown for the voice post\x27s own model, and —
    /// through [`PostEngines::tiers`] — showing which model each tier a
    /// delegated session may ask for actually resolves to.
    pub models: Vec<ModelChoice>,
    /// What each tier resolves to on that engine, for the screen to show.
    ///
    /// Shown rather than left implicit: the voice agent chooses `rapide`,
    /// `standard` or `expert` on its own, and the user is entitled to see what
    /// those three words will actually run before one of them runs.
    pub tiers: Vec<ResolvedTier>,
    /// The CLIs of `choices` this computer cannot launch, by id.
    ///
    /// Shown greyed out rather than hidden, so the user learns they exist.
    /// Added on 2026-12-04: a machine with Codex alone was switched to the
    /// CLI mode, which picked the first entry — Claude Code, absent — and
    /// answered "cannot start claude". Empty until [`not_installed`] fills it.
    pub missing: Vec<String>,
}

/// The CLIs this computer cannot launch, by id.
///
/// Each is asked as it would be started: `command` is the post's own, which
/// only Claude Code still reads. Asked side by side, since each answer is a
/// program run with `--version`.
pub async fn not_installed(command: &str) -> Vec<String> {
    let claude = ClaudeCode::new().with_command(claude_command(command));
    let agy = Antigravity::new().with_command(agy_command(""));
    let codex = Codex::new().with_command(codex_command(""));
    let vibe = Vibe::new().with_command(vibe_command(""));
    let (claude, agy, codex, vibe) = tokio::join!(
        claude.availability(),
        agy.availability(),
        codex.availability(),
        vibe.availability(),
    );
    [
        (aria_core::providers::claude_code::ID, claude),
        (antigravity::ID, agy),
        (codex::ID, codex),
        (vibe::ID, vibe),
    ]
    .into_iter()
    .filter(|(_, availability)| !availability.can_launch())
    .map(|(id, _)| id.to_string())
    .collect()
}

/// One tier, and the model it lands on.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ResolvedTier {
    pub tier: ModelTier,
    /// The word the voice agent writes.
    pub word: String,
    /// `None` on an engine that declares no models: the session then runs on
    /// that engine\x27s own default, which every delegated session did until
    /// 2026-11-12.
    pub model: Option<ModelChoice>,
}

/// A provider built only to be asked what it offers.
///
/// Cheap — two strings — and it keeps the model list in the one place that
/// declares it. The alternative, a table in `app/` or in the window, is the
/// thing decision 5 exists against.
fn ask(post: Post, id: &str, command: &str) -> Vec<ModelChoice> {
    let _ = post;
    // A local model is its own and only model: the tiers are a delegation
    // matter, and the voice post's model dropdown has nothing to offer.
    if aria_core::agent::local::find(id).is_some() {
        return Vec::new();
    }
    // Nor does the API post, and for a reason rather than an omission: a
    // per-provider model catalogue is a fact about somebody else's product,
    // which this project references or re-measures and never restates from
    // memory — so the model is a field the user fills. See
    // `aria_core::agent::api::Preset`.
    if id == aria_core::agent::api::ID {
        return Vec::new();
    }
    match id {
        #[cfg(debug_assertions)]
        aria_core::providers::echo::ID => aria_core::providers::echo::Echo.models(),
        antigravity::ID => Antigravity::new().models(),
        // What was detected at start; empty before.
        codex::ID => Codex::new().models(),
        vibe::ID => Vibe::new().models(),
        _ => ClaudeCode::new()
            .with_command(command.to_string())
            .models(),
    }
}

fn post_engines(post: Post, id: &str, command: &str) -> PostEngines {
    let selected = resolve(post, id);
    let models = ask(post, &selected, command);
    // Only the tiers a delegated session can land on: never the fast one
    // (decision 126).
    let tiers = ModelTier::ALL
        .into_iter()
        .filter(|tier| *tier != ModelTier::Fast)
        .map(|tier| ResolvedTier {
            tier,
            word: tier.word().to_string(),
            model: model_for(&models, tier).cloned(),
        })
        .collect();
    PostEngines {
        selected,
        choices: engine::choices(post),
        models,
        tiers,
        missing: Vec::new(),
    }
}

pub fn listing(config: &crate::config::Config) -> Engines {
    Engines {
        voice: post_engines(
            Post::Voice,
            &config.agent.engine,
            &config.agent.command,
        ),
        delegation: post_engines(
            Post::Delegation,
            &config.delegation.engine,
            &config.delegation.command,
        ),
        api: ApiChoices::default(),
    }
}

/// The model the voice post should start on when nothing has been chosen.
///
/// The **fastest**, said in one line by the user on 2026-11-12. It holds the
/// conversation, answers every sentence and is never billed per token, so
/// fastest is the right answer there rather than a compromise.
pub fn default_voice_model(config: &crate::config::Config) -> Option<String> {
    let models = ask(
        Post::Voice,
        &resolve(Post::Voice, &config.agent.engine),
        &config.agent.command,
    );
    aria_core::providers::fastest(&models).map(|model| model.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_id_is_used_as_asked() {
        assert_eq!(
            resolve(Post::Delegation, aria_core::providers::claude_code::ID),
            aria_core::providers::claude_code::ID
        );
    }

    /// The whole point of this module: `aria.toml` is hand-edited, so an id
    /// that matches nothing is ordinary. It must cost the setting and never the
    /// assistant — an unattached provider is an ARIA that answers and silently
    /// cannot delegate.
    #[test]
    fn an_unknown_id_falls_back_rather_than_leaving_no_engine() {
        assert_eq!(
            resolve(Post::Delegation, "gemini-cli"),
            aria_core::providers::claude_code::ID
        );
        assert_eq!(
            resolve(Post::Voice, "n'importe quoi"),
            aria_core::providers::claude_code::ID
        );
    }

    /// An empty id is a fresh file, not a mistake, so it is not logged as one.
    /// And it lands on the same engine a fresh file is given.
    #[test]
    fn an_empty_id_is_the_default_and_not_a_complaint() {
        assert_eq!(resolve(Post::Voice, ""), crate::config::Agent::default().engine);
    }

    /// Epic 03's exit condition at the interface: a second engine is offered
    /// for delegation, in a debug build, without this module knowing anything
    /// about it beyond its id.
    #[test]
    fn the_second_engine_is_selectable_for_delegation_in_debug() {
        let listing = listing(&crate::config::Config::default());
        // The four CLIs, the two local models of epic 10, and the API.
        assert_eq!(listing.voice.choices.len(), 7);
        // The API post names no model: the catalogue is the provider's and we
        // do not restate it. The field is what there is.
        assert!(ask(Post::Voice, aria_core::agent::api::ID, "").is_empty());
        // And the providers reach the screen from the core, not from a table
        // of their own here.
        assert_eq!(listing.api.presets.len(), aria_core::agent::api::presets().len());
        assert_eq!(listing.api.wires.len(), 2);
        // The four CLIs, and the echo in debug.
        assert_eq!(
            listing.delegation.choices.len(),
            if cfg!(debug_assertions) { 5 } else { 4 }
        );
        // And what is selected is a real choice in both lists.
        for post in [&listing.voice, &listing.delegation] {
            assert!(
                post.choices.iter().any(|c| c.id == post.selected),
                "{post:?}"
            );
        }
    }

    /// A file written for Claude Code still says `claude`: Antigravity does not
    /// try to run it.
    #[test]
    fn antigravity_never_runs_the_claude_binary() {
        assert!(agy_command("claude").to_lowercase().contains("agy"));
        assert!(agy_command("").to_lowercase().contains("agy"));
        // A bare name finds the installed program when there is one.
        let bare = agy_command("agy");
        assert!(bare == "agy" || bare.to_lowercase().ends_with("agy.exe"), "{bare}");
        assert_eq!(agy_command("D:\\outils\\agy.exe"), "D:\\outils\\agy.exe");
    }

    /// Codex never runs another engine's binary, and finds its own.
    #[test]
    fn codex_never_runs_another_binary() {
        for other in ["claude", "agy", "", "C:\\bin\\agy.exe"] {
            assert!(codex_command(other).to_lowercase().contains("codex"), "{other}");
        }
        assert_eq!(codex_command("D:\\outils\\codex.exe"), "D:\\outils\\codex.exe");
    }

    /// Vibe runs its ACP entry point, never another engine's binary.
    #[test]
    fn vibe_runs_its_acp_entry_point() {
        for other in ["claude", "agy", "codex", ""] {
            assert!(vibe_command(other).to_lowercase().contains("vibe-acp"), "{other}");
        }
        assert_eq!(vibe_command("D:\\outils\\vibe-acp.exe"), "D:\\outils\\vibe-acp.exe");
        assert_eq!(vibe_command("D:\\outils\\vibe.exe"), "D:\\outils\\vibe-acp.exe");
        assert_eq!(claude_command("vibe-acp"), "claude");
    }

    /// And back: an `agy` or a `codex` left in the field never runs as Claude Code.
    #[test]
    fn claude_code_never_runs_the_agy_binary() {
        assert_eq!(claude_command("agy"), "claude");
        assert_eq!(claude_command("codex"), "claude");
        assert_eq!(claude_command("C:\\x\\codex.exe"), "claude");
        assert_eq!(claude_command("C:\\bin\\agy.exe"), "claude");
        assert_eq!(claude_command(""), "claude");
        assert_eq!(claude_command("D:\\outils\\claude.exe"), "D:\\outils\\claude.exe");
    }

    /// The two posts keep their own binary. One field for both would make
    /// choosing an engine for one silently repoint the other.
    #[test]
    fn each_post_carries_its_own_binary() {
        let config = crate::config::Config::default();
        assert!(!config.agent.command.is_empty());
        assert!(!config.delegation.command.is_empty());
    }
}

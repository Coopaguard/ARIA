//! Who holds the main agent, and why it can be replaced.
//!
//! The pilot was managed directly in Tauri's state until 2026-11-13, which was
//! enough while it was started once and never touched again. Reopening a
//! conversation changed that, and for a reason worth stating plainly:
//!
//! **The CLI keeps its own history for the life of its process.** So a thread
//! replayed into the session that has just been holding another one leaves
//! *both* in its context, and the agent can then answer a question from the
//! conversation the user walked away from — confidently, because from where it
//! sits the two are one conversation. Switching threads therefore means a new
//! process, not a new message.
//!
//! Dropping a [`Pilot`] is exactly that: it aborts its tasks and kills the
//! subprocess with the [`Speaker`](aria_core::agent::session::Speaker). The
//! design already did the work; what was missing was somewhere to put the
//! replacement, which is what [`Running`] is.

use std::sync::{Arc, Mutex};

use aria_core::Core;
use aria_core::agent::local::{LocalConfig, LocalModel};
use aria_core::agent::pilot::{Pilot, agent_fault};
use aria_core::audio::{Ear, Load};
use aria_core::events::Part;
use aria_core::providers::AgentProvider;
use aria_core::providers::antigravity::{self, Antigravity};
use aria_core::providers::codex::{self, Codex};
use aria_core::providers::vibe::{self, Vibe};
use tauri::{AppHandle, Manager};

/// The main agent, when there is one.
///
/// `None` before it has started, and after a start that failed — which is not
/// an error state: without a CLI, ARIA still listens, still shows its windows
/// and still runs sessions launched by hand. It just does not answer.
#[derive(Default)]
pub struct Running {
    pilot: Mutex<Option<Pilot>>,
    /// The skills line, and which engine it was read from.
    ///
    /// Kept because reading it costs seconds — `claude mcp list` health-checks
    /// every server — and a change of thread restarts the post: the user would
    /// pay that wait on every conversation they reopen. Keyed on the engine,
    /// because the delegated engine can be swapped in settings and the next
    /// start must then read the new one's connectors.
    skills: Mutex<Option<(&'static str, Option<String>)>>,
}

impl Running {
    /// Put a new agent in, and drop whatever was there.
    ///
    /// The old pilot is dropped **outside** the lock: dropping it kills a
    /// subprocess, and doing that while holding a mutex every IPC command may
    /// want is how a window freezes for no visible reason.
    fn replace(&self, pilot: Option<Pilot>) {
        let previous = std::mem::replace(&mut *self.pilot.lock().unwrap(), pilot);
        drop(previous);
    }
}

/// Longest the connectors are waited for before the post starts without them.
///
/// Measured on 2026-11-13 at a few seconds for five servers. Past this, a
/// server that hangs its health check would be holding the voice hostage.
const CONNECTORS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// What the delegated sessions can reach, as one line of the voice prompt.
///
/// Decision 117. Asked of the **delegated** engine, because that is who will
/// do the work; `None` when there is no engine, nothing connected, or no answer
/// in time — each of which costs a line, never the post.
async fn skills_line(app: &AppHandle, core: &Core) -> Option<String> {
    let provider = core.provider()?;
    let running = app.state::<Running>();
    if let Some((id, line)) = running.skills.lock().unwrap().as_ref()
        && *id == provider.id()
    {
        return line.clone();
    }
    let line = match tokio::time::timeout(CONNECTORS_TIMEOUT, provider.connectors()).await {
        Ok(connectors) => aria_core::agent::skills::prompt_line(&connectors),
        Err(_) => {
            tracing::warn!("connectors: no answer in {CONNECTORS_TIMEOUT:?}, the agent starts without");
            // Not cached: a slow start is worth retrying at the next one.
            return None;
        }
    };
    match &line {
        Some(line) => tracing::info!("delegated skills: {line}"),
        None => tracing::info!("no connector reachable: the agent will not be told of any"),
    }
    *running.skills.lock().unwrap() = Some((provider.id(), line.clone()));
    line
}

/// Start the agent and hand it to [`Running`].
///
/// Never fatal. The settings are read here rather than passed in, so a restart
/// picks up an engine or a model changed in the meantime without a second path
/// through which they could disagree.
pub async fn start(app: AppHandle, core: Arc<Core>) {
    // A CLI shows the loader too (asked for on 2026-12-02): detecting its
    // models and starting it take seconds after a change of engine. A local
    // model runs the loader itself, through its download and warm-up.
    let engine = app.state::<Mutex<crate::config::Config>>().lock().unwrap().agent.engine.clone();
    let cli = aria_core::agent::local::find(&engine).is_none();
    if cli {
        core.begin_load(Load::Agent);
    }
    start_engine(app, Arc::clone(&core)).await;
    if cli {
        core.finished_load(Load::Agent);
    }
}

async fn start_engine(app: AppHandle, core: Arc<Core>) {
    // Codex's and Vibe's models depend on the account: asked before one is
    // chosen, for either post.
    let settings = app.state::<Mutex<crate::config::Config>>().lock().unwrap().clone();
    crate::engines::detect_models(&settings, core.home().subagents_dir, false).await;
    let (agent, model) = {
        let settings = app.state::<Mutex<crate::config::Config>>();
        let settings = settings.lock().unwrap();
        let agent = settings.agent.clone();
        // An empty model field is not a mistake, it is "choose for me" — and
        // the answer is the fastest the engine offers. The voice post answers
        // every sentence and is never billed per token, so fastest is right
        // there rather than a compromise.
        let model = if agent.model.trim().is_empty() {
            crate::engines::default_voice_model(&settings).unwrap_or_default()
        } else {
            agent.model.clone()
        };
        (agent, model)
    };

    // The last start's failure goes as this one begins: a log of 2026-12-04
    // kept "cannot start claude" on screen for the rest of the day, after the
    // engine had gone back to Gemma — which was then loading, not failing.
    core.set_fault(Part::Agent, None);
    // Said to the voice thread first, so it starts swapping Parakeet in or out
    // while the agent loads — the two waits overlap instead of adding up.
    core.set_ear(ear_for(&agent.engine));
    // Antigravity's warning is its own; any other engine clears it.
    core.set_fault(Part::Main, None);
    let skills = skills_line(&app, &core).await;

    if let Some(local) = aria_core::agent::local::find(&agent.engine) {
        start_local(app, core, local, agent, skills).await;
        return;
    }
    if agent.engine == antigravity::ID {
        start_antigravity(app, core, agent, model, skills).await;
        return;
    }
    if agent.engine == codex::ID {
        start_codex(app, core, agent, model, skills).await;
        return;
    }
    if agent.engine == vibe::ID {
        start_vibe(app, core, agent, model, skills).await;
        return;
    }
    if agent.engine == aria_core::agent::api::ID {
        start_api(app, core, agent, model, skills).await;
        return;
    }

    let command = crate::engines::claude_command(&agent.command);
    let mut config = aria_core::agent::pilot::config_with(&core, &command, &model, &agent.persona);
    config.skills = skills;
    let started = Pilot::start(Arc::clone(&core), config).await;
    installed(&app, &core, started, "main agent unavailable");
}

/// The main agent on Antigravity CLI, over ACP.
///
/// Its warning goes under the orb once it is up, and blocks nothing: the
/// user's choice on 2026-11-28. See `aria_core::agent::acp` for what `agy`
/// keeps and what ARIA refuses.
async fn start_antigravity(
    app: AppHandle,
    core: Arc<Core>,
    agent: crate::config::Agent,
    model: String,
    skills: Option<String>,
) {
    // Claude Haiku is the shipped default of this field, and `agy` would fall
    // back to its slowest model on it. A model chosen by hand stays.
    let model = if model == aria_core::agent::session::MODEL {
        Antigravity::new().models().first().map(|m| m.id.clone()).unwrap_or_default()
    } else {
        model
    };
    let command = crate::engines::agy_command(&agent.command);
    let mut config = aria_core::agent::acp::config(&core, &command, &model, &agent.persona);
    config.skills = skills;
    let trusted = app.path().home_dir().ok().and_then(|home| {
        antigravity::trusted_in(
            &home.join(".gemini").join("antigravity-cli").join("settings.json"),
            &config.cwd,
        )
    });
    let started = Pilot::start_acp(Arc::clone(&core), config).await;
    if started.is_ok() {
        let said = antigravity::voice_warning(trusted.as_deref());
        tracing::warn!("{said}");
        core.set_fault(Part::Main, Some(said));
    }
    installed(&app, &core, started, "Antigravity main agent unavailable");
}

/// The main agent on Codex CLI, through its app server.
///
/// On the fastest model detected for this account, unless one was chosen by
/// hand. See `aria_core::agent::codex` for what Codex keeps and what ARIA
/// refuses.
async fn start_codex(
    app: AppHandle,
    core: Arc<Core>,
    agent: crate::config::Agent,
    model: String,
    skills: Option<String>,
) {
    let model = voice_model(&model, &Codex::new().models(), CODEX_FOREIGN);
    let command = crate::engines::codex_command(&agent.command);
    let mut config = aria_core::agent::codex::config(&core, &command, &model, &agent.persona);
    config.skills = skills;
    let started = Pilot::start_codex(Arc::clone(&core), config).await;
    installed(&app, &core, started, "Codex main agent unavailable");
}

/// The main agent on Mistral Vibe, over ACP.
///
/// On the fastest model detected for this account, unless one was chosen by
/// hand. Its warning goes under the orb, as Antigravity's: see
/// `aria_core::agent::vibe`.
async fn start_vibe(
    app: AppHandle,
    core: Arc<Core>,
    agent: crate::config::Agent,
    model: String,
    skills: Option<String>,
) {
    let model = voice_model(&model, &Vibe::new().models(), VIBE_FOREIGN);
    let command = crate::engines::vibe_command(&agent.command);
    let mut config = aria_core::agent::vibe::config(&core, &command, &model, &agent.persona);
    config.skills = skills;
    let started = Pilot::start_vibe(Arc::clone(&core), config).await;
    if started.is_ok() {
        let said = aria_core::agent::vibe::voice_warning();
        tracing::warn!("{said}");
        core.set_fault(Part::Main, Some(said));
    }
    installed(&app, &core, started, "Vibe main agent unavailable");
}

/// The main agent on a completion API — `aria_core::agent::api`.
///
/// The key is read **here**, from the system store, and goes nowhere but into
/// the config this function builds: the core never looks for a keyring, and
/// `app/` never writes a key to a file.
///
/// No fallback to a CLI, unlike a local model that will not load. The two
/// failures are not alike: a missing `llama-server` or a download cut short is
/// the machine's, and the user did not ask for it, whereas a key that is not
/// there or an address that is wrong is this engine's own setting — falling
/// back would hide the one thing they have to fix, in a screen they chose it
/// in. The window says what is missing instead.
async fn start_api(
    app: AppHandle,
    core: Arc<Core>,
    agent: crate::config::Agent,
    model: String,
    skills: Option<String>,
) {
    let api = &agent.api;
    let preset = api.preset();
    // Claude Haiku is this field's shipped default and the Anthropic preset's
    // answer too, so it stands; on a provider that names no model of its own
    // the field is what there is, and an empty one is said rather than guessed
    // at (`ApiConfig::problem`).
    let model = api_model(model.trim(), preset);
    let config = aria_core::agent::api::ApiConfig {
        base_url: api.base_url(),
        wire: api.wire(),
        model,
        key: core.api_key().unwrap_or_default(),
        persona: agent.persona.clone(),
        skills,
        instructions_file: core.home().main,
    };
    let started = aria_core::agent::pilot::Pilot::start_api(Arc::clone(&core), config).await;
    installed(&app, &core, started, "API main agent unavailable");
}

/// The model the API post runs, from the one field every engine shares.
///
/// `agent.model` says `claude-haiku-5-5` in every file written before this
/// engine existed — it is that field's shipped default — which is also the
/// Anthropic preset's own answer, so there it stands. On any other provider it
/// is another engine's leftover, and it is **cleared** rather than sent: a
/// provider answering 404 about a model nobody chose is a worse message than
/// « aucun modèle nommé », which says what to do and where.
/// Only that one case is touched. A model whose name we do not recognise is
/// the user's business on either wire — a proxy may serve anything under any
/// name, and second-guessing it would be the abstraction costing them a post
/// that would have worked.
fn api_model(set: &str, preset: aria_core::agent::api::Preset) -> String {
    let leftover = preset.wire == aria_core::agent::api::Wire::OpenAi
        && set.to_lowercase().starts_with("claude");
    if set.is_empty() || leftover {
        return preset.model.to_string();
    }
    set.to_string()
}

/// Families another engine may have left in the model field.
const CODEX_FOREIGN: &[&str] = &["claude", "gemini", "zai", "mistral", "deepseek"];
const VIBE_FOREIGN: &[&str] = &["claude", "gemini", "gpt"];

/// The model the voice post runs on Codex or Vibe.
///
/// The field keeps what another engine left in it (Claude Haiku is its shipped
/// default): a model of another family is replaced by the fastest detected. A
/// model of this engine set by hand stays.
fn voice_model(
    set: &str,
    detected: &[aria_core::providers::ModelChoice],
    foreign: &[&str],
) -> String {
    let foreign = foreign
        .iter()
        .any(|family| set.trim().to_lowercase().starts_with(family));
    if set.trim().is_empty() || foreign {
        aria_core::providers::fastest(detected)
            .map(|m| m.id.clone())
            .unwrap_or_default()
    } else {
        set.trim().to_string()
    }
}

/// Hand a started agent to [`Running`], or say on screen why there is none.
fn installed(app: &AppHandle, core: &Core, started: anyhow::Result<Pilot>, failed: &str) {
    match started {
        Ok(pilot) => {
            core.set_fault(Part::Agent, None);
            app.state::<Running>().replace(Some(pilot));
        }
        Err(e) => {
            tracing::error!("{failed}: {e:#}");
            core.set_fault(Part::Agent, Some(agent_fault(&format!("{e:#}"))));
            app.state::<Running>().replace(None);
        }
    }
}

/// What the ear must hand over to the engine named in the settings.
///
/// Read at start-up as well, **before** the voice thread starts, so a launch on
/// a local model never loads Parakeet only to drop it a second later.
pub fn ear_for(engine: &str) -> Ear {
    if aria_core::agent::local::find(engine).is_some() {
        Ear::Audio
    } else {
        Ear::Transcript
    }
}

/// The local models whose start is under way.
static LOADING: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Held for as long as a local model loads; releases it when dropped.
struct Loading(&'static str);

impl Loading {
    /// `None` when this same model is already loading.
    fn begin(model: &'static str) -> Option<Self> {
        let mut loading = LOADING.lock().unwrap_or_else(|p| p.into_inner());
        if loading.contains(&model) {
            return None;
        }
        loading.push(model);
        Some(Self(model))
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        LOADING
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|model| *model != self.0);
    }
}

/// A local model that hears, as the main agent — epic 10.
///
/// Under [`Load::Agent`] from first to last, and that is the user's rule for
/// this epic, stated on 2026-11-18: **no lazy loading**. The bar covers the
/// download if the files are missing, `llama-server` reading the model, and the
/// warm-up request. When it ends, the model answers at full speed.
async fn start_local(
    app: AppHandle,
    core: Arc<Core>,
    model: LocalModel,
    agent: crate::config::Agent,
    skills: Option<String>,
) {
    // A second start of the same model while the first still loads — a
    // "Retry", a reopened conversation — would download it again beside the
    // first and start a second `llama-server` on the same port. It leaves the
    // work to the first, which installs its pilot if the model is still
    // wanted when it is done.
    let Some(loading) = Loading::begin(model.id) else {
        tracing::info!(model = model.display_name, "local model already loading: left to that start");
        return;
    };
    core.begin_load(Load::Agent);
    let started = std::time::Instant::now();
    let gpu = app.state::<Mutex<crate::config::Config>>().lock().unwrap().gpu;
    let loaded = load_local(Arc::clone(&core), model, &agent, gpu, skills).await;
    // The engine may have been changed again while this one loaded — a
    // download is minutes. A pilot for an engine nobody wants any more is
    // dropped here rather than installed over the newer choice.
    let still_wanted = app
        .state::<Mutex<crate::config::Config>>()
        .lock()
        .unwrap()
        .agent
        .engine
        == model.id;
    match loaded {
        Ok(_) if !still_wanted => {
            tracing::info!(
                model = model.display_name,
                "local model loaded, but the engine changed meanwhile: dropped"
            );
        }
        Ok(pilot) => {
            tracing::info!(
                model = model.display_name,
                ms = started.elapsed().as_millis(),
                "local model loaded and warm"
            );
            core.set_fault(Part::Agent, None);
            app.state::<Running>().replace(Some(pilot));
        }
        Err(e) if still_wanted => {
            core.finished_load(Load::Agent);
            // Free for a retry while the backup starts.
            drop(loading);
            fall_back_to_cli(app, core, model, agent, e).await;
            return;
        }
        Err(e) => tracing::error!("local main agent unavailable: {e:#}"),
    }
    core.finished_load(Load::Agent);
}

/// The backup: the delegated engine's CLI, when the local model would not load.
///
/// The user's rule since Gemma became the default on 2026-11-18 — the CLI is
/// the backup. A missing `llama-server`, a download cut short, a GPU without
/// the memory: each would otherwise leave an ARIA that hears and never
/// answers. **The setting is left alone**: the next start tries the local
/// model again, so a fixed cause needs no trip to the settings screen.
///
/// **Which CLI: the one the tasks are delegated to**, Claude Code by default.
/// It was always Claude Code until 2026-12-04, when a machine with Codex alone
/// fell back to a program it did not have.
///
/// The ear goes back to a transcript, so Parakeet reloads under its own bar
/// while the CLI starts.
async fn fall_back_to_cli(
    app: AppHandle,
    core: Arc<Core>,
    model: LocalModel,
    agent: crate::config::Agent,
    error: anyhow::Error,
) {
    let engine = core
        .provider()
        .map_or(aria_core::providers::claude_code::ID, |p| p.id());
    tracing::error!(
        model = model.display_name,
        engine,
        "local model unavailable, the delegated engine takes over: {error:#}"
    );
    core.set_ear(Ear::Transcript);
    // The local model's command and model fields mean nothing to another CLI:
    // each picks its own fastest, as on a fresh install.
    let other = crate::config::Agent {
        command: String::new(),
        ..agent.clone()
    };
    if engine == codex::ID {
        let skills = skills_line(&app, &core).await;
        return start_codex(app, core, other, String::new(), skills).await;
    }
    if engine == vibe::ID {
        let skills = skills_line(&app, &core).await;
        return start_vibe(app, core, other, String::new(), skills).await;
    }
    if engine == antigravity::ID {
        let skills = skills_line(&app, &core).await;
        return start_antigravity(app, core, other, String::new(), skills).await;
    }
    let model_id = if agent.model.trim().is_empty() {
        let mut cli = app.state::<Mutex<crate::config::Config>>().lock().unwrap().clone();
        cli.agent.engine = aria_core::providers::claude_code::ID.into();
        crate::engines::default_voice_model(&cli).unwrap_or_default()
    } else {
        agent.model.clone()
    };
    let command = crate::engines::claude_command(&agent.command);
    let mut config =
        aria_core::agent::pilot::config_with(&core, &command, &model_id, &agent.persona);
    config.skills = skills_line(&app, &core).await;
    let started = Pilot::start(Arc::clone(&core), config).await;
    installed(&app, &core, started, "Claude Code fallback unavailable too");
}

async fn load_local(
    core: Arc<Core>,
    model: LocalModel,
    agent: &crate::config::Agent,
    gpu: bool,
    skills: Option<String>,
) -> anyhow::Result<Pilot> {
    // Blocking — `hf-hub`'s client is synchronous, and five gigabytes take
    // minutes the first time. A file already in the Hugging Face cache, where
    // the POC put both models, is linked rather than fetched again.
    let files = tokio::task::spawn_blocking(move || {
        let files = aria_voice::models::brain(
            model.repo,
            model.dir,
            [model.model_file, model.mmproj_file],
        );
        aria_voice::models::ensure_weights(files.clone(), |weight, index, total| {
            tracing::info!(
                "local model missing {index}/{total}: {} from {}",
                weight.remote,
                weight.repo
            );
        })?;
        anyhow::Ok(files)
    })
    .await??;

    let server = aria_core::agent::local::sidecar::find(&agent.local.server).ok_or_else(|| {
        anyhow::anyhow!(
            "llama-server introuvable — `winget install ggml.llamacpp`, ou son chemin dans \
             les réglages (agent.local.server)"
        )
    })?;
    // Beside ARIA's own log, in `~/.aria/logs` (see `crate::logs`). Not swept
    // by its seven days: `llama-server` rewrites this one file on each start.
    let logs = crate::logs::dir().unwrap_or_else(|| aria_voice::local_root().join("logs"));
    let _ = std::fs::create_dir_all(&logs);

    let config = LocalConfig {
        model,
        model_path: files[0].local.clone(),
        mmproj_path: files[1].local.clone(),
        server,
        port: aria_core::agent::local::PORT,
        extra_args: agent.local.server_args(gpu),
        persona: agent.persona.clone(),
        skills,
        instructions_file: core.home().main,
        transcribe_after: !agent.local.no_transcript,
        log_file: Some(logs.join("llama-server.log")),
    };
    Pilot::start_local(core, config).await
}

/// Stop the agent, then start a fresh one.
///
/// What reopening a conversation does. The old one goes first and on purpose:
/// two live sessions would both be attached to the core for as long as the
/// second took to warm up, and `Core::attach_conversation` holds exactly one —
/// so a `delegate_task` arriving in that window would land in whichever had
/// attached last, which is not a thing to leave to timing.
pub async fn restart(app: AppHandle, core: Arc<Core>) {
    app.state::<Running>().replace(None);
    start(app, core).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use aria_core::providers::{ModelChoice, ModelTier};

    fn detected() -> Vec<ModelChoice> {
        ["gpt-6-luna:low", "gpt-6-luna:medium"]
            .into_iter()
            .zip([ModelTier::Fast, ModelTier::Standard])
            .map(|(id, tier)| ModelChoice {
                id: id.into(),
                display_name: id.into(),
                tier,
                note: String::new(),
            })
            .collect()
    }

    /// The shipped Haiku stands on the Anthropic preset and is cleared on the
    /// others; anything else the user typed is left alone on both wires.
    #[test]
    fn the_api_post_keeps_a_model_it_can_use_and_clears_another_engines() {
        use aria_core::agent::api;

        let shipped = aria_core::agent::session::MODEL;
        assert_eq!(api_model(shipped, api::ANTHROPIC), shipped);
        // On an OpenAI-compatible provider the same value is a leftover. Empty
        // means « aucun modèle nommé », which says what to do.
        assert_eq!(api_model(shipped, api::OPENAI), "");
        assert_eq!(api_model("", api::OPENAI), "");
        assert_eq!(api_model("", api::ANTHROPIC), shipped);
        // Named by hand: left alone, on either wire. A proxy may serve
        // anything under any name.
        assert_eq!(api_model("gpt-x-mini", api::OPENAI), "gpt-x-mini");
        assert_eq!(api_model("mistral-small-latest", api::MISTRAL), "mistral-small-latest");
        assert_eq!(api_model("llama-3.3-70b", api::ANTHROPIC), "llama-3.3-70b");
    }

    /// Another engine's model is replaced; a Codex one chosen by hand stays.
    #[test]
    fn the_codex_voice_runs_on_the_fastest_unless_chosen() {
        let fastest = "gpt-6-luna:low";
        assert_eq!(voice_model(aria_core::agent::session::MODEL, &detected(), CODEX_FOREIGN), fastest);
        assert_eq!(voice_model("gemini-3.8-flash-low", &detected(), CODEX_FOREIGN), fastest);
        assert_eq!(voice_model("", &detected(), CODEX_FOREIGN), fastest);
        assert_eq!(voice_model("gpt-5.6-luna", &detected(), CODEX_FOREIGN), "gpt-5.6-luna");
        // A Vibe model left over is foreign to Codex, and the reverse.
        assert_eq!(voice_model("zai-glm-5-3-flash-vibe-free:low", &detected(), CODEX_FOREIGN), fastest);
        assert_eq!(voice_model("gpt-6-luna:low", &[], VIBE_FOREIGN), "");
        // Nothing detected: the engine's own default.
        assert_eq!(voice_model("", &[], CODEX_FOREIGN), "");
    }
}

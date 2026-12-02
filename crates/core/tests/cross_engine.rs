//! One engine holds the conversation, the other does the work, both ways round:
//! Antigravity delegating to Claude Code, then Claude Code on Haiku delegating
//! to Antigravity; the same with Codex and with Mistral Vibe (2026-12-02). Each test checks that the voice post called
//! `delegate_task`, that the session came back with a result, and that the
//! result was said.
//!
//! `#[ignore]`: both CLIs run for real and **spend subscription quota**. Asked
//! for by the user on 2026-11-28, « à désactiver ultérieurement ».
//!
//! ```powershell
//! cargo test -p aria-core --test cross_engine -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `--test-threads=1`: each test binds the real event port.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aria_core::Core;
use aria_core::agent::marks::Mark;
use aria_core::agent::pilot::{self, Pilot};
use aria_core::agent::session;
use aria_core::events::Event;
use aria_core::permissions::{Channel, Decision};
use aria_core::providers::AgentProvider;
use aria_core::providers::antigravity::{self, Antigravity};
use aria_core::providers::claude_code::ClaudeCode;
use aria_core::providers::codex::{self, Codex};
use aria_core::providers::vibe::{self, Vibe};
use aria_core::transport::{self, SessionToken};

const DEADLINE: Duration = Duration::from_secs(300);

fn agy() -> String {
    std::env::var_os("LOCALAPPDATA")
        .map(|local| PathBuf::from(local).join("agy").join("bin").join("agy.exe"))
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| antigravity::DEFAULT_COMMAND.into())
}

fn codex_command() -> String {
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
        .unwrap_or_else(|| codex::DEFAULT_COMMAND.into())
}

fn vibe_command() -> String {
    std::env::var_os("USERPROFILE")
        .map(|home| PathBuf::from(home).join(".local").join("bin").join("vibe-acp.exe"))
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| vibe::DEFAULT_COMMAND.into())
}

/// Where Vibe's throwaway session opens to list the models.
fn detect_dir() -> PathBuf {
    std::env::temp_dir().join("aria-vibe-detect")
}

/// A question the voice post cannot answer itself: the answer is in a file,
/// and reading one is a delegated session's job.
fn question() -> String {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("Cargo.toml");
    let manifest = std::fs::canonicalize(&manifest).unwrap_or(manifest);
    format!(
        "Combien de membres compte le workspace déclaré dans le fichier {} ? \
         Réponds juste par le nombre et leurs noms.",
        manifest.display().to_string().trim_start_matches(r"\\?\")
    )
}

/// A core with `delegation` attached and the event port served, as in the
/// application.
async fn core_delegating_to(delegation: Arc<dyn AgentProvider>) -> Arc<Core> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,aria_core=info".into()),
        )
        .try_init();

    assert!(
        delegation.availability().await.can_launch(),
        "{} n'est pas lançable",
        delegation.id()
    );
    let core = Core::new();
    core.attach_provider(delegation);

    let listener =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, transport::EVENTS_PORT))
            .unwrap_or_else(|e| {
                panic!(
                    "le port {} est pris : ARIA tourne déjà. Ferme-la puis rejoue. ({e})",
                    transport::EVENTS_PORT
                )
            });
    let served = Arc::clone(&core);
    tokio::spawn(async move {
        let _ = transport::serve_events_on(listener, served, SessionToken::new()).await;
    });
    core
}

/// What came back from one exchange.
#[derive(Debug, Default)]
struct Exchange {
    delegated: bool,
    result: String,
    spoken: String,
}

/// Ask, then wait for the delegation, its result, and the result said.
async fn exchange(core: &Arc<Core>, pilot: Pilot) -> Exchange {
    let mut marks = core.marks();
    let mut events = core.broker().subscribe();
    let fillers: Vec<&str> = aria_core::agent::filler::phrases().to_vec();
    let mut got = Exchange::default();

    let asked = Instant::now();
    core.heard_turn(&question());
    let deadline = tokio::time::Instant::now() + DEADLINE;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                println!("  ⚠ délai de {DEADLINE:?} dépassé");
                break;
            }
            marked = marks.recv() => {
                let Ok(marked) = marked else { continue };
                match marked.mark {
                    Mark::ToolCalled { name } if name.ends_with("delegate_task") => {
                        println!("  délégation après {} ms ({name})", asked.elapsed().as_millis());
                        got.delegated = true;
                    }
                    // The turn ended and nothing was delegated: nothing will
                    // come back.
                    Mark::TurnFinished { aloud: true, text } if !got.delegated => {
                        println!("  ⚠ tour fini sans délégation : « {text} »");
                        break;
                    }
                    _ => {}
                }
            }
            event = events.recv() => {
                let Ok(envelope) = event else { continue };
                match envelope.event {
                    Event::TaskDone { summary, .. } => {
                        println!("  résultat après {} ms : « {summary} »", asked.elapsed().as_millis());
                        got.result = summary;
                    }
                    Event::TaskError { message, .. } => {
                        println!("  ⚠ session déléguée en échec : {message}");
                        break;
                    }
                    Event::Spoken { text }
                        if !got.result.is_empty() && !fillers.contains(&text.as_str()) =>
                    {
                        println!("  dit après {} ms : « {text} »", asked.elapsed().as_millis());
                        got.spoken = text;
                        break;
                    }
                    // No one is at the window: a session that asks would wait
                    // for ever, so the test says yes.
                    Event::PermissionRequest { request } => {
                        println!("  autorisation accordée d'office : {}", request.tool);
                        let _ = core.answer_permission(request.id, Decision::Allow, Channel::Window);
                    }
                    _ => {}
                }
            }
        }
    }
    drop(pilot);
    got
}

fn assert_came_back(got: &Exchange) {
    assert!(got.delegated, "le poste vocal n'a pas délégué : {got:?}");
    assert!(!got.result.trim().is_empty(), "aucun résultat remonté : {got:?}");
    assert!(!got.spoken.trim().is_empty(), "le résultat n'a pas été dit : {got:?}");
}

#[tokio::test]
#[ignore = "consomme du quota : Antigravity et Claude Code tournent pour de vrai"]
async fn antigravity_speaks_and_claude_code_does_the_work() {
    let core = core_delegating_to(Arc::new(ClaudeCode::new())).await;
    let config = aria_core::agent::acp::config(&core, &agy(), "gemini-3.8-flash-low", "");
    let pilot = Pilot::start_acp(Arc::clone(&core), config)
        .await
        .expect("Antigravity n'a pas démarré");

    let got = exchange(&core, pilot).await;
    assert_came_back(&got);
}

#[tokio::test]
#[ignore = "consomme du quota : Claude Code et Antigravity tournent pour de vrai"]
async fn claude_code_on_haiku_speaks_and_antigravity_does_the_work() {
    let core = core_delegating_to(Arc::new(Antigravity::new().with_command(agy()))).await;
    let mut config = pilot::config(&core);
    config.model = session::MODEL.into();
    assert!(config.model.contains("haiku"), "{}", config.model);
    let pilot = Pilot::start(Arc::clone(&core), config)
        .await
        .expect("Claude Code n'a pas démarré");

    let got = exchange(&core, pilot).await;
    assert_came_back(&got);
}

#[tokio::test]
#[ignore = "consomme du quota : Codex et Claude Code tournent pour de vrai"]
async fn codex_speaks_and_claude_code_does_the_work() {
    let core = core_delegating_to(Arc::new(ClaudeCode::new())).await;
    let models = codex::detect_models(&codex_command()).await;
    let fast = aria_core::providers::fastest(&models).map(|m| m.id.clone()).unwrap_or_default();
    println!("  Codex sur « {fast} »");
    let config = aria_core::agent::codex::config(&core, &codex_command(), &fast, "");
    let pilot = Pilot::start_codex(Arc::clone(&core), config)
        .await
        .expect("Codex n'a pas démarré");

    let got = exchange(&core, pilot).await;
    assert_came_back(&got);
}

#[tokio::test]
#[ignore = "consomme du quota : Claude Code et Codex tournent pour de vrai"]
async fn claude_code_on_haiku_speaks_and_codex_does_the_work() {
    let command = codex_command();
    // The delegated session runs at `standard`: the tiers must be known.
    let models = codex::detect_models(&command).await;
    println!("  modèles Codex : {:?}", models.iter().map(|m| &m.id).collect::<Vec<_>>());
    let core = core_delegating_to(Arc::new(Codex::new().with_command(command))).await;
    let mut config = pilot::config(&core);
    config.model = session::MODEL.into();
    let pilot = Pilot::start(Arc::clone(&core), config)
        .await
        .expect("Claude Code n'a pas démarré");

    let got = exchange(&core, pilot).await;
    assert_came_back(&got);
}

#[tokio::test]
#[ignore = "consomme du quota : Vibe et Claude Code tournent pour de vrai"]
async fn vibe_speaks_and_claude_code_does_the_work() {
    let core = core_delegating_to(Arc::new(ClaudeCode::new())).await;
    let models = vibe::detect_models(&vibe_command(), &detect_dir()).await;
    let fast = aria_core::providers::fastest(&models).map(|m| m.id.clone()).unwrap_or_default();
    println!("  Vibe sur « {fast} »");
    let config = aria_core::agent::vibe::config(&core, &vibe_command(), &fast, "");
    let pilot = Pilot::start_vibe(Arc::clone(&core), config)
        .await
        .expect("Vibe n'a pas démarré");

    let got = exchange(&core, pilot).await;
    assert_came_back(&got);
}

#[tokio::test]
#[ignore = "consomme du quota : Claude Code et Vibe tournent pour de vrai"]
async fn claude_code_on_haiku_speaks_and_vibe_does_the_work() {
    let command = vibe_command();
    let models = vibe::detect_models(&command, &detect_dir()).await;
    println!("  modèles Vibe : {:?}", models.iter().map(|m| &m.id).collect::<Vec<_>>());
    let core = core_delegating_to(Arc::new(Vibe::new().with_command(command))).await;
    let mut config = pilot::config(&core);
    config.model = session::MODEL.into();
    let pilot = Pilot::start(Arc::clone(&core), config)
        .await
        .expect("Claude Code n'a pas démarré");

    let got = exchange(&core, pilot).await;
    assert_came_back(&got);
}

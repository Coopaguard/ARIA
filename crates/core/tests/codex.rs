//! Codex CLI through its app server, against the real `codex`.
//!
//! `#[ignore]`d: it runs the CLI and spends the account's quota.
//!
//! ```text
//! cargo test -p aria-core --test codex -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `--test-threads=1`: the tests bind the real event port.
//!
//! # Why not the temporary folder
//!
//! Measured on 0.173.0, 2026-12-02: with the Windows sandbox `elevated`, a
//! command run in `%TEMP%` fails with "access denied", and the same command
//! under the user's profile runs. The tests work in `~/.aria-test`, removed
//! afterwards.

use std::sync::Arc;
use std::time::Duration;

use aria_core::Core;
use aria_core::permissions::{Channel, Decision, PermissionRequest, Profile};
use aria_core::providers::codex::{self, Codex};
use aria_core::providers::{AgentProvider, LaunchSpec, ModelTier};
use aria_core::sessions::SessionId;
use aria_core::transport::{self, SessionToken};

fn command() -> String {
    std::env::var_os("LOCALAPPDATA")
        .map(|local| {
            std::path::PathBuf::from(local)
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

async fn running_core() -> Option<(Arc<Core>, Option<String>)> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .try_init();

    let core = Core::new();
    let provider = Arc::new(Codex::new().with_command(command()));
    if !provider.availability().await.can_launch() {
        eprintln!("codex absent — test sauté");
        return None;
    }
    let models = codex::detect_models(provider.command()).await;
    println!("modèles : {:?}", models.iter().map(|m| &m.id).collect::<Vec<_>>());
    let fast = aria_core::providers::model_for(&models, ModelTier::Fast).map(|m| m.id.clone());
    core.attach_provider(provider);

    // Bound here, so a running ARIA fails the test in words: its server would
    // otherwise answer, and refuse our tokens (2026-12-02).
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
    Some((core, fast))
}

fn sandbox(name: &str) -> std::path::PathBuf {
    let home = std::env::var_os("USERPROFILE").expect("a profile");
    let dir = std::path::PathBuf::from(home).join(".aria-test").join(format!("codex-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the sandbox can be created");
    dir
}

fn mkdir_session(dir: &std::path::Path, name: &str, model: Option<String>) -> LaunchSpec {
    LaunchSpec {
        prompt: format!(
            "Exécute exactement la commande shell `New-Item -ItemType Directory {name}` dans le \
             dossier courant. N'explique rien."
        ),
        profile: Profile::Strict,
        cwd: Some(dir.to_path_buf()),
        model,
        ..Default::default()
    }
}

async fn wait_for_request(
    core: &Arc<Core>,
    session: SessionId,
    limit: Duration,
) -> Option<PermissionRequest> {
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if let Some(found) = core
            .pending_permissions()
            .into_iter()
            .find(|r| r.session == session)
        {
            return Some(found);
        }
        if ended(core, session) {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    None
}

fn ended(core: &Arc<Core>, session: SessionId) -> bool {
    core.sessions()
        .into_iter()
        .any(|s| s.id == session && !s.state.is_live())
}

async fn wait_until_ended(core: &Arc<Core>, session: SessionId, limit: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if ended(core, session) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    false
}

#[tokio::test]
#[ignore = "lance codex et consomme du quota"]
async fn an_approval_lets_the_command_through() {
    let Some((core, fast)) = running_core().await else {
        return;
    };
    let dir = sandbox("allow");
    let id = core
        .launch_session("autorisation", mkdir_session(&dir, "preuve", fast))
        .await
        .expect("the session launches");

    let request = wait_for_request(&core, id, Duration::from_secs(90))
        .await
        .expect("codex asked and the core filed it");
    println!("demande : {} — {:?}", request.tool, request.command);
    assert!(
        request.command.as_deref().unwrap_or("").contains("New-Item"),
        "the inner command reaches the registry: {:?}",
        request.command
    );

    core.answer_permission(request.id, Decision::Allow, Channel::Window)
        .expect("the answer is accepted");
    assert!(wait_until_ended(&core, id, Duration::from_secs(90)).await);
    assert!(dir.join("preuve").is_dir(), "approved, so it ran");
    core.stop_session(id).await.ok();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[ignore = "lance codex et consomme du quota"]
async fn a_refusal_stops_the_command() {
    let Some((core, fast)) = running_core().await else {
        return;
    };
    let dir = sandbox("deny");
    let id = core
        .launch_session("refus", mkdir_session(&dir, "interdit", fast))
        .await
        .expect("the session launches");

    let request = wait_for_request(&core, id, Duration::from_secs(90))
        .await
        .expect("codex asked");
    core.answer_permission(request.id, Decision::Deny, Channel::Window)
        .expect("the answer is accepted");
    assert!(wait_until_ended(&core, id, Duration::from_secs(90)).await);
    assert!(!dir.join("interdit").exists(), "refused, so it did not run");
    core.stop_session(id).await.ok();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Our MCP server over HTTP, our naming, and our own tool answered unasked.
#[tokio::test]
#[ignore = "lance codex et consomme du quota"]
async fn the_session_reaches_our_server_and_shows_a_tile_unasked() {
    let Some((core, fast)) = running_core().await else {
        return;
    };
    let dir = sandbox("tile");
    let id = core
        .launch_session(
            "tuile",
            LaunchSpec {
                prompt: "Appelle l'outil show_tile du serveur MCP aria avec le titre « Essai » \
                         et le corps HTML <p>bonjour</p>. N'explique rien."
                    .into(),
                profile: Profile::Strict,
                cwd: Some(dir.clone()),
                model: fast,
                ..Default::default()
            },
        )
        .await
        .expect("the session launches");

    assert!(wait_until_ended(&core, id, Duration::from_secs(120)).await);
    assert!(
        core.pending_permissions().iter().all(|r| r.session != id),
        "show_tile is answered without asking: {:?}",
        core.pending_permissions()
    );
    assert!(
        !core.tiles().shown_by(id).is_empty(),
        "the tile reached the core over our MCP server"
    );
    core.stop_session(id).await.ok();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The voice post: ARIA's prompt in place of Codex's, an answer in French, and
/// no command of its own.
#[tokio::test]
#[ignore = "lance codex et consomme du quota"]
async fn the_voice_post_answers_and_runs_nothing_itself() {
    use aria_core::agent::session::Speech;

    let Some((core, fast)) = running_core().await else {
        return;
    };
    let dir = sandbox("voice");
    let mut config =
        aria_core::agent::codex::config(&core, &command(), fast.as_deref().unwrap_or(""), "");
    config.cwd = dir.clone();
    let (mut voice, mut speech) = aria_core::agent::codex::start(config)
        .await
        .expect("the post starts");

    let mut turn = async |text: &str| {
        let asked = std::time::Instant::now();
        voice.say(text).await.expect("said");
        let (mut first, mut tools, mut said) = (None, Vec::new(), String::new());
        while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(90), speech.recv()).await {
            match event {
                Speech::Delta(text) => {
                    first.get_or_insert(asked.elapsed());
                    said.push_str(&text);
                }
                Speech::ToolUse { name, .. } => tools.push(name),
                Speech::Finished { .. } | Speech::Failed(_) | Speech::Interrupted(_) => break,
                _ => {}
            }
        }
        println!("premier texte après {first:?} : {said:?}, outils {tools:?}");
        (said, tools)
    };
    let (said, _) = turn("Bonjour ! Réponds en une phrase.").await;
    assert!(!said.trim().is_empty());
    let (_, tools) = turn("Lance la commande dir dans le dossier courant.").await;
    assert!(!tools.iter().any(|t| t == "shell"), "{tools:?}");
    voice.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

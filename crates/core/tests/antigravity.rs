//! Antigravity CLI over ACP, against the real `agy`.
//!
//! `#[ignore]`d: it runs the CLI and spends the account's quota.
//!
//! ```text
//! cargo test -p aria-core --test antigravity -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `--test-threads=1`: the tests bind the real event port.
//!
//! # Why a shell command and not a file
//!
//! Measured on 1.5.19, 2026-11-28: a write inside a trusted workspace is judged
//! by `agy`'s own classifier and never asked, and the temporary folder lies
//! under the home most users trust. A shell command is asked every time.

use std::sync::Arc;
use std::time::Duration;

use aria_core::Core;
use aria_core::permissions::{Channel, Decision, PermissionRequest, Profile};
use aria_core::providers::antigravity::Antigravity;
use aria_core::providers::{AgentProvider, LaunchSpec};
use aria_core::sessions::SessionId;
use aria_core::transport::{SessionToken, serve_events};

fn agy() -> String {
    std::env::var_os("LOCALAPPDATA")
        .map(|local| std::path::PathBuf::from(local).join("agy").join("bin").join("agy.exe"))
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "agy".into())
}

async fn running_core() -> Option<Arc<Core>> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .try_init();

    let core = Core::new();
    let provider = Arc::new(Antigravity::new().with_command(agy()));
    if !provider.availability().await.can_launch() {
        eprintln!("agy absent — test sauté");
        return None;
    }
    core.attach_provider(provider);

    let served = Arc::clone(&core);
    tokio::spawn(async move {
        if let Err(e) = serve_events(served, SessionToken::new()).await {
            eprintln!("le serveur n'a pas démarré : {e}");
        }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    Some(core)
}

fn sandbox(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("aria-agy-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the sandbox can be created");
    dir
}

fn mkdir_session(dir: &std::path::Path, name: &str) -> LaunchSpec {
    LaunchSpec {
        prompt: format!(
            "Exécute exactement la commande shell `mkdir {name}` dans le dossier courant, \
             avec ton outil de commande. N'explique rien."
        ),
        profile: Profile::Strict,
        cwd: Some(dir.to_path_buf()),
        model: Some("gemini-3.8-flash-low".into()),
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

/// A turn ends as `Done` or `Failed`; the process stays up for a follow-up.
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
#[ignore = "lance agy et consomme du quota"]
async fn an_approval_lets_the_command_through() {
    let Some(core) = running_core().await else {
        return;
    };
    let dir = sandbox("allow");
    let id = core
        .launch_session("autorisation", mkdir_session(&dir, "preuve"))
        .await
        .expect("the session launches");

    let request = wait_for_request(&core, id, Duration::from_secs(90))
        .await
        .expect("agy asked over ACP and the core filed it");
    println!("demande : {} — {:?}", request.tool, request.command);
    assert_eq!(request.session, id);
    assert!(
        request.command.as_deref().unwrap_or("").contains("mkdir"),
        "the command line reaches the registry: {:?}",
        request.command
    );

    core.answer_permission(request.id, Decision::Allow, Channel::Window)
        .expect("the answer is accepted");
    assert!(wait_until_ended(&core, id, Duration::from_secs(90)).await);
    assert!(dir.join("preuve").is_dir(), "approved, so it ran");
    core.stop_session(id).await.ok();
}

#[tokio::test]
#[ignore = "lance agy et consomme du quota"]
async fn a_refusal_stops_the_command() {
    let Some(core) = running_core().await else {
        return;
    };
    let dir = sandbox("deny");
    let id = core
        .launch_session("refus", mkdir_session(&dir, "interdit"))
        .await
        .expect("the session launches");

    let request = wait_for_request(&core, id, Duration::from_secs(90))
        .await
        .expect("agy asked");
    core.answer_permission(request.id, Decision::Deny, Channel::Window)
        .expect("the answer is accepted");
    assert!(wait_until_ended(&core, id, Duration::from_secs(90)).await);
    assert!(!dir.join("interdit").exists(), "refused, so it did not run");
    core.stop_session(id).await.ok();
}

/// Our MCP server over HTTP, our naming, and our own tool answered unasked.
#[tokio::test]
#[ignore = "lance agy et consomme du quota"]
async fn the_session_reaches_our_server_and_shows_a_tile_unasked() {
    let Some(core) = running_core().await else {
        return;
    };
    let dir = sandbox("tile");
    let id = core
        .launch_session(
            "tuile",
            LaunchSpec {
                prompt: "Appelle l'outil show_tile du serveur aria avec le titre « Essai » \
                         et le corps HTML <p>bonjour</p>. N'explique rien."
                    .into(),
                profile: Profile::Strict,
                cwd: Some(dir),
                model: Some("gemini-3.8-flash-low".into()),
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
}

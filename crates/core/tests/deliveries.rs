//! What ARIA makes for the user lands where the user looks.
//!
//! Asked for on 2026-12-09: a delegated session writes where it runs, and
//! where it runs is `~/.aria/subagents`. A document asked for out loud was
//! therefore delivered into a folder nobody opens. The downloads folder is the
//! floor — a folder named in the task still wins, which is prose in the
//! session's instruction and needs no setting.
//!
//! # Why the test lives here
//!
//! The folder crosses three pieces: `app/` resolves it into
//! `agent::instructions::Home`, `delegation::delivery_line` says it to the
//! session, and the provider grants it with `--add-dir`. Told but not granted
//! is the failure worth catching — the session would try, be refused, and the
//! user would hear that their document could not be written.

mod common;

use std::sync::Arc;

use aria_core::Core;
use aria_core::agent::conversation::Conversation;
use aria_core::agent::instructions::Home;
use aria_core::agent::tools::DelegateTask;
use common::Capturing;

fn task() -> DelegateTask {
    DelegateTask {
        task: "écris-moi le compte rendu".into(),
        context: None,
        model: None,
        project: None,
        follows: None,
    }
}

/// Told where to deliver, and granted the folder to deliver into.
#[tokio::test]
async fn a_delegated_task_is_told_the_delivery_folder_and_granted_it() {
    let dir = tempfile::tempdir().unwrap();
    let downloads = dir.path().join("Downloads");
    std::fs::create_dir(&downloads).unwrap();

    let core = Core::new();
    core.set_home(Home {
        deliveries: Some(downloads.clone()),
        ..Home::default()
    });
    let (conversation, _channels) = Conversation::new(Arc::clone(&core));
    let provider = Capturing::new();
    let seen = Arc::clone(&provider.seen);

    conversation.delegate(&provider, task()).await.expect("the session launches");
    let spec = seen.lock().unwrap().clone().expect("a spec was handed over");

    assert!(spec.prompt.contains(&downloads.display().to_string()), "{}", spec.prompt);
    assert!(
        spec.granted.contains(&downloads),
        "told to deliver there and not allowed to: {:?}",
        spec.granted
    );

    // And the engine spells it, which is the half a unit test on the core
    // cannot see.
    let args = aria_core::providers::claude_code::session::arguments(&spec);
    let granted: Vec<&String> =
        args.windows(2).filter(|p| p[0] == "--add-dir").map(|p| &p[1]).collect();
    assert!(granted.contains(&&downloads.display().to_string()), "{args:?}");
}

/// A machine whose downloads folder was not found delivers where the session
/// runs, as it did before this existed — no line, no grant, no failure.
#[tokio::test]
async fn no_folder_found_is_the_behaviour_of_before_and_not_an_error() {
    let core = Core::new();
    let (conversation, _channels) = Conversation::new(Arc::clone(&core));
    let provider = Capturing::new();
    let seen = Arc::clone(&provider.seen);

    conversation.delegate(&provider, task()).await.expect("the session launches");
    let spec = seen.lock().unwrap().clone().expect("a spec was handed over");
    assert!(!spec.prompt.contains("goes in"), "{}", spec.prompt);
    assert!(spec.granted.is_empty(), "{:?}", spec.granted);
}

//! A document the user hands over reaches the session that works on it.
//!
//! Asked for on 2026-12-09, after a file joined to the conversation was spoken
//! about to a session that had never seen it: the voice post receives a
//! document **in its message** — pasted, or as an image block — and a delegated
//! session receives a prompt and a working directory. Nothing carried the file
//! across.
//!
//! # Why the test lives here
//!
//! The path crosses four pieces that each know a different part: the tray keeps
//! the lot that left with the turn, `delegation::files_line` writes it into the
//! prompt, `Conversation::delegate` grants the folder, and the provider spells
//! `--add-dir`. A unit test on any one of them passes while the chain is
//! broken, which is exactly how a session ends up told about a file it cannot
//! open.

mod common;

use std::sync::Arc;

use aria_core::Core;
use aria_core::agent::conversation::Conversation;
use aria_core::agent::tools::DelegateTask;
use common::Capturing;

fn task(follows: Option<&str>) -> DelegateTask {
    DelegateTask {
        task: "résume ce devis".into(),
        context: None,
        model: None,
        project: None,
        follows: follows.map(str::to_string),
    }
}

/// The whole way across: joined above the input, spoken about, delegated.
#[tokio::test]
async fn a_file_joined_to_a_turn_reaches_the_session_by_path() {
    let dir = tempfile::tempdir().unwrap();
    let devis = dir.path().join("devis.pdf");
    std::fs::write(&devis, b"%PDF-1.7").unwrap();

    let core = Core::new();
    let (conversation, mut channels) = Conversation::new(Arc::clone(&core));
    core.attach_conversation(&conversation);
    assert!(core.attach_files(std::slice::from_ref(&devis)).is_empty(), "the file is read");

    // The turn the user spoke: the file leaves with it.
    core.heard_turn("résume-moi ce devis");
    channels.to_agent.recv().await.expect("the post was told");

    let provider = Capturing::new();
    let seen = Arc::clone(&provider.seen);
    conversation.delegate(&provider, task(None)).await.expect("the session launches");
    let spec = seen.lock().unwrap().clone().expect("a spec was handed over");

    // The path is in the prompt, so the session knows what to open...
    assert!(spec.prompt.contains(&devis.display().to_string()), "{}", spec.prompt);
    assert!(spec.prompt.contains("devis.pdf"), "{}", spec.prompt);
    // ...and its folder is granted, so opening it raises no card for a file the
    // user handed over themselves.
    assert!(spec.readable.contains(&dir.path().to_path_buf()), "{:?}", spec.readable);
}

/// An ordinary task is still an ordinary task: nothing about files when none
/// was joined, and nothing granted beyond the working directory.
#[tokio::test]
async fn a_task_with_no_file_pays_nothing_for_this() {
    let core = Core::new();
    let (conversation, _channels) = Conversation::new(Arc::clone(&core));
    let provider = Capturing::new();
    let seen = Arc::clone(&provider.seen);

    conversation.delegate(&provider, task(None)).await.expect("the session launches");
    let spec = seen.lock().unwrap().clone().expect("a spec was handed over");
    assert!(!spec.prompt.contains("Files the user joined"), "{}", spec.prompt);
    assert!(spec.readable.is_empty(), "{:?}", spec.readable);
}

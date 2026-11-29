//! Files joined to the next turn, and the screen ask.

use aria_core::attachments::Shown;
use serde::Serialize;
use tauri::State;

use super::Ipc;

/// What the picker left above the input, and why any file was refused.
#[derive(Serialize)]
pub struct Joined {
    pub pending: Vec<Shown>,
    pub refused: Vec<String>,
}

/// The paperclip: the system's picker, then the core reads what was chosen.
#[tauri::command]
pub async fn attach_files(
    ipc: State<'_, Ipc>,
    window: tauri::WebviewWindow,
) -> Result<Joined, String> {
    let picked = rfd::AsyncFileDialog::new()
        .set_title("Joindre des fichiers")
        .set_parent(&window)
        .pick_files()
        .await
        .unwrap_or_default();
    let paths: Vec<_> = picked.iter().map(|f| f.path().to_path_buf()).collect();
    let core = std::sync::Arc::clone(&ipc.core);
    // Read off the runtime: a PDF is ten megabytes.
    let refused = tauri::async_runtime::spawn_blocking(move || core.attach_files(&paths))
        .await
        .map_err(|e| e.to_string())?;
    Ok(Joined {
        pending: ipc.core.pending_attachments(),
        refused,
    })
}

/// The cross on a chip.
#[tauri::command]
pub fn detach_file(ipc: State<'_, Ipc>, id: String) -> Vec<Shown> {
    ipc.core.detach_file(&id);
    ipc.core.pending_attachments()
}

/// For a window that opens late.
#[tauri::command]
pub fn pending_attachments(ipc: State<'_, Ipc>) -> Vec<Shown> {
    ipc.core.pending_attachments()
}

/// The screen ask on screen, if any.
#[tauri::command]
pub fn screen_ask(ipc: State<'_, Ipc>) -> Option<String> {
    ipc.core.screen_ask()
}

/// « Autoriser » or « Refuser ».
#[tauri::command]
pub fn screen_answer(ipc: State<'_, Ipc>, id: String, allowed: bool) -> Result<(), String> {
    ipc.core.answer_screen(&id, allowed)
}

//! Starting ARIA when the user logs into Windows.
//!
//! The truth is the `Run` key of the current user, read and written by
//! `tauri-plugin-autostart`, never a copy in `aria.toml`: the user can remove
//! the entry from the Task Manager, and a setting that kept saying "on" would
//! be lying. The entry points at the running executable, so only an installed
//! build may write it — a debug build would register `target/debug/aria.exe`,
//! which shows a blank window without the Vite server.

use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

/// Passed by the `Run` entry, so a start at login can tell itself apart.
pub const FLAG: &str = "--autostart";

/// Whether this process was started by the `Run` entry.
pub fn launched_at_login() -> bool {
    std::env::args().skip(1).any(|arg| arg == FLAG)
}

/// Whether ARIA starts at login. `None` in a debug build, where the switch is
/// hidden.
#[tauri::command]
pub fn autostart(app: AppHandle) -> Result<Option<bool>, String> {
    if cfg!(debug_assertions) {
        return Ok(None);
    }
    app.autolaunch()
        .is_enabled()
        .map(Some)
        .map_err(|e| format!("Impossible de lire le démarrage automatique : {e}"))
}

/// Turn the start at login on or off, and say what the registry now holds.
#[tauri::command]
pub fn set_autostart(app: AppHandle, on: bool) -> Result<bool, String> {
    if cfg!(debug_assertions) {
        return Err("Le démarrage automatique n'est disponible que dans ARIA installée.".into());
    }
    let manager = app.autolaunch();
    let done = if on { manager.enable() } else { manager.disable() };
    done.map_err(|e| {
        if on {
            format!("Impossible d'activer le démarrage automatique : {e}")
        } else {
            format!("Impossible de désactiver le démarrage automatique : {e}")
        }
    })?;
    manager
        .is_enabled()
        .map_err(|e| format!("Impossible de lire le démarrage automatique : {e}"))
}

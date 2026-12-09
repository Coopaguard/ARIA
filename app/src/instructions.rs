//! What `~/.aria` holds for the agents: the two `AGENTS.md`, and the two
//! folders the agents run in.
//!
//! The same split as [`crate::memory`], and for the same reason in one line of
//! decision 106: **the core receives the paths, it does not discover them.**
//! The path API that knows where `~` is belongs to Tauri, and Tauri lives
//! here. What the core owns is the text a missing file is created with
//! ([`aria_core::agent::instructions`]), because that text is product
//! knowledge and this module is plumbing.
//!
//! # Created, not merely read
//!
//! A setting file that does not exist is a setting nobody knows they have. So
//! a missing file is written with the shipped default, which is what makes
//! "edit `~/.aria/AGENTS.md`" an instruction the user can follow without being
//! told the format first.
//!
//! An **existing** file is never touched once the user has written in it.
//! One that is still exactly a text ARIA shipped is ARIA's, and is rewritten
//! with the current one: a newer version, or another language after the
//! setting changed (2026-12-02). The CLI reads it directly, which also means a user who empties it
//! gets an empty append rather than the default back.

use std::path::{Path, PathBuf};

use aria_core::Core;
use aria_core::agent::instructions::{
    DIR, Home, MAIN_FILE, SUBAGENTS_DIR, default_main, default_subagents, shipped_main,
    shipped_subagents,
};
use tauri::{AppHandle, Manager};

/// Resolve the four paths, creating what is missing, and hand them to the core.
///
/// Failure is per file and never fatal. A home directory that cannot be
/// written to costs the instructions, not the assistant: the core keeps
/// `None`, no flag is pushed, and both posts launch exactly as they did before
/// this existed.
pub fn attach(app: &AppHandle, core: &Core) {
    let home = match app.path().home_dir() {
        Ok(home) => home.join(DIR),
        Err(e) => {
            tracing::error!("home folder not found, instructions ignored: {e}");
            return;
        }
    };

    let subagents = home.join(SUBAGENTS_DIR);
    let lang = aria_core::lang::current();
    let found = Home {
        main: ensure(&home.join(MAIN_FILE), default_main(lang)).inspect(|path| {
            refresh(path, default_main(lang), &shipped_main());
        }),
        subagents: ensure(&subagents.join(MAIN_FILE), default_subagents(lang)).inspect(|path| {
            refresh(path, default_subagents(lang), &shipped_subagents());
        }),
        // Decision 108: where each agent runs. Resolved in the same call as
        // the files because it is the same folder and the same reading of
        // `~` — and offered only once it is a directory that exists, since a
        // working directory that cannot be entered fails the launch rather
        // than the path.
        dir: usable(&home),
        subagents_dir: usable(&subagents),
        // Where what ARIA makes for the user goes. Resolved by Tauri like the
        // rest, and **not created when it is missing**: a Downloads folder that
        // is not there is a machine whose user moved or removed it, and making
        // one back is not ours to do. `None` then, and a task delivers where it
        // runs, as it did before this existed.
        deliveries: app.path().download_dir().ok().filter(|dir| dir.is_dir()),
    };
    tracing::info!(
        post = ?found.main,
        tasks = ?found.subagents,
        folder = ?found.dir,
        tasks_folder = ?found.subagents_dir,
        deliveries = ?found.deliveries,
        "instructions and folders attached"
    );
    core.set_home(found);
}

/// The directory's path if an agent can be started in it, after creating it.
///
/// `None` rather than a path that will fail later: a working directory handed
/// to the CLI that is not a directory fails the spawn with an OS error, and
/// the core's fallback is a working assistant. Decision 108.
fn usable(dir: &Path) -> Option<PathBuf> {
    if let Err(e) = std::fs::create_dir_all(dir) {
        tracing::error!("{} inutilisable comme dossier de travail : {e}", dir.display());
        return None;
    }
    if !dir.is_dir() {
        tracing::error!("{} is not a folder", dir.display());
        return None;
    }
    Some(dir.to_path_buf())
}

/// The file's path if it is usable, after creating it from `default` if it is
/// absent.
///
/// Returns `None` rather than propagating, because every failure here has the
/// same consequence and it is not an error the user can act on at start-up.
/// Replace a file that is still exactly a former shipped text. One the user
/// touched, even by a character, is theirs and stays.
fn refresh(path: &Path, default: &str, previous: &[&str]) {
    let Ok(current) = std::fs::read_to_string(path) else {
        return;
    };
    let current = current.replace("\r\n", "\n");
    if current == default || !previous.iter().any(|old| current == *old) {
        return;
    }
    match std::fs::write(path, default) {
        Ok(()) => tracing::info!("instructions updated: {}", path.display()),
        Err(e) => tracing::warn!("{} not updated: {e}", path.display()),
    }
}

fn ensure(path: &Path, default: &str) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    // `is_file` and not `exists`: a directory at that path would otherwise be
    // reported as present and then handed to the CLI, which would fail at
    // launch with something unhelpful.
    if path.exists() {
        tracing::warn!("{} is not a file, instructions ignored", path.display());
        return None;
    }

    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        tracing::warn!("{} not created: {e}", parent.display());
        return None;
    }
    match std::fs::write(path, default) {
        Ok(()) => {
            tracing::info!("instructions created: {}", path.display());
            Some(path.to_path_buf())
        }
        Err(e) => {
            tracing::warn!("{} not written: {e}", path.display());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aria_core::agent::instructions::{DEFAULT_MAIN, DEFAULT_SUBAGENTS, PREVIOUS_SUBAGENTS};

    /// A missing file is created with the shipped text, and the path comes
    /// back — which is the whole mechanism.
    #[test]
    fn a_missing_file_is_created_from_the_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("subagents").join(MAIN_FILE);

        let found = ensure(&path, DEFAULT_SUBAGENTS).expect("créé");

        assert_eq!(found, path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_SUBAGENTS);
    }

    /// A file still exactly as a former version wrote it is brought up to date;
    /// one the user changed is not.
    #[test]
    fn only_an_untouched_former_text_is_refreshed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(MAIN_FILE);

        std::fs::write(&path, PREVIOUS_SUBAGENTS[0]).unwrap();
        refresh(&path, DEFAULT_SUBAGENTS, PREVIOUS_SUBAGENTS);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_SUBAGENTS);

        let mine = format!("{}\nMa propre consigne.\n", PREVIOUS_SUBAGENTS[0]);
        std::fs::write(&path, &mine).unwrap();
        refresh(&path, DEFAULT_SUBAGENTS, PREVIOUS_SUBAGENTS);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
    }

    /// A change of language rewrites a file the user never touched, in the
    /// new language, and leaves one they wrote in alone.
    #[test]
    fn an_untouched_file_follows_the_language() {
        use aria_core::lang::Lang;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(MAIN_FILE);

        std::fs::write(&path, default_subagents(Lang::Fr)).unwrap();
        refresh(&path, default_subagents(Lang::En), &shipped_subagents());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), default_subagents(Lang::En));

        let mine = format!("{}\nMy own line.\n", default_subagents(Lang::En));
        std::fs::write(&path, &mine).unwrap();
        refresh(&path, default_subagents(Lang::Fr), &shipped_subagents());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
    }

    /// And an existing one is left exactly as the user wrote it. This is the
    /// test that would catch a "repair the file" idea, which would silently
    /// overwrite instructions the user is relying on.
    #[test]
    fn an_existing_file_is_never_rewritten() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(MAIN_FILE);
        std::fs::write(&path, "Appelle-moi capitaine.").expect("write");

        let found = ensure(&path, DEFAULT_MAIN).expect("trouvé");

        assert_eq!(found, path);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "Appelle-moi capitaine.",
            "le fichier de l'utilisateur a été réécrit"
        );
    }

    /// An emptied file is honoured as empty. The user's way of turning this
    /// off is to clear it, and getting the default back would be ARIA arguing.
    #[test]
    fn an_emptied_file_stays_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(MAIN_FILE);
        std::fs::write(&path, "").expect("write");

        assert_eq!(ensure(&path, DEFAULT_MAIN), Some(path.clone()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    /// A directory where a file is expected would be handed to the CLI and
    /// fail at launch with something nobody can diagnose.
    #[test]
    fn a_directory_in_the_way_costs_the_file_and_not_the_launch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(MAIN_FILE);
        std::fs::create_dir(&path).expect("mkdir");

        assert_eq!(ensure(&path, DEFAULT_MAIN), None);
    }

    /// A working directory is created rather than merely looked for: on a first
    /// run `~/.aria/subagents` does not exist, and a session handed a path that
    /// is not there fails the spawn with an OS error. Decision 108.
    #[test]
    fn a_working_directory_is_created_when_it_is_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let subagents = dir.path().join(".aria").join("subagents");
        assert!(!subagents.exists());

        assert_eq!(usable(&subagents), Some(subagents.clone()));
        assert!(subagents.is_dir());
    }

    /// And a file sitting where the folder should be costs the folder, not the
    /// launch: the core falls back, and the agent still starts.
    #[test]
    fn a_file_in_the_way_costs_the_folder_and_not_the_launch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("subagents");
        std::fs::write(&path, "pas un dossier").expect("write");

        assert_eq!(usable(&path), None);
    }
}

//! `hook.toml`: what a hook declares about itself.
//!
//! Written by a session, read by the user, so it stays small and every field
//! has one meaning. Unknown fields are refused rather than ignored: a typo in
//! `max_per_day` that silently does nothing is a hook that wakes ARIA forty
//! times a day.
//!
//! Two sources, one way in (2026-11-29): a **script** ARIA runs on its rhythm,
//! which posts its news to the webhook, or a **webhook** fed by another program
//! — n8n, Home Assistant — which has no script and no rhythm.
//!
//! The switch is **not** here. On, off and validated are held by the core
//! beside the fingerprint, so a session that rewrites this file cannot switch
//! a hook back on, and the tab never has to rewrite a file the user annotated.

use std::time::Duration;

use chrono::NaiveTime;
use serde::Deserialize;

/// Shortest rhythm accepted. A check every few seconds is polling, and a hook
/// is meant to be the opposite; twenty seconds is for a local source the user
/// wants heard quickly.
pub const MIN_EVERY: Duration = Duration::from_secs(20);
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);

/// The file every hook folder holds.
pub const FILE: &str = "hook.toml";

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// What the tab shows and what ARIA says when asked, in French.
    pub name: String,
    pub source: Source,
    /// Hours when a `normal` event waits. `urgent` is never held.
    pub quiet: Option<Quiet>,
    /// Spoken events per day. Past it, events are shown and not said.
    pub max_per_day: Option<u32>,
    /// Names of the secrets the script receives, as `ARIA_SECRET_<NAME>`.
    /// Always empty for a webhook: its secrets are the other program's.
    pub secrets: Vec<String>,
}

/// Where a hook's news comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A script ARIA runs, which posts to the webhook with its run's key.
    Script(Script),
    /// Another program, which posts with the hook's own key.
    Webhook,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    /// A bare file name inside the hook's folder.
    pub file: String,
    pub every: Duration,
    pub timeout: Duration,
}

impl Manifest {
    pub fn script(&self) -> Option<&Script> {
        match &self.source {
            Source::Script(script) => Some(script),
            Source::Webhook => None,
        }
    }

    pub fn is_webhook(&self) -> bool {
        self.source == Source::Webhook
    }
}

/// A window of the day, which may wrap past midnight (`22:00-08:00`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quiet {
    pub from: NaiveTime,
    pub to: NaiveTime,
}

impl Quiet {
    pub fn contains(&self, at: NaiveTime) -> bool {
        if self.from <= self.to {
            self.from <= at && at < self.to
        } else {
            at >= self.from || at < self.to
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum ManifestError {
    Toml(String),
    Every(String),
    Timeout(String),
    Quiet(String),
    Script(String),
    Secret(String),
    Source(String),
    Webhook(&'static str),
    Name,
}

impl std::error::Error for ManifestError {}

/// Shown in the tab, and read by the session that wrote the file: the user's
/// language, which the session reads too.
impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let fr = crate::lang::current() == crate::lang::Lang::Fr;
        match self {
            Self::Toml(e) if fr => write!(f, "hook.toml illisible : {e}"),
            Self::Toml(e) => write!(f, "hook.toml unreadable: {e}"),
            Self::Every(v) if fr => write!(
                f,
                "rythme « {v} » invalide : une durée comme 30s, 30m, 6h ou 1d, de vingt secondes au moins"
            ),
            Self::Every(v) => write!(f, "invalid rhythm « {v} »: a duration like 30s, 30m, 6h or 1d, twenty seconds at least"),
            Self::Timeout(v) if fr => write!(f, "délai « {v} » invalide : une durée de dix minutes au plus"),
            Self::Timeout(v) => write!(f, "invalid timeout « {v} »: a duration of ten minutes at most"),
            Self::Quiet(v) if fr => write!(f, "heures calmes « {v} » invalides : HH:MM-HH:MM"),
            Self::Quiet(v) => write!(f, "invalid quiet hours « {v} »: HH:MM-HH:MM"),
            Self::Script(v) if fr => write!(f, "script « {v} » invalide : un nom de fichier du dossier du hook"),
            Self::Script(v) => write!(f, "invalid script « {v} »: a file name in the hook's folder"),
            Self::Secret(v) if fr => {
                write!(f, "secret « {v} » invalide : lettres minuscules, chiffres et _, 32 au plus")
            }
            Self::Secret(v) => write!(f, "invalid secret « {v} »: lowercase letters, digits and _, 32 at most"),
            Self::Source(v) if fr => write!(f, "source « {v} » invalide : script ou webhook"),
            Self::Source(v) => write!(f, "invalid source « {v} »: script or webhook"),
            Self::Webhook(v) if fr => write!(
                f,
                "un hook webhook n'a ni script, ni rythme, ni délai, ni secret : « {v} » est de trop"
            ),
            Self::Webhook(v) => write!(f, "a webhook hook has no script, rhythm, timeout or secret: « {v} » is one too many"),
            Self::Name if fr => f.write_str("le nom du hook est vide"),
            Self::Name => f.write_str("the hook's name is empty"),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    name: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    every: Option<String>,
    #[serde(default)]
    timeout: Option<String>,
    #[serde(default)]
    quiet: Option<String>,
    #[serde(default)]
    max_per_day: Option<u32>,
    #[serde(default)]
    secrets: Vec<String>,
}

pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
    let raw: Raw = toml::from_str(text).map_err(|e| ManifestError::Toml(e.message().to_string()))?;
    let name = raw.name.trim().to_string();
    if name.is_empty() {
        return Err(ManifestError::Name);
    }
    let quiet = raw
        .quiet
        .as_deref()
        .map(|text| quiet(text).ok_or_else(|| ManifestError::Quiet(text.to_string())))
        .transpose()?;
    let source = match raw.source.as_deref().unwrap_or("script") {
        "script" => Source::Script(script(&raw)?),
        "webhook" => {
            for (field, set) in [
                ("script", raw.script.is_some()),
                ("every", raw.every.is_some()),
                ("timeout", raw.timeout.is_some()),
                ("secrets", !raw.secrets.is_empty()),
            ] {
                if set {
                    return Err(ManifestError::Webhook(field));
                }
            }
            Source::Webhook
        }
        other => return Err(ManifestError::Source(other.to_string())),
    };
    if let Some(bad) = raw.secrets.iter().find(|s| !is_secret_name(s)) {
        return Err(ManifestError::Secret(bad.clone()));
    }
    Ok(Manifest { name, source, quiet, max_per_day: raw.max_per_day, secrets: raw.secrets })
}

fn script(raw: &Raw) -> Result<Script, ManifestError> {
    let every_text = raw.every.clone().unwrap_or_default();
    let every = duration(&every_text)
        .filter(|d| *d >= MIN_EVERY)
        .ok_or(ManifestError::Every(every_text))?;
    let timeout = match &raw.timeout {
        None => DEFAULT_TIMEOUT,
        Some(text) => duration(text)
            .filter(|d| !d.is_zero() && *d <= MAX_TIMEOUT)
            .ok_or_else(|| ManifestError::Timeout(text.clone()))?,
    };
    let file = raw.script.clone().unwrap_or_default();
    if !is_bare_file_name(&file) {
        return Err(ManifestError::Script(file));
    }
    Ok(Script { file, every, timeout })
}

/// `90s`, `30m`, `6h`, `1d`. One unit: a rhythm is said, not computed.
pub fn duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let unit = text.chars().last()?;
    let count: u64 = text[..text.len() - unit.len_utf8()].trim().parse().ok()?;
    let seconds = match unit {
        's' => count,
        'm' => count.checked_mul(60)?,
        'h' => count.checked_mul(3600)?,
        'd' => count.checked_mul(86_400)?,
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}

fn quiet(text: &str) -> Option<Quiet> {
    let (from, to) = text.split_once('-')?;
    let from = NaiveTime::parse_from_str(from.trim(), "%H:%M").ok()?;
    let to = NaiveTime::parse_from_str(to.trim(), "%H:%M").ok()?;
    (from != to).then_some(Quiet { from, to })
}

/// No separator, no `..`: the script stays in its folder, which is what the
/// fingerprint covers.
fn is_bare_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && name != FILE
}

pub fn is_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIL: &str = r#"
name = "Mails"
script = "check.ps1"
every = "5m"
quiet = "22:00-08:00"
max_per_day = 12
secrets = ["imap"]
"#;

    #[test]
    fn a_whole_manifest_reads() {
        let m = parse(MAIL).unwrap();
        assert_eq!(m.name, "Mails");
        let script = m.script().unwrap();
        assert_eq!(script.every, Duration::from_secs(300));
        assert_eq!(script.timeout, DEFAULT_TIMEOUT);
        assert_eq!(m.max_per_day, Some(12));
        assert_eq!(m.secrets, ["imap"]);
        let quiet = m.quiet.unwrap();
        assert!(quiet.contains(NaiveTime::from_hms_opt(23, 0, 0).unwrap()));
        assert!(quiet.contains(NaiveTime::from_hms_opt(7, 59, 0).unwrap()));
        assert!(!quiet.contains(NaiveTime::from_hms_opt(8, 0, 0).unwrap()));
        assert!(!quiet.contains(NaiveTime::from_hms_opt(12, 0, 0).unwrap()));
    }

    /// Another program's hook: a name, maybe quiet hours, nothing to run.
    #[test]
    fn a_webhook_has_nothing_to_run() {
        let m = parse("name = \"n8n\"\nsource = \"webhook\"\nmax_per_day = 5\n").unwrap();
        assert!(m.is_webhook() && m.script().is_none());
        assert_eq!(
            parse("name = \"n8n\"\nsource = \"webhook\"\nevery = \"5m\"\n"),
            Err(ManifestError::Webhook("every"))
        );
        assert_eq!(
            parse("name = \"n8n\"\nsource = \"webhook\"\nsecrets = [\"x\"]\n"),
            Err(ManifestError::Webhook("secrets"))
        );
        assert_eq!(parse("name = \"x\"\nsource = \"mail\"\n"), Err(ManifestError::Source("mail".into())));
        assert!(matches!(parse("name = \"x\"\nevery = \"5m\"\n"), Err(ManifestError::Script(_))));
    }

    /// A typo that does nothing is the noisy hook nobody can explain.
    #[test]
    fn an_unknown_field_is_refused() {
        let text = MAIL.replace("max_per_day", "max_per_dya");
        assert!(matches!(parse(&text), Err(ManifestError::Toml(_))));
    }

    #[test]
    fn a_rhythm_under_twenty_seconds_is_polling() {
        let text = MAIL.replace("\"5m\"", "\"19s\"");
        assert_eq!(parse(&text), Err(ManifestError::Every("19s".into())));
        let text = MAIL.replace("\"5m\"", "\"20s\"");
        assert_eq!(parse(&text).unwrap().script().unwrap().every, Duration::from_secs(20));
        assert_eq!(duration("1d"), Some(Duration::from_secs(86_400)));
        assert_eq!(duration("6h"), Some(Duration::from_secs(21_600)));
        assert_eq!(duration("6 heures"), None);
        assert_eq!(duration(""), None);
    }

    /// The fingerprint covers the folder; a script elsewhere would escape it.
    #[test]
    fn the_script_stays_in_its_folder() {
        for bad in ["../evil.ps1", "C:\\x.ps1", "sub/x.sh", "..", "hook.toml", ""] {
            let text = MAIL.replace("check.ps1", &bad.replace('\\', "\\\\"));
            assert!(matches!(parse(&text), Err(ManifestError::Script(_))), "{bad}");
        }
    }

    #[test]
    fn secret_names_become_environment_names() {
        assert!(is_secret_name("imap_pass2"));
        assert!(!is_secret_name("IMAP"));
        assert!(!is_secret_name("a-b"));
        assert!(!is_secret_name(""));
    }
}

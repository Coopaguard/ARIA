//! The single configuration file, and the defaults behind it.
//!
//! Holds the default permission profile (overridable per session), the
//! global shortcut, and the toggle that keeps the core resident in the
//! background. Sensitive parts stay out of the repository.
//! See the original specification.
//!
//! # Two things this settles, that were open until the settings screen needed them
//!
//! **TOML, not the YAML sketched in the original specification.** In Rust, YAML costs a
//! dependency whose maintained successor is not obvious, where TOML is native,
//! is what Cargo itself reads, and round-trips without surprises. The sketch was
//! a sketch; this is the cost of honouring it.
//!
//! **English keys.** Decision 12 puts code in English and what the user reads in
//! French, and a hand-edited file sits across that line. The argument for
//! English: the French surface is the **settings screen**, which now exists —
//! nobody has to open this file to change a setting, so it is closer to code
//! than to interface. Both are recorded in the decision log (decision 24)
//! and both are one `#[serde(rename)]` away from being reversed.
//!
//! # Where it lives
//!
//! `%APPDATA%/dev.coopaguard.aria/aria.toml` on Windows — Tauri's own app
//! config directory, so it follows the identifier rather than the install path.
//! Out of the repository, which is what the original specification asks for.

use std::collections::BTreeMap;
use std::path::PathBuf;

use aria_core::permissions::Profile;
use aria_voice::calibration::Calibration;
use aria_voice::name::Name;
use serde::{Deserialize, Serialize};
use tauri::Manager;

/// Everything the application reads at start-up.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// The default permission profile. A default: a session may be launched
    /// under another one, and each session carries the one it runs under.
    pub profile: Profile,

    /// Keep the core running with every window closed.
    ///
    /// Unticked, closing the window **stops ARIA**: no more global shortcut, no
    /// more cadences, running sessions interrupted. Epic 04 asks for that to be
    /// said explicitly on screen, because it is the one setting that silently
    /// turns a background service into an ordinary application.
    pub stay_in_background: bool,

    /// Unload the audio models when going to sleep.
    ///
    /// Ticked frees the memory but waking costs the reload — about 3.8 s,
    /// measured in T1. Unticked wakes instantly but the resting footprint goes
    /// past the 300 MB target of the original specification.
    pub unload_audio_on_sleep: bool,

    /// Compute on the graphics card. On by default; off leaves the card to
    /// whatever else wants it, a game for one, at the price of speed.
    ///
    /// It moves three things, the first two added on 2026-11-18:
    ///
    /// - **the local model** (epic 10): off passes `--device none` to
    ///   `llama-server`, which otherwise offloads every layer it can — it
    ///   already did before this field existed, Vulkan on the winget build;
    /// - **the microphone's transcription**: Parakeet on DirectML, through
    ///   `aria_voice::asr::set_gpu`. Smart Turn stays on the processor, its
    ///   model is the `-cpu` build;
    /// - **the voice**, Phonon on Vulkan (2026-12-01), reloaded when the switch
    ///   moves: off, it speaks from the processor.
    ///
    /// Pocket-tts (Kyutai, suspended) is **not** covered: the fork binds the
    /// model to the CPU. See epic 10.
    pub gpu: bool,

    /// What ARIA answers to, and the spellings the ASR really produces for it.
    ///
    /// The aliases are learned by having the name said three times during
    /// setup: it turns an unsolvable problem — make an ASR spell an arbitrary
    /// name — into a trivial one, knowing how *this* ASR spells it.
    pub name: Name,

    /// The wake-word detector: its model, threshold, `k`, and whether the
    /// transcript must confirm it. See `aria_voice::wake`. Read at start-up.
    pub wake: aria_voice::wake::Settings,

    /// The voice chain's thresholds, **per input device**.
    ///
    /// Keyed by the device identifier and never global, decision 38: a
    /// threshold measured on a headset is wrong on laptop speakers, and a chain
    /// that silently degrades when a headset is plugged in is a fault nobody
    /// ever diagnoses. A `BTreeMap` so the file keeps a stable order and a diff
    /// stays readable.
    pub calibration: BTreeMap<String, Calibration>,

    /// The configurable global shortcut.
    ///
    /// **Not `Win+C`.** Windows 11 reassigns it to Copilot — withdrawn in June
    /// 2024, reinstated in 2025 with a system setting of its own. The default
    /// below avoids the Windows key entirely.
    pub global_shortcut: String,

    /// The main agent: which engine, which model, and what it is told it is.
    pub agent: Agent,

    /// The engine delegated sessions run on, and its own settings.
    pub delegation: Delegation,

    /// What ARIA sounds like.
    pub voice: Voice,

    /// Where other programs post hook news. Read at start-up.
    pub hooks: HooksInlet,

    /// Which Parakeet, and how readily ARIA lets herself be cut off.
    pub listen: Listen,

    /// The long-term memory's deep search.
    pub memory: MemorySettings,

    /// Whether answers are spoken or shown, by default.
    ///
    /// Asked for on 2026-12-12, and offered both in the first-run screen and
    /// in the settings: ARIA judged it alone, which is right often enough to
    /// stay the default and wrong in two opposite ways — at the keyboard one
    /// wants the table, hands full in the kitchen one wants the sentence.
    ///
    /// Takes effect on the next turn without relaunching the post: it is read
    /// where the decision is taken. See `aria_core::agent::Answers`.
    pub answers: aria_core::agent::Answers,

    /// The first-run screen has been through (T12).
    ///
    /// `true` when the field is absent from an existing file: someone who has
    /// used ARIA before is not walked through it again. A fresh install has no
    /// file, gets [`Config::default`], and therefore `false`.
    #[serde(default = "already")]
    pub welcomed: bool,
}

fn already() -> bool {
    true
}

/// The webhook of the hooks (`aria_core::hooks::inlet`), port 7422.
///
/// On `127.0.0.1` unless the user opens it to the network, off by default
/// (2026-11-29). Opened, it listens on the address they typed: their
/// machine's on the local network. Every post still needs a key.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HooksInlet {
    pub network: bool,
    pub address: String,
}

impl HooksInlet {
    /// The address to listen on, and why the typed one was not taken.
    pub fn ip(&self) -> (std::net::IpAddr, Option<String>) {
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        if !self.network {
            return (local, None);
        }
        match self.address.trim().parse::<std::net::IpAddr>() {
            Ok(ip) => (ip, None),
            Err(_) => (
                local,
                Some(aria_core::tr!(fr: format!("adresse « {} » illisible : l'entrée des hooks reste sur 127.0.0.1", self.address.trim()), en: format!("address « {} » unreadable: the hooks inlet stays on 127.0.0.1", self.address.trim()))),
            ),
        }
    }
}

/// The ear's two choices, both applied at once (2026-12-01).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Listen {
    /// The full Parakeet (2.5 GB), its fp16 build (1.5 GB) for a machine short
    /// of memory, or Nemotron (2.6 GB), which transcribes as the person speaks
    /// instead of reading the turn back at each pause. The voice thread
    /// reloads it, downloading it once.
    pub asr: aria_voice::asr::Variant,
    /// How long a voice must last before it cuts ARIA off. See
    /// `crate::voice::Sensitivity`.
    pub interruption: crate::voice::Sensitivity,
}

/// The memory's deep search: a vectoriser of about a gigabyte, in memory and
/// on the processor. Off, it is dropped and the lexical search answers alone —
/// a degradation the memory already lives with while the model loads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MemorySettings {
    pub deep_search: bool,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self { deep_search: true }
    }
}

/// The post that holds the conversation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Agent {
    /// Which engine holds the conversation.
    ///
    /// An id from `aria_core::providers::engine::choices(Post::Voice)`: Gemma 4
    /// E4B by default, Voxtral, or Claude Code as the backup (epic 10).
    ///
    /// An unknown id falls back to the default with a line in the log: this
    /// file is hand-editable, and a typo must cost a setting rather than the
    /// assistant.
    pub engine: String,

    /// The binary, or a path to it.
    ///
    /// A setting and not only an environment variable, because "the CLI is not
    /// on PATH" is the commonest way this product fails to start and
    /// `ARIA_CLAUDE_BIN` is not something a user is going to discover.
    pub command: String,

    /// The model, **in full**.
    ///
    /// Never an alias: `docs/cli/claude-code-cli.md` §8 measured `--model haiku` resolving to a
    /// generation behind what was asked for, silently. And a setting rather
    /// than a constant because the original specification is explicit — model identifiers
    /// live in configuration.
    pub model: String,

    /// What the user adds to what ARIA is told it is.
    ///
    /// **Added, never replacing.** The shipped prompt carries the rules that
    /// make the mechanism work — repeat a payload verbatim, no Markdown
    /// because it is spoken, say nothing after delegating — and a field that
    /// let someone overwrite them would be a field that breaks the product
    /// invisibly. What belongs here is a persona: how ARIA addresses the user,
    /// what it knows about them, what it should never do.
    pub persona: String,

    /// How a local main agent is run, when [`Self::engine`] names one —
    /// epic 10. Ignored for the CLI.
    pub local: LocalAgent,

    /// Where a main agent on a completion API points, when [`Self::engine`]
    /// is `api`. Ignored otherwise, and **the key is not in here**: it is in
    /// the system store (`aria_core::agent::api::SECRET_SCOPE`).
    pub api: ApiAgent,
}

/// The endpoint behind a main agent on a completion API.
///
/// The same shape [`LocalAgent`] has, for the same reason: one engine id, and
/// everything that engine needs beside it. Three fields and no key — a key in
/// `~/.aria/config` in clear is the thing this product does not do.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ApiAgent {
    /// A preset's id, or `custom`. Empty reads as the first preset, and an
    /// unknown one too: a typo in this file costs a setting, never the
    /// assistant. See `aria_core::agent::api::preset`.
    pub provider: String,
    /// The base URL. **Wins over the preset's when it is filled**, which is
    /// what makes a proxy in front of a known provider possible as well as a
    /// gateway nobody here has heard of.
    pub base_url: String,
    /// Which wire a hand-typed address speaks. Ignored for a preset, which
    /// declares its own — a preset whose wire the file could override would be
    /// a preset that means nothing.
    pub wire: aria_core::agent::api::Wire,
}

impl ApiAgent {
    /// The preset this names.
    pub fn preset(&self) -> aria_core::agent::api::Preset {
        aria_core::agent::api::preset(&self.provider)
    }

    /// Where the requests actually go: the typed address if there is one, the
    /// preset's otherwise.
    pub fn base_url(&self) -> String {
        let typed = self.base_url.trim();
        if typed.is_empty() {
            self.preset().base_url.to_string()
        } else {
            typed.to_string()
        }
    }

    /// Which wire is actually spoken: the preset's, and the typed one only
    /// where the preset is the typed one.
    pub fn wire(&self) -> aria_core::agent::api::Wire {
        let preset = self.preset();
        if preset.id == aria_core::agent::api::CUSTOM.id {
            self.wire
        } else {
            preset.wire
        }
    }
}

/// The `llama-server` behind a local main agent.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LocalAgent {
    /// The binary. Empty: `ARIA_LLAMA_SERVER`, the `PATH`, then winget's
    /// package folder — see `aria_core::agent::local::sidecar::find`.
    pub server: String,
    /// Passed to `llama-server` after ARIA's own flags — `-ngl 99`, `-t 8`.
    /// The right values are the machine's, which is why they are a setting.
    pub args: Vec<String>,
    /// Skip the transcript written after each heard answer. Off by default:
    /// without it the model's history only holds « (message vocal) » for
    /// what the user said, and « et après-demain ? » has nothing to lean on.
    pub no_transcript: bool,
}

impl Default for LocalAgent {
    fn default() -> Self {
        Self {
            server: String::new(),
            args: Vec::new(),
            no_transcript: false,
        }
    }
}

impl LocalAgent {
    /// What `llama-server` receives after ARIA's own flags: the device, then
    /// the user's arguments — last, so a hand-written `--device` still wins.
    /// `gpu` is [`Config::gpu`].
    pub fn server_args(&self, gpu: bool) -> Vec<String> {
        let device = (!gpu).then(|| ["--device".to_string(), "none".to_string()]);
        device.into_iter().flatten().chain(self.args.iter().cloned()).collect()
    }
}

/// Which synthesis engine speaks.
///
/// A setting rather than a build choice, and the original specification asked for
/// exactly this before either engine existed: *les identifiants de modèles
/// vivent en configuration, jamais en dur*.
///
/// # Phonon only, since 2026-11-19
///
/// Decided by the user. The Windows voice is **gone** — it was the default and
/// the fallback, and a file that still says `system` reads as Phonon through
/// the alias below. Kyutai is **suspended, not removed**: its code, its
/// settings and its screen rows stay, but [`Engine::in_force`] turns it into
/// Phonon at load time and the screen does not offer it. Bringing it back is
/// that method and `ENGINES` in `Settings.vue`.
///
/// There is no fallback any more: an engine that does not start leaves ARIA
/// answering in writing, and the log says why.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// Kyutai Pocket TTS, **linked** and running on the CPU. Suspended — see
    /// above.
    ///
    /// ~100 M parameters, ~200 ms to the first chunk, CC-BY-4.0 weights, and
    /// no VRAM at all — which is what settled epic 06's open question: the TTS
    /// stops competing with a local LLM for the card. Driven as a subprocess
    /// until decision 56; now a library call, so there is no binary to install
    /// and no port.
    Kyutai,
    /// Phonon, loaded into **this** process through `ptts`.
    ///
    /// The only engine whose synthesis is a **stream**: one sentence arrives
    /// in about six pieces, the first in 67 to 141 ms, so audio starts before
    /// the sentence is finished. No port, no child, no orphan.
    ///
    /// Its catch is a licence, not a measurement: only its English model is
    /// open, every French one is CC-BY-NC and gated. See decision 55.
    #[default]
    #[serde(alias = "system")]
    Phonon,
}

impl Engine {
    /// The engine that actually speaks for this setting.
    ///
    /// Kyutai is suspended, so it resolves to Phonon. Applied at load time,
    /// which makes the screen, the speech thread and the next save agree.
    pub fn in_force(self) -> Self {
        match self {
            Engine::Kyutai => Engine::Phonon,
            other => other,
        }
    }
}

/// What ARIA sounds like.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Voice {
    /// Whether ARIA speaks at all. Unticked, it answers in writing.
    pub enabled: bool,

    /// Which engine does the speaking.
    pub engine: Engine,

    /// ARIA's language: what she hears, says and shows — `fr` or `en`.
    ///
    /// **The one language setting** (2026-12-02), kept under `voice` where it
    /// already was, so a settings file written before needs nothing: read
    /// through `aria_core::lang::Lang`, and an unknown tag is French.
    ///
    /// Shared by both engines on purpose: it is a fact about the user, not
    /// about an engine. Each translates it its own way — Phonon picks its
    /// voice catalogue by it, Pocket TTS names a model `french`.
    pub language: String,

    /// The Phonon side, kept separate for the same reason as the Kyutai one.
    pub phonon: Phonon,

    /// The Kyutai side, kept separate from [`Self::id`].
    ///
    /// Separate rather than one "voice" field for both, and that is not
    /// tidiness: the two name spaces have nothing in common, so a shared field
    /// would carry a Phonon identifier into Pocket TTS the moment someone
    /// switched engines to compare them. Each engine keeps what it was last
    /// set to, so switching back and forth costs nothing.
    pub kyutai: Kyutai,
}

/// How Pocket TTS should speak.
///
/// # Two fields fewer than it had, and that is the point of decision 56
///
/// It carried a `binary` path and a `port`, because the engine was a
/// subprocess: somebody had to download `pocket-tts.exe` by hand, and a port
/// can be taken. Linking the model deleted both questions rather than
/// answering them — there is no file to find and no port to argue over. A
/// settings file written before the switch still loads, `#[serde(default)]`
/// ignores the two stale keys, and nobody is asked to migrate anything.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Kyutai {
    /// A catalogued voice name, or empty for the language's own default —
    /// `estelle` in French, which is CC0.
    pub voice: String,

    /// int8 weights: less memory, slightly different sound.
    pub quantize: bool,
}

/// Which Phonon model, and which of its voices.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Phonon {
    /// A repository from `aria_voice::tts::phonon::MODELS`, or empty for the
    /// default — the English one, which is the only one with an open licence.
    pub model: String,

    /// A `voice_id` from the catalogue, or empty for the model's own voice.
    ///
    /// Both fields default to empty rather than to a name, so the engine
    /// resolves them itself — which means a settings file written before this
    /// engine existed picks up the open model rather than nothing.
    ///
    /// An identifier and not the name a person reads: `Noémie` is what the
    /// screen shows, `FXxJ9mANRq6BCTX5` is what survives the catalogue being
    /// reordered or relabelled upstream.
    pub voice: String,
}

/// The engine delegated sessions run on.
///
/// A section of its own since 2026-11-12, and that is the point of it: the two
/// posts are not the same job. The voice post is a dispatcher whose every word
/// is spoken, under a byte budget, never billed per token; a delegated session
/// is the one doing the work, and may be given reach the voice post never has
/// (decision 105). An engine good at one can be wrong for the other, so the
/// screen asks twice.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Delegation {
    /// An id from `aria_core::providers::engine::choices(Post::Delegation)`.
    pub engine: String,

    /// The binary for it, when that engine is a CLI.
    ///
    /// Separate from `agent.command` on purpose: the two posts may be two
    /// different programs, and sharing one field would make choosing a second
    /// engine for one post silently repoint the other.
    pub command: String,
    // No minimum version since 2026-11-19: the CLI is called, and a call that
    // fails says why. A `minimum_version` left in an old file is ignored.
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            // Claude Code again since 2026-11-19 (decision 127). Gemma was the
            // default for a day: faster and free, but too weak — it promised
            // tasks it never started. The local models stay a choice.
            engine: aria_core::providers::claude_code::ID.into(),
            command: std::env::var("ARIA_CLAUDE_BIN").unwrap_or_else(|_| "claude".into()),
            model: aria_core::agent::session::MODEL.into(),
            persona: String::new(),
            local: LocalAgent::default(),
            api: ApiAgent::default(),
        }
    }
}

impl Default for Delegation {
    fn default() -> Self {
        Self {
            engine: aria_core::providers::claude_code::ID.into(),
            command: std::env::var("ARIA_CLAUDE_BIN")
                .unwrap_or_else(|_| aria_core::providers::claude_code::DEFAULT_COMMAND.into()),
        }
    }
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            enabled: true,
            language: "fr".into(),
            engine: Engine::default(),
            kyutai: Kyutai::default(),
            phonon: Phonon::default(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            profile: Profile::Normal,
            stay_in_background: true,
            unload_audio_on_sleep: true,
            gpu: true,
            global_shortcut: "Ctrl+Alt+C".into(),
            name: Name::default(),
            wake: aria_voice::wake::Settings::default(),
            calibration: BTreeMap::new(),
            agent: Agent::default(),
            delegation: Delegation::default(),
            voice: Voice::default(),
            hooks: HooksInlet::default(),
            listen: Listen::default(),
            memory: MemorySettings::default(),
            // ARIA judges, which is what it did before this was a setting: a
            // new field must not change the behaviour of an install that has
            // never been near the screen that offers it.
            answers: aria_core::agent::Answers::AsNeeded,
            welcomed: false,
        }
    }
}

impl Config {
    /// The calibration for one input device, or the shipped defaults.
    ///
    /// Falls back on two grounds, and both matter. An **unknown** device has
    /// never been calibrated, which is the normal first run. An
    /// **implausible** stored value is refused outright — decision 38 says a
    /// calibration must never make the chain worse than the default, and that
    /// has to hold for a file someone hand-edited as much as for a wizard that
    /// went wrong.
    pub fn calibration_for(&self, device: &str) -> Calibration {
        match self.calibration.get(device) {
            Some(stored) if stored.is_plausible() => *stored,
            Some(_) => {
                tracing::warn!(device, "calibration out of bounds, defaults applied");
                Calibration::default()
            }
            None => Calibration::default(),
        }
    }

    /// Where the file lives, creating the directory if it is not there.
    pub fn path<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> anyhow::Result<PathBuf> {
        let dir = app.path().app_config_dir()?;
        std::fs::create_dir_all(&dir)?;
        Ok(dir.join("aria.toml"))
    }

    /// ARIA's language, from [`Voice::language`].
    pub fn lang(&self) -> aria_core::lang::Lang {
        aria_core::lang::Lang::from_tag_or_default(&self.voice.language)
    }

    /// Read the file, or hand back the defaults.
    ///
    /// A missing file is the normal first run, not an error. A **malformed**
    /// file is different and is logged loudly: silently resetting someone's
    /// settings because one line failed to parse is how a shortcut they
    /// configured stops working with no explanation.
    pub fn load(path: &std::path::Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Self>(&text) {
                Ok(mut config) => {
                    // One of the languages ARIA speaks, as its tag.
                    config.voice.language = config.lang().tag().into();
                    let engine = config.voice.engine.in_force();
                    if engine != config.voice.engine {
                        tracing::warn!(
                            "voice engine {:?} suspended, {engine:?} instead",
                            config.voice.engine
                        );
                        config.voice.engine = engine;
                    }
                    // Silencing ARIA is the orb's job, not a setting: with the
                    // switch gone from the screen, `false` here would leave
                    // her mute with nothing to undo it.
                    if !config.voice.enabled {
                        tracing::warn!("voice off in aria.toml: turned back on, the orb handles it");
                        config.voice.enabled = true;
                    }
                    // The name is no longer a setting: ARIA is called Aria.
                    // Spellings learned for another name are worthless, so a
                    // renamed config starts over rather than keeping them.
                    if config.name.canonical != Name::default().canonical {
                        tracing::warn!(
                            "name {:?} ignored: the assistant is called Aria",
                            config.name.canonical
                        );
                        config.name = Name::default();
                    }
                    // A voice taken out of the catalogue (`cosette`, on
                    // 2026-11-22) falls back on the language's default.
                    let kyutai = config.voice.kyutai.voice.trim();
                    if !kyutai.is_empty()
                        && !aria_voice::tts::kyutai::VOICES.iter().any(|v| v.id == kyutai)
                    {
                        tracing::warn!(voice = kyutai, "voice removed from the catalogue: default voice");
                        config.voice.kyutai.voice.clear();
                    }
                    if !config.wake.is_plausible() {
                        tracing::warn!(wake = ?config.wake, "wake word settings out of bounds, defaults applied");
                        config.wake = aria_voice::wake::Settings::default();
                    }
                    config
                }
                Err(e) => {
                    tracing::error!(
                        "{} will not parse, falling back to defaults \
                         (the file is left untouched): {e}",
                        path.display()
                    );
                    Self::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                tracing::error!("{} cannot be read: {e}", path.display());
                Self::default()
            }
        }
    }

    /// Write the file.
    ///
    /// Through a temporary file and a rename, so an interrupted write leaves
    /// the old settings rather than half of the new ones. Cheap here, and the
    /// failure it avoids — an empty config after a crash — is the kind nobody
    /// connects back to its cause.
    pub fn save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let text = toml::to_string_pretty(self)?;
        let temporary = path.with_extension("toml.new");
        std::fs::write(&temporary, text)?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    }
}

/// The locale the streaming ear is told to listen for.
///
/// A locale rather than [`aria_core::lang::Lang::tag`]'s bare code, because
/// these are the two spellings the model's own documentation names. The build
/// that cares is Nemotron, which otherwise decides the language for itself and
/// is measurably less accurate for it; Parakeet has no language prompt and
/// ignores this entirely.
pub fn asr_locale(lang: aria_core::lang::Lang) -> &'static str {
    match lang {
        aria_core::lang::Lang::Fr => "fr-FR",
        aria_core::lang::Lang::En => "en-US",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Windows voice is gone and Kyutai is suspended: a file written for
    /// either still loads, and speaks with Phonon.
    #[test]
    fn a_retired_or_suspended_engine_reads_as_phonon() {
        let system: Config = toml::from_str("[voice]\nengine = \"system\"\nid = \"x\"").unwrap();
        assert_eq!(system.voice.engine, Engine::Phonon);
        let kyutai: Config = toml::from_str("[voice]\nengine = \"kyutai\"").unwrap();
        assert_eq!(kyutai.voice.engine.in_force(), Engine::Phonon);
        assert_eq!(Config::default().voice.engine, Engine::Phonon);
    }

    /// Local unless opened, and an address that does not read stays local.
    #[test]
    fn the_hooks_inlet_stays_local_unless_opened() {
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        let mut inlet = HooksInlet { network: false, address: "192.168.1.20".into() };
        assert_eq!(inlet.ip(), (local, None));
        inlet.network = true;
        assert_eq!(inlet.ip(), (std::net::IpAddr::from([192, 168, 1, 20]), None));
        inlet.address = "ma-machine".into();
        assert!(matches!(inlet.ip(), (ip, Some(_)) if ip == local));
    }

    #[test]
    fn the_defaults_round_trip_through_toml() {
        let config = Config::default();
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
    }

    #[test]
    fn a_partial_file_keeps_the_defaults_for_what_it_omits() {
        // `#[serde(default)]` on the struct: adding a setting must not make
        // every existing config file unreadable.
        let config: Config = toml::from_str("profile = \"strict\"").unwrap();
        assert_eq!(config.profile, Profile::Strict);
        assert_eq!(config.global_shortcut, Config::default().global_shortcut);
        // A file written before the setting existed keeps the behaviour it
        // had: ARIA judging answer by answer. Anything else would change how
        // an install already in use speaks, the first time it is started.
        assert_eq!(config.answers, aria_core::agent::Answers::AsNeeded);
    }

    /// A file written before the GPU switch existed keeps the GPU: off would
    /// silently move the model to the CPU on the next start.
    #[test]
    fn an_older_file_keeps_the_gpu() {
        let config: Config = toml::from_str("[agent.local]\nargs = [\"-t\", \"8\"]").unwrap();
        assert!(config.gpu);
        assert_eq!(config.agent.local.server_args(config.gpu), ["-t", "8"]);
    }

    /// A file from before these settings keeps the full ear and the deep
    /// search, and gets the calmer interruption.
    #[test]
    fn an_older_file_keeps_the_full_ear_and_the_deep_search() {
        let config: Config = toml::from_str("profile = \"normal\"").unwrap();
        assert_eq!(config.listen.asr, aria_voice::asr::Variant::Full);
        assert_eq!(config.listen.interruption, crate::voice::Sensitivity::Normal);
        assert!(config.memory.deep_search);
        let light: Config =
            toml::from_str("[listen]\nasr = \"light\"\ninterruption = \"low\"").unwrap();
        assert_eq!(light.listen.asr, aria_voice::asr::Variant::Light);
        assert_eq!(light.listen.interruption, crate::voice::Sensitivity::Low);
    }

    /// `int8` was what the light ear was called until 2026-12-22, when it
    /// turned out that build transcribed nothing and was replaced by fp16.
    ///
    /// The old spelling has to keep parsing, and this is not pedantry about
    /// file formats: someone who ticked « light » asked for a smaller model,
    /// not for a particular quantisation. Drop the alias and their config
    /// fails to read that field, serde falls back to the default, and the
    /// machine that was chosen for having little memory silently loads the
    /// 2.5 GB build.
    #[test]
    fn the_old_name_of_the_light_ear_still_reads() {
        let config: Config = toml::from_str("[listen]\nasr = \"int8\"").unwrap();
        assert_eq!(config.listen.asr, aria_voice::asr::Variant::Light);
    }

    /// A file from before the API post reads as the first preset, with no key
    /// and therefore a post that will not start — which is right: nobody who
    /// has not chosen this engine should find themselves on it.
    #[test]
    fn an_older_file_reads_the_api_post_as_the_first_preset_and_no_key() {
        use aria_core::agent::api;

        let config: Config = toml::from_str("profile = \"normal\"").unwrap();
        assert_ne!(config.agent.engine, api::ID, "never the default");
        let empty = &config.agent.api;
        assert_eq!(empty.preset().id, api::ANTHROPIC.id);
        assert_eq!(empty.base_url(), api::ANTHROPIC.base_url);
        assert_eq!(empty.wire(), api::Wire::Anthropic);
        // The file carries no key, and there is no field for one in it.
        assert!(!toml::to_string_pretty(&config).unwrap().contains("key"));
    }

    /// A preset's wire is the preset's: a file cannot point `provider =
    /// "anthropic"` at `chat/completions`, which would be a preset that means
    /// nothing. The typed address, which has no wire of its own, keeps the one
    /// the file gives it.
    #[test]
    fn a_preset_decides_its_own_wire_and_only_a_typed_address_is_told_one() {
        use aria_core::agent::api;

        let misled = ApiAgent {
            provider: api::ANTHROPIC.id.into(),
            base_url: String::new(),
            wire: api::Wire::OpenAi,
        };
        assert_eq!(misled.wire(), api::Wire::Anthropic);

        // A proxy in front of a known provider: the address is the user's, the
        // wire is still the provider's.
        let proxied = ApiAgent {
            base_url: "https://llm.example.test/anthropic".into(),
            ..misled
        };
        assert_eq!(proxied.base_url(), "https://llm.example.test/anthropic");
        assert_eq!(proxied.wire(), api::Wire::Anthropic);

        let typed = ApiAgent {
            provider: api::CUSTOM.id.into(),
            base_url: "http://192.168.1.20:8000/v1".into(),
            wire: api::Wire::OpenAi,
        };
        assert_eq!(typed.base_url(), "http://192.168.1.20:8000/v1");
        assert_eq!(typed.wire(), api::Wire::OpenAi);
        // And a typed address that says Anthropic is believed: the wire is the
        // only thing the user can tell us about an endpoint we do not know.
        let typed = ApiAgent { wire: api::Wire::Anthropic, ..typed };
        assert_eq!(typed.wire(), api::Wire::Anthropic);
    }

    #[test]
    fn the_gpu_switch_off_keeps_the_model_off_every_device() {
        let local = LocalAgent { args: vec!["-t".into(), "8".into()], ..Default::default() };
        assert_eq!(local.server_args(false), ["--device", "none", "-t", "8"]);
    }

    #[test]
    fn the_default_shortcut_avoids_the_windows_key() {
        // Decision 9, and the reason is not taste: Windows 11 reassigns Win+C
        // to Copilot.
        assert!(
            !Config::default()
                .global_shortcut
                .to_lowercase()
                .contains("super")
        );
        assert!(
            !Config::default()
                .global_shortcut
                .to_lowercase()
                .contains("win")
        );
    }
}

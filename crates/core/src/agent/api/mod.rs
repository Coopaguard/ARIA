//! The main agent on a **completion API**, reached over HTTP.
//!
//! The fourth kind of voice post, after the CLI, ACP and the local model. Asked
//! for by the user on 2026-12-12: the Anthropic API in their own case, but the
//! engine must work against any provider — a base URL chosen from a list or
//! typed by hand, and an API key.
//!
//! ```text
//!   Told ──► engine ──► POST <base>/v1/messages      (Anthropic wire)
//!              │        POST <base>/chat/completions (OpenAI wire)
//!              │                                │
//!              │◄────── text deltas, tool calls ┘
//!              │
//!              ├──► Speech::Delta / ToolUse / Finished ──► pilot::read (unchanged)
//!              └──► VoiceTools::call, in process — the same tools
//! ```
//!
//! # Reopening a decision on purpose
//!
//! [`crate::agent`]'s own header records the decision of 2026-10-24: **the main
//! agent is never billed per token**, and the Messages API is therefore out of
//! scope for this post. That is reopened here, by the user, on 2026-12-12 —
//! and it is reopened rather than quietly contradicted, because the argument
//! behind it still holds for the *default*. So:
//!
//! - no API engine is ever the default, and none is picked at a fresh install
//!   by `app/src/engines.rs`'s `first_engine`; it is chosen by hand;
//! - the voice post still asks for the cheapest model an engine has, and on the
//!   Anthropic preset that is [`crate::agent::session::MODEL`], the same Haiku
//!   the CLI post runs;
//! - the settings screen says in words that this post is billed per token.
//!
//! What the user gains for that bill is a post that needs no CLI installed and
//! no model on disk, which is the whole of the request.
//!
//! # Two wire formats, and why not one
//!
//! An OpenAI-compatible client would reach the Anthropic API through its
//! compatibility endpoint, and that was rejected: a compatibility layer is the
//! one path a provider does not test its own features against, and the user's
//! own case is the Anthropic API. So the engine speaks **two** wires
//! ([`Wire`]), and a preset says which. Every other provider the presets name
//! is OpenAI-compatible, which is also what a hand-typed gateway almost always
//! is — so the second wire is not a cost paid for one provider.
//!
//! The catalogue is rendered once per wire ([`catalogue`]) from the single
//! source every other post reads, [`crate::mcp::voice::published`]. A second
//! copy is the copy that drifts.
//!
//! # Permissions: a rule, not a relay, and not a static policy
//!
//! [`crate::providers::engine`] frames this as relay-or-[`StaticPolicy`], but
//! that pair belongs to the **delegation** post, which is behind
//! [`crate::providers::AgentProvider`]. The voice post is not, and has never
//! had a relay of its own worth the name: its policy is already a *rule*, in
//! [`crate::mcp::voice::approve`] —
//!
//! > the only tools that exist here are ARIA's own, and those are allowed by
//! > construction. Anything else arriving here is a tool the catalogue never
//! > published, which is a bug or an escape, and is refused.
//!
//! This engine enforces that rule **in process**, on the name the model wrote,
//! before anything runs: see [`callable`]. It holds no shell, no editor and no
//! file tool, so there is nothing for a profile to loosen. The four profiles
//! keep meaning exactly what they meant — they are read one floor down, by the
//! delegated session, which is still a CLI with its relay, its pattern registry
//! and its cards. `bypassPermissions` has no equivalent here and gains none.
//!
//! [`StaticPolicy`]: crate::providers::StaticPolicy

pub mod client;
pub mod engine;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use engine::{ApiAgent, Input};

/// The engine id, as `aria.toml` and the settings screen spell it.
///
/// **One id for every provider**, with the provider named beside it in
/// `agent.api` — the same shape the local engine's `agent.local` has. The
/// alternative, one engine id per provider, would have put the base URL inside
/// the id and left no room for the one thing the user asked for by name: a URL
/// typed by hand.
pub const ID: &str = "api";

/// Where the key lives in the system store, and under what name.
///
/// The store is [`crate::hooks::Secrets`] — the platform's own keyring, held in
/// `app/`. **Not the `ask_secret` path**: that one exists for a secret a
/// *session* asks for mid-run, checks that a hook declares it, and waits for
/// the user; this key is typed into ARIA's own settings screen before anything
/// runs, and read at start-up. The vault is the right half to reuse; the ask is
/// not, and reusing it would have meant inventing a hook that does not exist.
///
/// The scope holds a `.`, which [`crate::hooks::is_hook_id`] refuses — so no
/// hook folder can ever be named this and collide with it.
pub const SECRET_SCOPE: &str = "aria.api";
/// The secret's name under [`SECRET_SCOPE`]. Lowercase ASCII, as
/// [`crate::hooks::manifest::is_secret_name`] requires.
pub const SECRET_NAME: &str = "key";

/// How a provider wants to be spoken to.
///
/// Two, and each is measured against its own documentation rather than guessed
/// from the other: the request body, the authentication header and the shape of
/// a tool call all differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wire {
    /// The Anthropic Messages API: `POST /v1/messages`, `x-api-key`,
    /// `anthropic-version`, content blocks, `input_schema`.
    #[default]
    Anthropic,
    /// `POST /chat/completions`, `Authorization: Bearer`, `choices[].delta`,
    /// `parameters`. What every other preset here speaks, and what a gateway
    /// typed by hand almost always speaks.
    OpenAi,
}

impl Wire {
    /// The path appended to the base URL.
    pub fn path(self) -> &'static str {
        match self {
            Wire::Anthropic => "/v1/messages",
            Wire::OpenAi => "/chat/completions",
        }
    }

    /// What the settings screen calls it.
    pub fn label(self) -> &'static str {
        match self {
            Wire::Anthropic => "Anthropic (Messages)",
            Wire::OpenAi => "OpenAI (chat/completions)",
        }
    }

    /// Every wire, in the order the screen lists them.
    pub const ALL: [Wire; 2] = [Wire::Anthropic, Wire::OpenAi];
}

/// One provider the settings screen offers without the user typing an address.
///
/// Base URL and wire only. **No model list**, and that is deliberate: this
/// project's standing rule is that a fact about somebody else's product is
/// referenced or re-measured and never restated from memory, and a per-provider
/// model catalogue would rot within the month. The model is a field the user
/// fills, with one suggestion where there is a defensible one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Preset {
    /// What `agent.api.provider` holds.
    pub id: &'static str,
    pub display_name: &'static str,
    /// Empty for [`CUSTOM`], where the user types it.
    pub base_url: &'static str,
    pub wire: Wire,
    /// The model to start on when the field is empty. Empty where naming one
    /// would be a guess.
    pub model: &'static str,
}

/// The user's own case, and the only preset whose wire is not OpenAI's.
pub const ANTHROPIC: Preset = Preset {
    id: "anthropic",
    display_name: "Anthropic",
    base_url: "https://api.anthropic.com",
    wire: Wire::Anthropic,
    // The same model the CLI post runs, for the same reason: this post answers
    // every sentence, so the cheapest and fastest is the right answer here
    // rather than a compromise. See `super::session::MODEL`.
    model: super::session::MODEL,
};

pub const OPENAI: Preset = Preset {
    id: "openai",
    display_name: "OpenAI",
    base_url: "https://api.openai.com/v1",
    wire: Wire::OpenAi,
    model: "",
};

pub const MISTRAL: Preset = Preset {
    id: "mistral",
    display_name: "Mistral",
    base_url: "https://api.mistral.ai/v1",
    wire: Wire::OpenAi,
    model: "",
};

pub const OPENROUTER: Preset = Preset {
    id: "openrouter",
    display_name: "OpenRouter",
    base_url: "https://openrouter.ai/api/v1",
    wire: Wire::OpenAi,
    model: "",
};

/// A base URL and a wire the user types themselves.
///
/// Asked for by name on 2026-12-12, and it is what makes this engine a general
/// one: a gateway on the local network, a provider nobody here has heard of, a
/// proxy in front of one of the presets above.
pub const CUSTOM: Preset = Preset {
    id: "custom",
    display_name: "Autre (adresse saisie)",
    base_url: "",
    wire: Wire::OpenAi,
    model: "",
};

/// Every preset, in the order the settings screen lists them.
pub fn presets() -> [Preset; 5] {
    [ANTHROPIC, OPENAI, MISTRAL, OPENROUTER, CUSTOM]
}

/// The preset an id names, or [`ANTHROPIC`].
///
/// Falls back rather than failing, like every other id read out of
/// `aria.toml`: a typo there must cost a setting and not the assistant.
pub fn preset(id: &str) -> Preset {
    presets()
        .into_iter()
        .find(|preset| preset.id == id.trim())
        .unwrap_or(ANTHROPIC)
}

impl crate::Core {
    /// The key, from the system store. `None` when none is saved.
    ///
    /// The one reader. It is called at start-up, by `app/src/pilot.rs`, and
    /// what it returns goes into [`ApiConfig::key`] and nowhere else — not into
    /// a log line, not onto the event stream, not into an error message.
    pub fn api_key(&self) -> Option<String> {
        self.secrets()
            .get(SECRET_SCOPE, SECRET_NAME)
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty())
    }

    /// Whether a key is saved. **What the window is told**, never the value.
    pub fn has_api_key(&self) -> bool {
        self.api_key().is_some()
    }

    /// The user typed one in the settings. Straight into the store.
    ///
    /// The reason in the user's language when the store refuses — there may be
    /// no keyring at all, in which case nothing is written anywhere and the
    /// screen has to say so rather than pretend.
    pub fn set_api_key(&self, key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() {
            return Err(crate::tr!(fr: "Rien n'a été saisi.", en: "Nothing was typed.").into());
        }
        if key.chars().count() > crate::hooks::secrets::VALUE_MAX {
            return Err(crate::tr!(
                fr: format!("{} caractères au plus.", crate::hooks::secrets::VALUE_MAX),
                en: format!("{} characters at most.", crate::hooks::secrets::VALUE_MAX),
            ));
        }
        self.secrets().set(SECRET_SCOPE, SECRET_NAME, key)?;
        // The name of the thing, never the thing.
        tracing::info!("the API key was saved in the system store");
        Ok(())
    }

    /// Erase it. The post keeps running on the key it already read; the next
    /// start has none, and says so.
    pub fn forget_api_key(&self) {
        self.secrets().delete(SECRET_SCOPE, SECRET_NAME);
        tracing::info!("the API key was erased from the system store");
    }
}

/// How to start the API post.
///
/// Built in `app/`, like [`super::local::LocalConfig`]: the core receives what
/// it is given and never goes looking for a home directory or a keyring.
#[derive(Clone, Debug)]
pub struct ApiConfig {
    /// The base URL, already resolved: the preset's, or the typed one.
    pub base_url: String,
    pub wire: Wire,
    /// The model, in full. Never an alias — the fault
    /// [`super::session::MODEL`] documents applies to every provider.
    pub model: String,
    /// The key, read from the store at start-up. **Never logged, never put in
    /// an error message, never shown to a model.**
    pub key: String,
    pub persona: String,
    pub skills: Option<String>,
    /// `~/.aria/AGENTS.md`, read here: there is no flag to read it for us.
    pub instructions_file: Option<PathBuf>,
}

impl ApiConfig {
    /// The system prompt: the shipped rules, the skills line, the persona, then
    /// the user's own file — the order every other post applies them in.
    ///
    /// No equivalent of [`super::local::LOCAL_RULES`]. Those exist because a
    /// 4B model reads the shared prompt to the letter; a model behind a paid
    /// API is at least as capable as the Haiku the prompt was tested against,
    /// so adding clarifications written for a small model would be writing
    /// around a fault nobody has measured here.
    pub fn system_prompt(&self) -> String {
        let mut prompt = super::session::prompt_with(&self.persona, self.skills.as_deref());
        if let Some(file) = &self.instructions_file {
            match std::fs::read_to_string(file) {
                Ok(text) if !text.trim().is_empty() => {
                    prompt.push_str("\n\n");
                    prompt.push_str(text.trim());
                }
                Ok(_) => {}
                // Not fatal, as everywhere else: a file that cannot be read
                // costs its instructions, never the post.
                Err(e) => tracing::warn!("{} unreadable: {e}", file.display()),
            }
        }
        prompt
    }

    /// What is wrong with this configuration, in the user's language.
    ///
    /// Checked before a request goes out, so the failure is a sentence under
    /// the orb rather than a 401 the user has to read a log to find.
    pub fn problem(&self) -> Option<String> {
        if self.key.trim().is_empty() {
            return Some(crate::tr!(
                fr: "Aucune clé d'API enregistrée : saisis-la dans les réglages.",
                en: "No API key saved: type it in the settings.",
            ).into());
        }
        if client::Endpoint::parse(&self.base_url, self.wire).is_err() {
            return Some(crate::tr!(
                fr: format!("L'adresse « {} » n'est pas une URL http(s) utilisable.", self.base_url.trim()),
                en: format!("The address « {} » is not a usable http(s) URL.", self.base_url.trim()),
            ));
        }
        if self.model.trim().is_empty() {
            return Some(crate::tr!(
                fr: "Aucun modèle nommé : saisis-le dans les réglages.",
                en: "No model named: type it in the settings.",
            ).into());
        }
        None
    }
}

/// Whether the model may run the tool it just named.
///
/// The voice post's rule, enforced on the bare name the model wrote. See this
/// module's header for why this is a rule and not a relay, and
/// [`crate::mcp::voice::callable_bare`] for the one list it reads.
pub fn callable(name: &str) -> bool {
    crate::mcp::voice::callable_bare(name)
}

/// What is said back to the model when it names a tool that does not exist.
///
/// Said to the model rather than silently dropped: a model that is told its
/// call was refused tries something else, where silence ends the turn with the
/// user waiting. English, because only a model reads it.
pub fn refused(name: &str) -> String {
    format!("ARIA has no tool {name}, and nothing was run.")
}

/// The published tools, as the provider's own wire wants them.
///
/// Derived from the one catalogue, like the MCP routes and
/// [`super::local::engine::openai_tools`].
pub fn catalogue(wire: Wire) -> Vec<Value> {
    crate::mcp::voice::published()
        .into_iter()
        .map(|spec| match wire {
            Wire::Anthropic => json!({
                "name": spec.name,
                "description": spec.description,
                "input_schema": spec.schema,
            }),
            Wire::OpenAi => json!({
                "type": "function",
                "function": {
                    "name": spec.name,
                    "description": spec.description,
                    "parameters": spec.schema,
                },
            }),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn every_preset_is_found_by_its_own_id() {
        for preset in presets() {
            assert_eq!(preset.id, super::preset(preset.id).id);
        }
        // A typo costs a setting, never the assistant.
        assert_eq!(preset("anthropique").id, ANTHROPIC.id);
        assert_eq!(preset("").id, ANTHROPIC.id);
    }

    /// Only the user's own case speaks the Anthropic wire; everything else
    /// offered is OpenAI-compatible, which is also what a typed gateway is.
    #[test]
    fn one_preset_speaks_the_anthropic_wire_and_the_rest_speak_the_other() {
        assert_eq!(ANTHROPIC.wire, Wire::Anthropic);
        for preset in presets().into_iter().filter(|p| p.id != ANTHROPIC.id) {
            assert_eq!(preset.wire, Wire::OpenAi, "{}", preset.id);
        }
        // Only the one preset we have a defensible answer for names a model.
        assert_eq!(ANTHROPIC.model, super::super::session::MODEL);
        assert!(OPENAI.model.is_empty());
        // And the typed one names no address, which is the point of it.
        assert!(CUSTOM.base_url.is_empty());
        assert!(presets().iter().filter(|p| p.base_url.is_empty()).count() == 1);
    }

    /// Each wire names the tools the way its provider documents, and both are
    /// the same catalogue — never a second copy.
    #[test]
    fn the_catalogue_is_rendered_in_each_wires_own_shape() {
        let published = crate::mcp::voice::published();
        let names: Vec<&str> = published.iter().map(|spec| spec.name).collect();
        assert!(names.contains(&"delegate_task"), "{names:?}");

        let anthropic = catalogue(Wire::Anthropic);
        assert_eq!(anthropic.len(), published.len());
        for (tool, spec) in anthropic.iter().zip(&published) {
            assert_eq!(tool["name"], spec.name);
            assert_eq!(tool["input_schema"], spec.schema);
            assert_eq!(tool["description"], spec.description);
            assert!(tool.get("function").is_none(), "not the other wire's shape");
            assert!(tool.get("parameters").is_none());
        }

        let openai = catalogue(Wire::OpenAi);
        assert_eq!(openai.len(), published.len());
        for (tool, spec) in openai.iter().zip(&published) {
            assert_eq!(tool["type"], "function");
            assert_eq!(tool["function"]["name"], spec.name);
            assert_eq!(tool["function"]["parameters"], spec.schema);
            assert!(tool["function"].get("input_schema").is_none());
        }
    }

    /// `run_action` is unbacked and `approve` is the relay's: neither is ever
    /// put in front of a model here. The guard is `mcp::voice::published`, and
    /// this is the test that notices if it stops being.
    #[test]
    fn nothing_unpublished_reaches_the_provider() {
        for wire in Wire::ALL {
            let names: Vec<String> = catalogue(wire)
                .iter()
                .map(|tool| match wire {
                    Wire::Anthropic => tool["name"].as_str().unwrap().to_string(),
                    Wire::OpenAi => tool["function"]["name"].as_str().unwrap().to_string(),
                })
                .collect();
            assert!(!names.contains(&"run_action".to_string()), "{names:?}");
            assert!(!names.contains(&"approve".to_string()));
            assert!(!names.contains(&"capture_screen".to_string()));
        }
    }

    /// The policy: ARIA's own tools and nothing else. `answer_request` is
    /// callable even on a turn whose catalogue does not describe it — which is
    /// the whole reason `callable_bare` exists rather than a check on
    /// `published`.
    #[test]
    fn the_policy_allows_arias_own_tools_and_refuses_everything_else() {
        assert!(callable("delegate_task"));
        assert!(callable("recall"));
        assert!(callable("remember"));
        assert!(callable("answer_request"), "permitted always, described rarely");
        // Nothing of a coding agent's, nothing unbacked, nothing invented.
        for name in ["Bash", "Read", "Write", "run_action", "approve", "", "DELEGATE_TASK"] {
            assert!(!callable(name), "{name}");
        }
        assert!(refused("Bash").contains("Bash"));
    }

    /// The scope cannot collide with a hook, because a hook id may hold no dot.
    #[test]
    fn the_keys_scope_can_never_be_a_hook() {
        assert!(!crate::hooks::is_hook_id(SECRET_SCOPE));
        assert!(crate::hooks::manifest::is_secret_name(SECRET_NAME));
    }

    /// The key goes to the store and comes back from it; the window is told
    /// only whether there is one.
    #[test]
    fn the_key_lives_in_the_store_and_the_window_learns_only_that_it_exists() {
        let core = crate::Core::new();
        // No store at all: nothing is written anywhere, and the screen is told
        // why rather than shown a key that was never saved.
        assert!(core.set_api_key("sk-whatever").is_err());
        assert!(!core.has_api_key());

        let store = Arc::new(crate::hooks::secrets::tests::Memory::default());
        core.attach_secrets(store.clone());
        assert!(!core.has_api_key());
        assert!(core.set_api_key("  ").is_err(), "an empty value is not a key");

        core.set_api_key(" sk-typed-in-the-settings ").unwrap();
        assert!(core.has_api_key());
        assert_eq!(core.api_key().as_deref(), Some("sk-typed-in-the-settings"));
        assert_eq!(
            crate::hooks::Secrets::get(&*store, SECRET_SCOPE, SECRET_NAME).as_deref(),
            Some("sk-typed-in-the-settings"),
            "trimmed once, on the way in"
        );

        core.forget_api_key();
        assert!(!core.has_api_key());
        assert_eq!(core.api_key(), None);
    }

    fn config() -> ApiConfig {
        ApiConfig {
            base_url: ANTHROPIC.base_url.into(),
            wire: Wire::Anthropic,
            model: ANTHROPIC.model.into(),
            key: "sk-not-a-real-key".into(),
            persona: String::new(),
            skills: None,
            instructions_file: None,
        }
    }

    /// Each of the three things that can be missing is said, in order, before
    /// a request goes out — so the failure is a sentence and not a 401.
    #[test]
    fn a_configuration_that_cannot_work_says_so_before_the_first_request() {
        assert_eq!(config().problem(), None);

        let no_key = ApiConfig { key: "  ".into(), ..config() };
        assert!(no_key.problem().is_some());

        let bad_url = ApiConfig { base_url: "api.anthropic.com".into(), ..config() };
        assert!(bad_url.problem().is_some(), "a bare host is not a URL");

        let no_model = ApiConfig { model: String::new(), ..config() };
        assert!(no_model.problem().is_some());

        // And nothing said carries the key.
        for broken in [no_key, bad_url, no_model] {
            let said = broken.problem().unwrap_or_default();
            assert!(!said.contains("sk-"), "{said}");
        }
    }

    /// The persona comes after the shipped rules — a preference never outranks
    /// a rule — and the user's file after both.
    #[test]
    fn the_prompt_puts_the_rules_first_and_the_users_file_last() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("AGENTS.md");
        std::fs::write(&file, "Appelle-moi commandant.").unwrap();
        let config = ApiConfig {
            persona: "Tutoie-moi.".into(),
            instructions_file: Some(file),
            ..config()
        };
        let prompt = config.system_prompt();
        let rules = prompt.find("Absolute rules").expect("shared rules");
        let persona = prompt.find("Tutoie-moi.").expect("persona");
        let theirs = prompt.find("Appelle-moi commandant.").expect("their file");
        assert!(rules < persona && persona < theirs, "{prompt}");
    }
}

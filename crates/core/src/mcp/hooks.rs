//! The hooks, as a delegated session manages them. See [`crate::hooks`].
//!
//! # Why on the sessions' post and not the voice post
//!
//! The voice post's catalogue is held under 3150 bytes by a test, with 133 to
//! spare on 2026-11-27: a tool does not fit. And it does not need to — « liste
//! mes hooks », « coupe celui des mails » are delegated like any other task,
//! and creating a hook already is.
//!
//! # Which are answered without asking
//!
//! Two, decided with the user on 2026-11-27 after seeing the card: `hooks_list`
//! reads names, states and the *names* of secrets, never a value; and
//! `ask_secret`, whose card said nothing the form does not say better, and
//! whose form is itself the user's yes or no. See [`is_unasked`].
//!
//! `hook_set_enabled` goes through the relay like any tool. **Trying and
//! deleting do not rely on it**: in `auto` mode the CLI approves calls itself
//! and the relay is never asked, which is how a session validated its own hook
//! on 2026-11-27. Both ask the user from inside, through
//! [`crate::Core::confirm`]. A trial is the validation (2026-11-28): one run,
//! the user's verdict, the next run, the user's verdict; the first card
//! carries the script. There is no separate tool to validate.

/// The hooks' tools answered without a permission card.
pub fn is_unasked(naming: crate::providers::McpToolNaming, tool: &str) -> bool {
    ["hooks_list", "ask_secret"]
        .iter()
        .any(|name| naming.matches(tool, super::SERVER_NAME, name))
}

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{ErrorData, tool, tool_router};

use super::{Relay, deny};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct HookId {
    /// The hook's folder name under ~/.aria/hooks.
    pub id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SecretAsk {
    /// The hook, which must declare the secret in `secrets`.
    pub hook: String,
    /// The secret's name in `secrets`.
    pub name: String,
    /// What the user is to type, in French: « Mot de passe de la boîte mail ».
    pub label: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct WebhookName {
    /// What the user sees and hears: « Builds ».
    pub name: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct HookSwitch {
    pub id: String,
    pub enabled: bool,
}

fn text(body: impl Into<String>) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::success(vec![ContentBlock::text(body.into())]))
}

#[tool_router(router = hooks_router, vis = "pub(crate)")]
impl Relay {
    #[tool(
        name = "hooks_list",
        description = "Lists ARIA's hooks (~/.aria/hooks): state, rhythm, last runs."
    )]
    pub async fn hooks_list(&self) -> Result<CallToolResult, ErrorData> {
        let Some(hooks) = self.core.hooks() else {
            return Ok(deny("Hooks are not available."));
        };
        let rows = self.core.hook_list();
        text(format!(
            "Folder: {}\n{}",
            hooks.root().display(),
            serde_json::to_string(&rows).unwrap_or_default()
        ))
    }

    #[tool(
        name = "hook_trial",
        description = "Tries a hook in front of the user and has it approved: one run, they \
             judge the result; if it suits, a second run, they judge again. Two \
             results that suit approve the hook, which then runs on its own. Waits \
             for their answers."
    )]
    pub async fn hook_trial(
        &self,
        Parameters(params): Parameters<HookId>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let Some(session) = self.session_of(&context) else {
            return Ok(deny("ARIA could not tie this trial to a session."));
        };
        // The user's cards, whatever the CLI's mode: see `Core::confirm`.
        match self.core.guided_trial(session, &params.id).await {
            Ok(said) => text(said),
            Err(e) => Ok(deny(&e.to_string())),
        }
    }

    #[tool(
        name = "hook_run",
        description = "Runs an active hook once, now (« check my mail »), and returns its \
             result. Waits for the run to end."
    )]
    pub async fn hook_run(&self, Parameters(params): Parameters<HookId>) -> Result<CallToolResult, ErrorData> {
        match self.core.hook_run_for_session(&params.id).await {
            Ok(answer) => text(answer),
            Err(e) => Ok(deny(&e.to_string())),
        }
    }

    #[tool(name = "hook_set_enabled", description = "Turns an approved hook on or off.")]
    pub async fn hook_set_enabled(
        &self,
        Parameters(params): Parameters<HookSwitch>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.core.hook_set_enabled(&params.id, params.enabled) {
            Ok(()) => text(if params.enabled { "On." } else { "Off." }),
            Err(e) => Ok(deny(&e.to_string())),
        }
    }

    #[tool(
        name = "ask_secret",
        description = "Asks the user for a secret a hook declares (password, token). ARIA \
             shows its own form: you never see the value, the script receives it \
             as ARIA_SECRET_<NAME>. Waits for their answer."
    )]
    pub async fn ask_secret(
        &self,
        Parameters(params): Parameters<SecretAsk>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.core.ask_secret(&params.hook, &params.name, &params.label).await {
            Ok(true) => text(format!("The secret « {} » is saved.", params.name)),
            Ok(false) => Ok(deny("The user cancelled: nothing is saved.")),
            Err(e) => Ok(deny(&e.to_string())),
        }
    }

    #[tool(
        name = "create_webhook",
        description = "Creates a webhook hook for a program the user writes themselves \
             (n8n, a script of theirs): returns its address; its key is shown to the user \
             in the Hooks tab, never to you."
    )]
    pub async fn create_webhook(
        &self,
        Parameters(params): Parameters<WebhookName>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.core.hook_webhook_hand(&params.name) {
            Ok((id, url)) => text(format!(
                "Webhook « {id} » created. Address: {}. Its key was shown to the user in the \
                 Hooks tab, once: you do not see it. Tell them to copy it, with the address, \
                 into their program, which sends POST with the header Authorization: Bearer \
                 <key>. Its first two posts are its trial.",
                url.as_deref().unwrap_or("the hooks inlet is not open")
            )),
            Err(e) => Ok(deny(&e.to_string())),
        }
    }

    #[tool(
        name = "hook_delete",
        description = "Deletes a hook, its folder and its secrets, once the user agrees."
    )]
    pub async fn hook_delete(
        &self,
        Parameters(params): Parameters<HookId>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let Some(session) = self.session_of(&context) else {
            return Ok(deny("ARIA could not tie this deletion to a session."));
        };
        let name = self
            .core
            .hooks()
            .map_or_else(|| params.id.clone(), |h| h.name(&params.id));
        let decision = self
            .core
            .confirm(
                session,
                "hook_delete",
                params.id.clone(),
                crate::tr!(fr: format!("supprimer le hook « {name} », son dossier et ses secrets"), en: format!("delete the hook « {name} », its folder and its secrets")),
                crate::permissions::Risk::High,
            )
            .await;
        if !matches!(
            decision,
            crate::permissions::Decision::Allow | crate::permissions::Decision::AllowAlways { .. }
        ) {
            return Ok(deny("The user refused: the hook is kept."));
        }
        match self.core.hook_delete(&params.id) {
            Ok(_) => text(format!("The hook {} is deleted.", params.id)),
            Err(e) => Ok(deny(&e.to_string())),
        }
    }
}

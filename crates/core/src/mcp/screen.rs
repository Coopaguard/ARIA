//! ARIA's own MCP server for seeing the screen: one tool, and nothing else.
//!
//! Served to the main agent and to every delegated session, like the memory
//! post, each on its own token ([`crate::transport`]).
//!
//! The tool asks the user **itself** ([`crate::Core::ask_screen`]) before
//! anything is captured. So the relay lets it through without a card
//! ([`crate::Core::decide_permission`]), and the question is asked anyway: a
//! profile, an engine or an "always" cannot skip it.

use std::sync::Arc;

use rmcp::ErrorData;
use rmcp::handler::server::router::tool::{ToolRoute, ToolRouter};
use rmcp::model::{
    CallToolResponse, CallToolResult, ContentBlock, ServerCapabilities, ServerConfig, Tool,
};

use crate::Core;
use crate::attachments::Body;
use crate::screen::Asked;
use crate::providers::McpToolNaming;

/// The name the server is given in `--mcp-config`.
pub const SERVER_NAME: &str = "aria_screen";

/// Its one tool.
pub const TOOL: &str = "capture_screen";

/// What the model reads, on every turn: short.
pub const DESCRIPTION: &str = "Capture l'écran de l'utilisateur pour que tu le voies. \
     Il doit l'accepter à chaque fois ; s'il refuse, n'insiste pas.";

/// The tool as Claude Code spells it.
pub fn tool_name() -> String {
    McpToolNaming::DoubleUnderscore.render(SERVER_NAME, TOOL)
}

/// Whether `tool` is this one, in `naming`'s spelling.
pub fn is_tool(naming: McpToolNaming, tool: &str) -> bool {
    naming.matches(tool, SERVER_NAME, TOOL)
}

/// No argument. Written out so the budget test counts the same bytes.
pub fn schema() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

#[derive(Clone)]
pub struct ScreenTools {
    core: Arc<Core>,
    tool_router: ToolRouter<ScreenTools>,
}

impl ScreenTools {
    pub fn new(core: Arc<Core>) -> Self {
        let mut tool_router = ToolRouter::new();
        let schema = Arc::new(schema().as_object().cloned().unwrap_or_default());
        tool_router.add_route(ToolRoute::new_dyn(
            Tool::new(TOOL, DESCRIPTION, schema),
            |context: rmcp::handler::server::tool::ToolCallContext<'_, ScreenTools>| {
                let tools = context.service.clone();
                Box::pin(async move {
                    Ok::<CallToolResponse, ErrorData>(tools.capture().await.into())
                })
            },
        ));
        Self { core, tool_router }
    }

    /// Ask, then capture. Refusals are words the model reads, not errors.
    pub async fn capture(&self) -> CallToolResult {
        match self.core.ask_screen().await {
            Asked::Allowed => {}
            Asked::Refused => {
                return CallToolResult::success(vec![ContentBlock::text(
                    "L'utilisateur a refusé la capture d'écran.".to_string(),
                )]);
            }
            Asked::Busy => {
                return CallToolResult::success(vec![ContentBlock::text(
                    "Une autre demande de capture attend déjà l'utilisateur ; réessaie plus tard."
                        .to_string(),
                )]);
            }
        }
        match self.core.capture_screen().await {
            Ok(file) => match file.body {
                Body::Image { mime, data } => CallToolResult::success(vec![
                    ContentBlock::image(data.to_string(), mime),
                    ContentBlock::text(
                        "Voici l'écran de l'utilisateur, à l'instant. Ne le décris pas en \
                         entier : réponds à ce qu'il t'a demandé."
                            .to_string(),
                    ),
                ]),
                _ => CallToolResult::error(vec![ContentBlock::text(
                    "La capture n'a pas donné d'image.".to_string(),
                )]),
            },
            Err(e) => {
                tracing::warn!("capture d'écran impossible : {e}");
                CallToolResult::error(vec![ContentBlock::text(format!(
                    "La capture a échoué : {e}"
                ))])
            }
        }
    }
}

#[rmcp::tool_handler(router = self.tool_router)]
impl rmcp::ServerHandler for ScreenTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Écran de l'utilisateur d'ARIA, vu avec son accord.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_as_each_engine_spells_it() {
        assert_eq!(tool_name(), "mcp__aria_screen__capture_screen");
        assert!(is_tool(McpToolNaming::SingleUnderscore, "mcp_aria_screen_capture_screen"));
        assert!(!is_tool(McpToolNaming::DoubleUnderscore, "mcp__aria__capture_screen"));
    }

    /// A session's call raises no permission card: the tool asks itself.
    #[tokio::test]
    async fn a_session_is_not_asked_twice() {
        let core = Core::new();
        let session = core.open_session("écran", None);
        assert_eq!(
            core.decide_permission(session, &tool_name(), None).await,
            crate::permissions::Decision::Allow
        );
    }

    #[tokio::test]
    async fn a_refusal_captures_nothing() {
        let core = Core::new();
        core.attach_screen(Arc::new(crate::screen::tests::Still));
        let tools = ScreenTools::new(Arc::clone(&core));
        let mut events = core.broker().subscribe();
        let call = tokio::spawn({
            let tools = tools.clone();
            async move { tools.capture().await }
        });
        let id = loop {
            if let Some(id) = core.screen_ask() {
                break id;
            }
            tokio::task::yield_now().await;
        };
        core.answer_screen(&id, false).unwrap();
        let result = call.await.unwrap();
        assert!(format!("{result:?}").contains("refusé"));
        while let Ok(envelope) = events.try_recv() {
            assert!(
                !matches!(envelope.event, crate::events::Event::AttachmentsSent { .. }),
                "nothing was shown as sent"
            );
        }
    }

    #[tokio::test]
    async fn a_yes_hands_the_model_the_image() {
        let core = Core::new();
        core.attach_screen(Arc::new(crate::screen::tests::Still));
        let tools = ScreenTools::new(Arc::clone(&core));
        let call = tokio::spawn({
            let tools = tools.clone();
            async move { tools.capture().await }
        });
        let id = loop {
            if let Some(id) = core.screen_ask() {
                break id;
            }
            tokio::task::yield_now().await;
        };
        core.answer_screen(&id, true).unwrap();
        let result = call.await.unwrap();
        assert!(result.content.iter().any(|c| c.as_image().is_some()), "{result:?}");
    }
}

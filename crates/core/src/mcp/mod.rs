//! The MCP server ARIA exposes to its sessions.
//!
//! Carries the tool named by `--permission-prompt-tool`, which is how the
//! relay receives requests. See epic 02.
//!
//! # How a request finds its way back to the right session
//!
//! Epic 02's exit condition is precise about this: two sessions run at once,
//! each asks for permission, approving one must unblock only that one. The CLI
//! controls the tool's arguments, so there is nowhere to put a session id in
//! them — the routing has to be in the **endpoint**.
//!
//! Each session is therefore launched against its own URL:
//!
//! ```text
//! http://127.0.0.1:7421/mcp?s=<opaque token>
//! ```
//!
//! and the token is minted at launch, handed to that session alone, and
//! forgotten when it ends. It does two jobs at once: it says which session is
//! calling, and it is the only thing that makes the endpoint reachable. A
//! second process that guessed the port still has nothing to say.
//!
//! The query string rather than a path segment because the transport is
//! mounted once, at a fixed path; a path parameter would need one mount per
//! session.
//!
//! # The call blocks, and that is the whole mechanism
//!
//! Claude Code calls this tool and **waits** for the verdict before running
//! anything. So the handler files the request, publishes it, and awaits — for
//! as long as it takes. A pending request does not expire (decision 8), which
//! means this await has no timeout, deliberately. The session is blocked, the
//! interface says so, and nothing is lost.

pub mod hooks;
pub mod screen;
pub mod subagent;
pub mod voice;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, tool, tool_router};

use crate::Core;
use crate::permissions::{Decision, Risk};
use crate::sessions::SessionId;

/// The name the server is given in `--mcp-config`.
///
/// It becomes part of the tool's full name, which is what
/// `--permission-prompt-tool` has to be passed.
pub const SERVER_NAME: &str = "aria";

/// The tool's own name.
pub const TOOL_NAME: &str = "approve";

/// The relay, before it has a name.
///
/// What a provider is handed, so **it** spells the name in its own convention
/// — `mcp__aria__approve` on Claude Code, something else elsewhere. The leak
/// sealed on 2026-11-12: this function used to return the Claude Code spelling
/// to engine-agnostic code.
pub fn relay_tool() -> crate::providers::McpTool {
    crate::providers::McpTool::new(SERVER_NAME, TOOL_NAME)
}

/// The relay as **this** build\x27s engine names it.
///
/// Kept for the voice post and for the settings screen, both of which are
/// Claude Code today. Everything that crosses the provider boundary uses
/// [`relay_tool`] instead.
pub fn relay_tool_name() -> String {
    relay_tool().render(crate::providers::McpToolNaming::DoubleUnderscore)
}

/// The `s=` token out of a query string.
///
/// Both MCP endpoints carry one and for the same reason — loopback keeps the
/// network out and nothing else — so the parsing lives in one place. It is
/// deliberately not a full query parser: the only producer is
/// [`crate::transport::relay_url`] and its sibling.
pub fn token_in(query: &str) -> Option<&str> {
    query.split('&').find_map(|pair| pair.strip_prefix("s="))
}

/// Which ARIA session is behind which endpoint token.
///
/// Minted at launch, dropped when the session ends. A token nobody holds is an
/// endpoint nobody can call.
#[derive(Debug, Default)]
pub struct SessionRoutes {
    by_token: Mutex<HashMap<String, SessionId>>,
}

impl SessionRoutes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a token for a session and return it.
    pub fn open(&self, session: SessionId) -> String {
        let token = uuid::Uuid::new_v4().to_string();
        self.by_token.lock().unwrap().insert(token.clone(), session);
        token
    }

    pub fn resolve(&self, token: &str) -> Option<SessionId> {
        self.by_token.lock().unwrap().get(token).copied()
    }

    /// Forget a session's endpoint. Called when it ends.
    pub fn close(&self, session: SessionId) {
        self.by_token
            .lock()
            .unwrap()
            .retain(|_, held| *held != session);
    }

    pub fn len(&self) -> usize {
        self.by_token.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What the CLI sends when it asks for permission.
///
/// Every field is optional on purpose. This shape is **not documented** —
/// `docs/cli/claude-code-cli.md` §4 records that the official page for the flag is thin, and the
/// field names below were read off the real CLI. A rename upstream must cost a
/// vaguer prompt, not a session that cannot start.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ApproveParams {
    /// The tool Claude wants to run.
    #[serde(default, alias = "toolName")]
    pub tool_name: String,
    /// Its arguments, as the tool declares them.
    #[serde(default)]
    pub input: serde_json::Value,
    /// The id of the tool call, echoed back by some versions.
    #[serde(default, alias = "toolUseId")]
    pub tool_use_id: Option<String>,
}

/// What a session hands over to show something.
///
/// Two fields and no more. A position, a size or a grid slot would all be
/// state the user then fights with — decision 11 says the layout is not even
/// persisted, so letting a model choose one would be giving it a say in
/// something nobody keeps.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ShowTileParams {
    /// Optional. A short heading above the tile; leave it empty when the
    /// content already says what it is.
    #[serde(default)]
    pub title: String,
    /// What to show: HTML, Markdown, or one diagram's source.
    ///
    /// Open since 2026-12-10 — a fragment, a whole page, or Markdown — and
    /// [`crate::tiles::wrap`] says what ARIA lays over each.
    #[serde(default, alias = "html")]
    pub body: String,
    /// Which language `body` is written in. `html` when nothing is said, or
    /// `markdown` when there is not a tag in it. See [`crate::tiles::Format`].
    #[serde(default)]
    pub format: Option<crate::tiles::Format>,
    /// Files the tile may show, each under the name it refers to.
    ///
    /// Served from the sandbox origin where they lie — nothing is copied —
    /// so the tile writes `src="f/<name>"` and a file the session rewrites
    /// is the file the tile shows next time it loads.
    #[serde(default)]
    pub files: Vec<crate::tiles::TileFile>,
    /// Fields to ask the user for, **declared** rather than drawn.
    ///
    /// The window renders them outside the sandboxed frame, which is what
    /// makes the answer the user's rather than the tile's. See
    /// [`crate::tiles::Form`].
    #[serde(default)]
    pub form: Option<crate::tiles::Form>,
}

/// Which tile to refresh, and optionally what to put in it.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct RefreshTileParams {
    /// The `ui://` the tile was created under.
    pub uri: String,
    /// New content. Omitted when only a file changed on disk.
    #[serde(default)]
    pub body: Option<String>,
    /// Which language the new `body` is written in. A refresh may change it:
    /// a session that showed a table and then draws its graph.
    #[serde(default)]
    pub format: Option<crate::tiles::Format>,
}

/// The relay, as an MCP server.
#[derive(Clone)]
pub struct Relay {
    core: Arc<Core>,
    tool_router: rmcp::handler::server::router::tool::ToolRouter<Relay>,
}

#[tool_router]
impl Relay {
    pub fn new(core: Arc<Core>) -> Self {
        Self {
            core,
            tool_router: Self::tool_router() + Self::hooks_router(),
        }
    }

    /// Ask the user whether a session may do something.
    ///
    /// Deliberately **not** marked as requiring user interaction. `docs/cli/claude-code-cli.md` §4
    /// records that a relay cannot approve a tool carrying that marker — an
    /// `allow` on one is converted into a refusal — so marking our own would
    /// make it uncallable, which is the opposite of its job.
    #[tool(
        name = "approve",
        description = "Asks ARIA's user for permission to run an action."
    )]
    pub async fn approve(
        &self,
        Parameters(params): Parameters<ApproveParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        tracing::debug!("relay: {} {}", params.tool_name, params.input);
        let Some(session) = self.session_of(&context) else {
            // No token, or one we no longer hold. Refusing is the only safe
            // answer: an unrouted approval would be an approval nobody asked
            // for, granted to a caller we cannot identify.
            tracing::warn!("a permission request arrived on an unrouted endpoint");
            return Ok(deny(
                "ARIA could not tie this request to a session.",
            ));
        };

        let command = command_in(&params.input);
        let decision = self
            .core
            .decide_permission(
                session,
                &params.tool_name,
                command.clone(),
                detail_in(&params.input),
            )
            .await;

        Ok(match decision {
            Decision::Allow | Decision::AllowAlways { .. } => {
                // The input goes back unchanged. Rewriting what Claude asked
                // for is a power this relay deliberately does not take: the
                // user approved the action they were shown, not a variant of
                // it.
                allow(&params.input)
            }
            Decision::Deny => deny("Refused by ARIA's user."),
        })
    }

    /// Put a tile on the user's screen.
    ///
    /// # Why a session is the one that calls this
    ///
    /// Epic 07: "la session appelle l'outil avec son HTML, le core la place
    /// dans la grille". The main agent is not a candidate — its whole prompt
    /// is one or two spoken sentences and a delegation — so the HTML comes
    /// from whoever did the work and has something to show.
    ///
    /// The result carries `_meta.ui.resourceUri`, which is how MCP Apps names
    /// the resource the host should render. The URI is **minted by the
    /// registry**, never taken from the arguments: see
    /// [`crate::tiles::Registry::add`].
    #[tool(
        name = "show_tile",
        description = "Shows a tile in ARIA's interface: a small panel the user can \
             move, for what is better shown than said — a statement, a table, figures \
             to compare, a diagram. Do not use this tool for text or for a one-line \
             answer: that is spoken. Write the tile's words in the language the user \
             speaks. \
             \
             `format` says what `body` is: \
             `html` (the default) — a fragment, or a whole document with its own \
             <style> if you want one; \
             `markdown` — CommonMark, with tables, task lists and a fenced \
             ```mermaid block for a diagram; \
             `mermaid` — `body` IS one diagram's source, no fence to write. \
             \
             ARIA lays its own design over a tile that writes no style of its own, \
             and a tile that does keeps its layout and gets the palette (the CSS \
             variables --amber, --cyan, --text, --dim, --ok, --err, --line, \
             --font-read, --font-mono). The shortest path is to write no CSS: h1 h2 \
             h3, p, ul, ol, table (class=\"num\" on a column of numbers), strong, em, \
             code, blockquote, hr are already dressed, and so are class=\"big\" for \
             the figure one comes to read, class=\"label\" for a caption, \
             class=\"note\" for a secondary detail, class=\"row\" to line two things \
             up, class=\"ok\" class=\"warn\" class=\"bad\" for a state. \
             \
             The tile is rendered ONCE and never refreshed, and it has NO network \
             access. A value you write in is therefore frozen at the moment you \
             write it: a time written that way stays the time it was. If something \
             must keep moving AND the browser can compute it alone — a clock, a \
             countdown, elapsed time —, put a small inline <script>: it runs. It \
             cannot download anything, so data that comes from elsewhere cannot \
             update: show only what you know at the moment of the call. \
             \
             To send the user to a site, do not write an <a href>: the tile does not \
             navigate. Call `ui/open-link` in JSON-RPC over postMessage, with \
             {\"url\": \"https://…\"} — that opens THEIR browser, with their session \
             and full screen. Only http and https pass. \
             \
             A PDF declared in `files` is shown by ARIA under the tile: do not embed \
             it yourself in `body` (no <embed>, no <iframe>), it would stay blank. \
             \
             To ASK them something, do not write an <input> or a <form> in `body`: \
             they would be in the sandbox, and what you read from them could not be \
             attributed to the user. Declare it in `form` and ARIA draws it itself, \
             outside the tile. Six fields at most, each with a unique `name` and a \
             `kind` among text, number, choice (give at least two `options`) and \
             toggle. The answer will come back to you as a message, even if your \
             session ended in the meantime."
    )]
    pub async fn show_tile(
        &self,
        Parameters(params): Parameters<ShowTileParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let Some(session) = self.session_of(&context) else {
            // Same answer as an unrouted approval, and for the same reason: a
            // tile from a caller we cannot name is a tile we cannot attribute
            // in the interface.
            tracing::warn!("a tile arrived on an unrouted endpoint");
            return Ok(deny("ARIA could not tie this tile to a session."));
        };
        if params.body.trim().is_empty() {
            return Ok(deny(
                "An empty tile is not shown: give its content in `body`.",
            ));
        }
        // Nothing to refuse about the markup since 2026-12-10. What used to
        // live here — `overrides_the_design`, which rejected a `<!doctype>`, an
        // `<html>`, a `<style>` or a `style=` — is now a choice between two
        // cascade layers in `crate::tiles::wrap::dressed`: the look is kept by
        // the cascade rather than by a refusal, and a session may show the page
        // it wrote.
        let format = crate::tiles::Format::of(params.format, &params.body);
        // A form quietly repaired is a form whose author believes something
        // else is on screen, so this one is still refused with its reason.
        let files = params.files;
        if files.len() > crate::tiles::MAX_FILES {
            return Ok(deny(&format!(
                "Au plus {} fichiers par tuile.",
                crate::tiles::MAX_FILES
            )));
        }
        if let Some(bad) = files
            .iter()
            .find(|file| !crate::tiles::nameable(&file.name))
        {
            return Ok(deny(&format!(
                "« {} » cannot be a file name: no separator, no `..`, and nothing \
                 exotic. Give a plain name such as `report.pdf`.",
                bad.name
            )));
        }

        let form = params.form;
        if let Some(reason) = form.as_ref().and_then(crate::tiles::Form::refused) {
            tracing::warn!("tile form refused: {reason}");
            return Ok(deny(&reason));
        }

        // Optional since 2026-11-16: a tile without a title shows only its
        // content, which is how the user wants most of them. An empty title
        // is kept empty rather than replaced by a word that says nothing.
        let title = params.title.trim().to_string();
        let uri = self
            .core
            .show_tile(session, title, params.body, format, files, form);
        tracing::info!("tile shown: {uri}");

        // The URI is in the text and not only in `_meta`: the CLI does not
        // show `_meta` to the model, and without the URI a session asked to
        // add something to its tile can only draw a second one.
        let mut result = CallToolResult::success(vec![ContentBlock::text(format!(
            "The tile {uri} is shown. Do not describe its content: the user sees \
             it. To add to it later, refresh_tile with this uri, not a new tile."
        ))]);
        result.meta = Some(rmcp::model::MetaObject(
            serde_json::json!({ "ui": { "resourceUri": uri } })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        ));
        Ok(result)
    }

    /// Refresh a tile the session already put on screen.
    ///
    /// The URI came back in `_meta.ui.resourceUri` when the tile was created.
    #[tool(
        name = "refresh_tile",
        description = "Refreshes a tile already shown, without making a second one: the \
             user keeps the panel where they put it and at the size they gave it. \
             `uri` is the one `show_tile` returned. If you only REWROTE A FILE on \
             disk, that is all it takes: ARIA serves files where they are, so the \
             new content is already right — the tile only has to read it again. \
             Give `body` only if the content itself changed, with its `format` if \
             that changed too."
    )]
    pub async fn refresh_tile(
        &self,
        Parameters(params): Parameters<RefreshTileParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let body = params.body.filter(|text| !text.trim().is_empty());
        let format = crate::tiles::Format::of(params.format, body.as_deref().unwrap_or_default());
        if self.core.refresh_tile(&params.uri, body, format) {
            tracing::info!("tile refreshed: {}", params.uri);
            Ok(CallToolResult::success(vec![ContentBlock::text(
                "The tile is refreshed.",
            )]))
        } else {
            // Not an error: the user may simply have closed it.
            Ok(deny(
                "This tile no longer exists — the user closed it. Call \
                 `show_tile` if you want to put one back.",
            ))
        }
    }

    /// Read the endpoint token out of the HTTP request.
    fn session_of(
        &self,
        context: &rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Option<SessionId> {
        let parts = context.extensions.get::<http::request::Parts>()?;
        let token = token_in(parts.uri.query()?)?;
        self.core.session_routes().resolve(token)
    }
}

#[rmcp::tool_handler(router = self.tool_router)]
impl rmcp::ServerHandler for Relay {
    fn get_info(&self) -> ServerConfig {
        // Tools, and nothing else. A relay advertising resources or prompts
        // would be claiming a surface it does not have.
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "ARIA's permission relay. Called by Claude Code before running an \
                 action that would ask for confirmation.",
        )
    }
}

/// The verdict shape the CLI expects.
///
/// Not from the documentation — `docs/cli/claude-code-cli.md` §4 says the official page for the
/// flag is thin — but probed against CLI 2.1.165. The result is a text content
/// block whose text is this JSON object.
pub(crate) fn allow(input: &serde_json::Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(
        serde_json::json!({
            "behavior": "allow",
            "updatedInput": input,
        })
        .to_string(),
    )])
}

pub(crate) fn deny(message: &str) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(
        serde_json::json!({
            "behavior": "deny",
            "message": message,
        })
        .to_string(),
    )])
}

/// Pull the command out of a tool's arguments.
///
/// Tools spell it differently and new ones will spell it differently again, so
/// this tries the keys we know and gives up gracefully. Giving up means a
/// request the registry cannot match, which is **asked at medium risk** — the
/// safe direction.
pub fn command_in(input: &serde_json::Value) -> Option<String> {
    for key in ["command", "cmd", "script"] {
        if let Some(value) = input.get(key).and_then(|v| v.as_str()) {
            return Some(value.to_string());
        }
    }
    for key in ["file_path", "path", "notebook_path"] {
        if let Some(value) = input.get(key).and_then(|v| v.as_str()) {
            return Some(value.to_string());
        }
    }
    None
}

/// Keys that say **who or what** a call acts on, tried first.
///
/// Not an exhaustive list and not meant to be: anything missing still shows
/// up, further along, through the arguments themselves. What this buys is that
/// the recipient of a message is read before its body.
const ACTS_ON: [&str; 12] = [
    "to",
    "recipient",
    "recipients",
    "url",
    "uri",
    "host",
    "query",
    "q",
    "subject",
    "title",
    "name",
    "pattern",
];

/// How much of one argument's value is shown.
const VALUE: usize = 48;

/// How much of the whole detail is shown. A card is read before a decision,
/// not instead of the message.
///
/// Public because it is also what a request costs in the main agent's
/// catalogue while it waits — see `agent::tools::WAITING_BYTES`, which is
/// sized against this.
pub const DETAIL: usize = 160;

/// What a call will actually touch, for the card the user answers.
///
/// [`command_in`] above is the **registry's** input: a command line, matched
/// against patterns, and nothing else may be mixed into it or the patterns
/// stop meaning anything. This is the **user's**: what the call does, whoever
/// wrote the tool.
///
/// They were one function until now, and `docs/todos/voice-approval.md` holds
/// what that cost: a `send_message` matches none of the keys above, so the
/// card showed a bare tool name and the user approved sending mail with
/// neither recipient nor subject in front of them. Worse once a request can be
/// approved by voice, where there is no window to go and look at.
///
/// `None` only for a call with no arguments at all — ARIA's own tools, mostly,
/// which are answered without asking anyway.
pub fn detail_in(input: &serde_json::Value) -> Option<String> {
    // A command line names its own target, and it is also what the registry
    // judged — so the card and the verdict agree.
    if let Some(command) = command_in(input) {
        return Some(command);
    }
    let object = input.as_object()?;
    let mut pieces: Vec<String> = Vec::new();
    // The identifying keys first, in the order above, then everything else:
    // a user deciding on an email wants the recipient before the body.
    let rest = object
        .keys()
        .filter(|key| !ACTS_ON.contains(&key.as_str()))
        .map(String::as_str);
    for key in ACTS_ON.into_iter().chain(rest) {
        let Some(value) = object.get(key) else { continue };
        let Some(shown) = scalar(value) else { continue };
        pieces.push(format!("{key}: {shown}"));
    }
    if pieces.is_empty() {
        return None;
    }
    Some(clip(&pieces.join(", "), DETAIL))
}

/// One argument's value, when it is something a line can hold.
///
/// An object or an array is skipped rather than rendered: a nested structure
/// on one line is unreadable, and what identifies a call is near the surface.
fn scalar(value: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    match value {
        Value::String(text) if text.trim().is_empty() => None,
        Value::String(text) => Some(clip(text.trim(), VALUE)),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `text`, cut on a character boundary, with an ellipsis when it was cut.
///
/// Characters and not bytes: the arguments carry French and a cut inside « é »
/// is not a shorter string but an invalid one.
fn clip(text: &str, most: usize) -> String {
    // Newlines would break the card into pieces: an email body is one line
    // here, or it is not readable at a glance.
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= most {
        return text;
    }
    format!("{}…", text.chars().take(most).collect::<String>())
}

/// What the user is shown, in their language.
pub fn describe(tool: &str, command: Option<&str>, risk: Risk) -> String {
    let what = match command {
        Some(command) => format!("{tool} — {command}"),
        None => tool.to_string(),
    };
    match risk {
        Risk::High => crate::tr!(fr: format!("{what} (irréversible)"), en: format!("{what} (irreversible)")),
        _ => what,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The card's whole purpose**, and what it failed at: a tool whose
    /// arguments match none of the known keys. `send_message` is the one that
    /// was noticed — the user was asked to approve a tool name, with neither
    /// recipient nor subject on screen.
    ///
    /// The recipient comes **first**, before the body, because that is the
    /// part a decision turns on.
    #[test]
    fn a_message_is_approved_with_its_recipient_in_front_of_the_user() {
        let input = serde_json::json!({
            "body": "Voici l'arbre de talents dont on a parlé.",
            "subject": "Paladin protection",
            "to": "quelquun@example.com",
        });
        let detail = detail_in(&input).expect("a message has something to show");
        assert!(detail.starts_with("to: quelquun@example.com"), "{detail}");
        assert!(detail.contains("subject: Paladin protection"), "{detail}");
        assert!(detail.contains("body: Voici l'arbre"), "{detail}");
    }

    /// A command line is its own detail, and the registry judged that same
    /// line: the card and the verdict must not be able to disagree.
    #[test]
    fn a_command_is_shown_as_the_registry_read_it() {
        let input = serde_json::json!({ "command": "git push origin develop" });
        assert_eq!(detail_in(&input).as_deref(), Some("git push origin develop"));
        assert_eq!(command_in(&input).as_deref(), Some("git push origin develop"));
    }

    /// Nested arguments are skipped rather than flattened onto the card, and a
    /// long value is cut on a character and not a byte.
    #[test]
    fn the_detail_stays_one_readable_line() {
        let long = "é".repeat(400);
        let input = serde_json::json!({
            "options": { "retries": 3 },
            "query": long,
            "empty": "   ",
        });
        let detail = detail_in(&input).expect("the query is shown");
        assert!(detail.starts_with("query: éé"), "{detail}");
        assert!(detail.chars().count() <= DETAIL + 1, "{} caractères", detail.chars().count());
        assert!(!detail.contains("options"), "a nested object is not flattened: {detail}");
        assert!(!detail.contains("empty"), "a blank value says nothing: {detail}");
        // A newline in an argument must not break the card into pieces.
        let lines = serde_json::json!({ "title": "deux\nlignes" });
        assert_eq!(detail_in(&lines).as_deref(), Some("title: deux lignes"));
    }

    /// A call with nothing to show says so, rather than inventing a detail.
    #[test]
    fn a_call_with_no_arguments_has_no_detail() {
        assert_eq!(detail_in(&serde_json::json!({})), None);
        assert_eq!(detail_in(&serde_json::json!("pas un objet")), None);
    }

    #[test]
    fn the_relay_tool_name_is_the_one_the_flag_wants() {
        // `mcp__<server>__<tool>`, and it has to match the key used in
        // `--mcp-config` or the CLI looks for a tool that is not there.
        assert_eq!(relay_tool_name(), "mcp__aria__approve");
    }

    #[test]
    fn a_token_routes_to_its_session_and_to_no_other() {
        let routes = SessionRoutes::new();
        let first = SessionId::new();
        let second = SessionId::new();
        let a = routes.open(first);
        let b = routes.open(second);

        // Epic 02's exit condition in miniature: approving one must not
        // unblock the other.
        assert_eq!(routes.resolve(&a), Some(first));
        assert_eq!(routes.resolve(&b), Some(second));
        assert_ne!(a, b);
    }

    #[test]
    fn an_unknown_token_routes_nowhere() {
        let routes = SessionRoutes::new();
        routes.open(SessionId::new());
        assert_eq!(routes.resolve("not-a-token"), None);
    }

    #[test]
    fn closing_a_session_takes_its_endpoint_with_it() {
        let routes = SessionRoutes::new();
        let session = SessionId::new();
        let token = routes.open(session);
        routes.close(session);
        assert_eq!(routes.resolve(&token), None);
        assert!(routes.is_empty());
    }

    #[test]
    fn the_params_survive_a_field_being_renamed_upstream() {
        // The shape is undocumented. A rename must cost a vaguer prompt, not a
        // session that will not start.
        let params: ApproveParams =
            serde_json::from_value(serde_json::json!({ "something_else": 1 })).unwrap();
        assert_eq!(params.tool_name, "");
        assert_eq!(command_in(&params.input), None);
    }

    #[test]
    fn both_spellings_of_the_tool_name_are_accepted() {
        let snake: ApproveParams =
            serde_json::from_value(serde_json::json!({ "tool_name": "Bash" })).unwrap();
        let camel: ApproveParams =
            serde_json::from_value(serde_json::json!({ "toolName": "Bash" })).unwrap();
        assert_eq!(snake.tool_name, "Bash");
        assert_eq!(camel.tool_name, "Bash");
    }

    #[test]
    fn an_allow_returns_the_input_unchanged() {
        // The relay does not rewrite what Claude asked for: the user approved
        // the action they were shown, not a variant of it.
        let input = serde_json::json!({ "command": "git status" });
        let result = allow(&input);
        let text = format!("{:?}", result.content);
        assert!(text.contains("allow"));
        assert!(text.contains("git status"));
    }

    #[test]
    fn a_high_risk_action_says_so_in_what_the_user_reads() {
        let text = describe("Bash", Some("rm -rf build"), Risk::High);
        assert!(text.contains("irréversible"), "{text}");
    }
}

/// What the tool makes of a body, now that it refuses none.
///
/// The refusals this module replaces were `overrides_the_design`, settled with
/// the user on 2026-10-30 and undone on 2026-12-10: a `<!doctype>`, an
/// `<html>`, a `<style>` or a `style=` sent the tile back. The look is now kept
/// by a cascade layer (`crate::tiles::wrap`) instead, and the only thing left
/// to decide here is what language the body is in.
#[cfg(test)]
mod tile_contents {
    use crate::tiles::Format;

    /// The five bodies that used to be refused, and what each is read as now.
    #[test]
    fn what_was_refused_is_shown() {
        for body in [
            "<!doctype html><html><body><p>23°</p></body></html>",
            "<html><p>23°</p></html>",
            "<head><title>x</title></head>",
            "<style>p{color:red}</style><p>23°</p>",
            "<p style=\"color:red\">23°</p>",
        ] {
            assert_eq!(Format::of(None, body), Format::Html, "{body}");
        }
    }

    /// The vocabulary the description still announces is HTML, and the shortest
    /// path for a tile that writes no CSS.
    #[test]
    fn the_announced_vocabulary_is_still_html() {
        for body in [
            "<p class=\"label\">Lyon</p><p class=\"big\">12°</p>",
            "<table><tr><th>Jour</th><th class=\"num\">°C</th></tr>\
             <tr><td>Demain</td><td class=\"num\">12</td></tr></table>",
            "<h2>Prévision</h2><ul><li>Averses</li></ul><p class=\"note\">source locale</p>",
        ] {
            assert_eq!(Format::of(None, body), Format::Html, "{body}");
        }
    }

    /// A body with no tag in it is Markdown, declared or not: a model that
    /// forgot the field is served rather than corrected.
    #[test]
    fn a_body_without_a_tag_is_read_as_markdown() {
        assert_eq!(
            Format::of(None, "# Lyon\n\n- 12 °C\n- averses\n"),
            Format::Markdown
        );
        assert_eq!(Format::of(None, "Juste une phrase."), Format::Markdown);
        // What the session declared always wins — Markdown that happens to
        // hold an inline `<br>` included.
        assert_eq!(
            Format::of(Some(Format::Markdown), "a<br>b"),
            Format::Markdown
        );
    }

    /// A script is **allowed**, and this test is here so nobody forbids it by
    /// symmetry with the `<style>` that used to be refused.
    ///
    /// Reported on 2026-10-30: a tile showing the time showed the time it was
    /// when it was written, for ever. A tile is rendered once and never
    /// refreshed, so anything that has to keep moving has to move itself — and
    /// an inline script is the only way it can, which is what
    /// `crate::tiles::DEFAULT_CSP` allows.
    #[test]
    fn a_clock_may_carry_the_script_that_makes_it_tick() {
        let clock = "<p class=\"label\">Heure locale</p><p class=\"big\" id=\"t\">–</p>\
             <script>setInterval(()=>{document.getElementById('t').textContent=\
             new Date().toLocaleTimeString('fr-FR')},1000)</script>";
        let page = crate::tiles::wrap::page("Heure", clock, Format::Html);
        assert!(page.contains("setInterval"), "une horloge doit pouvoir battre");
    }
}

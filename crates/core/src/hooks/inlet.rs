//! The one way in: `POST /hooks/<id>`, for every hook's news.
//!
//! Decided with the user on 2026-11-29. A script ARIA runs and a program
//! outside her — n8n, Home Assistant, a CI — post the same event
//! ([`super::output::event`]) to the same address. Only the key differs:
//!
//! - **a run key**, for a script ARIA runs: minted for that run, handed to it
//!   in `ARIA_HOOK_KEY`, forgotten when its process ends. A post with it comes
//!   from the script whose fingerprint was checked before the run, during that
//!   run; a child left behind is refused;
//! - **the hook's key**, for another program: `Authorization: Bearer …`,
//!   created, renewed and revoked hook by hook in the tab, shown once. The
//!   system store keeps its SHA-256, never the key.
//!
//! # Local is not safe by itself
//!
//! A web page can post to `127.0.0.1`. So a key is required even locally, a
//! request that carries an `Origin` header — a browser — is refused, the body
//! is bounded and each hook's rate is capped. The port is its own, never the
//! one that serves the window and the MCP posts, and only this route is on it:
//! it is the one that may be opened to the local network.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use super::output::Event;
use crate::Core;

/// Where hooks post. Beside 7420 (tiles) and 7421 (window and MCP).
pub const PORT: u16 = 7422;
/// Largest body: the event's own limits, with room for its JSON.
pub const BODY_MAX: usize = 32 * 1024;
/// Posts accepted per hook in [`RATE_WINDOW`].
pub const RATE: usize = 30;
pub const RATE_WINDOW: Duration = Duration::from_secs(60);
/// Events one run may post. Past it the script is looping.
pub const RUN_MAX: usize = 20;
/// Where a hook's key is filed in the store. Not a valid secret name, so no
/// script can declare it and receive it.
pub const KEY_NAME: &str = "webhook-key";

/// A key, 244 random bits from two v4 UUIDs.
pub fn new_key() -> String {
    format!("aria_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Why a post is refused, with the status it gets.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// No key, a wrong one, or a run key used after its run.
    Key,
    NoSuchHook,
    /// The hook cannot take news now: a trial run waits for the user's
    /// verdict, or it is switched off.
    Conflict(String),
    TooMany,
}

impl Refused {
    fn status(&self) -> StatusCode {
        match self {
            Refused::Key => StatusCode::UNAUTHORIZED,
            Refused::NoSuchHook => StatusCode::NOT_FOUND,
            Refused::Conflict(_) => StatusCode::CONFLICT,
            Refused::TooMany => StatusCode::TOO_MANY_REQUESTS,
        }
    }

    fn message(&self) -> String {
        match self {
            Refused::Key => "clé absente ou invalide".into(),
            Refused::NoSuchHook => "aucun hook à cette adresse".into(),
            Refused::Conflict(why) => why.clone(),
            Refused::TooMany => "trop d'envois : réessaie plus tard".into(),
        }
    }
}

/// What became of an accepted post.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "accepted", content = "run")]
pub enum Received {
    /// Kept for the run that posted it, delivered when the run ends.
    Run,
    /// A trial run of a webhook hook, shown and waiting for the user.
    Trial(usize),
    /// In the inbox, said at its moment.
    Event,
}

/// The run keys of the scripts running now.
#[derive(Default)]
pub struct Runs {
    open: Mutex<HashMap<String, Open>>,
}

struct Open {
    hook: String,
    events: Vec<Event>,
}

impl Runs {
    /// A key for one run of `hook`, valid until [`Runs::close`].
    pub fn open(&self, hook: &str) -> String {
        let key = new_key();
        self.open
            .lock()
            .unwrap()
            .insert(key.clone(), Open { hook: hook.into(), events: Vec::new() });
        key
    }

    /// What the run posted. The key stops working.
    pub fn close(&self, key: &str) -> Vec<Event> {
        self.open.lock().unwrap().remove(key).map(|o| o.events).unwrap_or_default()
    }

    /// `None` when `key` is no run's.
    pub(super) fn post(&self, key: &str, hook: &str, event: Event) -> Option<Result<Received, Refused>> {
        let mut open = self.open.lock().unwrap();
        let run = open.get_mut(key)?;
        if run.hook != hook {
            return Some(Err(Refused::Key));
        }
        if run.events.len() >= RUN_MAX {
            return Some(Err(Refused::TooMany));
        }
        run.events.push(event);
        Some(Ok(Received::Run))
    }
}

/// Bind the port, synchronously, like the other two. `ip` is `127.0.0.1`
/// unless the user opened the webhook to the network.
pub fn bind(ip: IpAddr) -> anyhow::Result<std::net::TcpListener> {
    let addr = SocketAddr::new(ip, PORT);
    let listener = std::net::TcpListener::bind(addr)
        .with_context(|| format!("le port {PORT} n'a pas pu être ouvert sur {ip}"))?;
    tracing::info!("entrée des hooks sur http://{addr}/hooks/<id>");
    Ok(listener)
}

/// Serve the webhook on a bound listener until the process ends.
pub async fn serve_on(listener: std::net::TcpListener, core: Arc<Core>) -> anyhow::Result<()> {
    listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(listener)?;
    axum::serve(listener, router(core)).await?;
    Ok(())
}

fn router(core: Arc<Core>) -> Router {
    Router::new()
        .route("/hooks/{id}", post(receive))
        .route("/health", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(BODY_MAX))
        .with_state(core)
}

fn answer(status: StatusCode, body: serde_json::Value) -> Response {
    (status, axum::Json(body)).into_response()
}

async fn receive(
    State(core): State<Arc<Core>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // A browser always says where the page came from; a script and n8n do not.
    if headers.contains_key(header::ORIGIN) {
        tracing::warn!(hook = %id, "envoi refusé : il vient d'une page web");
        return answer(
            StatusCode::FORBIDDEN,
            serde_json::json!({ "error": "une page web ne peut pas écrire à ARIA" }),
        );
    }
    let key = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|k| !k.is_empty());
    let Some(key) = key else {
        return answer(Refused::Key.status(), serde_json::json!({ "error": Refused::Key.message() }));
    };
    let Some(hooks) = core.hooks() else {
        return answer(
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({ "error": "les hooks ne sont pas encore prêts" }),
        );
    };
    let event = match std::str::from_utf8(&body).map_err(|e| e.to_string()).and_then(|text| {
        super::output::event(text).map_err(|e| e.to_string())
    }) {
        Ok(event) => event,
        Err(why) => return answer(StatusCode::BAD_REQUEST, serde_json::json!({ "error": why })),
    };
    match hooks.receive(&id, key, event, &*core.secrets()) {
        Ok(received) => {
            if received != Received::Run {
                core.broker.publish(crate::events::Event::HooksChanged);
            }
            answer(StatusCode::ACCEPTED, serde_json::to_value(received).unwrap_or_default())
        }
        Err(refused) => {
            tracing::info!(hook = %id, "envoi refusé : {}", refused.message());
            answer(refused.status(), serde_json::json!({ "error": refused.message() }))
        }
    }
}

/// A core with hooks under `root` and the webhook served on a free port.
#[cfg(test)]
pub(crate) async fn served(root: &std::path::Path) -> (Arc<Core>, Arc<super::Hooks>, SocketAddr) {
    let core = Core::new();
    let hooks = Arc::new(super::Hooks::new(root));
    core.attach_hooks(Arc::clone(&hooks));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    hooks.set_endpoint(addr);
    let served = Arc::clone(&core);
    tokio::spawn(async move { serve_on(listener, served).await });
    (core, hooks, addr)
}

/// What a script posts its event with, in this platform's shell.
#[cfg(test)]
pub(crate) fn posting(json: &str) -> String {
    if cfg!(windows) {
        format!(
            "$body = [Text.Encoding]::UTF8.GetBytes('{}')\n\
             Invoke-RestMethod -Method Post -Uri $env:ARIA_HOOK_URL \
             -Headers @{{ Authorization = \"Bearer $env:ARIA_HOOK_KEY\" }} \
             -ContentType 'application/json; charset=utf-8' -Body $body | Out-Null",
            json.replace('\'', "''")
        )
    } else {
        format!(
            "curl -fsS -X POST \"$ARIA_HOOK_URL\" -H \"Authorization: Bearer $ARIA_HOOK_KEY\" \
             -H 'Content-Type: application/json' --data-binary '{}' >/dev/null",
            json.replace('\'', "'\\''")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{Next, Status};
    use crate::hooks::secrets::tests::Memory;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One raw HTTP/1.1 post: the status, and the body.
    async fn send(addr: SocketAddr, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut request = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(body);
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).await.unwrap();
        let status = out[9..12].parse().unwrap();
        let body = out.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
        (status, body)
    }

    fn webhook(root: &std::path::Path, id: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hook.toml"), "name = \"Builds\"\nsource = \"webhook\"\n").unwrap();
    }

    const EVENT: &str = r#"{"why":"build rouge","say":"Le build de Margaux est rouge."}"#;

    /// Another program's hook, from its key to its news said.
    #[tokio::test]
    async fn a_program_posts_with_its_hook_key_and_the_user_validates_its_first_two() {
        let root = tempfile::tempdir().unwrap();
        webhook(root.path(), "ci");
        let (core, hooks, addr) = served(root.path()).await;
        let store = Arc::new(Memory::default());
        core.attach_secrets(store.clone());

        assert_eq!(send(addr, "/hooks/ci", &[], EVENT).await.0, 401, "no key");
        let key = core.hook_key_create("ci").unwrap();
        assert!(!store.0.lock().unwrap().values().any(|v| v == &key), "only its hash is kept");
        let bearer = format!("Bearer {key}");
        let auth = [("Authorization", bearer.as_str())];
        assert_eq!(send(addr, "/hooks/ci", &[("Authorization", "Bearer faux")], EVENT).await.0, 401);
        assert_eq!(send(addr, "/hooks/absent", &auth, EVENT).await.0, 404);
        assert_eq!(send(addr, "/hooks/ci", &auth, "pas du json").await.0, 400);
        let browser = [auth[0], ("Origin", "https://exemple.invalid")];
        assert_eq!(send(addr, "/hooks/ci", &browser, EVENT).await.0, 403, "a web page");
        let huge = format!(r#"{{"why":"x","data":"{}"}}"#, "x".repeat(BODY_MAX));
        assert_eq!(send(addr, "/hooks/ci", &auth, &huge).await.0, 413);

        // Its first two posts are trial runs, each judged before the next.
        let (status, body) = send(addr, "/hooks/ci", &auth, EVENT).await;
        assert_eq!((status, body.contains("\"run\":1")), (202, true), "{body}");
        assert_eq!(hooks.list()[0].awaiting.as_ref().map(|a| a.number), Some(1));
        assert_eq!(send(addr, "/hooks/ci", &auth, EVENT).await.0, 409, "waits for the verdict");
        assert_eq!(core.hook_trial_answer("ci", true), Ok(Next::RunAgain));
        assert_eq!(send(addr, "/hooks/ci", &auth, EVENT).await.0, 202);
        assert_eq!(core.hook_trial_answer("ci", true), Ok(Next::Validated));
        assert_eq!(hooks.list()[0].status, Status::Active);
        assert!(!hooks.has_waiting(), "trial runs are shown, not said");

        let (status, body) = send(addr, "/hooks/ci", &auth, EVENT).await;
        assert_eq!((status, body.as_str()), (202, r#"{"accepted":"event"}"#));
        assert!(hooks.has_waiting());

        // Renewed, the old key is dead; revoked, there is none.
        let renewed = core.hook_key_create("ci").unwrap();
        assert_eq!(send(addr, "/hooks/ci", &auth, EVENT).await.0, 401);
        let bearer = format!("Bearer {renewed}");
        assert_eq!(send(addr, "/hooks/ci", &[("Authorization", bearer.as_str())], EVENT).await.0, 202);
        core.hook_key_revoke("ci").unwrap();
        assert_eq!(send(addr, "/hooks/ci", &[("Authorization", bearer.as_str())], EVENT).await.0, 401);
        assert_eq!(core.hook_list()[0].key, Some(false));
    }

    #[tokio::test]
    async fn a_hook_is_capped_per_minute() {
        let root = tempfile::tempdir().unwrap();
        webhook(root.path(), "ci");
        let (core, _, addr) = served(root.path()).await;
        core.attach_secrets(Arc::new(Memory::default()));
        let key = core.hook_key_create("ci").unwrap();
        let bearer = format!("Bearer {key}");
        let auth = [("Authorization", bearer.as_str())];
        let mut codes = Vec::new();
        for _ in 0..RATE + 1 {
            codes.push(send(addr, "/hooks/ci", &auth, EVENT).await.0);
        }
        assert_eq!(codes.last(), Some(&429), "{codes:?}");
    }

    /// A script hook takes only its run's key, never one made for a program.
    #[tokio::test]
    async fn a_script_hook_takes_no_hook_key() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("maj");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hook.toml"), "name = \"Maj\"\nscript = \"c.sh\"\nevery = \"1h\"\n").unwrap();
        std::fs::write(dir.join("c.sh"), "").unwrap();
        let (core, hooks, addr) = served(root.path()).await;
        core.attach_secrets(Arc::new(Memory::default()));
        assert!(core.hook_key_create("maj").is_err());
        let run = hooks.runs.open("maj");
        let other = hooks.runs.open("autre");
        let bearer = format!("Bearer {other}");
        assert_eq!(send(addr, "/hooks/maj", &[("Authorization", bearer.as_str())], EVENT).await.0, 401);
        let bearer = format!("Bearer {run}");
        assert_eq!(send(addr, "/hooks/maj", &[("Authorization", bearer.as_str())], EVENT).await.0, 202);
        assert_eq!(hooks.runs.close(&run).len(), 1);
        assert_eq!(
            send(addr, "/hooks/maj", &[("Authorization", bearer.as_str())], EVENT).await.0,
            401,
            "a run key dies with its run"
        );
    }
}

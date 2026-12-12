//! Speaking to a completion API: one POST, a stream of server-sent events back.
//!
//! # Why not `reqwest`
//!
//! The same question [`crate::agent::local::client`] answered the other way,
//! and the answer changes only by a TLS handshake. `hyper` is already compiled
//! here under `axum`, and the SSE reader this file needs is the one next door —
//! so what a remote peer actually adds over a loopback one is **TLS**, which is
//! `tokio-rustls` and `webpki-roots` and nothing else. `reqwest` would have
//! brought its own client stack on top of the one in the tree to buy redirects,
//! proxies and a connection pool, none of which this engine wants:
//!
//! - a base URL that **redirects** is a misconfigured base URL, and following
//!   it silently would send the conversation and the key somewhere the user
//!   did not type. It is reported instead;
//! - a **pooled** connection is a second thing that can be in a bad state, and
//!   a turn of speech is one request;
//! - a **proxy** read out of the environment is a thing this product does not
//!   do behind the user's back.
//!
//! # Two timeouts, and why they are not one
//!
//! A total deadline on a streamed answer would cut a long one off mid-sentence.
//! So: [`CONNECT`] bounds reaching the host, and [`IDLE`] bounds the gap
//! *between* frames. An API that has stopped writing is an API that has gone
//! away, and the voice must say so rather than wait for ever.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};

use super::Wire;

/// Longest the host is given to answer at all.
pub const CONNECT: Duration = Duration::from_secs(20);

/// Longest gap allowed between two frames of a streamed answer.
///
/// Generous: a model that thinks before writing is silent for a while, and the
/// post is already covered by a waiting phrase (`super::super::filler`).
pub const IDLE: Duration = Duration::from_secs(90);

/// The API version the Anthropic wire is pinned to.
///
/// Pinned and not omitted: the header is required, and a version left to the
/// server's default is a request whose behaviour changes without a commit. Read
/// from the Anthropic documentation on 2026-12-12 — this is a fact about
/// somebody else's product, so re-check it rather than trust it later.
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

/// Where the requests go, parsed once from the base URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// The full path, the wire's own appended to whatever the base URL carried.
    pub path: String,
}

impl Endpoint {
    /// Read a base URL the user chose or typed.
    ///
    /// Deliberately strict, and each refusal is a mistake worth naming rather
    /// than papering over: no scheme means a request that would go nowhere, and
    /// a `user:password@` in the address means a credential in a field that is
    /// not the key field and is not stored in the keyring.
    pub fn parse(base_url: &str, wire: Wire) -> Result<Self> {
        let base = base_url.trim();
        let (tls, rest) = match base {
            _ if base.starts_with("https://") => (true, &base["https://".len()..]),
            _ if base.starts_with("http://") => (false, &base["http://".len()..]),
            _ => bail!("{}", crate::tr!(
                fr: "l'adresse doit commencer par https:// ou http://",
                en: "the address must start with https:// or http://",
            )),
        };
        let (authority, prefix) = match rest.find('/') {
            Some(slash) => (&rest[..slash], &rest[slash..]),
            None => (rest, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            bail!("{}", crate::tr!(
                fr: "l'adresse doit être un hôte, sans identifiants",
                en: "the address must be a host, with no credentials in it",
            ));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (
                host,
                port.parse::<u16>().map_err(|_| {
                    anyhow!(crate::tr!(
                        fr: format!("« {port} » n'est pas un port"),
                        en: format!("« {port} » is not a port"),
                    ))
                })?,
            ),
            None => (authority, if tls { 443 } else { 80 }),
        };
        if host.is_empty() {
            bail!("{}", crate::tr!(fr: "l'adresse n'a pas d'hôte", en: "the address has no host"));
        }
        let prefix = prefix.trim_end_matches('/');
        Ok(Self {
            tls,
            host: host.to_string(),
            port,
            path: format!("{prefix}{}", wire.path()),
        })
    }

    /// What the `Host` header carries: the port only when it is not the
    /// scheme's own.
    pub fn authority(&self) -> String {
        let default = if self.tls { 443 } else { 80 };
        if self.port == default {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// One tool call as the stream delivers it, reassembled.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// Raw. A provider that writes broken JSON is better answered by the
    /// tool's own refusal than by a parse error here.
    pub arguments: String,
}

/// What one streamed completion produced.
#[derive(Clone, Debug, Default)]
pub struct Completion {
    pub text: String,
    pub calls: Vec<Call>,
    pub usage: crate::providers::Usage,
    /// From the request to the first byte of text or call.
    pub first_ms: Option<u128>,
    pub total_ms: u128,
}

/// A client for one endpoint, one wire and one key.
///
/// The key is held and never printed: no `Debug`, and nothing in this module
/// puts it in an error or a log line.
pub struct Client {
    endpoint: Endpoint,
    wire: Wire,
    key: String,
    tls: Arc<tokio_rustls::rustls::ClientConfig>,
}

impl Client {
    pub fn new(endpoint: Endpoint, wire: Wire, key: String) -> Self {
        Self {
            endpoint,
            wire,
            key,
            tls: Arc::new(tls_config()),
        }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// A completion, streamed. `on_text` receives each fragment of **spoken**
    /// text as it arrives — never a reasoning fragment, and never part of a
    /// tool call.
    pub async fn stream(
        &self,
        mut body: Value,
        mut on_text: impl FnMut(&str),
    ) -> Result<Completion> {
        body["stream"] = json!(true);
        if self.wire == Wire::OpenAi {
            body["stream_options"] = json!({ "include_usage": true });
        }
        let started = Instant::now();
        let response = self.send(body.to_string()).await?;
        let status = response.status();
        let mut incoming = response.into_body();
        if !status.is_success() {
            let bytes = incoming.collect().await.map(|b| b.to_bytes()).unwrap_or_default();
            let said: String = String::from_utf8_lossy(&bytes).chars().take(400).collect();
            bail!("{}", crate::tr!(
                fr: format!("{} a répondu {status} : {said}", self.endpoint.host),
                en: format!("{} answered {status}: {said}", self.endpoint.host),
            ));
        }

        let mut completion = Completion::default();
        let mut blocks = Blocks::default();
        let mut buffer = Vec::<u8>::new();
        loop {
            let frame = tokio::time::timeout(IDLE, incoming.frame()).await.map_err(|_| {
                anyhow!(crate::tr!(
                    fr: format!("{} n'écrit plus depuis {} s", self.endpoint.host, IDLE.as_secs()),
                    en: format!("{} has written nothing for {}s", self.endpoint.host, IDLE.as_secs()),
                ))
            })?;
            let Some(frame) = frame else { break };
            let frame = frame.context(crate::tr!(
                fr: "le flux de l'API s'est interrompu",
                en: "the API's stream broke off",
            ))?;
            let Some(data) = frame.data_ref() else { continue };
            buffer.extend_from_slice(data);
            while let Some(end) = buffer.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line);
                // `event:` lines are skipped on purpose: both wires repeat the
                // kind inside the payload, and reading one field is one place
                // to be wrong instead of two.
                let Some(payload) = line.trim().strip_prefix("data:") else { continue };
                let payload = payload.trim();
                if payload == "[DONE]" || payload.is_empty() {
                    continue;
                }
                let Ok(chunk) = serde_json::from_str::<Value>(payload) else { continue };
                if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
                    let said = error["message"].as_str().unwrap_or("").to_string();
                    let said = if said.is_empty() { error.to_string() } else { said };
                    bail!("{}", crate::tr!(
                        fr: format!("{} : {said}", self.endpoint.host),
                        en: format!("{}: {said}", self.endpoint.host),
                    ));
                }
                match self.wire {
                    Wire::Anthropic => absorb_anthropic(
                        &chunk,
                        &mut completion,
                        &mut blocks,
                        &started,
                        &mut on_text,
                    ),
                    Wire::OpenAi => {
                        absorb_openai(&chunk, &mut completion, &mut blocks, &started, &mut on_text)
                    }
                }
            }
        }
        completion.calls = blocks.finish();
        completion.total_ms = started.elapsed().as_millis();
        Ok(completion)
    }

    async fn send(&self, body: String) -> Result<hyper::Response<hyper::body::Incoming>> {
        let authority = format!("{}:{}", self.endpoint.host, self.endpoint.port);
        let stream = tokio::time::timeout(CONNECT, tokio::net::TcpStream::connect(&authority))
            .await
            .map_err(|_| {
                anyhow!(crate::tr!(
                    fr: format!("{authority} ne répond pas"),
                    en: format!("{authority} is not answering"),
                ))
            })?
            .with_context(|| {
                crate::tr!(
                    fr: format!("{authority} injoignable"),
                    en: format!("{authority} unreachable"),
                )
            })?;

        let request = self.request(body)?;
        if self.endpoint.tls {
            let name = tokio_rustls::rustls::pki_types::ServerName::try_from(
                self.endpoint.host.clone(),
            )
            .with_context(|| {
                crate::tr!(
                    fr: format!("« {} » n'est pas un nom d'hôte", self.endpoint.host),
                    en: format!("« {} » is not a host name", self.endpoint.host),
                )
            })?;
            let stream = tokio_rustls::TlsConnector::from(Arc::clone(&self.tls))
                .connect(name, stream)
                .await
                .context(crate::tr!(
                    fr: "la liaison chiffrée a échoué",
                    en: "the TLS handshake failed",
                ))?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            tokio::spawn(async move {
                let _ = connection.await;
            });
            Ok(sender.send_request(request).await?)
        } else {
            // Plain HTTP, for a gateway on this machine or on the local
            // network. Offered because a user who types `http://` means it;
            // nothing reaches the internet unencrypted unless they wrote that.
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            tokio::spawn(async move {
                let _ = connection.await;
            });
            Ok(sender.send_request(request).await?)
        }
    }

    fn request(&self, body: String) -> Result<hyper::Request<Full<Bytes>>> {
        let mut builder = hyper::Request::builder()
            .method("POST")
            .uri(&self.endpoint.path)
            .header(hyper::header::HOST, self.endpoint.authority())
            .header(hyper::header::CONTENT_TYPE, "application/json")
            .header(hyper::header::ACCEPT, "text/event-stream");
        builder = match self.wire {
            // Each provider's own documented scheme. Not interchangeable: the
            // Anthropic API ignores a bearer token and answers 401.
            Wire::Anthropic => builder
                .header("x-api-key", &self.key)
                .header("anthropic-version", ANTHROPIC_VERSION),
            Wire::OpenAi => builder.header(
                hyper::header::AUTHORIZATION,
                format!("Bearer {}", self.key),
            ),
        };
        Ok(builder.body(Full::new(Bytes::from(body)))?)
    }
}

/// The root store, read once per client.
///
/// `webpki-roots` rather than the platform's own: the platform store is read
/// through a crate that shells out on some systems, and the set of public CAs
/// is exactly what a public API endpoint is signed by. A private gateway with
/// its own CA is the case this does not serve, and
/// `docs/todos/api-engine.md` records it.
fn tls_config() -> tokio_rustls::rustls::ClientConfig {
    let roots = tokio_rustls::rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    // The provider is named rather than left to the process default: two are
    // compiled in this workspace (`ring` here, `aws-lc-rs` under the updater),
    // and `ClientConfig::builder()` panics when it cannot choose.
    tokio_rustls::rustls::ClientConfig::builder_with_provider(
        tokio_rustls::rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .expect("ring supports every protocol version rustls offers")
    .with_root_certificates(roots)
    .with_no_client_auth()
}

/// The tool calls being assembled, by the index the wire keys them on.
#[derive(Default)]
struct Blocks {
    calls: BTreeMap<u64, Call>,
    /// Which indices are a tool call rather than text — the Anthropic wire
    /// says so once, in `content_block_start`, and the deltas after it carry
    /// only the index.
    tool_at: BTreeMap<u64, u64>,
}

impl Blocks {
    fn call(&mut self, index: u64) -> &mut Call {
        self.calls.entry(index).or_insert_with(|| Call {
            id: String::new(),
            name: String::new(),
            arguments: String::new(),
        })
    }

    fn finish(self) -> Vec<Call> {
        self.calls.into_values().filter(|call| !call.name.is_empty()).collect()
    }
}

/// Fold one Anthropic event into the completion.
fn absorb_anthropic(
    chunk: &Value,
    completion: &mut Completion,
    blocks: &mut Blocks,
    started: &Instant,
    on_text: &mut impl FnMut(&str),
) {
    match chunk["type"].as_str().unwrap_or_default() {
        "message_start" => {
            let usage = &chunk["message"]["usage"];
            completion.usage.input_tokens += usage["input_tokens"].as_u64().unwrap_or(0);
            completion.usage.cache_read_input_tokens +=
                usage["cache_read_input_tokens"].as_u64().unwrap_or(0);
            completion.usage.cache_creation_input_tokens +=
                usage["cache_creation_input_tokens"].as_u64().unwrap_or(0);
        }
        "content_block_start" => {
            let index = chunk["index"].as_u64().unwrap_or(0);
            if chunk["content_block"]["type"] == "tool_use" {
                blocks.tool_at.insert(index, index);
                completion.first_ms.get_or_insert_with(|| started.elapsed().as_millis());
                let id = chunk["content_block"]["id"].as_str().unwrap_or_default().to_string();
                let name = chunk["content_block"]["name"].as_str().unwrap_or_default().to_string();
                let call = blocks.call(index);
                call.id = id;
                call.name = name;
            }
        }
        "content_block_delta" => {
            let index = chunk["index"].as_u64().unwrap_or(0);
            let delta = &chunk["delta"];
            match delta["type"].as_str().unwrap_or_default() {
                "text_delta" => {
                    if let Some(text) = delta["text"].as_str().filter(|t| !t.is_empty()) {
                        completion.first_ms.get_or_insert_with(|| started.elapsed().as_millis());
                        completion.text.push_str(text);
                        on_text(text);
                    }
                }
                "input_json_delta" => {
                    if let Some(part) = delta["partial_json"].as_str() {
                        blocks.call(index).arguments.push_str(part);
                    }
                }
                // A reasoning fragment. Never spoken and never kept: this post
                // reads its answer out loud, and the request asks for no
                // summary anyway (`engine::body`).
                _ => {}
            }
        }
        "message_delta" => {
            completion.usage.output_tokens += chunk["usage"]["output_tokens"].as_u64().unwrap_or(0);
        }
        _ => {}
    }
}

/// Fold one OpenAI-compatible chunk into the completion.
///
/// Close enough to [`crate::agent::local::client`]'s to look like a copy, and
/// it is not one: that reader folds `llama-server`'s chunks into that module's
/// own `Completion`, which counts prompt tokens rather than ARIA's
/// [`crate::providers::Usage`], and knows nothing of a second wire. Sharing
/// them would mean one function with two shapes of output.
fn absorb_openai(
    chunk: &Value,
    completion: &mut Completion,
    blocks: &mut Blocks,
    started: &Instant,
    on_text: &mut impl FnMut(&str),
) {
    if let Some(usage) = chunk.get("usage").filter(|u| !u.is_null()) {
        completion.usage.input_tokens = usage["prompt_tokens"].as_u64().unwrap_or(0);
        completion.usage.output_tokens = usage["completion_tokens"].as_u64().unwrap_or(0);
        completion.usage.cache_read_input_tokens = usage["prompt_tokens_details"]
            ["cached_tokens"]
            .as_u64()
            .unwrap_or(0);
    }
    let Some(choices) = chunk["choices"].as_array() else { return };
    for choice in choices {
        let delta = &choice["delta"];
        if let Some(text) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            completion.first_ms.get_or_insert_with(|| started.elapsed().as_millis());
            completion.text.push_str(text);
            on_text(text);
        }
        if let Some(parts) = delta["tool_calls"].as_array() {
            completion.first_ms.get_or_insert_with(|| started.elapsed().as_millis());
            for part in parts {
                let index = part["index"].as_u64().unwrap_or(0);
                let id = part["id"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
                let name = part["function"]["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let arguments = part["function"]["arguments"].as_str().map(str::to_string);
                let call = blocks.call(index);
                if let Some(id) = id {
                    call.id = id;
                }
                if let Some(name) = name {
                    call.name = name;
                }
                if let Some(arguments) = arguments {
                    call.arguments.push_str(&arguments);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_presets_address_becomes_the_wires_own_path() {
        let anthropic = Endpoint::parse("https://api.anthropic.com", Wire::Anthropic).unwrap();
        assert_eq!(
            anthropic,
            Endpoint {
                tls: true,
                host: "api.anthropic.com".into(),
                port: 443,
                path: "/v1/messages".into(),
            }
        );
        assert_eq!(anthropic.authority(), "api.anthropic.com", "the default port is implicit");

        // A base URL that already carries a prefix keeps it: that is what
        // `/v1` in every OpenAI-compatible address is.
        let openai = Endpoint::parse("https://api.openai.com/v1", Wire::OpenAi).unwrap();
        assert_eq!(openai.path, "/v1/chat/completions");
        // And a trailing slash is the same address.
        assert_eq!(
            Endpoint::parse("https://api.openai.com/v1/", Wire::OpenAi).unwrap(),
            openai
        );
    }

    /// The address the user types themselves: a gateway on this machine, on a
    /// port, over plain HTTP.
    #[test]
    fn an_address_typed_by_hand_may_name_a_port_and_plain_http() {
        let local = Endpoint::parse("http://192.168.1.20:8000/v1", Wire::OpenAi).unwrap();
        assert!(!local.tls);
        assert_eq!(local.port, 8000);
        assert_eq!(local.path, "/v1/chat/completions");
        assert_eq!(local.authority(), "192.168.1.20:8000");
        assert_eq!(Endpoint::parse("http://localhost", Wire::OpenAi).unwrap().port, 80);
    }

    /// Each refusal is a mistake worth naming. A credential in the address is
    /// singled out: it would be a key in a field that is not the key field.
    #[test]
    fn an_unusable_address_is_refused_rather_than_guessed_at() {
        for bad in [
            "api.anthropic.com",
            "ftp://api.anthropic.com",
            "https://",
            "https://:443/v1",
            "https://user:pass@api.example.com/v1",
            "https://api.example.com:nonsense/v1",
            "",
        ] {
            assert!(Endpoint::parse(bad, Wire::OpenAi).is_err(), "{bad}");
        }
    }

    fn fold(wire: Wire, chunks: &[Value]) -> (Completion, String) {
        let mut completion = Completion::default();
        let mut blocks = Blocks::default();
        let mut spoken = String::new();
        let started = Instant::now();
        for chunk in chunks {
            match wire {
                Wire::Anthropic => absorb_anthropic(
                    chunk,
                    &mut completion,
                    &mut blocks,
                    &started,
                    &mut |t| spoken.push_str(t),
                ),
                Wire::OpenAi => absorb_openai(chunk, &mut completion, &mut blocks, &started, &mut |t| {
                    spoken.push_str(t)
                }),
            }
        }
        completion.calls = blocks.finish();
        (completion, spoken)
    }

    /// The Anthropic wire, with the three things that must not be confused:
    /// text that is spoken, a tool call reassembled from `partial_json`, and a
    /// reasoning fragment that is neither.
    #[test]
    fn the_anthropic_wire_speaks_the_text_and_assembles_the_call() {
        let (completion, spoken) = fold(
            Wire::Anthropic,
            &[
                json!({"type":"message_start","message":{"usage":{"input_tokens":1200,"cache_read_input_tokens":900}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"jamais dit"}}),
                json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Je "}}),
                json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"regarde."}}),
                json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"recall"}}),
                json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"query\":"}}),
                json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"\"café\"}"}}),
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":42}}),
            ],
        );
        assert_eq!(spoken, "Je regarde.");
        assert_eq!(completion.text, spoken, "the reasoning is in neither");
        assert_eq!(
            completion.calls,
            vec![Call {
                id: "toolu_1".into(),
                name: "recall".into(),
                arguments: r#"{"query":"café"}"#.into(),
            }]
        );
        assert_eq!(completion.usage.input_tokens, 1200);
        assert_eq!(completion.usage.cache_read_input_tokens, 900);
        assert_eq!(completion.usage.output_tokens, 42);
        assert!(completion.first_ms.is_some());
    }

    /// The other wire, on the same turn. Calls arrive in pieces keyed by
    /// index: the name once, the arguments a few characters at a time.
    #[test]
    fn the_openai_wire_reassembles_a_call_from_its_pieces() {
        let (completion, spoken) = fold(
            Wire::OpenAi,
            &[
                json!({"choices":[{"delta":{"content":"Je regarde."}}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"recall","arguments":"{\"query\":"}}]}}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"café\"}"}}]}}]}),
                json!({"choices":[],"usage":{"prompt_tokens":1187,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":1024}}}),
            ],
        );
        assert_eq!(spoken, "Je regarde.");
        assert_eq!(completion.calls.len(), 1);
        assert_eq!(completion.calls[0].arguments, r#"{"query":"café"}"#);
        assert_eq!(completion.usage.input_tokens, 1187);
        assert_eq!(completion.usage.cache_read_input_tokens, 1024);
    }

    /// A block that never got a name is dropped rather than run as a call
    /// with no tool: the arguments of a half-written call are not a tool.
    #[test]
    fn a_nameless_call_is_dropped() {
        let (completion, _) = fold(
            Wire::OpenAi,
            &[json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{}"}}]}}]})],
        );
        assert!(completion.calls.is_empty());
    }

    /// A whole turn against a fake endpoint, over plain HTTP: the headers each
    /// wire sends, and the key in the right one of them.
    #[tokio::test]
    async fn each_wire_authenticates_the_way_its_provider_documents() {
        use std::sync::Mutex;

        let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let app = {
            let seen = Arc::clone(&seen);
            axum::Router::new().route(
                "/v1/messages",
                axum::routing::post({
                    let seen = Arc::clone(&seen);
                    move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                        let key = headers
                            .get("x-api-key")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        let version = headers
                            .get("anthropic-version")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        seen.lock().unwrap().push((format!("{key}|{version}"), body));
                        async move {
                            let body = "data: {\"type\":\"content_block_delta\",\"index\":0,\
                                        \"delta\":{\"type\":\"text_delta\",\"text\":\"Bonjour.\"}}\n\n";
                            (
                                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                                body.to_string(),
                            )
                        }
                    }
                }),
            )
        }
        // No `/v1` prefix: the base URL in this test carries none, and the
        // wire's own path is all there is.
        .route(
            "/chat/completions",
            axum::routing::post({
                let seen = Arc::clone(&seen);
                move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let bearer = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    seen.lock().unwrap().push((bearer, body));
                    async move {
                        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"Bonjour.\"}}]}\n\n\
                                    data: [DONE]\n\n";
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                            body.to_string(),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = format!("http://127.0.0.1:{port}");

        for wire in Wire::ALL {
            let endpoint = Endpoint::parse(&base, wire).unwrap();
            let client = Client::new(endpoint, wire, "k-test".into());
            let mut spoken = String::new();
            let completion = client
                .stream(json!({"model": "m", "messages": []}), |t| spoken.push_str(t))
                .await
                .unwrap_or_else(|e| panic!("{wire:?} : {e:#}"));
            assert_eq!(spoken, "Bonjour.", "{wire:?}");
            assert_eq!(completion.text, "Bonjour.");
            let (header, body) = seen.lock().unwrap().last().cloned().unwrap();
            assert_eq!(body["stream"], true, "always streamed: the voice speaks as it reads");
            match wire {
                Wire::Anthropic => {
                    assert_eq!(header, format!("k-test|{ANTHROPIC_VERSION}"));
                    assert!(body.get("stream_options").is_none(), "not this wire's field");
                }
                Wire::OpenAi => {
                    assert_eq!(header, "Bearer k-test");
                    assert_eq!(body["stream_options"]["include_usage"], true);
                }
            }
        }
    }

    /// A refusal from the endpoint reaches the caller as a sentence, and the
    /// key is in none of it.
    #[tokio::test]
    async fn a_refused_request_says_what_the_endpoint_said_and_not_the_key() {
        let app = axum::Router::new().route(
            "/v1/messages",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    "{\"error\":{\"message\":\"invalid x-api-key\"}}",
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let endpoint =
            Endpoint::parse(&format!("http://127.0.0.1:{port}"), Wire::Anthropic).unwrap();
        let client = Client::new(endpoint, Wire::Anthropic, "sk-secret-value".into());
        let failed = client.stream(json!({}), |_| {}).await.expect_err("401");
        let said = format!("{failed:#}");
        assert!(said.contains("401"), "{said}");
        assert!(said.contains("invalid x-api-key"), "{said}");
        assert!(!said.contains("sk-secret-value"), "{said}");
    }
}

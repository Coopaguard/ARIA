# Completion-API main agent: what is left

The engine (`crates/core/src/agent/api/`) holds a turn end to end against the Anthropic Messages API or
any `chat/completions` endpoint, and it is selectable in the settings. Written on 2026-12-12; nothing
below has been measured against a real provider yet.

## To measure, before anything is tuned

- **What a turn actually costs**, on the Anthropic preset: the prefix is marked for caching, and whether
  the cache is read is in `usage.cache_read_input_tokens`, which the log line already prints. If it is
  zero on turn two, something in the prompt or the catalogue moved between turns — the whole point of
  building both once in `ApiAgent::start`.
- **Time to the first fragment.** The post is covered by a waiting phrase, so this decides whether the
  phrase is heard once or twice. `first_ms` is logged.
- **Whether the answers are short.** The shipped prompt asks for one or two sentences and was written
  for Haiku on the CLI post, where the CLI also passed `--effort low`. The API request asks for the same
  effort on the Anthropic wire; on `chat/completions` there is nothing to ask with.
- **Whether a model writes a tool call as text.** The local engine carries a whole recovery for that
  (`local::engine::Unstamp`), measured on a 4B model. Nothing of the kind is here, on purpose: it would
  be writing around a fault nobody has seen at this post. If it turns up, that is where to look.

## Known gaps

- **Images and PDFs go as a path, not as blocks.** A joined file reaches the API post through
  `Told::for_agent`, which is `Media::Text`. The Anthropic wire takes image and document blocks and the
  CLI post already sends them (`attachments::blocks`); the API post does not.
- **No private CA.** TLS trusts the public roots (`webpki-roots`), so a gateway signed by a company's own
  authority is refused. The platform store would serve that case; it was not taken because reading it
  pulls a crate that shells out on some systems.
- **No redirects and no proxy.** Deliberate, and the reasons are in `api::client`'s header — but a user
  behind a corporate proxy has no way to say so, and would see « injoignable ».
- **Interrupting does not stop the request.** A turn already in flight is read to its end and muted,
  like the local engine's. The tokens are paid for.
- **No model list, so no `ModelTier`.** The field is typed by hand. That is the right answer for a
  provider catalogue nobody here has measured, but it means a typo is a failed start rather than a
  dropdown that cannot be wrong.
- **One key for every provider.** `aria.api/key` in the keyring, so switching provider means retyping
  the key. Two providers held at once would be a scope per provider, which nothing has asked for.
- **The key is read once, at start.** Saving a new one in the settings takes effect at the agent's next
  start, which the screen says. Nothing restarts the post for it.

## Not planned

- **An API engine for delegation.** A session is a process with a working directory, a relay and a
  pattern registry; an API has none of those. `providers::engine::choices(Post::Delegation)` does not
  offer it, and a test holds that.
- **A second wire.** Two cover the user's own case and everything else offered. A third is a provider
  somebody has actually run, not one read about.

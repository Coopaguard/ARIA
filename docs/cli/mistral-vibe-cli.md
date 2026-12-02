# Mistral Vibe

> **Measured on 2026-12-02, Vibe 3.2.0 on Windows, over ACP (`vibe-acp`)**, API key of a free account. Installed in
> `~/.local/bin` (`vibe`, `vibe-acp`, `vibe-app-server`), Python under `uv`; configuration in `~/.vibe`. What is
> marked *read* comes from its installed source.

## Driven through `vibe-acp`

[ACP](acp.md) version 1. Starts in about 3 s (Python). `vibe --prompt` cannot ask: a call that would ask is denied.

| Need of ARIA | Measured |
|---|---|
| ask before an action | `session/request_permission`, but `toolCall` carries **only its `toolCallId`**: the name (`_meta.tool_name`) and `rawInput.command` are on the `tool_call` update before it. Options `allow_once`, `allow_always` (session), `allow_always_permanent`, `reject_once`; a refusal is honoured |
| modes | `ask` asks everything, writes included; `accept-edits` (default) lets file writes through; `smart-approve` classifies; `auto-approve` |
| our MCP servers | `mcpServers` on `session/new`, HTTP, `?s=` token kept |
| names our tools | `mcp_aria.ping`: a **dot** |
| interrupt | `session/cancel`: `stopReason: "cancelled"` within 60 ms; the session takes the next prompt |
| resume | `session/load` in a new process, replaying the conversation first |
| model | `session/set_config_option`, `configId` `model` then `thinking` |
| instructions | `AGENTS.md` only in a **trusted** folder (*read*); no system prompt from an ACP client |
| settings | any `VIBE_<FIELD>` variable overrides `config.toml` for the process (*read*), nothing written |

## Models

The catalogue (`~/.vibe/model_catalog_cache.json`) lists every model and marks some `requires: higher_plan`. A
session's `model` option lists what the account may use: on the free plan **`zai-glm-5-3-flash-vibe-free` alone**,
thinking `low`, `high` (default), `max`. ARIA opens a session, reads that option, then deletes the session
(`_session/delete`, gone from `session/list`): 3.8 s.

| Plan | In the session (*read* from the catalogue for the rest) |
|---|---|
| Free | GLM 5.3 Flash (`-vibe-free`, 262 k context) |
| Higher | Mistral Large 4, Mistral Medium 3.5, GLM 5.3, GLM 5.3 Flash (1 M), DeepSeek V4.1 Flash |

Tiers, by name: `rapide` a Flash model at its shortest thinking; `standard` Medium, else GLM, else the Flash; `expert`
Large, else GLM, else the standard one, at `max` or the nearest. Free plan: the Flash at `low`, `high`, `max`.
Third-party pages say Pro is $14.99 a month and disagree on its models; Mistral publishes no list.

## The voice post on it

No system prompt: ARIA's goes in front of the first message, Vibe's is cut to `minimal`
(`VIBE_SYSTEM_PROMPT_ID`). `VIBE_ENABLED_TOOLS=["aria_*"]` refuses `bash`: it matches the name a tool is **published**
under, `<server>_<tool>`, not the `mcp_aria.delegate_task` of the events, which hid `delegate_task`. Vibe keeps
internal tools (`process`, `self`, `client`, a tool search): ARIA refuses everything but its voice tools, and says so
at start, as for Antigravity. First text 2.2 s at `low`, 7 s at `high`; on the free plan the first token once took
41 s, the model queued. It copies the stamp, also mid-answer with seconds: ARIA drops it.

## In ARIA

`providers::vibe` over `providers::acp`; `agent::vibe` for the voice post. Plan and Strict → `ask`, Normal →
`accept-edits`, Autonome → `smart-approve`; never `auto-approve`. Real runs, ARIA closed:
`cargo test -p aria-core --test vibe -- --ignored --nocapture --test-threads=1`.

## Not measured

`smart-approve` in practice, a paid plan's session options, `vibe-app-server`.

# Codex CLI (OpenAI)

> **Measured on 2026-12-02, `codex-cli` 0.173.0 on Windows, through `codex app-server`**, ChatGPT login, free plan.
> Installed in `%LOCALAPPDATA%\Programs\OpenAI\Codex\bin`; configuration in `~/.codex/config.toml`.

## Driven through `codex app-server`

JSON-RPC over stdio, `initialize` then `thread/start` (or `thread/resume`) then `turn/start`. `turn/start` answers at
once with the turn's id; the turn ends with a `turn/completed` notification (`status` `completed`, `interrupted`,
`failed`). `codex exec` cannot ask.

| Need of ARIA | Measured |
|---|---|
| ask before a command | `item/commandExecution/requestApproval`; `command` is wrapped in `powershell.exe -Command '…'`, the inner one is in `commandActions[].command`. Answer `accept`, `acceptForSession`, `decline`; a refusal is honoured |
| ask before a file change | `item/fileChange/requestApproval`; the paths are on the `fileChange` item, not the request |
| ask before an MCP tool | an elicitation, `mcpServer/elicitation/request` with `_meta.codex_approval_kind: "mcp_tool_call"` and `tool_name`; answered `{action: accept/decline, content: {}}`. Refused: "user rejected MCP tool call" |
| our MCP servers | `config.mcp_servers.<name>.url` on `thread/start`, HTTP, `?s=` token kept; nothing written to a file |
| names our tools | `server` and `tool` apart on the item; ARIA renders `mcp__server__tool` |
| interrupt | `turn/interrupt` (`threadId`, `turnId`): `interrupted` within 40 ms, the thread takes the next turn |
| resume | `thread/resume` in a **new process** keeps the conversation |
| instructions | reads `AGENTS.md` in its working directory (`instructionSources`); not the parent's without a git root |
| system prompt | `baseInstructions` **replaces** Codex's own; `developerInstructions` adds to it |
| model | `model` on the thread, effort as `config.model_reasoning_effort`. `model/list` lists what the account has |
| usage | `thread/tokenUsage/updated`; `account/rateLimits/updated` gives the window (30 days on a free plan) |

Text streams as `item/agentMessage/delta`. A turn may hold two messages: `phase` `commentary`, then `final_answer`.

## Postures

A sandbox and an approval policy, measured each with a command, a write by `apply_patch` and a `New-Item`:

| | asked | ran |
|---|---|---|
| `read-only` + `untrusted` | all three | the approved write; `New-Item` failed even approved |
| `workspace-write` + `untrusted` | all three | all |
| `workspace-write` + `on-request` | nothing | all, inside the working directory |

ARIA: Plan → `read-only`·`untrusted`, Strict → `workspace-write`·`untrusted`, Normal → `workspace-write`·`on-request`,
Autonome → the same with `approvalsReviewer: auto_review`. Never `danger-full-access`, never `never`.

**The Windows sandbox (`elevated`) cannot reach `%TEMP%`**: a command there fails "access denied". Under the profile it
runs.

## Models

On the free plan `model/list` gives `gpt-6-luna` (default, "Fast") and `gpt-5.6-luna` ("Legacy"); hidden ones
(`gpt-reserve`, `gpt-5.6-terra`, `codex-auto-review`) are left out. Efforts `low` to `max`. ARIA detects them at start
and keeps a model and an effort per tier: `gpt-6-luna:low`, `:medium`, `:high` here. On a paid plan, by the ids alone
(not run): `rapide` the default fast model, `standard` the newest Terra (else Sol), `expert` the newest Sol (else
Astra, the dearest in quota, else Terra). A model of an unknown family takes both when there is no Terra nor Sol.

### By plan, *read* on 2026-12-02

From [the pricing page](https://learn.chatgpt.com/docs/pricing.md) and [the models page](https://learn.chatgpt.com/docs/models),
not run. Free and Go: "GPT-6 Luna in the desktop app", though the CLI ran on Free here. Plus, Pro, Business:
`gpt-6.2-astra`, `gpt-6.2-sol`, `gpt-6.1-sol`, `gpt-6.1-terra` (CLI 0.159.0 or later), `gpt-6-luna`; Enterprise and Edu
the same, once an administrator enables them. Plus's estimate of local messages per five hours: Luna 350 to 3 000,
Terra 35 to 285, Sol 15 to 180, Astra 5 to 50. Pro has no five-hour limit.

## The voice post on it

`baseInstructions` replaces the prompt; `features` off (`shell_tool`, `unified_exec`, `apps`, `plugins`, `view_image`,
`image_generation`, `computer_use`, `browser_use`, `in_app_browser`, `sleep_tool`, `goals`, `multi_agent`,
`tool_suggest`, `skill_search`, `hooks`), `web_search = "disabled"`. `include_apply_patch_tool` is ignored by 0.173.0. What is left: `clock__curr_time` and the MCP
resource readers. Asked to run `dir`, it delegated. First text in 2.2 to 3 s at `low`. It copies the message stamp at
the head of its answer: ARIA drops it.

## In ARIA

`providers::codex` over `providers::app_server` for delegated sessions; `agent::codex` for the voice post. Real runs:
`cargo test -p aria-core --test codex -- --ignored --nocapture --test-threads=1`.

## Not measured

`auto_review` in practice, `item/permissions/requestApproval`, a paid plan's models.

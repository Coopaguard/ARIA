# Antigravity CLI (Google)

> **Measured on 2026-11-28, `agy` 1.5.19 on Windows, over ACP.** What is marked *read* comes from the
> [documentation](https://antigravity.google/docs/cli/reference/) and was not run.

## Which of the two

Since **2026-06-18** [Gemini CLI](gemini-cli.md) no longer serves free accounts nor Google AI Pro and Ultra, which
moved to `agy` ([the transition](https://github.com/google-gemini/gemini-cli/discussions/27274)). **For an individual,
the target is `agy`.** Installed by `irm https://antigravity.google/cli/install.ps1 | iex` into
`%LOCALAPPDATA%\agy\bin`, SHA-512 checked; configuration in `~/.gemini/antigravity-cli/`, token in the OS keyring.

## Driven through `agy acp`

[ACP](acp.md) version 1, JSON-RPC over stdio. `agy -p --output-format stream-json` exists but cannot ask: a denied
action is soft-denied (*read*).

| Need of ARIA | Measured |
|---|---|
| ask before an action | `session/request_permission`, options `allow` (`allow_once`) and `deny` (`reject_once`); the refusal is honoured. Asked for **every** shell command, `git --version` included, and every MCP tool. The command is in `toolCall.rawInput.CommandLine` |
| writing a file | asked **only outside a trusted workspace**, see below |
| our MCP servers | `mcpServers` on `session/new`, stdio, nothing written to a file |
| names our tools | `mcp_aria_ping`: **one** underscore. The MCP call carries `_meta` with the conversation id |
| interrupt | `session/cancel` answers `stopReason: "cancelled"` at once; the session takes the next prompt |
| resume | `session/load` in a **new process** keeps the conversation, and replays it as updates first. `resume`, `list` advertised |
| instructions | reads `AGENTS.md` in its working directory by itself. `_meta.antigravity.systemPrompt.append` appends to its own, see below |
| mode, model | `session/set_mode` (`modeId`) and `session/set_model` (`modelId`, a slug from `agy models` such as `gemini-3.8-flash-low`) both answer `{}`; `session/set_config_option` works too |
| HTTP MCP | before `initialize` it sends `server/discover` and probes `/.well-known/oauth-protected-resource`; our `rmcp` server copes |
| usage | `stopReason`, `usage.inputTokens`, `outputTokens`, `cachedReadTokens`, `thoughtTokens`; `usage_update` gives the window (1 048 576) |

`session/update` kinds seen: `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update` (`status`
`in_progress`, `pending`, `completed`; `kind` `execute`, `edit`, `other`), `usage_update`, `session_info_update` (a
title), `available_commands_update`. Tools seen: `run_command`, `write_file`, `read_file`.

## The trusted workspace

A folder listed in `trustedWorkspaces` of `settings.json` (filled when the CLI asks at first launch) has its **file
writes judged by an internal LLM classifier** (`sir_flash_lite` in the log), **not asked**. Measured in
`~/.aria/subagents` with the user's home trusted: written without a request; the same with the list empty: asked, and
refused. Shell commands are asked either way.

- `toolPermission: "strict"` and `permissions.ask: ["write_file(*)"]` changed nothing, against the documentation.
- `agy acp` has no `--settings` (only the top level has). `--app-data-dir` takes a path **relative** to `~/.gemini`;
  an absolute one fails `session/new`. Under one, the keyring login holds, and writes were still not asked.

## Session options

`session/new` returns `configOptions`: `model` (`gemini-4-hydrogen`, `gemini-3.8-flash`, `claude-sonnet-4-6`,
`claude-opus-4-6-thinking`, `gpt-oss-120b-medium`), `thought_level` (`low`, `medium`, `high`, `xhigh`), `mode`
(`default`, `accept-edits`, `auto`, `plan`). The default is `gemini-4-hydrogen` at `high`, whatever `settings.json`
says. `agy models` lists the same as `<model>-<level>` slugs.

## The voice post on it

- `session/new` with `_meta.antigravity.systemPrompt.append` puts our prompt **after** `agy`'s own; it cannot replace
  it. `_meta.antigravity.systemPrompt` as a string, or `_meta.systemPrompt.append`, are ignored.
- **It cannot be limited to our tools.** It holds `read_file`, `edit_file`, `write_file`, `run_command`, `search_web`,
  `invoke_subagent`, `define_subagent`, `manage_subagents`, `swarm`, `schedule`, `send_message`, `run_workflow`,
  `ask_question`, `manage_task`, `update_steps`. A custom agent (`agy acp --agent <name>`, file
  `.agents/agents/<name>/agent.md` in the working directory) with `tools: []` keeps only `list_resources`,
  `read_resource`, `manage_task`, **and loses our MCP tools**. Any MCP name in `tools` (`mcp_aria_ping`, `aria/ping`,
  `mcp(aria/ping)`, `ping`, `mcp_aria_*`) fails every turn with "tool not found in registry". A `mcpServers` field in the
  frontmatter makes the definition ignored, silently.
- First text 1.6 to 2.5 s on `gemini-3.8-flash-low`. On the bench, the turn that called `delegate_task` went on
  thinking 12 s (800 tokens) before writing `…`, once over 60 s; the result waited for that turn to end. Since
  then ARIA ends a turn that delegated once a result has waited on it a second (`session/cancel`).
- Asked to read a file, it delegated rather than read it itself.

## In ARIA

`providers::antigravity` over `providers::acp` for delegated sessions; `agent::acp` for the voice post. Plan → `plan`,
Strict → `default`, Normal → `accept-edits`, Autonome → `auto`. The voice post runs in `default` and ARIA refuses
every request but its voice tools. Warnings at start, under the orb, block nothing: a trusted workspace over
`~/.aria/subagents`, and what the voice post does unasked. Real runs:
`cargo test -p aria-core --test antigravity -- --ignored --nocapture --test-threads=1`, and the bench with
`$env:ARIA_BENCH_ENGINES = "antigravity"`.

## Not measured

`session/resume`, hooks, what `auto` and `accept-edits` ask.

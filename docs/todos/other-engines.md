# Other engines

The seam exists (`Capabilities`, `StaticPolicy`, `McpToolNaming`, `AgentProvider::models()`). Claude Code,
Antigravity, Codex and Mistral Vibe are done, both for the voice post and for delegated sessions; the ACP client under
Antigravity and Vibe is generic.
What each other CLI can do is in [docs/cli/](../cli/): read from documentation, so **run it before writing**.

| | drive it through | asks per action | MCP per session | interrupt | names our tools |
|---|---|---|---|---|---|
| [Claude Code](../cli/claude-code-cli.md) | `stream-json` + relay | yes, not trivial shell | yes | yes | `mcp__server__tool` |
| [Codex](../cli/codex-cli.md) | app server, **measured** | yes, by posture | yes | yes | server and tool apart |
| [Gemini CLI](../cli/gemini-cli.md) | [ACP](../cli/acp.md) | yes | yes, at the handshake | yes | given apart in ACP |
| [Antigravity CLI](../cli/antigravity-cli.md) | ACP, **measured** | yes, but writes in a trusted workspace go to a classifier | yes | yes | `mcp_server_tool` |
| [Mistral Vibe](../cli/mistral-vibe-cli.md) | ACP, **measured** | yes | yes | yes | `mcp_server.tool` |
| [opencode](../cli/opencode-cli.md) | ACP | yes | yes | yes | `server_tool` |

- **The ACP client exists** (`providers::acp`): opencode and Gemini CLI are an `acp::Engine` each, once measured.
- **The comments in the code are out of date**: they say Claude Code alone can ask. It was true of the non-interactive
  modes, not of ACP nor of Codex's app server. `StaticPolicy` stays for an engine driven without them.
- Gemini: Antigravity CLI for an individual, Gemini CLI for an enterprise licence (since 2026-06-18).
- Writing ARIA's servers into the user's global file is not done behind their back.

To record by running each one: every action asked or not, MCP per session, the exact name of our tools, the models, and
what an interruption leaves.

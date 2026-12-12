# Approve by voice

Decided on 2026-11-13. The card now says what it approves (`mcp::detail_in`), and the voice agent is told a
request waits and can settle it (`Told::Asked`, `answer_request`). What is left:

- **A refusal can carry an instruction**: the `deny` message goes back to the session, which writes another
  version. Today a refusal is `"Refused by ARIA's user."` and the session learns nothing from it. `answer_request`
  has the room for a `why`, and the deny path has nowhere to put it yet.
- **An engine that is not Claude Code still shows a bare command.** `providers::PermissionAsker::ask` takes a tool
  and a command line, not the arguments, so ACP and the app server pass no detail and their cards read as they did
  before. Widening the trait is the fix; it was left out to keep one change to one thing.

The voice never approves high risk — `Risk::voice_may_approve`, enforced by the desk and not by a prompt — and a
spoken handle that names no single open request is refused rather than guessed at.

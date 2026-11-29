# Hooks: wake ARIA on any event

Defined on 2026-11-27. A hook is **a script, not a model**: it checks something on its rhythm and, when there is
news, hands it to ARIA. ARIA then speaks first, or follows the answer she is giving. No token is spent while
nothing changes. Since 2026-11-29 the news comes in through one webhook, from a script ARIA runs or from another
program: see « The webhook » below.

**Built**, in `crates/core/src/hooks/`, not yet tried in real use:

- `~/.aria/hooks/<id>/` holds `hook.toml`, the script and `state/`. The event is in `output.rs`, and the
  sessions read it in the `aria-hooks` skill (`hooks/skill.md`), written to `~/.aria/subagents/.claude/skills/`
  when it is absent. A test holds the skill to the limits the code enforces.
- The core runs scripts through `aria_core::process`, only while ARIA is open. Secret values are masked in
  everything a run outputs, and PowerShell is read and written in UTF-8.
- What the user validated is a fingerprint of the script, its name and its secrets, kept in `aria.db`
  (`hook_approvals`) and not in the folder. A changed script is suspended. **The trial is the validation**
  (2026-11-28): one run, the user says whether it is what they expected, then the next run, judged the same way.
  Two « right » and the hook runs on its own; one « wrong » ends the trial, and a failed run ends it too. For a
  mailbox: « tu as reçu ce mail » — right; « pas de nouveau mail » — right.
- `inbox.rs` holds the timing. There is one pending event per hook, merged. During an exchange, the event waits for
  the end of the answer and follows it (« Au fait, … »). It also waits when that answer ended on a question. With
  nobody talking, the orb lights for two seconds and ARIA opens. `info` is shown, never said. `quiet` and
  `max_per_day` apply, and `urgent` passes both and wakes ARIA from sleep.
- The floor is read from what the pilot already publishes (`Mark::TurnBegan`, `TurnFinished`) and from the voice
  state. Speaking goes through `Conversation::emit`, like a delegated result, and the main agent is told it is data.
- The **Hooks** tab of the left menu shows the state, the next and last runs, the last results, and the actions try
  (run by run, « c'est bon » / « à corriger »), switch and delete. A hook that is modified or failing marks the tab.
- **By voice**, through delegation: the voice post's catalogue has no room left, so the five tools are on the
  sessions' post (`mcp/hooks.rs`). `hooks_list` and `ask_secret` are answered without asking (2026-11-27): the
  list holds names and never a value, and the form is itself the answer. **Each trial run and each deletion are
  asked by the core itself** (`Core::confirm`), the first run's card carrying the script. Sessions run Claude Code
  in `auto` mode, where the CLI approves calls without asking the relay, and a session validated its own hook
  that way on 2026-11-27. There is no tool to validate: only the user's verdicts do. Switching goes through the
  relay.
- Seen live on 2026-11-27: the session found and loaded the skill, the trial and the fingerprint held, and the
  news followed an answer (« Au fait, … »). The skill is rewritten on start when ARIA's copy is unchanged
  (`.shipped` keeps its fingerprint).

**Decided in building, against the first sketch:**

- The switch is held by the core with the fingerprint, not in `hook.toml`, so a session cannot switch a hook back
  on.
- The baseline is set by the trial. Outside a trial, news from an empty `state/` is shown, not said.
- Without `say`, an event is shown only. Having the main agent word it needs a `Told` whose answer is spoken and
  that the user did not say, and there is none yet.

- Secrets: `ask_secret(hook, name, label)` and a form of ARIA's own; the value goes from the form to the system store
  (`keyring` 4.2) and is masked in what a run outputs. Credential Manager was round-tripped on Windows.

## The webhook

Decided with the user on 2026-11-29, built the same day in `hooks/inlet.rs`: one way in for every news, one format.
Before, a program outside ARIA — n8n, Home Assistant, a CI — could not reach her.

- **`POST /hooks/<id>` on port 7422**, its own, never the window's. The body is the event, `{why, say?, data?,
  level}`, on as many lines as it likes. Answers: 202, 400 not an event, 401 key, 403 a browser, 404, 409 a trial
  post waits for its verdict or the hook is off, 413 over 32 KB, 429 over 30 a minute.
- **Listening** on `127.0.0.1`. The setting « Hooks depuis le réseau », off by default, listens at the address the
  user types instead, read at start. An address that does not read stays local, and says so in the log.
- **A script ARIA runs** gets `ARIA_HOOK_URL` and `ARIA_HOOK_KEY`, a key minted for the run and closed when its
  process ends, before its posts are read: a child left behind is refused. Its posts are merged into the run's
  result; the exit code still says whether it failed; stdout is only logged. A script that still prints its event
  fails, and the failure says to post it.
- **Another program** posts with its hook's key, `Authorization: Bearer …`. The hook says `source = "webhook"`
  and has no script, rhythm, timeout or secret. The tab creates, renews and revokes the key, and shows it once:
  the store keeps its SHA-256, under a name no script can declare. A session never sees it. A script's hook takes
  only its run's key.
- **Two ways to get one**: the tab's « + » takes a name and gives the address and the key; a session calls
  `create_webhook`, learns the address, and the key waits in the core for the window, which opens the tab and
  takes it over the IPC. Never on the event stream: any local client can replay it.
- **Local is not safe by itself**: a key always, and a request with an `Origin` header is refused.
- **Validation**: for a webhook, its first two posts are the trial, shown and judged in the tab; the tab's badge
  counts a post waiting for its verdict. `hook_trial` refuses a webhook and says why.

**Left:**

- [ ] Try the webhook from n8n, and once opened to the network. A secret typed in the form was tried live on
      2026-11-29: a mail hook, its news said.

**Run on demand**: « lancer maintenant » in the tab, for an active script, its news said like any; and
`hook_run` for a session (« vérifie mes mails »), whose result goes back to the session and not to the inbox, so it
is said once. Both claim the run like a due one. Rhythm down to 20 s, looked for every 5 s.

Cadences, once they exist, go in the same tab ([cadence](cadence.md)); Secret Service is on the [Linux](linux.md) page.

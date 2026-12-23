# AGENTS.md

Guidance for coding agents and contributors.

**ARIA** is a local voice assistant for Windows. What is left to do is in [docs/ROADMAP.md](docs/ROADMAP.md),
one page per task in [docs/todos/](docs/todos/). A task that is done leaves both.

| Folder | What it holds |
|---|---|
| `app/` | The Tauri application: configuration, shell, IPC, capture and speech |
| `crates/core/` | Everything that runs **without a window** |
| `crates/voice/` | Ear and voice: ASR, end of turn, wake word, echo, TTS. Separate because it drags ONNX; `core` must never depend on it |
| `crates/memory/` | The embedder of the memory, and nothing else |
| `ui/` | The front end: Vue 3, TypeScript, Vite |
| `docs/cli/` | What each agent CLI does. [Claude Code](docs/cli/claude-code-cli.md) was **measured**, the others read from documentation. Refer to it or measure again and re-date; never restate from memory |

"Decision N" and "epic N" in comments refer to a log kept by the maintainer and not published.

## Rules

- **The repository is public.** No name, address, personal path or voice recording. Tests use made-up names;
  commits use a GitHub `noreply` address.
- **Code, comments and documentation in English. What the user reads or hears is in their language**, French or
  English, through `aria_core::tr!` or a `match` on `aria_core::lang::Lang`. **What a model reads is in English**, and
  the prompt ends with `Lang::directive`. **Logs are in English only**, whatever the language chosen: `tracing` lines,
  their field names, and an error that reaches nothing but the log. A global rename also catches displayed strings:
  read the neighbours of any French.
- **Never split a crate ahead of need.** The boundary that pays is "the core compiles without a window".
- Integration branch: `develop`, by pull request.
- After removing a folder, look at what its `.gitignore` was hiding before `git add -A`.

## Commands

From the repository root, never from `app/`:

```bash
npm install && npm --prefix ui install   # once
npm run dev                              # Vite, then the application
cargo test -p aria-core                  # no Tauri, fast
cargo test -p aria --lib                 # before aria-voice: app/build.rs drops ONNX Runtime
cargo test -p aria-voice
cargo test -p aria-memory
cargo check                              # the whole workspace
npm --prefix ui run check                # front-end types
```

`cargo run -p aria` alone shows a blank window in debug: it loads the Vite server. Vite alone renders the front end
(`/` and `/overview.html`) in the "core unreachable" state; the scenarios tab, in debug builds, shows it with data.

Ignored tests are not flaky: some run the real CLI and **consume subscription quota**, some load model weights, one
serves a tile for twenty seconds.

```bash
cargo test -p aria-core  --test bridge -- --ignored --nocapture
cargo test -p aria-core  --test relay  -- --ignored --nocapture --test-threads=1
cargo test -p aria-voice --lib speed   -- --ignored --nocapture   # audio seconds per compute second
cargo test -p aria-memory -- --ignored --nocapture                # real recall, in French
```

**The Vulkan SDK is needed to build** (`winget install KhronosGroup.VulkanSDK`): `glslc` compiles the voice's
shaders, and Phonon runs on the card through Vulkan when the GPU switch is on. Only the build needs it; a machine
without Vulkan speaks from the processor.

**Two build settings that matter.** `.cargo/config.toml` sets `target-cpu=x86-64-v3`: `xn` picks its SIMD kernels at
compile time, and without it speech is produced at half real time. The price is Haswell (2013) or Zen (2017) at
least. `RUSTFLAGS` overrides it and rebuilds everything, so do not set it in CI. And
`[profile.dev.package."*"] opt-level = 3` optimises dependencies in debug.

## Where things live

- `%LOCALAPPDATA%/aria`: derived, large, downloadable again — models (3.7 GB) and index. Resolved by **one** function,
  `aria_voice::models_root()`. Never `app_local_data_dir()` for a model, and never rename the model folders.
- `%LOCALAPPDATA%/bin/ARIA`: the program. Never `%LOCALAPPDATA%/ARIA`, Tauri's default: Windows ignores case, so it is
  the folder above. `app/installer.nsh` sets it; a 0.1.0 already installed stays where it is. The same file makes
  an update wait for ARIA to be gone: without it, "Failed to kill ARIA".
- `~/.aria`: what the user owns and opens — `memories/`, `AGENTS.md` and `subagents/AGENTS.md` (instructions, not this
  file), `db/aria.db`, `logs/` (seven days). Resolved in `app/`, never in the core. The first-run screen writes one
  page there, `profil/<prénom>`, from three optional answers: the **core** words the facts
  (`store::memory::intro`), one per answer so a move can be corrected without rewriting a name, and the window only
  collects them. The one memory write that is not a model's.
- The user's **downloads folder**: what ARIA makes *for* them — a document, an export, an image. `Home::deliveries`,
  resolved in `app/` like the rest and never created if it is gone. A session's own working files stay where it runs.

## Decisions not to reopen by accident

**Agents**

- Rust core driving the **Claude Code CLI as a subprocess** (`stream-json`): the Agent SDK has no Rust version.
- **Permissions go through a relay** (`--permission-prompt-tool`); a pattern registry in the core decides alone for
  known commands and sets the risk. `bypassPermissions` is excluded for good. A request **never expires**.
- Four profiles — Plan, Strict, Normal, Autonomous — mapped to native modes **by the provider**.
- Every process is started through `aria_core::process`, which hides its console; a test refuses any other way.
- A provider declares its `Capabilities`; an engine without a relay gets a `StaticPolicy`, and exactly one of the two.
  Tool naming goes through `McpToolNaming`.
- Models are chosen **by tier** (`rapide`, `standard`, `expert`), as a loose string. A delegated task runs at
  `standard` at least. A model set by hand is never replaced.
- Claude Code is the default main agent; Gemma and Voxtral are the local ones that hear audio. Kept from measurement:
  `--reasoning off`, the copied timestamp removed, a tool call written as text caught. No lazy loading.
- The voice post answers alone or delegates. A result comes back as `Told::Returned`, already spoken. **Timestamps go
  on each message, never in the system prompt**, which is frozen at the first request.
- A follow-up goes to the same session (`delegate_task.follows`); a session answers its tasks in order.
- **One session is kept ready**, launched with nothing sent (no quota, its connectors up), for the next ordinary
  task: default engine, `standard`, current profile, no project. Not in the registry until it has a task, so nothing
  about it is published. `AudioMode::Off` kills it; one launched otherwise is dropped, never handed the task.
- Four MCP posts: relay and tiles, voice, and a memory post for sessions that **reads and proposes, never writes**:
  `propose_memory` rides back with the result and the main agent keeps what is durable. Sessions load the user's
  connectors; the voice post does not. The fourth, `aria_screen`, is served to both, like the memory:
  `capture_screen` **asks the user itself, every time**, so no profile or engine skips the question and the relay
  raises no card for it. The capture is shown as a joined file.
- Joined files wait in the core and leave with the next turn, typed or spoken. Text is pasted, images and PDFs go as
  blocks to Claude Code, anything else goes as its path, for a session to open. **Every one of them keeps a path**,
  the screen capture included, and the last lot that left travels into every delegation after it, with its folder
  granted (`--add-dir`): the post holds the document, the session doing the work holds only a prompt. Carried by the
  core, never asked of the post. A task with a file is not given the ready session, which was launched before the
  file existed.
- **A session delivers to the downloads folder**, told in its own instruction and granted it by `--add-dir`; a folder
  named in the task wins, and it says in its answer where it put the file. No `delegate_task` field: the catalogue
  has 5 bytes left, and a folder chosen by a model wants the path guard that does not exist yet
  (`docs/todos/security-guards.md`). The ready session is granted that folder in advance, since it never varies.
- **The sessions the agent may come back to ride in the catalogue**, in `follows`'s own description: the post is
  rebuilt from the core on every MCP connection and the CLI opens one per turn, so the list is current and never
  accumulates — which a message would. Each names its id, what it is for, and **what it is waiting on**: a
  session's question is found wherever it put it and held, so the agent routes an answer instead of guessing
  which of two questions a bare « Saint-Just » closes. Waiting sessions survive a list cut; the rest may be
  dropped, since an old task id still resolves.
- **A permission request reaches the voice.** The agent is told one waits (`Told::Asked`, the only cue to speak
  that is not the user's) and phrases the question itself — a card's detail is written to be read, not said. It
  settles it with `answer_request`, **served only while something waits**, so a quiet turn pays none of its bytes.
  High risk stays the window's alone, refused by the desk and not by a prompt, and a handle naming no single open
  request is refused rather than guessed. What the card shows (`mcp::detail_in`, the arguments that identify the
  call) is never what the registry matched (`mcp::command_in`, a command line): « allow always » takes its scope
  from the second.
- **Spoken or shown is the user's default**, not ARIA's judgement — `agent::Answers`, offered in the first-run
  screen and the settings from one place. Read where the decision is taken, in `delegate_task`'s description, so
  it takes effect on the next turn with no relaunch; the system prompt could not carry it, being frozen at the
  first request. A default and not a decree: asking for a tile still gets one.
- Budgets, held by tests: tool catalogue 3150 bytes sent per turn, 3300 with six sessions open and 4100 while
  requests wait, the screen tool 170, system prompt 1750.
- **The main agent may run on a completion API** — the Anthropic Messages API, or any `chat/completions`
  endpoint, from a preset or an address typed by hand. Added 2026-12-12, and it **reopens the rule that
  the main agent is never billed per token**: narrowly, because that rule still decides the default. No
  API engine is ever chosen for anyone, the post asks for the cheapest model, and the screen says, where
  it is chosen, that this one is billed. What holds the bill down is the prefix: the prompt and the
  catalogue are built once and marked `cache_control`, so a timestamp or a session list in there would
  cost full price every turn — the same reason the CLI gets `--exclude-dynamic-system-prompt-sections`.
- **Two wires, not one.** Reaching the Anthropic API through an OpenAI-compatible endpoint was refused: a
  compatibility layer is the one path a provider does not test its own features against, and that API is
  the user's own case. Everything else offered, and a gateway typed by hand, speaks the other. The
  catalogue is rendered per wire from `mcp::voice::published` and never copied.
- **The API post's permissions are a rule, not a relay and not a `StaticPolicy`.** That pair belongs to
  the delegation post, which is behind `AgentProvider`; the voice post is not, and holds no shell, no
  editor and no file tool, so there is nothing for a profile to loosen. `mcp::voice::approve`'s rule —
  ARIA's own published tools and nothing else — is enforced in process on the name the model wrote,
  before anything runs, and a name outside it is refused with text the model reads. The four profiles
  keep their meaning **one floor down**, at the delegated session, which is still a CLI with its relay,
  its registry and its cards. `bypassPermissions` gains no equivalent.
- **An API post delegates to the same sessions, unchanged.** Verified rather than assumed:
  `delegate_task` reaches `Core::provider()`, which is the *delegation* engine, set from
  `config.delegation` and independent of whichever engine holds the voice. The local model already did
  this. An API is **not** offered for delegation — a session is a process with a working directory, and
  an API has none.
- **A key is not a hook's secret.** It goes in the same vault (the platform keyring, behind
  `hooks::Secrets`) under the scope `aria.api`, which holds a dot and so can never collide with a hook
  folder. Not through `ask_secret`: that path exists for a secret a session asks for mid-run, checks that
  a hook declares it, and waits — this one is typed in the settings and read at start-up. `Core::api_key`
  is the only reader, the window learns only whether there is one.
- TLS for that post is `tokio-rustls` and the public roots, not `reqwest`: `hyper` and the event reader
  are already in the tree, so what a remote peer adds is a handshake. No redirects — an address that
  redirects is a misconfigured address, and following it would send the conversation and the key
  somewhere nobody typed.
- The voice post runs in `~/.aria`, sessions in `~/.aria/subagents`; a `CLAUDE.md` above would change the answers, and
  `claude_md_above` checks for it.

**Voice**

- Cutting ARIA off has two signals, and the fast one **never cuts on energy alone**: until the echo gate has learned
  the room, it cuts nothing.
- ARIA does not hear itself: `echo::SpokenLog` vetoes its own words, except when the coupling is `Absent`. The margin is
  8 dB, measured. The veto comes **before** the name, enforced by the type `voice::Allowed`. Whatever the coupling, a
  turn that **opens** with ARIA's last minute of speech has that opening cut (`SpokenLog::strip`), never the rest.
- An interruption stops the CLI's turn, not a turn that called a tool, and not delegated sessions. STOP cuts everything.
  Apart from that: a turn that delegated is ended when a returned result has waited on it a second.
- A breath is not a voice: cutting needs voiced frames, and a turn needs words.
- End-of-turn patience slows down, and never waits forever.
- Phonon is the only voice offered. The French model offers the 15 French voices, the multilingual one the 87 others.
- **The light ear is fp16, and a model is not adopted on its card.** Three were measured on 2026-12-22 against 150 clips
  of FLEURS French, with `bench-asr` — word error and speed, which nothing in the tree read before. Parakeet v3 fp32
  scores 5.08 %; its fp16 build scores **the same 194 errors** for 1.5 GB instead of 2.5, and is now « léger ». The
  int8 build that « léger » used to mean scores 99.95 % — it transcribes nothing, it had shipped since v0.2.1, and the
  fault is that encoder alone: an fp32 decoder beside it changes nothing, while another build's q8 encoder works
  through the same runtime. **Parakeet Ultra is refused**: 6.84 %, a third more errors, and its two independent
  exports agree to the error, so the weights are faithful and it is simply worse on short French — its gains are
  long-form, which a turn of speech is not. The unified model reaches 7.49 % streaming and does not hold real time
  on a processor — 124 chunks over budget, 880 ms of tail — and its offline mode, 5.37 %, beats nothing; it also
  needs `parakeet-rs` 0.5 and is under OpenMDW 1.1 rather than CC BY 4.0.
- **Nemotron 3.5 streaming is a third choice, never a default** (2026-12-23). It is the only build that holds a
  microphone in real time — 0 chunks over budget, and a flat 177 ms after the talking stops whatever the turn's
  length, where Parakeet pays 251 ms on a short sentence and 3 077 ms on forty seconds — and it costs 10.98 %
  against 5.08 %. Twice the mistakes for an answer that never makes you wait: a trade only the person listening can
  make, so it is offered and not judged. Also OpenMDW 1.1 rather than CC BY 4.0, downloaded and never redistributed
  like every other model.
- **The ear is an enum, not a trait** (`asr::Ear`). The two builds are not two implementations of one idea but two
  shapes of conversation: Parakeet is handed a stretch of audio and knows nothing between calls, Nemotron is told
  the turn as it happens and keeps an encoder cache across the whole of it. One `transcribe(audio)` would force the
  second to throw that cache away and re-read its own past, which is the entire cost it exists to avoid — so the
  seam is `feed` for what is heard and `read` for what it adds up to, and `Engine` asks which shape it holds.
  A streaming ear **never speculates**: it has been transcribing all along, and guessing would pay the flush twice.
  It is not fed at all when `skips_asr` — in hybrid mode, with the name unheard, feeding it would be transcribing
  every sentence said in the room.
- **A cache-aware encoder must be flushed, and the flush is not free of consequence.** It holds its right context
  until audio arrives to fill it, so at a pause the last word is still inside — « ou le ta » for « ou le tabac ».
  It is handed one chunk of the room's own noise floor, the move `padded` already makes for Parakeet. The cache
  then holds half a second nobody said, and on a turn with many pauses that accumulates: accepted, because the
  alternative is losing the end of every sentence, and at a pause the invented audio copies real silence.
- **The ear has a thread of its own, and the turn detector does not.** A read is as long as the turn — 30 ms on a
  sentence, 3 077 ms at forty seconds — and it ran on the thread that also carries the energy gate, the echo gate and
  the barge-in cut. For the length of a read that thread saw nothing: frames piled up in the channel, none lost but
  all late, so on a long turn an interruption was noticed **seconds** after it was spoken. The old comment accepted
  250 ms for it, which was the figure for a sentence and not for a turn. `asr::Hearing` now owns the ear; audio and
  text cross the channel, never a model; `Drop` **joins**, because the shell frees 2.4 GB before reading the next
  model and a worker merely told to stop would still be holding them. The detector stays put, measured: a fixed 8 s
  window, 18 ms whatever the turn's length. `Engine::push` is therefore bounded, which is what the ignored test
  `no_single_push_waits_for_the_whole_turn` asserts.
- **A pause is started on the voice thread and finished when the words arrive.** `judge` takes the prosody and asks;
  `settle` decides. Everything `settle` needs is copied at the pause, since by the time the answer comes the stream
  has grown. Two pauses may wait at once: the one being read, and the newest. A third **replaces the newest, never
  the one in flight** — because a pause followed by more speech was not the end of the turn, which is the rule the
  engine already lived by when it dropped a held turn the moment someone spoke again. The last pause of a turn has
  no successor, so it can never be superseded: that is the liveness the test asserts. Changing the calibration
  clears those pauses for the same reason it clears a guess — a verdict must not be decided under a threshold its
  prosody was never taken under.
- **An offline ear re-reads the whole turn at every pause, and that cost is not removable.** The obvious saving —
  freeze the text already written and transcribe only what is new — was measured on 2026-12-23 and **refused**. The
  cuts were the product's own (`gate::segments`, shipped calibration), so no word straddled one, and every piece got
  the same fifth of a second of lead-in the turn gets. On 150 FLEURS clips it scored 19.07 % against 5.08 % read
  whole; on 38 turns of forty seconds, glued from the same corpus, **21.64 % against 9.37 %**. The mechanism guessed
  from the first run — short pieces read without left context — is wrong too: raising the shortest piece worth
  freezing to ten seconds made it **worse**, 24.96 %. A transducer's accuracy comes from the whole utterance, so
  anything frozen early is paid for in words. The flags that measured it are kept in `bench-asr`
  (`--pieces`, `--settle`, `--join`), since the next person to have the idea should be able to re-run it in a minute.
  The answer to a long turn's latency is therefore not a cleverer offline path but a streaming ear — which is what
  Nemotron is here for, flat at 177 ms where Parakeet pays 3 077 ms at forty seconds.

**Tiles**

- MCP Apps (SEP-1865), pushed by a session, sandboxed on port **7420**, a distinct origin pinned by the CSP.
- Framing is governed by `frame-ancestors`, **never `X-Frame-Options`**: `DENY` refuses the window too.
- Adding to a tile refreshes it. `show_tile` and `refresh_tile` are answered without asking, and so are the hooks'
  `hooks_list` (names, never a secret's value), `ask_secret` (ARIA's own form is the answer) and `capture_screen`
  (it asks itself). Nothing else.
- **A tile is open HTML**: a fragment, a whole document with its own CSS, Markdown, or one Mermaid diagram
  (`format`). Nothing about the markup is refused any more; the look is kept by the **cascade**, not by a guard —
  ARIA's sheet is laid in `@layer aria`, so anything the tile writes wins, and a tile that writes style of its own
  gets the palette and the reading font and keeps its layout. What the **session wrote** decides that, never the
  rendered HTML: a right-aligned Markdown column emits a `style=` that is ours.
- Markdown is rendered **in the core** (`tiles::markdown`), so `Tile::body` stays the source a session sent.
- Mermaid is shipped — `app/resources/mermaid`, fetched and hashed by `app/build.rs`, one self-contained file —
  and served from the sandbox under `/lib/`, which is why `script-src` carries `'self'`. `connect-src` stays
  `'none'`: a diagram is drawn offline. Without that folder a diagram shows its source, and nothing breaks.
- A tile is served at `/t/<id>/`, **with the slash**, so a relative `f/<name>` resolves inside a document whose
  `<head>` is not ours. `/t/<id>` redirects.
- **A tile is saved from the arrow beside its close button**, into the downloads folder like everything ARIA makes
  for the user, never over an existing file. It is offered only what it holds: its Markdown when the session wrote
  Markdown (the source, byte for byte), the served page as HTML, and each declared file as itself. **Nothing is
  converted** — an HTML tile offers no Markdown. The core says what and gives the bytes (`tiles::save`), `app/`
  says where; the list is asked for when the menu opens, since a refresh may change the format.

**Hooks**

- One way in: `POST /hooks/<id>` on port **7422**, on `127.0.0.1` unless the user opens it to the network. A key
  always — the run's for a script ARIA runs, the hook's own for another program — and a request with an `Origin`
  is refused. A session never sees a hook's key.

**Storage**

- The thread is **our journal**, replayed into a new session: the voice post keeps no CLI transcript. Changing thread
  changes process. A failed write never fails a turn.
- **Every session leaves a row**, `project` empty for the ones that named none — widened from epic 05's project-only
  rule on 2026-12-12, because reopening a thread has to reach the session that already knows the subject and a
  project named by the agent was not a reliable way to tell which those are. Closing ARIA still loses its sessions:
  a new run starts on a new thread and rebuilds what it needs. **Reopening a thread puts them back within reach**,
  not back in flight — nothing is resumed until a follow-up goes to one, and a row already marked `expired` is not
  offered. The native id is read from the row when the registry no longer has it, which is what a reopened thread
  has. Retention is thirty days per line; `expired` is set after a failed resume, never computed; **the audit is
  never swept** and has no foreign key.
- `aria.db` is the only copy of nothing, uses WAL, and a failure to open is logged and shown, never fatal.

**Interface.** Each was learned by breaking something.

- One implementation per component.
- Nothing painted reaches the edge of the orb's canvas.
- `backdrop-filter` only on a rounded shape.
- The tile layer is inert to the mouse, and a tile's iframe is inert during a drag.
- Nothing important goes in a truncated container.

## Releasing

The CI (`ci.yml`) runs on every pull request, on Windows. Its job `Typage et tests` is the check to require on
`develop`: do not rename it. The steps run in `bash`, since PowerShell only reports the last command.

1. Set the version in `app/tauri.conf.json`, `Cargo.toml`, `Cargo.lock`, `package.json`, `ui/package.json` and both
   lock files. Write `docs/releases/vX.Y.Z.md`, the list of changes **in English, always**: it heads the release notes.
   Merge into `develop`.
2. Tag a commit of `develop`:

   ```bash
   git fetch origin && git tag v0.2.0 origin/develop && git push origin v0.2.0
   ```

`release.yml` refuses a tag outside `develop` or one that disagrees with the version files, builds the signed NSIS
installer and `latest.json`, adds `SHA256SUMS` and the attestation, then publishes. A refused tag stays: delete it
(`git push origin :refs/tags/v0.2.0`) before another. A failed publication is run again from the Actions page.

- **Signing key** (minisign): `~/.tauri/aria.key`, no password, and the secret `TAURI_SIGNING_PRIVATE_KEY`; the public
  half is in `app/tauri.conf.json`. Losing it ends updates everywhere; leaking it lets someone sign a false one.
- A local `npm run build` signs too: `$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content ~/.tauri/aria.key -Raw`.
- The application checks at start and **installs** a newer version at once; the checks every six hours after only
  **offer** it, since a task may be running. It verifies the signature and restarts.
- Shipped: the program, `resources/wake`, `resources/voices`, `resources/phonon`, ONNX Runtime. Downloaded: models from
  Hugging Face, the French voice model from our release **`models-1`**, CUDA (1.3 GB, when enabled). Installed by the
  user: Claude Code, `llama-server`.
- **Two kinds of release.** `vX.Y.Z` holds the program, downloaded again at each update: nothing heavy goes in it.
  `models-N` holds data, never changes once published, and is **published as a pre-release**: the update check reads the
  latest one. A new model is `models-N+1`.
- ARIA is distributed **free of charge**: a condition of the French voice and of the wake-word models.

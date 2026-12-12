# Two returns that collide

Read from the logs of 2026-12-12, 11:17–11:19. Two tasks in one breath — the weather, and the film times at
the CGR. Both sessions asked for a city a second apart, ARIA said both as **one stretch of speech of 23 s**
(`echo gate … ms=22980`), the user answered the first, and the agent sent that answer to the second.

The attribution is fixed: a question is found wherever the session put it (`sentences::question_asked` — the
old test, « the answer ends on a question mark », never fired for the weather), held in `Delegations::asked`,
and `follows`'s description names which session waits on what, on every turn. Three things the same incident
showed are **not**.

- **Two results are spoken back to back.** Nothing serialises them, so a question can be answered before the
  second is heard — the user hears one demand for a city and cannot tell there were two. Worth a pause, or a
  named subject per result (« pour la météo, … »), measured before it is chosen.
- **The anti-stutter guard can drop the only new information of a turn.** A turn that delegated is muted
  (`sentences::Pending::mute`), and here the muted text was « Je cherche les horaires … **Pour la météo de
  demain, dis-moi aussi la ville.** » — the second sentence was about another task and was never said. The
  guard is right about the stutter it was built for; telling the two apart on the text alone would be a guess.
  The held question makes the loss recoverable, not harmless.
- **A session that finished and is waiting is invisible.** `liveSessions` keeps `idle`, `thinking`,
  `executing`, `awaiting_permission` and `unresponsive`; both CLIs had exited after asking, so both left the
  panel, and the user watched two sessions become one. The interface knows « live », ARIA knows « resumable »,
  and a session waiting on an answer falls between them — while being the one most worth showing.

The local main agent is served `openai_tools`, built from `published()`, which knows of no session: epic 10
gets no list. See [local-main-agent.md](local-main-agent.md).

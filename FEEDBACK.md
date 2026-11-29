# Feedback from real use, first round

What the first days of real use asked for, from November 2026. Ticked when merged; removed, like a todo page, once
released.

## Already released

- [x] 0.1.1: no console window for `claude` and the other processes it starts.
- [x] 0.1.1: installs in `%LOCALAPPDATA%\bin\ARIA`, no longer in the folder of the models.
- [x] 0.1.1: an icon of its own; `latest.json` gives the direct download link.
- [x] 0.1.2: updates wait for ARIA to close, and install themselves at start; messages in order; delegated sessions
      propose memories; delegation even when a detail is missing; ARIA's own words cut from the start of a turn;
      30 s of listening after an answer in named mode; the first-run screen; *tu* everywhere.
- [x] 0.1.3: hearing back on Intel cards (DirectML, the processor if a card refuses the model); a deaf ear or a
      logged-out Claude Code written under the orb, with « Réessayer ».
- [x] 0.2.0: one task per subject, and sessions that speak as long as they need; a result never said in the middle
      of an answer; a long request kept whole; Antigravity CLI; joined files and screen captures; hooks — scripts
      that watch and wake ARIA, tried run by run, secrets typed in ARIA's own form, one webhook for other programs,
      run on demand; one session kept ready for the next task; start with Windows.

## In progress

- [ ] **Answer in the tile.** A tile with the five questions, answered there: the host refuses `ui/message` today.

## Todo

- [ ] Gestion des langues (fr-en pour le moment puis liste des langue les plus parlés

# Connectors and skills

Both are carried by Claude Code: ARIA shows and bounds them, and codes no integration of its own.

## Adding a capability, when one is missing

Asked for on 2026-12-12 and **deferred the same day** as the largest of the five requests of that list. The
shape was given precisely, and it is the shape to keep:

- ARIA **never adds an MCP server on its own.** It searches, proposes the one that best fits the need, and the
  user allows or refuses the addition.
- Then there is the whole of the configuration: a server wants a command or a URL, often a key, sometimes an
  account. None of that is something a model should be left to fill in.

What makes this big, and why it was not started with the rest:

- **Where does the catalogue come from?** A registry read over the network is a list of third-party code,
  proposed to a user who will say yes by voice. That is a supply chain, and
  [security-guards.md](security-guards.md) has no guard for it yet.
- **A secret has to be asked for, not typed by a model.** `ask_secret` and ARIA's own form already exist for the
  hooks — that is the door to reuse, and the one place that already refuses to let a model see a value.
- **Adding a server changes what every later session can reach.** So it is a permission decision of a different
  kind from the ones the relay handles: not « may this call run » but « may this exist from now on ». The audit
  has no row shape for it.
- **`claude mcp add` writes the user's own configuration.** ARIA would be editing a file Claude Code owns, which
  no part of the core does today.

A first version that is worth having without any of the above: **show what is already connected.** A page with
state, scope, rights, last call, a test and a revoke — "what can my assistant reach right now?" in three
seconds. Read-only, no registry, no network. The connectors a delegated session loads are the user's own, so
this is a window onto something that already exists.

## Connectors, once that page exists

- read and write are separate choices; accounts, folders and projects are listed, not "everything";
- anything outgoing is confirmed; what a connector returns is data; each call is audited.

## Skills

As versioned Markdown: page production, reports, file sorting with a dry run, system metrics, project
environments, watch briefs. A skill never widens rights, and has at least one reference scenario.

# Tiles: what the specification leaves open

- `refresh_tile` changes the body only. Can a tile refresh itself without a session — and may that session outlive its
  result?
- Grid: minimum size, maximum number.
- Saving an HTML tile that declares files writes the page **alone**: it refers to them as `f/<name>`, which
  resolved against the sandbox origin, and they are saved one at a time from the same menu. Inlining the small
  ones as `data:` URIs would make one file of it, and is the obvious next move if it is ever asked for.
- Iterate on a tile, show its source, pin it as a dashboard.
- Mermaid is pinned to one version in `app/build.rs`. Its v13 line replaces the single file with a loader and some
  two hundred chunks; the sandbox already serves a whole folder under `/lib/`, so moving to it is a tarball to
  unpack and nothing else.

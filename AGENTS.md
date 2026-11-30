# AGENTS.md

How to write code in sshh. For coding agents (and humans) working on this repo. Project facts,
module map and workflow live in `CLAUDE.md`; this file is about *how* the code should look.

## KISS first

- Solve today's problem. No speculative options, traits, generics or config keys "for later".
- Prefer a plain function over a struct, a struct over a trait, a `match` over a dispatch table.
- A small duplication beats the wrong abstraction. Extract on the third copy, not the second.
- No new dependency for something a few dozen lines of std can do. Every crate is weight in a
  static binary and a review burden.
- Delete code you made obsolete in the same change. No commented-out code, no dead flags.
- If a change needs a long explanation, look for a simpler change first.

## Clean code

- **Names say what, not how**: `visible_sessions`, not `get_vec2`. Booleans read as predicates
  (`is_alive`, `has_tmux`). Match the domain words already in use (connection, pane, column,
  session, layout, tag).
- **Small functions, one level of abstraction**: a function either orchestrates or does detail
  work, not both. If you need a comment to separate sections, split it.
- **Early returns** over nested `if`s; `let … else` for the unhappy path.
- **Make illegal states unrepresentable**: enums over `bool` pairs and magic strings
  (`SessionKind`, `ListTab`, `Mode`). Newtypes when two `i64`s can be confused.
- **Exhaustive `match`** on own enums (no `_ =>` catch-all), so adding a variant breaks the build
  where it must be handled.
- **Comments explain why**, not what. Doc comments (`///`) on every pub item whose name doesn't
  say it all. Keep them true when the code changes.
- **Errors**: `anyhow::Result` + `.context("…")` in app/CLI code; messages in English, values in
  single quotes (`'web'`). No `unwrap()`/`expect()` on anything that comes from the user, the DB,
  the filesystem or a remote program. `expect("reason")` only for real invariants.
- Never panic in the TUI loop or in session threads: a panic leaves the terminal in raw mode.
- `cargo fmt`, and `cargo clippy --all-targets` clean (CI uses `-D warnings`). Don't silence
  lints with `#[allow]` without a comment saying why.

## SOLID, the Rust way

- **Single responsibility**: one module per concern, one file per area (`app/panes.rs`,
  `db/hosts.rs`, `ui/footer.rs`), each adding its own `impl`. A file growing past ~600 lines is a
  hint to split by area, not by "helpers".
- **Open/closed**: add variants and match arms, new `impl` blocks and new modules; avoid editing
  unrelated code paths to fit a feature. DB migrations are append-only.
- **Liskov**: if you implement a std trait (`Display`, `From`, `Default`, `Ord`), honour its
  contract; no surprising side effects in `Drop`, `Clone` or `Display`.
- **Interface segregation**: functions take the narrowest input they need (`&[Host]`, `&str`,
  a `Rect`), not `&mut App` or the whole `Db`, unless they really need it.
- **Dependency inversion**: core logic doesn't touch the outside world. State changes request
  side effects (`App::request` → `Request`) and `tui/mod.rs` runs them. Traits only where there
  are two real implementations or a test needs a fake; otherwise pass data or closures.

## TUI architecture (ratatui + crossterm)

- **State / events / rendering stay separate**:
  - `tui/app/` = state and event handling. Pure: no I/O, no terminal, no DB, no clock. Testable
    with `app/test_support.rs`.
  - `tui/ui/` = rendering. `draw` is a pure function of `&App` (plus the frame); it never mutates
    state or does I/O. Layout rects it needs later (click areas) are computed from state, not
    stored by the renderer as a side channel, unless there is no other way.
  - `tui/mod.rs` = the loop: polls events, runs `Request`s, owns sessions, redraws when dirty.
- **One event path**: key → mode → handler. Each `Mode` handles its own keys; `Esc` goes back
  one level. Don't add global key checks scattered across handlers.
- **Never block the loop**: anything slow (ssh, sftp, PTY reads, external programs) runs in a
  thread or via `run_external`. The loop only polls with a short timeout and redraws.
- **Never `exec` from the TUI**; never reimplement SSH, always run the system `ssh`.
- **Colors**: only the 16 ANSI colors, default fg/bg and modifiers; themes recolor after drawing.
  Styles come from `ui/mod.rs` helpers, not inline `Color::…` in widgets.
- **Layout math** (sizes, columns, portrait, stacking) lives in plain functions with unit tests;
  widgets only consume the resulting rects.
- **Keyboard and mouse both work** for every feature; keys follow vim/lazygit conventions and
  must not steal readline Alt keys from the terminal panes.
- Every new shortcut updates `app::HELP`, the footer hints, `README.md` and `man/sshh.1`.

## Tests

- Test behaviour, not implementation: drive `App` with key/mouse events and assert on state and
  emitted `Request`s. Render tests use ratatui's `TestBackend` only when the layout is the point.
- Parsers (`ssh_args`, `ssh_config`, `config`, `theme`) get table-style unit tests with edge
  cases (quotes, `--`, `ssh://`, wildcards, broken input).
- DB tests use an in-memory or temp SQLite; never the user's DB.
- A bug fix comes with the test that would have caught it.
- Manual check without connecting: `SSHH_DB=/tmp/x.db SSHH_SSH=<script> sshh …`, or tmux
  (`tmux new -d -s t -x 120 -y 30 sshh` + `send-keys` / `capture-pane -p`).

## Before you finish

1. `cargo fmt && cargo test && cargo clippy --all-targets` (and `make lint-man` if the man page
   changed).
2. Re-read the diff: anything you can delete, rename better or inline?
3. Docs and help in sync; `CHANGES.md` note if the change is user-visible.

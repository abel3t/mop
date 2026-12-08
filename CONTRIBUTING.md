# Contributing

mop deletes files. Every change answers one question first: can this delete something it should not?

## Setup

Rust 1.88+, macOS.

```sh
cargo test
cargo run -- list        # read-only: shows what would go, deletes nothing
```

Never try a change with `mop delete` or the TUI's delete on your own files. Tests delete only inside temp folders (`src/testutil.rs`).

## Before a pull request

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo +1.88 check --all-targets --locked
```

CI runs the same.

## Adding a rule

Most finds are a rule in [`rules.toml`](rules.toml); its header lists every field. `cargo test` checks the file.

- `safe`: comes back by itself, nothing of yours lost. The `s` key selects the safe items on screen, so be sure.
- `caution`: comes back, but costs a download or rebuild, or holds history.
- `risky`: may hold your data, or is a guess.
- `note`: what it is and how it comes back, in one line.
- A folder that holds more than cache (models, logins, sockets, sessions) is risky, never safe.

When you learn something must never be offered, add the case to the test `what_cleaners_learned_to_keep_is_never_offered_as_harmless` (`src/scan/mod.rs`).

## Safety code

All deletion goes through `delete::execute` (`src/delete.rs`): the guard (`src/guard.rs`), what is running (`src/procs.rs`), then the history log. Keep it the only way.

- Unknown means no: if mop cannot tell (no process list, git failed, unreadable), it does not delete.
- A fix comes with a test that fails without it.
- Never loosen `guard.rs` to make a rule work.

## Style

- Comments say why, not what. Wrapped at 100 columns, like the code.
- Markdown: one line per paragraph or list item, no hard wraps. Release notes are copied from `CHANGELOG.md`, and GitHub shows every line break.
- Add user-facing changes to the top section of `CHANGELOG.md`.

## Releasing

1. Set `version` in `Cargo.toml`, run `cargo build` to update `Cargo.lock`.
2. Rename `## Unreleased` in `CHANGELOG.md` to `## X.Y.Z - YYYY-MM-DD`.
3. Push the tag `vX.Y.Z`. The release workflow builds, publishes and updates the Homebrew tap.

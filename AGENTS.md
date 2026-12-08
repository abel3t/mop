# AGENTS.md

For AI agents changing mop's code. Using mop to clean a disk instead? Run `mop --help`.

mop is a macOS disk cleaner in Rust. It deletes files, so a wrong change destroys someone's data.

## Never

- Run `mop delete`, the TUI's delete, or `rm` on real files to try a change. Use `cargo run -- list` (read-only) and tests, which delete only in temp folders (`src/testutil.rs`).
- Loosen `src/guard.rs`, or add a way to delete that bypasses `delete::execute`.
- Mark a rule `safe` unless it comes back by itself and holds nothing of the user's.
- Commit or push unless asked.

## Check every change

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo +1.88 check --all-targets --locked
```

A bug fix needs a test that fails without the fix: check that it does.

## Where things are

- `rules.toml`: the rules (header documents every field); `src/rules.rs` parses and checks them.
- `src/scan/`: finds items. `mod.rs` plans and measures; `settle.rs` settles rules that overlap; `projects/` walks home for build output (`git.rs`: tracked files are never offered); `tools/` finds unused CLI tools; `versions.rs` + `pins.rs` keep versions projects pin.
- `src/delete.rs`: the only deletion path. `guard.rs`: never deleted. `procs.rs`: what is running.
- `src/cli.rs`: `mop list` / `mop delete`. `src/tui/`: the interactive screens.

## Rules of thumb

- Unknown means no: when mop cannot tell, it keeps the item.
- Comments say why, not what; wrap at 100 columns.
- Markdown: one line per paragraph or list item (release notes come from `CHANGELOG.md`).
- More in [`CONTRIBUTING.md`](CONTRIBUTING.md).

# mop

**Space back. Nothing broken.**

Mac disk cleaner. Finds the junk, says what each thing is, deletes only what you pick.

```
 mop  Scan › Xcode & mobile                               31.9 GB found · 0 B selected
▸ [ ] DerivedData (Xcode build output)                    safe       2 items   13.9 GB
▸ [ ] Simulators not used in 90 days                      caution     1 item    6.2 GB
```

## Install

```sh
brew install abel3t/tap/mop
```

Without Homebrew, or if brew asks for newer Command Line Tools:

```sh
curl -fsSL https://raw.githubusercontent.com/abel3t/mop/main/install.sh | sh
```

It checks the download's SHA-256 and installs to `~/.local/bin`; run it again to update. [Read it first](install.sh).

macOS 11+. Give your terminal Full Disk Access for a full scan.

## Use

```sh
mop             # menu
mop scan        # what can go
mop uninstall   # an app + its leftovers
mop list        # the same, no UI: what can go
mop delete      # no UI: delete what you name
```

## Finds

- Xcode: DerivedData, old simulators, device support
- Projects: `node_modules`, `target`, `build`, `.venv`… anywhere in home
- AI tools: old Claude Code, Codex and Cursor versions, models
- Old Node, Rust, Python, Ruby, Java versions no project pins
- CLI tools you stopped using
- App leftovers, caches, Docker, Homebrew, Trash

## Every item says

- `safe`: comes back by itself
- `caution`: costs a download or rebuild
- `risky`: may be your data

## Never

- picks for you
- offers what git tracks
- deletes keys, Mail, Messages, Photos or iCloud
- deletes what a running app uses

Deleted means gone. Logged to `~/.local/state/mop/history.log`.

## AI agents

Nothing to install. `mop --help` tells an agent how to delete safely: list, ask the user, delete by path.

## More

- Rules: [`rules.toml`](rules.toml)
- From source: `cargo install --locked --path .` (Rust 1.88+)
- Contributing: [`CONTRIBUTING.md`](CONTRIBUTING.md)
- License: [GPL-3.0](LICENSE)

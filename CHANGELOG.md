# Changelog

## Unreleased

- Install without Homebrew: `curl -fsSL https://raw.githubusercontent.com/abel3t/mop/main/install.sh | sh`
- Never offers mop itself, wherever it is installed

## 0.1.0 - 2026-12-08

First release. Space back, nothing broken.

- `mop scan`, `mop uninstall`; `mop list` and `mop delete` for scripts and AI agents
- Finds Xcode data, project build output, AI tool versions, old Node, Rust, Python, Ruby and Java versions no project uses, unused CLI tools, app leftovers, caches
- Every item: `safe`, `caution` or `risky`, and why
- Nothing picked for you: you select items one list at a time, where you see them; every deletion confirmed and logged
- Never offers what git tracks or iCloud-only files; deletes nothing a running app uses (quit it first)

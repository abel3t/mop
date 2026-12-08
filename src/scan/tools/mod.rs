//! Every tool is removed by its own package manager; hand installs are deleted.

use super::{Cand, glob_paths};
use crate::model::{Action, Safety};
use crate::rules::{Kind, RuleDef};
use crate::util::{home, tilde};
use brew::brew;
use cargo::cargo;
use gem::gem;
use go::go;
use manual::manual;
use node::{bun, node_installs, npm, pnpm};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use usage::{Usage, env_dir};
use uv::uv;

mod brew;
mod cargo;
mod gem;
mod go;
mod manual;
mod node;
mod python;
#[cfg(test)]
mod tests;
mod usage;
mod uv;

pub(crate) use python::{envs_built_on, is_python, python_envs, unseen_envs_note};

/// A tool run from the shell within this many days may still be needed: it is risky, and its data
/// folders are not offered.
const RECENT_DAYS: u64 = 30;

/// Each has its finder in `find`: the match there has no catch-all, so a new one cannot be left
/// without.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    Npm,
    Bun,
    Pnpm,
    Brew,
    Cargo,
    Uv,
    Go,
    Gem,
    Manual,
}

impl Source {
    const ALL: [Source; 9] = [
        Source::Npm,
        Source::Bun,
        Source::Pnpm,
        Source::Brew,
        Source::Cargo,
        Source::Uv,
        Source::Go,
        Source::Gem,
        Source::Manual,
    ];

    fn id(self) -> &'static str {
        match self {
            Source::Npm => "npm",
            Source::Bun => "bun",
            Source::Pnpm => "pnpm",
            Source::Brew => "brew",
            Source::Cargo => "cargo",
            Source::Uv => "uv",
            Source::Go => "go",
            Source::Gem => "gem",
            Source::Manual => "manual",
        }
    }

    fn of(rule: &RuleDef) -> Option<Source> {
        let id = rule.id.strip_prefix("tools:")?;
        Source::ALL.into_iter().find(|s| s.id() == id)
    }

    fn name(self) -> &'static str {
        match self {
            Source::Npm => "Global npm packages",
            Source::Bun => "Global bun packages",
            Source::Pnpm => "Global pnpm packages",
            Source::Brew => "Homebrew formulae you installed",
            Source::Cargo => "cargo install",
            Source::Uv => "uv tools",
            Source::Go => "go install",
            Source::Gem => "Ruby gems you installed",
            Source::Manual => "Installed by hand (curl | sh, downloads)",
        }
    }

    fn note(self) -> &'static str {
        match self {
            Source::Npm => "npm install -g, per Node version. Removed with that version's own npm.",
            Source::Bun => {
                "bun add -g. Removed with bun remove -g; the size is the package's own folder, the dependencies only it used go too."
            }
            Source::Pnpm => "pnpm add -g. Removed with pnpm remove -g.",
            Source::Brew => {
                "Removed with brew uninstall, keeping their dependencies: the ones nothing else needs then show under Homebrew → Unused dependencies, so you see them before they go."
            }
            Source::Cargo => "Removed with cargo uninstall.",
            Source::Uv => "uv tool install. Removed with uv tool uninstall.",
            Source::Go => {
                "Programs go install built. Deleting one is all it takes; its sources stay in Go's module cache."
            }
            Source::Gem => {
                "gem install --user-install, the gems that brought commands. Removed with gem uninstall, which refuses while another gem needs it."
            }
            Source::Manual => {
                "Programs and tool folders on your PATH that no package manager tracks. Remove their PATH line from ~/.zshrc too."
            }
        }
    }
}

/// Home folders that hold many tools, not one tool's install: package managers' and toolchains'
/// homes, and every folder the guard protects. A single tool's home (`~/.opencode`, `~/.claude`) is
/// offered with the tool, risky when it holds more than the install.
const SHARED_DOT_DIRS: &[&str] = &[
    ".local",
    ".cache",
    ".config",
    ".cargo",
    ".rustup",
    ".bun",
    ".deno",
    ".npm",
    ".npm-global",
    ".pnpm",
    ".yarn",
    ".gem",
    ".composer",
    ".dotnet",
    ".nix-profile",
    ".pub-cache",
    ".volta",
    ".asdf",
    ".pyenv",
    ".rbenv",
    ".sdkman",
    ".nvm",
];

fn is_shared_dot_dir(name: &str) -> bool {
    SHARED_DOT_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name))
        || crate::guard::is_protected_home_name(name)
}

/// `mop`, `mop — its folder …`, `mop (broken link)`: the tool's name is the label's first word.
fn is_mop(label: &str) -> bool {
    label.split([' ', '@']).next() == Some("mop")
}

/// `$GOBIN`, else the first `$GOPATH`'s bin, else `~/go/bin`.
fn go_bin(h: &Path) -> PathBuf {
    if let Some(b) = env_dir("GOBIN") {
        return b;
    }
    std::env::var_os("GOPATH")
        .and_then(|p| std::env::split_paths(&p).next())
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| h.join("go"))
        .join("bin")
}

pub fn tool_rules() -> Vec<RuleDef> {
    Source::ALL
        .into_iter()
        .map(|src| {
            let mut r = RuleDef::new(
                format!("tools:{}", src.id()),
                "CLI tools".into(),
                src.name().into(),
                Kind::Tools,
            );
            r.note = src.note().into();
            r
        })
        .collect()
}

/// `shielded` gets the package managers' global folders: what is in them belongs to the tools, so
/// no other rule offers it (the projects walk would take their node_modules for build output).
pub fn find(rule: &RuleDef, shielded: &mut Vec<PathBuf>) -> Vec<Cand> {
    let u = Usage::get();
    let h = home();
    let Some(src) = Source::of(rule) else {
        return Vec::new();
    };
    let mut out = match src {
        Source::Npm => {
            let installs = node_installs();
            shielded.extend(installs.iter().map(|i| i.join("lib/node_modules")));
            // yarn v1's global packages: no uninstall here, but never project output.
            shielded.extend(glob_paths(&[
                "~/.config/yarn/global".into(),
                "~/Library/Application Support/Yarn/global".into(),
            ]));
            installs.iter().flat_map(|i| npm(i, u)).collect()
        }
        Source::Bun => {
            let bun_home = env_dir("BUN_INSTALL").unwrap_or_else(|| h.join(".bun"));
            shielded.push(bun_home.join("install/global"));
            bun(&bun_home, u)
        }
        Source::Pnpm => pnpm(u, shielded),
        Source::Brew => brew(u),
        Source::Cargo => cargo(
            &env_dir("CARGO_HOME").unwrap_or_else(|| h.join(".cargo")),
            u,
        ),
        Source::Uv => uv(
            &env_dir("UV_TOOL_DIR").unwrap_or_else(|| h.join(".local/share/uv/tools")),
            &env_dir("UV_TOOL_BIN_DIR").unwrap_or_else(|| h.join(".local/bin")),
            u,
        ),
        Source::Go => go(&go_bin(h), u),
        Source::Gem => gem(&glob_paths(&["~/.gem/ruby/*".into()]), u),
        Source::Manual => manual(u),
    };
    // A name that reads as an option (`--global-folder=…`) is never passed to a package manager: no
    // registry allows one, so the folder was not made by an install.
    out.retain(|c| match &c.action {
        Some(Action::Command { args, .. }) => !args.last().is_some_and(|a| a.starts_with('-')),
        Some(Action::BrewUninstall { .. } | Action::Delete(_)) | None => true,
    });
    // mop itself, however installed (Homebrew, the install script): the copy that runs is kept by
    // the guard, and another copy is not a tool the user forgot.
    out.retain(|c| !is_mop(&c.label));
    // Tools with the same command (one package in two Node versions) find the same data folders.
    let mut seen = HashSet::new();
    out.retain(|c| seen.insert(c.path.clone()));
    out
}

struct Tool {
    label: String,
    /// Measured and checked for use; deleted when there is no action.
    path: PathBuf,
    action: Option<Action>,
    /// Commands it provides: looked for in history and configs, and as the names of its data
    /// folders.
    names: Vec<String>,
    note: String,
}

/// The tool, and with `data` (unless it looks used) the folders it keeps its data in. `rc`: a use
/// in a shell startup file counts too.
fn cands_for(u: &Usage, t: Tool, rc: bool, data: bool) -> Vec<Cand> {
    let v = u.judge(&t.names, rc);
    let mut out = Vec::new();
    let mut c = Cand::new(t.path);
    c.label = t.label;
    c.action = t.action;
    c.modified = v.last;
    c.detail = [v.text.as_str(), t.note.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ");
    c.safety = Some(if v.maybe_used {
        Safety::Risky
    } else {
        Safety::Caution
    });
    let first = c.label.split(' ').next().unwrap_or("").to_string();
    out.push(c);
    if data && !v.maybe_used {
        for d in data_dirs(&u.home, &t.names) {
            let mut c = Cand::new(d.clone());
            c.label = format!("{first} — data {}", tilde(&d));
            c.detail = "settings, caches or downloads it kept; may hold logins or work".into();
            c.safety = Some(Safety::Risky);
            out.push(c);
        }
    }
    out
}

fn data_dirs(h: &Path, names: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for n in names {
        // A one-letter command would claim folders that are not its own.
        if n.len() < 2 {
            continue;
        }
        for d in [
            h.join(format!(".{n}")),
            h.join(".cache").join(n),
            h.join(".config").join(n),
            h.join(".local/share").join(n),
            h.join(".local/state").join(n),
            h.join("Library/Application Support").join(n),
            h.join("Library/Caches").join(n),
        ] {
            let is_dir = fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir());
            if is_dir && !out.contains(&d) {
                out.push(d);
            }
        }
    }
    out
}

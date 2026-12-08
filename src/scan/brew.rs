//! Homebrew's own leftovers: old versions and downloads (`brew cleanup`), dependencies nothing
//! needs any more (`brew autoremove`).

use crate::model::{Action, Item, Safety};
use crate::rules::RuleDef;
use crate::size;
use crate::util::{parse_size, run, which};
use std::fmt::Write as _;
use std::time::Duration;

const BREW_TIMEOUT: Duration = Duration::from_secs(180);

pub fn find(rule: &RuleDef) -> Vec<Item> {
    if !which("brew") {
        return vec![];
    }
    let mut items = Vec::new();

    if let Some(out) = run("brew", &["cleanup", "-n", "--prune=all"], BREW_TIMEOUT) {
        let text = format!("{}{}", out.stdout, out.stderr);
        let count = text
            .lines()
            .filter(|l| l.starts_with("Would remove"))
            .count();
        let size = text
            .lines()
            .find_map(|l| l.split("would free approximately ").nth(1))
            .and_then(|r| parse_size(r.split(" of disk").next().unwrap_or(r)))
            .unwrap_or(0);
        if size > 0 {
            items.push(Item {
                label: "Old formula versions and downloaded bottles".into(),
                measured: None,
                size,
                modified: None,
                detail: format!("{count} files/folders (brew cleanup)"),
                action: cmd(&["cleanup", "--prune=all", "-s"]),
                safety: rule.safety,
            });
        }
    }

    if let Some(out) = run("brew", &["autoremove", "-n"], BREW_TIMEOUT) {
        // Output: "==> Would autoremove N unneeded formulae:\nfoo\nbar"
        let names: Vec<String> = out
            .stdout
            .lines()
            .skip_while(|l| !l.starts_with("==> Would autoremove"))
            .skip(1)
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty() && !l.starts_with("==>"))
            .collect();
        // A virtualenv built on a formula breaks when it goes. With folders the walk could not
        // read, any Python formula may be one's base.
        let envs = crate::scan::tools::python_envs(crate::util::home());
        let unseen = crate::scan::tools::unseen_envs_note(crate::util::home());
        let (names, kept): (Vec<String>, Vec<String>) = names.into_iter().partition(|n| {
            crate::scan::tools::envs_built_on(&envs, n).is_empty()
                && !(unseen.is_some() && crate::scan::tools::is_python(n))
        });
        if !names.is_empty() {
            let prefix = crate::homebrew::prefix();
            let size = names
                .iter()
                .map(|n| size::size_of(&prefix.join("Cellar").join(n)))
                .sum();
            let mut detail = "installed only as dependencies of formulae you removed".to_string();
            if !kept.is_empty() {
                let _ = write!(
                    detail,
                    " · kept {} (a Python virtualenv uses it, or may: see the Python item)",
                    kept.join(", ")
                );
            }
            items.push(Item {
                label: format!("Unused dependencies: {}", names.join(", ")),
                measured: None,
                size,
                modified: None,
                detail,
                // Exactly the formulae shown, never whatever `brew autoremove` finds later.
                action: crate::homebrew::uninstall_action(false, names),
                safety: Safety::Caution,
            });
        }
    }
    items
}

fn cmd(args: &[&str]) -> Action {
    Action::Command {
        program: "brew".into(),
        args: args.iter().map(|s| s.to_string()).collect(),
    }
}

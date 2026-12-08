use serde::Deserialize;
use std::path::PathBuf;
use std::time::SystemTime;

/// No default: every item says how safe it is. (Where one must be assumed, it is `Risky`.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Safety {
    /// Rebuilt automatically; nothing of yours is lost. (`s` selects these.)
    Safe,
    /// Regenerable but costs a re-download / rebuild, or holds history.
    Caution,
    /// May hold your data or is a heuristic guess. Look before deleting.
    Risky,
}

impl Safety {
    pub fn label(self) -> &'static str {
        match self {
            Safety::Safe => "safe",
            Safety::Caution => "caution",
            Safety::Risky => "risky",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Permanently remove a file or directory.
    Delete(PathBuf),
    Command {
        program: String,
        args: Vec<String>,
    },
    /// Without Homebrew's autoremove: see `homebrew::uninstall_command`.
    BrewUninstall {
        cask: bool,
        names: Vec<String>,
    },
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::Delete(p) => format!("delete {}", crate::util::tilde(p)),
            Action::Command { program, args } => format!("run: {program} {}", args.join(" ")),
            Action::BrewUninstall { cask, names } => format!(
                "run: brew uninstall {} {}",
                if *cask { "--cask" } else { "--formula" },
                names.join(" ")
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Item {
    pub label: String,
    /// A command's folder: what it frees, measured and shown. A deletion's path is its action's:
    /// see `path`.
    pub measured: Option<PathBuf>,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub detail: String,
    pub action: Action,
    pub safety: Safety,
}

impl Item {
    pub fn path(&self) -> Option<&std::path::Path> {
        match &self.action {
            Action::Delete(p) => Some(p),
            Action::Command { .. } | Action::BrewUninstall { .. } => self.measured.as_deref(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub rule_id: String,
    pub group: String,
    pub app: String,
    pub name: String,
    pub note: String,
    pub safety: Safety,
    pub items: Vec<Item>,
}

impl Finding {
    pub fn size(&self) -> u64 {
        self.items.iter().map(|i| i.size).sum()
    }
}

/// An item inside another one listed (an old release inside a program's install) is not counted
/// twice.
pub fn distinct_size<'a>(items: impl IntoIterator<Item = &'a Item>) -> u64 {
    let items: Vec<&Item> = items.into_iter().collect();
    let paths: std::collections::HashSet<&std::path::Path> =
        items.iter().filter_map(|i| i.path()).collect();
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .filter(|i| match i.path() {
            None => true,
            Some(p) => !p.ancestors().skip(1).any(|a| paths.contains(a)) && seen.insert(p),
        })
        .map(|i| i.size)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(p: &str, size: u64) -> Item {
        Item {
            label: String::new(),
            measured: None,
            size,
            modified: None,
            detail: String::new(),
            action: Action::Delete(PathBuf::from(p)),
            safety: Safety::Safe,
        }
    }

    #[test]
    fn nested_items_are_counted_once() {
        let items = [
            item("/h/.codex/packages", 500),
            item("/h/.codex/packages/standalone/releases/0.9", 200),
            item("/h/.codex/packagesX", 7),
            item("/h/.codex/packagesX", 7),
        ];
        assert_eq!(distinct_size(&items), 507);
    }
}

/// Build output of a project, and why it may not be (None: looks right).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Build {
    pub path: PathBuf,
    pub risk: Option<String>,
}

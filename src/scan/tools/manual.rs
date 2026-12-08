use super::usage::Usage;
use super::{Tool, cands_for, is_shared_dot_dir};
use crate::model::Safety;
use crate::scan::{Cand, glob_paths};
use crate::util::{home, tilde};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(super) fn link_target(p: &Path) -> Option<PathBuf> {
    let t = fs::read_link(p).ok()?;
    Some(if t.is_absolute() {
        t
    } else {
        p.parent()?.join(t)
    })
}

/// `~/.amp/bin/amp` -> `~/.amp`: the home folder a hand install keeps itself in. None in a folder
/// many tools share (`~/.local`, `~/.cargo`).
pub(super) fn own_dot_dir(h: &Path, p: &Path) -> Option<PathBuf> {
    let first = p.strip_prefix(h).ok()?.components().next()?;
    let name = first.as_os_str().to_string_lossy();
    (name.starts_with('.') && !is_shared_dot_dir(&name)).then(|| h.join(&*name))
}

pub(super) fn manual(u: &Usage) -> Vec<Cand> {
    let h = home();
    let mut out = Vec::new();
    for d in [h.join(".local/bin"), h.join("bin")] {
        out.extend(bin_dir(h, &d, u));
    }
    let mut dirs: Vec<(PathBuf, bool)> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| (d, true)).collect())
        .unwrap_or_default();
    // Hand installs whose PATH line is already gone.
    for d in glob_paths(&["~/.*/bin".into()]) {
        if !dirs.iter().any(|(p, _)| *p == d) {
            dirs.push((d, false));
        }
    }
    out.extend(tool_dirs(h, &dirs, u));
    out.extend(broken_links(Path::new("/usr/local/bin")));
    out
}

pub(super) fn bin_dir(h: &Path, bin: &Path, u: &Usage) -> Vec<Cand> {
    let mut out = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(bin).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let all: Vec<String> = entries
        .iter()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    // `muse-bin-1.4` is the payload of `muse`: it is used whenever `muse` runs.
    let with_owner = |name: &str| -> Vec<String> {
        let mut v = vec![name.to_string()];
        v.extend(
            all.iter()
                .filter(|o| o.len() >= 2 && name.starts_with(&format!("{o}-")))
                .cloned(),
        );
        v
    };
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        let p = e.path();
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if md.is_symlink() {
            let Some(target) = link_target(&p) else {
                continue;
            };
            if !target.exists() {
                if !is_build_output(&target) {
                    out.push(broken(p, &name, &target, ""));
                }
                continue;
            }
            // Links into a package manager's or an updater's folder (uv tools, Claude Code
            // versions, a project's build) are not hand installs.
            let real = fs::canonicalize(&target).unwrap_or(target);
            let Some(dir) = own_dot_dir(h, &real) else {
                continue;
            };
            if in_checkout(h, &dir) {
                continue;
            }
            let t = Tool {
                label: name.clone(),
                path: p,
                action: None,
                names: vec![name.clone()],
                note: format!("link to {}", tilde(&real)),
            };
            let mut cs = cands_for(u, t, false, false);
            // A link measures 0 B but goes with its program.
            cs[0].keep_empty = true;
            let (install, others) = install_folder(&dir, &real);
            let mut folder = Cand::new(install.clone());
            folder.detail = "where the program installed itself".into();
            folder.safety = cs[0].safety;
            folder.modified = cs[0].modified;
            folder.whole = true;
            if others.is_empty() {
                folder.label = format!("{name} — its folder {}", tilde(&dir));
                cs.push(folder);
            } else {
                // The folder also holds its settings and your work with it: the install goes alone,
                // the rest is listed on its own.
                folder.label = format!("{name} — its install {}", tilde(&install));
                cs.push(folder);
                let shown: Vec<&str> = others.iter().take(4).map(String::as_str).collect();
                let more = match others.len() {
                    n if n > 4 => format!(" +{}", n - 4),
                    _ => String::new(),
                };
                let mut data = Cand::new(dir.clone());
                data.label = format!("{name} — data {}", tilde(&dir));
                data.detail = format!(
                    "its settings and data ({}{more}): may hold logins or work",
                    shown.join(", ")
                );
                data.safety = Some(Safety::Risky);
                data.modified = cs[0].modified;
                data.whole = true;
                cs.push(data);
            }
            out.extend(cs);
        } else if md.is_dir() {
            if in_checkout(h, &p) {
                continue;
            }
            let owner = name
                .split(['-', '_', '.'])
                .next()
                .unwrap_or(&name)
                .to_string();
            let mut names = with_owner(&name);
            names.push(owner.clone());
            let t = Tool {
                label: format!("{name} (folder)"),
                path: p,
                action: None,
                names,
                note: format!(
                    "a folder in {}, likely the payload of `{owner}`",
                    tilde(bin)
                ),
            };
            out.extend(cands_for(u, t, false, false));
        } else if md.permissions().mode() & 0o111 != 0 {
            let names = with_owner(&name);
            let note = match names.get(1) {
                Some(o) => format!("a program file, part of `{o}` next to it"),
                None => "a program file no package manager tracks".into(),
            };
            let t = Tool {
                label: name.clone(),
                path: p,
                action: None,
                names,
                note,
            };
            out.extend(cands_for(u, t, false, true));
        }
    }
    out
}

/// `p` is in a checkout (itself or a folder above it, below home): a project, a monorepo's tools, a
/// dotfiles repo. Source, not an install.
pub(super) fn in_checkout(h: &Path, p: &Path) -> bool {
    p.ancestors()
        .take_while(|a| a.starts_with(h) && *a != h)
        .any(|a| {
            [".git", ".hg", ".jj", ".svn", ".sl"]
                .iter()
                .any(|m| a.join(m).exists())
        })
}

/// A link to a program a project builds (`~/Projects/x/target/debug/x`) is not broken while the
/// project is there: building it again brings it back.
pub(super) fn is_build_output(target: &Path) -> bool {
    target.ancestors().skip(1).any(|a| {
        a.is_dir()
            && (a.join(".git").exists()
                || a.join("Cargo.toml").is_file()
                || a.join("package.json").is_file())
    })
}

pub(super) fn broken(p: PathBuf, name: &str, target: &Path, extra: &str) -> Cand {
    let mut c = Cand::new(p);
    c.label = format!("{name} (broken link)");
    c.detail = format!("points to {}, which is gone{extra}", target.display());
    c.safety = Some(Safety::Safe);
    c.keep_empty = true;
    c
}

/// The part of a program's own dot folder (`~/.codex`) that is its install: the whole folder when
/// it holds nothing else, else the child the program is in (`~/.codex/packages`), with the names of
/// what else is there.
pub(super) fn install_folder(dir: &Path, program: &Path) -> (PathBuf, Vec<String>) {
    let Some(first) = program
        .strip_prefix(dir)
        .ok()
        .and_then(|r| r.components().next())
    else {
        return (dir.to_path_buf(), Vec::new());
    };
    let child = dir.join(first);
    let mut others: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            dir.join(n) != child
                && !INSTALL_PARTS.contains(&n.as_str())
                && !NODE_INSTALL_PARTS.contains(&n.as_str())
                && !matches!(n.as_str(), ".DS_Store" | ".gitignore")
        })
        .collect();
    // Plain names first: `config.toml, sessions` says more than `.tmp`.
    others.sort_by(|a, b| (a.starts_with('.'), a).cmp(&(b.starts_with('.'), b)));
    if others.is_empty() {
        (dir.to_path_buf(), others)
    } else {
        (child, others)
    }
}

pub(super) const NODE_INSTALL_PARTS: &[&str] = &[
    "node_modules",
    "package.json",
    "package-lock.json",
    "bun.lock",
    "bun.lockb",
    "pnpm-lock.yaml",
    "yarn.lock",
];

/// What a hand install's folder holds besides itself: anything else (Python versions, JDKs,
/// downloaded models) is the user's, so the folder is risky.
pub(super) const INSTALL_PARTS: &[&str] = &[
    "bin",
    "lib",
    "libexec",
    "share",
    "man",
    "etc",
    "include",
    "completions",
    "completion",
    "doc",
    "docs",
    "src",
    "plugins",
    "README",
    "README.md",
    "LICENSE",
    "LICENSE.md",
    "VERSION",
    "CHANGELOG.md",
    "install.sh",
];

/// Tool folders (`~/.opencode/bin`, `~/CLIs/zig`): the whole folder is the install. Each comes with
/// whether it is on PATH.
pub(super) fn tool_dirs(h: &Path, dirs: &[(PathBuf, bool)], u: &Usage) -> Vec<Cand> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (d, on_path) in dirs {
        let Ok(rel) = d.strip_prefix(h) else {
            continue;
        };
        let Some(first) = rel.components().next() else {
            continue;
        };
        let first = first.as_os_str().to_string_lossy();
        // `~/bin` is listed program by program (`bin_dir`); `~/Library` holds apps' and package
        // managers' folders (`~/Library/pnpm`).
        let root = if first.starts_with('.') {
            match own_dot_dir(h, d) {
                Some(r) => r,
                None => continue,
            }
        } else if first == "Library" || first == "bin" {
            continue;
        } else if d.ends_with("bin") {
            match d.parent() {
                Some(p) => p.to_path_buf(),
                None => continue,
            }
        } else {
            d.clone()
        };
        // A folder directly in home (~/CLIs) holds several tools, not one.
        if root.parent() == Some(h) && !first.starts_with('.') {
            continue;
        }
        if !root.is_dir() || !seen.insert(root.clone()) {
            continue;
        }
        // A repository (dotfiles, a project with a bin folder, a monorepo's tools folder) is not an
        // install.
        if in_checkout(h, &root) {
            continue;
        }
        // An app's command-line folder (~/.orbstack/bin -> OrbStack.app) goes with the app:
        // Uninstall handles it.
        let app_cli = fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| link_target(&e.path()).is_some_and(|t| t.starts_with("/Applications")));
        if app_cli {
            continue;
        }
        let mut names: Vec<String> = fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                e.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .map(|e| e.file_name().to_string_lossy().into())
            .collect();
        names.sort();
        let shown: Vec<&str> = names.iter().take(5).map(String::as_str).collect();
        let mut note = format!("a tool folder on your PATH, commands: {}", shown.join(", "));
        if names.len() > 5 {
            let _ = write!(note, " +{}", names.len() - 5);
        }
        if let Some(f) = u.rc_mentioning(&root) {
            let _ = write!(note, " · added to PATH in {f}: remove that line too");
        } else if !on_path {
            note += " · not on your PATH";
        }
        let mut extra: Vec<String> = fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.') && !INSTALL_PARTS.contains(&n.as_str()))
            .filter(|n| !d.starts_with(root.join(n)))
            .collect();
        extra.sort();
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().trim_start_matches('.').to_string())
            .unwrap_or_default();
        if !extra.is_empty() {
            let shown: Vec<&str> = extra.iter().take(4).map(String::as_str).collect();
            let _ = write!(note, " · also holds {}", shown.join(", "));
            if extra.len() > 4 {
                let _ = write!(note, " +{}", extra.len() - 4);
            }
        }
        let t = Tool {
            label: name,
            path: root,
            action: None,
            names,
            note,
        };
        // Commands run from a shell startup file are in use.
        let mut cs = cands_for(u, t, true, false);
        if !extra.is_empty() {
            for c in &mut cs {
                c.safety = Some(Safety::Risky);
            }
        }
        out.extend(cs);
    }
    out
}

pub(super) fn broken_links(bin: &Path) -> Vec<Cand> {
    let mut out = Vec::new();
    for e in fs::read_dir(bin).into_iter().flatten().flatten() {
        let p = e.path();
        if let Some(t) = link_target(&p)
            && !t.exists()
        {
            let name = e.file_name().to_string_lossy().to_string();
            let mut c = broken(p, &name, &t, " · needs your administrator password");
            c.safety = Some(Safety::Caution);
            out.push(c);
        }
    }
    out
}

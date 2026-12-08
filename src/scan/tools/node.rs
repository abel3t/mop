use super::usage::Usage;
use super::{Tool, cands_for};
use crate::model::{Action, Safety};
use crate::scan::{Cand, glob_paths};
use crate::util::{home, run, tilde};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) struct Pkg {
    pub(super) version: String,
    pub(super) bins: Vec<String>,
}

pub(super) fn read_json(p: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&crate::util::read_text_capped(p, crate::util::SMALL_FILE)?).ok()
}

pub(super) fn read_pkg(dir: &Path, name: &str) -> Option<Pkg> {
    let j = read_json(&dir.join("package.json"))?;
    let short = name.rsplit('/').next().unwrap_or(name).to_string();
    let mut bins: Vec<String> = match j.get("bin") {
        Some(serde_json::Value::String(_)) => vec![short.clone()],
        Some(serde_json::Value::Object(m)) => m.keys().cloned().collect(),
        _ => Vec::new(),
    };
    // The package's own name counts too: `npx <name>` runs it by that name.
    if !bins.contains(&short) {
        bins.push(short);
    }
    Some(Pkg {
        version: j
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .into(),
        bins,
    })
}

pub(super) fn packages(lib: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(lib) else {
        return out;
    };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.starts_with('.') {
            continue;
        }
        if n.starts_with('@') {
            for s in fs::read_dir(e.path()).into_iter().flatten().flatten() {
                out.push((format!("{n}/{}", s.file_name().to_string_lossy()), s.path()));
            }
        } else {
            out.push((n, e.path()));
        }
    }
    out.sort();
    out
}

pub(super) fn label(name: &str, version: &str, suffix: &str) -> String {
    let mut s = name.to_string();
    if !version.is_empty() {
        let _ = write!(s, " {version}");
    }
    if !suffix.is_empty() {
        let _ = write!(s, " ({suffix})");
    }
    s
}

/// Volta keeps its own layout: not listed.
pub(super) fn node_installs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut pats: Vec<String> = [
        "~/.nvm/versions/node/*",
        "~/.local/share/fnm/node-versions/*/installation",
        "~/Library/Application Support/fnm/node-versions/*/installation",
        "~/.fnm/node-versions/*/installation",
        "~/.asdf/installs/nodejs/*",
        "~/.local/share/mise/installs/node/*",
        "~/n",
        "/opt/homebrew",
        "/usr/local",
    ]
    .iter()
    .map(|p| p.to_string())
    .collect();
    if let Some(d) = env("NVM_DIR") {
        pats.push(format!("{d}/versions/node/*"));
    }
    if let Some(d) = env("FNM_DIR") {
        pats.push(format!("{d}/node-versions/*/installation"));
    }
    for k in ["N_PREFIX", "NPM_CONFIG_PREFIX", "npm_config_prefix"] {
        pats.extend(env(k));
    }
    if let Some(rc) = crate::util::read_text_capped(&home().join(".npmrc"), crate::util::SMALL_FILE)
    {
        pats.extend(rc.lines().find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == "prefix").then(|| {
                v.trim()
                    .replace("${HOME}", "~")
                    .replace("$HOME", "~")
                    .to_string()
            })
        }));
    }
    let mut seen = HashSet::new();
    glob_paths(&pats)
        .into_iter()
        .filter(|i| i.join("lib/node_modules").is_dir())
        .filter(|i| seen.insert(fs::canonicalize(i).unwrap_or_else(|_| i.clone())))
        .collect()
}

pub(super) fn node_label(inst: &Path) -> String {
    for c in inst.iter().rev() {
        let s = c.to_string_lossy();
        let v = s.trim_start_matches('v');
        if v.starts_with(|c: char| c.is_ascii_digit()) && v.contains('.') {
            return format!("Node {}", v.split('.').next().unwrap_or(v));
        }
    }
    format!("Node in {}", tilde(inst))
}

pub(super) fn npm(inst: &Path, u: &Usage) -> Vec<Cand> {
    let lib = inst.join("lib/node_modules");
    let node = inst.join("bin/node");
    let cli = lib.join("npm/bin/npm-cli.js");
    let ver = node_label(inst);
    let mut out = Vec::new();
    for (name, dir) in packages(&lib) {
        // npm and corepack come with Node itself; a link is an `npm link`ed project, not an
        // install.
        if name == "npm" || name == "corepack" || dir.is_symlink() {
            continue;
        }
        let Some(p) = read_pkg(&dir, &name) else {
            let mut c = Cand::new(dir);
            c.label = format!("{name} (broken, {ver})");
            c.detail = "no package.json: a failed or half-removed install".into();
            c.safety = Some(Safety::Safe);
            out.push(c);
            continue;
        };
        // That version's npm, run by that version's node: the `npm` on PATH may belong to another
        // Node and would look in the wrong place.
        let action = (node.exists() && cli.exists()).then(|| Action::Command {
            program: node.to_string_lossy().into(),
            args: vec![
                cli.to_string_lossy().into(),
                "uninstall".into(),
                "-g".into(),
                name.clone(),
            ],
        });
        let t = Tool {
            label: label(&name, &p.version, &ver),
            path: dir,
            action,
            names: p.bins,
            note: String::new(),
        };
        out.extend(cands_for(u, t, true, true));
    }
    out
}

pub(super) fn global_deps(root: &Path) -> Vec<String> {
    read_json(&root.join("package.json"))
        .and_then(|j| {
            Some(
                j.get("dependencies")?
                    .as_object()?
                    .keys()
                    .cloned()
                    .collect(),
            )
        })
        .unwrap_or_default()
}

pub(super) fn bun(bun_home: &Path, u: &Usage) -> Vec<Cand> {
    let g = bun_home.join("install/global");
    let program = match bun_home.join("bin/bun") {
        p if p.exists() => p.to_string_lossy().to_string(),
        _ => "bun".into(),
    };
    let mut out = Vec::new();
    for name in global_deps(&g) {
        let dir = g.join("node_modules").join(&name);
        let Some(p) = read_pkg(&dir, &name) else {
            continue;
        };
        let t = Tool {
            label: label(&name, &p.version, ""),
            path: dir,
            action: Some(Action::Command {
                program: program.clone(),
                args: vec!["remove".into(), "-g".into(), name.clone()],
            }),
            names: p.bins,
            note: String::new(),
        };
        out.extend(cands_for(u, t, true, true));
    }
    out
}

pub(super) fn pnpm(u: &Usage, shielded: &mut Vec<PathBuf>) -> Vec<Cand> {
    let Some(o) = run("pnpm", &["root", "-g"], Duration::from_secs(20)) else {
        return Vec::new();
    };
    let nm = PathBuf::from(o.stdout.lines().last().unwrap_or("").trim());
    let Some(root) = nm.parent().filter(|_| o.ok) else {
        return Vec::new();
    };
    shielded.push(root.to_path_buf());
    let mut out = Vec::new();
    for name in global_deps(root) {
        let dir = nm.join(&name);
        let Some(p) = read_pkg(&dir, &name) else {
            continue;
        };
        let t = Tool {
            label: label(&name, &p.version, ""),
            path: dir,
            action: Some(Action::Command {
                program: "pnpm".into(),
                args: vec!["remove".into(), "-g".into(), name.clone()],
            }),
            names: p.bins,
            note: String::new(),
        };
        out.extend(cands_for(u, t, true, true));
    }
    out
}

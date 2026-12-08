use super::python::{envs_built_on, is_python, python_envs, unseen_envs_note};
use super::usage::Usage;
use super::{Tool, cands_for};
use crate::model::Safety;
use crate::scan::Cand;
use crate::util::{run, tilde, which};
use std::fmt::Write as _;
use std::fs;
use std::time::Duration;

pub(super) fn brew(u: &Usage) -> Vec<Cand> {
    if !which("brew") {
        return Vec::new();
    }
    let t = Duration::from_secs(60);
    let prefix = crate::homebrew::prefix();
    let Some(leaves) = run("brew", &["leaves", "--installed-on-request"], t) else {
        return Vec::new();
    };
    let venvs = python_envs(&u.home);
    let unseen = unseen_envs_note(&u.home);
    let mut out = Vec::new();
    for full in leaves
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        let short = full.rsplit('/').next().unwrap_or(full);
        let cellar = prefix.join("Cellar").join(short);
        if !cellar.is_dir() {
            continue;
        }
        let mut names: Vec<String> = Vec::new();
        for v in fs::read_dir(&cellar).into_iter().flatten().flatten() {
            for b in ["bin", "sbin"] {
                for e in fs::read_dir(v.path().join(b))
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    names.push(e.file_name().to_string_lossy().into());
                }
            }
        }
        names.push(short.to_string());
        names.sort();
        names.dedup();
        let tool = Tool {
            label: short.to_string(),
            path: cellar,
            action: Some(crate::homebrew::uninstall_action(
                false,
                vec![full.to_string()],
            )),
            names,
            note: String::new(),
        };
        let mut cs = cands_for(u, tool, true, true);
        let built_on = envs_built_on(&venvs, short);
        // A Python no seen virtualenv was built on may still have one in a folder the walk could
        // not read: offered alone, as risky.
        if built_on.is_empty()
            && is_python(short)
            && let Some(why) = &unseen
        {
            cs.truncate(1);
            cs[0].safety = Some(Safety::Risky);
            let _ = write!(cs[0].detail, " · {why}");
        }
        // Uninstalling it would break these virtualenvs: offered alone, as risky, naming them.
        if !built_on.is_empty() {
            let shown: Vec<String> = built_on.iter().take(3).map(|p| tilde(p)).collect();
            cs.truncate(1);
            cs[0].safety = Some(Safety::Risky);
            let _ = write!(
                cs[0].detail,
                " · {} Python environment(s) were built on it and break without it: {}",
                built_on.len(),
                shown.join(", ")
            );
        }
        out.extend(cs);
    }
    out
}

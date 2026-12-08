use crate::scan::glob_paths;
use crate::util::{home, tilde};
use std::path::{Path, PathBuf};

/// (environment folder, the Python it was made from) of every virtualenv the walk of home finds,
/// wherever it is (uv tools, pipenv, virtualenvwrapper included). The walk skips ~/Library, so the
/// places Poetry, pipx and hatch keep theirs there are looked in by name.
pub(crate) fn python_envs(h: &Path) -> Vec<(PathBuf, String)> {
    let walked = if h == home() {
        crate::scan::projects::home_walk().venvs.clone()
    } else {
        crate::scan::projects::discover(h).venvs
    };
    let pats: Vec<String> = [
        "Library/Caches/pypoetry/virtualenvs/*",
        "Library/Application Support/pypoetry/virtualenvs/*",
        "Library/Application Support/pipx/venvs/*",
        "Library/Application Support/hatch/env/virtual/*/*",
        "Library/Application Support/hatch/env/virtual/*/*/*",
    ]
    .iter()
    .map(|p| h.join(p).to_string_lossy().into())
    .collect();
    let mut dirs = walked;
    dirs.extend(glob_paths(&pats));
    dirs.sort();
    dirs.dedup();
    dirs.into_iter()
        .filter_map(|d| {
            let text =
                crate::util::read_text_capped(&d.join("pyvenv.cfg"), crate::util::SMALL_FILE)?;
            let home = text.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == "home").then(|| v.trim().to_string())
            })?;
            Some((d, home))
        })
        .collect()
}

/// Why a Python formula no seen virtualenv uses is still risky: the walk of home could not read
/// some folders, and the virtualenvs in them were not seen. None when it read them all.
pub(crate) fn unseen_envs_note(h: &Path) -> Option<String> {
    let walked;
    let unread = if h == home() {
        &crate::scan::projects::home_walk().unread
    } else {
        walked = crate::scan::projects::discover(h);
        &walked.unread
    };
    let shown: Vec<String> = unread.iter().take(3).map(|p| tilde(p)).collect();
    (!unread.is_empty()).then(|| {
        format!(
            "could not look in {}{} (give your terminal Full Disk Access): a virtualenv there may use it",
            shown.join(", "),
            if unread.len() > 3 { ", …" } else { "" }
        )
    })
}

pub(crate) fn is_python(formula: &str) -> bool {
    formula == "python" || formula.starts_with("python@")
}

/// The environments whose Python lives in this formula (`home =
/// /opt/homebrew/opt/python@3.14/bin`).
pub(crate) fn envs_built_on(envs: &[(PathBuf, String)], formula: &str) -> Vec<PathBuf> {
    envs.iter()
        .filter(|(_, home)| {
            home.contains(&format!("/{formula}/")) || home.ends_with(&format!("/{formula}"))
        })
        .map(|(p, _)| p.clone())
        .collect()
}

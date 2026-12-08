//! Which build folders git says are source: tracked ones are never offered.

use super::walk::{Checkout, Found, Vcs};
use crate::model::Build;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// `tracked`: its checkout tracks it (source, then).
pub(super) struct Judged {
    pub(super) project: PathBuf,
    pub(super) build: Build,
    pub(super) tracked: bool,
}

/// Ask each checkout about its build folders: tracked ones are source and dropped; untracked ones
/// git does not ignore, and any git could not answer for, are offered as risky. Outside git
/// (Mercurial, Subversion…) mop cannot tell, so those are risky too. A repository in home itself
/// (dotfiles) and a bare one working on home only say what they track.
pub(super) fn judge(home: &Path, raw: Vec<Found>) -> Vec<(PathBuf, Build)> {
    let mut by_repo: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    let mut out: Vec<Judged> = Vec::new();
    for (i, f) in raw.into_iter().enumerate() {
        let mut risk = (!f.looks_built).then(|| {
            let name = f.folder.file_name().unwrap_or_default().to_string_lossy();
            format!("does not look like build output: none of what {name} usually holds is in it")
        });
        match f.checkout {
            Some(Checkout {
                root,
                vcs: Vcs::Git,
            }) => by_repo.entry(root.to_path_buf()).or_default().push(i),
            Some(Checkout { vcs, .. }) => {
                risk.get_or_insert(format!(
                    "inside a {} checkout: mop can only ask git which folders are source",
                    vcs.name()
                ));
            }
            None => {}
        }
        out.push(Judged {
            project: f.project,
            build: Build {
                path: f.folder,
                risk,
            },
            tracked: false,
        });
    }
    let repos: Vec<(PathBuf, Vec<usize>)> = by_repo.into_iter().collect();
    let answers: Vec<(Vec<usize>, Option<Status>)> = repos
        .into_par_iter()
        .map(|(root, idx)| {
            let paths: Vec<&Path> = idx.iter().map(|&i| out[i].build.path.as_path()).collect();
            let st = ask_git(&root, &paths, root == home);
            (idx, st)
        })
        .collect();
    for (idx, st) in answers {
        for (k, &i) in idx.iter().enumerate() {
            let b = &mut out[i];
            match st.as_ref().map(|s| s[k]) {
                Some(Git::Tracked) => b.tracked = true,
                Some(Git::Ignored) => {}
                Some(Git::NotIgnored) => {
                    b.build.risk.get_or_insert(
                        "git does not ignore it: may hold files you have not committed".into(),
                    );
                }
                None => {
                    b.build.risk.get_or_insert(
                        "git could not say whether this is source (git missing, or the repository is broken or not yours)".into(),
                    );
                }
            }
        }
    }
    out.retain(|j| !j.tracked);
    let paths: Vec<&Path> = out.iter().map(|j| j.build.path.as_path()).collect();
    let by_bare = tracked_by_bare(home, &bare_home_repos(home), &paths);
    out.into_iter()
        .zip(by_bare)
        .filter(|(_, tracked)| !tracked)
        .map(|(j, _)| (j.project, j.build))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Git {
    Tracked,
    Ignored,
    NotIgnored,
}

type Status = Vec<Git>;

/// What git says of each folder, in order; None when it could not answer. For home's own repository
/// only tracking counts: dotfiles repositories ignore nothing and leave everything else untracked.
pub(super) fn ask_git(root: &Path, paths: &[&Path], home_repo: bool) -> Option<Status> {
    let rel: Vec<String> = paths
        .iter()
        .map(|p| Some(p.strip_prefix(root).ok()?.to_string_lossy().into_owned()))
        .collect::<Option<_>>()?;
    let mut st = vec![
        if home_repo {
            Git::Ignored
        } else {
            Git::NotIgnored
        };
        rel.len()
    ];
    // 200 at a time keeps the command line short.
    for chunk in (0..rel.len()).collect::<Vec<_>>().chunks(200) {
        // Paths are names, not patterns: `[id]` is a folder, not a character class.
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
        args.extend(chunk.iter().map(|&i| rel[i].as_str()));
        let o = crate::util::git(root, &args).filter(|o| o.ok)?;
        let at = places(&rel, chunk);
        for i in holding(&o.stdout, &at) {
            st[i] = Git::Tracked;
        }
        if home_repo {
            continue;
        }
        let mut args = vec!["check-ignore", "--"];
        args.extend(chunk.iter().map(|&i| rel[i].as_str()));
        // 0: some are ignored, 1: none is.
        let o = crate::util::git(root, &args).filter(|o| matches!(o.code, Some(0 | 1)))?;
        for line in o.stdout.lines() {
            if let Some(&i) = at.get(line)
                && st[i] != Git::Tracked
            {
                st[i] = Git::Ignored;
            }
        }
    }
    Some(st)
}

pub(super) fn places<'a>(rel: &'a [String], chunk: &[usize]) -> HashMap<&'a str, usize> {
    chunk.iter().map(|&i| (rel[i].as_str(), i)).collect()
}

/// Each file is looked up by its folders, not compared with every path (a tracked `vendor/` of
/// 50,000 files, 200 paths asked at once).
pub(super) fn holding(ls_files: &str, at: &HashMap<&str, usize>) -> HashSet<usize> {
    let mut out = HashSet::new();
    for f in ls_files.split('\0').filter(|f| !f.is_empty()) {
        for a in Path::new(f).ancestors() {
            if let Some(&i) = a.to_str().and_then(|a| at.get(a)) {
                out.insert(i);
            }
        }
    }
    out
}

/// Bare repositories in home's hidden folders that work on home itself (`git --git-dir=~/.cfg
/// --work-tree=~`, a common way to keep dotfiles).
pub(super) fn bare_home_repos(home: &Path) -> Vec<PathBuf> {
    fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                && p.join("HEAD").is_file()
                && p.join("objects").is_dir()
                && p.join("index").is_file()
                && crate::util::read_text_capped(&p.join("config"), crate::util::SMALL_FILE)
                    .is_some_and(|c| c.contains("bare = true"))
        })
        .collect()
}

/// One that could not be asked about counts as tracked: it may be.
pub(super) fn tracked_by_bare(home: &Path, bare: &[PathBuf], paths: &[&Path]) -> Vec<bool> {
    let mut tracked = vec![false; paths.len()];
    if bare.is_empty() {
        return tracked;
    }
    let rel: Vec<String> = paths
        .iter()
        .map(|p| {
            p.strip_prefix(home)
                .map_or_else(|_| String::new(), |r| r.to_string_lossy().into_owned())
        })
        .collect();
    let asked: Vec<usize> = (0..paths.len()).filter(|&i| !rel[i].is_empty()).collect();
    for b in bare {
        let gd = format!("--git-dir={}", b.display());
        for chunk in asked.chunks(200) {
            let mut args = vec![
                gd.as_str(),
                "--work-tree=.",
                "--literal-pathspecs",
                "ls-files",
                "-z",
                "--",
            ];
            args.extend(chunk.iter().map(|&i| rel[i].as_str()));
            match crate::util::git(home, &args).filter(|o| o.ok) {
                Some(o) => {
                    for i in holding(&o.stdout, &places(&rel, chunk)) {
                        tracked[i] = true;
                    }
                }
                None => chunk.iter().for_each(|&i| tracked[i] = true),
            }
        }
    }
    tracked
}

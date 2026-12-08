use super::Cand;
use crate::model::{Action, Build, Item, Safety};
use crate::rules::{Kind, RuleDef};
use crate::size;
use crate::util::{fmt_age, fmt_size, tilde};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walk::is_artifact_name;

mod git;
mod walk;
pub use walk::{Walk, discover, home_walk};

/// One rule per project with build output, wherever it is in home. A project is the outermost
/// checkout the output sits in, else the folder holding it. Inside a hidden folder it is more
/// likely a tool's than yours: risky.
pub fn project_rules(home: &Path, walk: &Walk) -> Vec<RuleDef> {
    let mut by_owner: Vec<(PathBuf, Vec<Build>)> = Vec::new();
    // `walk.builds` is sorted: a project's builds sit side by side.
    for (owner, b) in &walk.builds {
        match by_owner.last_mut() {
            Some((o, v)) if o == owner => v.push(b.clone()),
            _ => by_owner.push((owner.clone(), vec![b.clone()])),
        }
    }
    by_owner
        .into_iter()
        .map(|(owner, found)| {
            let parent = owner.parent().unwrap_or(&owner);
            let mut r = RuleDef::new(
                format!("build:{}", tilde(&owner)),
                "Projects".into(),
                owner
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                Kind::ProjectBuilds,
            );
            let hidden = owner
                .strip_prefix(home)
                .is_ok_and(|rel| rel.iter().any(|c| c.to_string_lossy().starts_with('.')));
            let only = "Only its build output is offered, what building it makes again: the project's own files never are.";
            if hidden {
                r.safety = Safety::Risky;
                r.note = format!("{only} Inside a hidden folder: probably a tool's own files rather than a project of yours. Look before deleting.");
            } else {
                r.safety = Safety::Caution;
                r.note = only.into();
            }
            // Where it is, shown beside its name.
            r.app = tilde(parent);
            r.paths = vec![owner.to_string_lossy().into()];
            r.found = found;
            r
        })
        .collect()
}

pub fn project_builds(rule: &RuleDef) -> Vec<Cand> {
    let Some(owner) = rule.paths.first().map(PathBuf::from) else {
        return Vec::new();
    };
    rule.found
        .iter()
        .map(|b| {
            let active = b.path.parent().and_then(last_activity);
            let mut c = Cand::new(b.path.clone());
            if let Ok(rel) = b.path.strip_prefix(&owner) {
                c.label = rel.display().to_string();
            }
            c.detail = format!("project last changed {}", fmt_age(active));
            if let Some(r) = &b.risk {
                let _ = write!(c.detail, " · {r}");
                c.safety = Some(Safety::Risky);
            }
            c.modified = active;
            c
        })
        .collect()
}

/// pnpm installs node_modules as APFS clones of its store.
pub fn is_pnpm_node_modules(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n == "node_modules")
        && (p.join(".pnpm").is_dir()
            || crate::util::read_text_capped(&p.join(".modules.yaml"), crate::util::SMALL_FILE)
                .is_some_and(|t| t.contains("storeDir") || t.contains("pnpm")))
}

pub fn pnpm_prune_items() -> Vec<Item> {
    let Some(o) = crate::util::run(
        "pnpm",
        &["store", "path"],
        std::time::Duration::from_secs(20),
    ) else {
        return Vec::new();
    };
    let store = PathBuf::from(o.stdout.lines().last().unwrap_or("").trim());
    if !o.ok || !store.is_dir() {
        return Vec::new();
    }
    vec![Item {
        label: "Prune the pnpm store (pnpm store prune)".into(),
        measured: None,
        size: 0,
        modified: None,
        detail: format!(
            "store {} at {} · removes packages no project uses (frees at most what only the store holds); select it with the node_modules you delete",
            fmt_size(crate::size::size_of(&store)),
            tilde(&store)
        ),
        action: Action::Command {
            program: "pnpm".into(),
            args: vec!["store".into(), "prune".into()],
        },
        safety: Safety::Caution,
    }]
}

/// Newest modification among project files two levels deep (ignoring build output, Finder's
/// metadata, and .git internals other than HEAD/index).
fn last_activity(project: &Path) -> Option<SystemTime> {
    let mut newest = dir_time(project);
    let mut bump = |t: Option<SystemTime>| {
        if let Some(t) = t {
            newest = Some(newest.map_or(t, |n: SystemTime| n.max(t)));
        }
    };
    bump(size::modified(&project.join(".git/HEAD")));
    bump(size::modified(&project.join(".git/index")));
    let Ok(rd) = fs::read_dir(project) else {
        return newest;
    };
    let skip = |n: &str| is_artifact_name(n) || n == ".git" || n == ".DS_Store";
    for e in rd.flatten() {
        if skip(&e.file_name().to_string_lossy()) {
            continue;
        }
        let p = e.path();
        let Ok(md) = e.metadata() else { continue };
        if !md.is_dir() {
            bump(md.modified().ok());
            continue;
        }
        bump(dir_time(&p));
        if crate::util::is_dataless(&md) {
            continue;
        }
        let Ok(sub) = fs::read_dir(&p) else { continue };
        for s in sub.flatten() {
            if skip(&s.file_name().to_string_lossy()) {
                continue;
            }
            let sp = s.path();
            match s.file_type() {
                Ok(t) if t.is_dir() => bump(dir_time(&sp)),
                _ => bump(size::modified(&sp)),
            }
        }
    }
    newest
}

/// When a folder last had something added or removed, unless that was Finder writing its .DS_Store
/// in it (it does on opening the folder): a folder's time is the moment its newest entry was made.
fn dir_time(dir: &Path) -> Option<SystemTime> {
    let t = size::modified(dir)?;
    let ds = size::modified(&dir.join(".DS_Store"));
    let by_finder = ds.is_some_and(|d| d + std::time::Duration::from_secs(2) >= t);
    (!by_finder).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir as Tmp;
    use std::time::Duration;

    /// Make everything under `p` look untouched for `days` days.
    fn age(p: &Path, days: u64) {
        let t = SystemTime::now() - Duration::from_secs(days * 86_400);
        if p.is_dir() && !p.is_symlink() {
            for e in fs::read_dir(p).unwrap().flatten() {
                age(&e.path(), days);
            }
        }
        if !p.is_symlink() {
            fs::File::open(p).unwrap().set_modified(t).unwrap();
        }
    }

    #[test]
    fn opening_a_project_in_finder_is_not_working_on_it() {
        let t = crate::testutil::TempDir::new("ds-store");
        let old = SystemTime::now() - std::time::Duration::from_secs(400 * 86_400);
        for f in ["package.json", "src/index.js"] {
            let p = t.file(f);
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let src = fs::File::open(t.0.join("src")).unwrap();
        src.set_modified(old).unwrap();
        t.file(".DS_Store");
        t.file("src/.DS_Store");
        let seen = last_activity(&t.0).unwrap();
        let days = SystemTime::now().duration_since(seen).unwrap().as_secs() / 86_400;
        assert!(days >= 399, "looked {days} days old");
    }

    #[test]
    fn folders_it_may_not_read_are_reported_not_skipped_silently() {
        use std::os::unix::fs::PermissionsExt;
        let t = Tmp::new("unread");
        t.dir("Documents/app/.venv");
        t.file("Documents/app/.venv/pyvenv.cfg");
        fs::set_permissions(t.0.join("Documents"), fs::Permissions::from_mode(0o000)).unwrap();
        let w = discover(&t.0);
        fs::set_permissions(t.0.join("Documents"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(w.unread, vec![t.0.join("Documents")]);
        assert!(w.venvs.is_empty());
    }

    /// What `discover` finds, relative to the fake home: (project, folder).
    fn found(t: &Tmp) -> Vec<(String, String)> {
        let rel = |p: &Path| p.strip_prefix(&t.0).unwrap().to_string_lossy().into_owned();
        discover(&t.0)
            .builds
            .iter()
            .map(|(o, b)| (rel(o), rel(&b.path)))
            .collect()
    }

    /// Folder -> why it is risky (None: offered as plain build output).
    fn risks(t: &Tmp) -> Vec<(String, Option<String>)> {
        discover(&t.0)
            .builds
            .into_iter()
            .map(|(_, b)| {
                let rel = b
                    .path
                    .strip_prefix(&t.0)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                (rel, b.risk)
            })
            .collect()
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn folders(t: &Tmp) -> Vec<String> {
        found(t).into_iter().map(|(_, a)| a).collect()
    }

    #[test]
    fn artifacts_need_their_marker_file() {
        let t = Tmp::new("markers");
        t.file("web/package.json");
        t.file("web/node_modules/left-pad/package.json");
        t.dir("web/.next/cache");
        t.file("rust/Cargo.toml");
        t.dir("rust/target/debug");
        t.file("py/pyproject.toml");
        t.file("py/.venv/pyvenv.cfg");
        t.file("ios/Podfile");
        t.file("ios/Pods/Manifest.lock");
        t.file("android/build.gradle.kts");
        t.dir("android/build/intermediates");
        // Same names without the marker: somebody's own folders.
        t.dir("notes/node_modules");
        t.dir("photos/build");
        t.dir("lib/target");
        t.dir("env/venv");
        // A marker for a different ecosystem does not count.
        t.file("mixed/package.json");
        t.dir("mixed/target");
        assert_eq!(
            folders(&t),
            vec![
                "android/build",
                "ios/Pods",
                "py/.venv",
                "rust/target",
                "web/.next",
                "web/node_modules",
            ]
        );
    }

    #[test]
    fn walks_all_of_home_at_any_depth_hidden_folders_too() {
        let t = Tmp::new("everywhere");
        t.file("Documents/client/site/package.json");
        t.dir("Documents/client/site/node_modules");
        t.file("a/b/c/d/e/f/g/h/i/Cargo.toml");
        t.dir("a/b/c/d/e/f/g/h/i/target");
        t.file(".config/tool/package.json");
        t.dir(".config/tool/node_modules");
        assert_eq!(
            folders(&t),
            vec![
                ".config/tool/node_modules",
                "Documents/client/site/node_modules",
                "a/b/c/d/e/f/g/h/i/target",
            ]
        );
    }

    #[test]
    fn skips_library_trash_bundles_dependencies_venvs_and_links() {
        let t = Tmp::new("skips");
        for dir in [
            "Library/Application Support/x",
            ".Trash/old",
            "Applications/Chat.app/Contents/Resources/app",
            "Pictures/Photos Library.photoslibrary/x",
            "app/node_modules/pkg",
            ".venv/lib/python3.12/site-packages/pkg",
            "proj/.git/x",
        ] {
            t.file(&format!("{dir}/package.json"));
            t.dir(&format!("{dir}/node_modules"));
        }
        t.file(".venv/pyvenv.cfg");
        t.file("app/package.json");
        let elsewhere = Tmp::new("skips-target");
        elsewhere.file("proj/package.json");
        elsewhere.dir("proj/node_modules");
        std::os::unix::fs::symlink(&elsewhere.0, t.0.join("link")).unwrap();
        // Library and .Trash are skipped only at the top of home.
        t.file("work/Library/package.json");
        t.dir("work/Library/node_modules");
        assert_eq!(
            folders(&t),
            vec!["app/node_modules", "work/Library/node_modules"]
        );
    }

    #[test]
    fn a_project_is_its_outermost_git_repository() {
        let t = Tmp::new("owner");
        t.dir(".git"); // a dotfiles repo in home itself does not count
        t.dir("code/mono/.git");
        t.file("code/mono/package.json");
        t.dir("code/mono/node_modules");
        t.file("code/mono/apps/web/package.json");
        t.dir("code/mono/apps/web/.next");
        t.dir("code/mono/vendor/lib/.git"); // a submodule stays part of mono
        t.file("code/mono/vendor/lib/Cargo.toml");
        t.dir("code/mono/vendor/lib/target");
        t.file("scratch/try/package.json"); // no repository: its own folder
        t.dir("scratch/try/node_modules");
        assert_eq!(
            found(&t),
            vec![
                ("code/mono".into(), "code/mono/apps/web/.next".into()),
                ("code/mono".into(), "code/mono/node_modules".into()),
                ("code/mono".into(), "code/mono/vendor/lib/target".into()),
                ("scratch/try".into(), "scratch/try/node_modules".into()),
            ]
        );
    }

    #[test]
    fn one_rule_per_project_labelled_inside_it() {
        let t = Tmp::new("view");
        t.dir("code/mono/.git");
        t.file("code/mono/package.json");
        t.file("code/mono/apps/app/package.json");
        t.dir("code/mono/apps/app/.next/cache");
        t.file("code/rust/Cargo.toml");
        t.dir("code/rust/target/debug");
        t.file(".tool/plugin/package.json");
        t.dir(".tool/plugin/node_modules");
        t.dir("code/empty/src");
        age(&t.0.join("code/rust"), 60);
        let rules = project_rules(&t.0, &discover(&t.0));
        let names: Vec<&str> = rules.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["plugin", "mono", "rust"]);
        assert!(rules.iter().all(|r| r.id.starts_with("build:")));
        let rule = |name: &str| rules.iter().find(|r| r.name == name).unwrap();
        assert_eq!(rule("mono").safety, Safety::Caution);
        assert_eq!(rule("plugin").safety, Safety::Risky);
        assert_eq!(rule("mono").group, "Projects");
        assert!(rule("mono").app.ends_with("/code"));
        let labels = |name: &str| -> Vec<String> {
            project_builds(rule(name))
                .into_iter()
                .map(|c| c.label)
                .collect()
        };
        assert_eq!(labels("mono"), vec!["apps/app/.next"]);
        assert_eq!(labels("rust"), vec!["target"]);
        let rust = project_builds(rule("rust"));
        assert!(rust[0].detail.contains("2mo ago"), "{}", rust[0].detail);
    }

    #[test]
    fn folders_git_tracks_are_source_not_build_output() {
        let t = Tmp::new("tracked");
        t.file("sdk/pubspec.yaml");
        t.file("sdk/.gitignore");
        fs::write(t.0.join("sdk/.gitignore"), ".dart_tool/\n").unwrap();
        t.file("sdk/build/tmp/script.py"); // tracked: the SDK's own build scripts
        t.file("sdk/.dart_tool/package_config.json"); // ignored: real build output
        git(&t.0.join("sdk"), &["init", "-q"]);
        git(
            &t.0.join("sdk"),
            &["add", "pubspec.yaml", "build/tmp/script.py"],
        );
        assert_eq!(risks(&t), vec![("sdk/.dart_tool".into(), None)]);
    }

    #[test]
    fn build_output_git_does_not_ignore_is_risky() {
        let t = Tmp::new("unignored");
        t.file("app/package.json");
        t.file("app/node_modules/x/package.json");
        git(&t.0.join("app"), &["init", "-q"]);
        let r = risks(&t);
        assert_eq!(r.len(), 1);
        assert!(
            r[0].1.as_deref().unwrap().contains("does not ignore"),
            "{r:?}"
        );
    }

    #[test]
    fn when_git_cannot_answer_the_folder_is_risky() {
        let t = Tmp::new("broken");
        // A worktree whose main repository was moved away.
        t.file("wt/.git");
        fs::write(
            t.0.join("wt/.git"),
            "gitdir: /nonexistent/.git/worktrees/wt\n",
        )
        .unwrap();
        t.file("wt/pubspec.yaml");
        t.file("wt/build/tmp/script.py");
        let r = risks(&t);
        assert_eq!(r.len(), 1);
        assert!(
            r[0].1.as_deref().unwrap().contains("git could not say"),
            "{r:?}"
        );
    }

    #[test]
    fn a_repository_cannot_run_programs_during_the_scan() {
        let t = Tmp::new("fsmonitor");
        t.file("zip/package.json");
        t.file("zip/node_modules/x/package.json");
        git(&t.0.join("zip"), &["init", "-q"]);
        let hook = t.0.join("hook.sh");
        let ran = t.0.join("RAN");
        fs::write(
            &hook,
            format!("#!/bin/sh\ntouch {}\nexit 1\n", ran.display()),
        )
        .unwrap();
        fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        git(
            &t.0.join("zip"),
            &["config", "core.fsmonitor", &hook.to_string_lossy()],
        );
        assert_eq!(risks(&t).len(), 1);
        assert!(!ran.exists(), "the repository's fsmonitor ran");
    }

    #[test]
    fn other_version_control_is_risky() {
        let t = Tmp::new("hg");
        t.dir("lib/.hg");
        t.file("lib/pubspec.yaml");
        t.dir("lib/build/intermediates");
        let r = risks(&t);
        assert_eq!(r.len(), 1);
        assert!(r[0].1.as_deref().unwrap().contains("Mercurial"), "{r:?}");
    }

    #[test]
    fn home_dotfiles_repositories_only_keep_what_they_track() {
        let t = Tmp::new("dotfiles");
        git(&t.0, &["init", "-q"]);
        t.file("scripts/pubspec.yaml");
        t.file("scripts/build/tmp/deploy.sh");
        t.file("app/package.json");
        t.file("app/node_modules/x/package.json");
        git(&t.0, &["add", "scripts/build/tmp/deploy.sh"]);
        // Home's repo leaves everything else untracked: that is no risk.
        assert_eq!(risks(&t), vec![("app/node_modules".into(), None)]);
    }

    #[test]
    fn a_bare_repository_working_on_home_keeps_what_it_tracks() {
        let t = Tmp::new("bare");
        git(&t.0, &["init", "-q", "--bare", ".cfg"]);
        t.file("tools/pubspec.yaml");
        t.file("tools/build/tmp/run.sh");
        t.file("app/package.json");
        t.file("app/node_modules/x/package.json");
        let gd = format!("--git-dir={}", t.0.join(".cfg").display());
        git(
            &t.0,
            &[&gd, "--work-tree=.", "add", "tools/build/tmp/run.sh"],
        );
        assert_eq!(folders(&t), vec!["app/node_modules"]);
    }

    #[test]
    fn folders_that_do_not_look_built_are_risky() {
        let t = Tmp::new("looks");
        t.file("Thesis/DerivedData/results.csv"); // a research term, not Xcode's
        t.file("scripts/requirements.txt");
        t.file("scripts/venv/notes.py"); // not a virtualenv
        t.file("ios/DerivedData/App-abc/info.plist"); // Xcode's
        let r = risks(&t);
        let risky: Vec<&str> = r
            .iter()
            .filter(|(_, why)| why.is_some())
            .map(|(p, _)| p.as_str())
            .collect();
        assert_eq!(risky, vec!["Thesis/DerivedData", "scripts/venv"]);
        assert!(
            r.iter()
                .any(|(p, why)| p == "ios/DerivedData" && why.is_none())
        );
    }

    #[test]
    fn macos_packages_are_not_entered() {
        let t = Tmp::new("packages");
        for dir in [
            "Documents/Alfred.alfredpreferences/workflows/w",
            "Movies/My.fcpbundle/Event",
            "Odd/Thing/x", // a package by its Contents/Info.plist
        ] {
            t.file(&format!("{dir}/package.json"));
            t.file(&format!("{dir}/node_modules/x/package.json"));
        }
        t.file("Odd/Thing/Contents/Info.plist");
        assert!(folders(&t).is_empty(), "{:?}", folders(&t));
    }

    #[test]
    fn extensions_an_app_installed_are_not_projects() {
        let t = Tmp::new("extensions");
        for dir in [
            ".vscode/extensions/a.b-1.0",
            "Code/.cursor/extensions/c.d-2.0",
        ] {
            t.file(&format!("{dir}/.vsixmanifest"));
            t.file(&format!("{dir}/package.json"));
            t.file(&format!("{dir}/node_modules/x/package.json"));
            t.file(&format!("{dir}/dist/extension.js"));
        }
        let ray = ".config/raycast/extensions/0e43920f";
        t.file(&format!("{ray}/package.json"));
        t.file(&format!("{ray}/node_modules/.raycast-shared-dependencies"));
        // An extension being written is a project like any other.
        t.file("work/my-ext/package.json");
        t.file("work/my-ext/node_modules/.package-lock.json");
        assert_eq!(folders(&t), ["work/my-ext/node_modules"]);
    }

    #[test]
    fn records_python_environments_wherever_they_are() {
        let t = Tmp::new("venvs");
        t.file("work/a/b/c/.venv/pyvenv.cfg");
        t.file(".local/pipx/venvs/black/pyvenv.cfg");
        t.file("env/pyvenv.cfg");
        let rel: Vec<String> = discover(&t.0)
            .venvs
            .iter()
            .map(|p| p.strip_prefix(&t.0).unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            rel,
            vec![".local/pipx/venvs/black", "env", "work/a/b/c/.venv"]
        );
    }

    #[test]
    fn very_deep_trees_do_not_overflow_the_stack() {
        let t = Tmp::new("deep");
        let deep = vec!["d"; 400].join("/");
        t.file(&format!("{deep}/package.json"));
        t.file(&format!("{deep}/node_modules/x/package.json"));
        assert_eq!(folders(&t).len(), 1);
    }

    #[test]
    fn recognises_pnpm_node_modules() {
        let t = Tmp::new("pnpm");
        t.dir("a/node_modules/.pnpm");
        t.file("b/node_modules/.modules.yaml");
        fs::write(
            t.0.join("b/node_modules/.modules.yaml"),
            "storeDir: /x/store/v10\n",
        )
        .unwrap();
        t.dir("c/node_modules/left-pad");
        t.dir("d/vendor/.pnpm");
        assert!(is_pnpm_node_modules(&t.0.join("a/node_modules")));
        assert!(is_pnpm_node_modules(&t.0.join("b/node_modules")));
        assert!(!is_pnpm_node_modules(&t.0.join("c/node_modules")), "npm");
        assert!(!is_pnpm_node_modules(&t.0.join("d/vendor")));
    }

    #[test]
    fn a_file_named_like_an_artifact_is_ignored() {
        let t = Tmp::new("file");
        t.file("p/package.json");
        t.file("p/build");
        t.file("p/node_modules");
        assert!(found(&t).is_empty());
    }
}

//! Phase 1 (sequential, cheap): every rule lists its candidate paths on its own; then overlaps are
//! settled whatever the rules' order (see `settle`): the deeper path wins and the folder holding it
//! is offered in pieces around it, catch-alls take only what is left, and nothing is counted twice.
//! Phase 2 (parallel): measure sizes and run tool-backed rules (simctl, docker, brew, pnpm),
//! streaming each finding as soon as it is ready.

pub mod brew;
mod docker;
mod labels;
pub mod orphans;
mod pins;
pub mod projects;
mod settle;
pub mod tools;
mod updates;
pub mod versions;
mod xcode;

use crate::model::{Action, Finding, Item, Safety};
use crate::rules::{Kind, RuleDef};
use crate::size;
use crate::util::{expand_tilde, tilde};
use rayon::prelude::*;
use settle::{Claims, Overlaps, settle, split_around};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::SystemTime;

pub enum Msg {
    /// In display order; sent before the scan.
    Groups(Vec<String>),
    Total(usize),
    Finding(Finding),
    RuleDone,
    Done,
}

/// Found in phase 1, before its size is known.
pub struct Cand {
    pub path: PathBuf,
    pub label: String,
    pub detail: String,
    pub modified: Option<SystemTime>,
    pub safety: Option<Safety>,
    /// When a command (a package manager's uninstall) removes it; the path is then only measured.
    pub action: Option<Action>,
    /// Offered even though it frees nothing (a broken link).
    pub keep_empty: bool,
    /// Offered as one: never split around what other rules offer or keep inside it (a program's
    /// install, to uninstall it), and it does not split folders around it either.
    pub whole: bool,
}

impl Cand {
    pub fn new(path: PathBuf) -> Self {
        Cand {
            label: tilde(&path),
            path,
            detail: String::new(),
            modified: None,
            safety: None,
            action: None,
            keep_empty: false,
            whole: false,
        }
    }
}

struct Plan {
    rule: RuleDef,
    /// None: found in phase 2.
    cands: Option<Vec<Cand>>,
    /// Paths it looked at but chose to keep (newest version, too recent…): still its business, so
    /// no other rule may offer them, nor a folder holding them whole.
    kept: Vec<PathBuf>,
    /// Paths that are not output of anything (a package manager's global folder): no other rule may
    /// offer them or what is in them, but a folder holding them (an old Node version) may still go
    /// whole.
    shielded: Vec<PathBuf>,
}

pub struct Ctx {
    pub apps: Vec<crate::apps::App>,
}

pub fn run(rules: Vec<RuleDef>, tx: Sender<Msg>) {
    run_only(rules, None, tx)
}

/// Every rule still plans, so what other rules claim or keep stays shielded exactly as in a full
/// scan.
pub fn run_only(rules: Vec<RuleDef>, only: Option<&[String]>, tx: Sender<Msg>) {
    let ctx = Ctx {
        apps: crate::apps::installed_apps(),
    };
    let wanted = |r: &RuleDef| only.is_none_or(|ids| ids.contains(&r.id));
    let _ = tx.send(Msg::Total(rules.iter().filter(|r| wanted(r)).count()));
    let running = crate::procs::Running::snapshot();

    // Phase 1
    let mut plans: Vec<Plan> = Vec::new();
    for rule in rules {
        let mut kept = Vec::new();
        let mut shielded = Vec::new();
        let cands = match rule.kind {
            Kind::Path => Some(path_kind(&rule, &mut kept)),
            Kind::Versions => Some(versions::find(&rule, &mut kept)),
            Kind::EditorExtensions => Some(versions::editor_extensions(&rule, &mut kept)),
            Kind::Orphans => Some(orphans::find(&rule, &ctx)),
            Kind::ProjectBuilds => Some(projects::project_builds(&rule)),
            Kind::Sparkle => Some(updates::sparkle(&rule, &mut kept)),
            Kind::Ollama => Some(updates::ollama(&rule)),
            Kind::Tools => Some(tools::find(&rule, &mut shielded)),
            // Found in phase 2. Projects never gets here: it is replaced by one ProjectBuilds rule
            // per project before the scan.
            Kind::Projects
            | Kind::Simulators
            | Kind::SimRuntimes
            | Kind::Docker
            | Kind::Homebrew
            | Kind::PnpmStore => None,
        };
        let cands = cands.map(|cs| {
            let cs = cs.into_iter().filter(guarded).collect();
            let (mut cs, busy) = drop_in_use(cs, &running);
            kept.extend(busy);
            say_whose_app_runs(&mut cs, &running);
            cs
        });
        plans.push(Plan {
            rule,
            cands,
            kept,
            shielded,
        });
    }
    // What is kept goes in first, so an offer that is dropped for being in something kept splits
    // nothing.
    let mut overlaps = Overlaps::default();
    for (i, plan) in plans.iter().enumerate() {
        for p in &plan.shielded {
            overlaps.shield(p, i);
        }
        // Catch-alls are settled apart, against `Claims` below.
        if !plan.rule.catch_all {
            for o in &plan.kept {
                overlaps.add(o, i, true);
            }
        }
    }
    for (i, Plan { rule, cands, .. }) in plans.iter().enumerate() {
        if !rule.catch_all {
            for c in cands.iter().flatten() {
                // Offered as one, removed by its own command, or build output found by the walk: a
                // folder another rule offers whole takes it along, so it does not split that folder
                // (a cache, a tool's home).
                let whole = c.action.is_some() || c.whole || rule.kind == Kind::ProjectBuilds;
                overlaps.offer(&c.path, i, whole);
            }
        }
    }
    for (i, Plan { rule, cands, .. }) in plans.iter_mut().enumerate() {
        if !rule.catch_all
            && let Some(cs) = cands.take()
        {
            // Pieces of a split folder need the guard too.
            *cands = Some(
                settle(rule, cs, &overlaps, i)
                    .into_iter()
                    .filter(guarded)
                    .collect(),
            );
        }
    }
    let mut claims = Claims::default();
    for Plan {
        rule,
        cands,
        kept,
        shielded,
    } in &plans
    {
        // Catch-alls are broad: they also go around what is shielded.
        for p in shielded {
            claims.add(p);
        }
        if !rule.catch_all {
            for p in cands.iter().flatten().map(|c| &c.path).chain(kept) {
                claims.add(p);
            }
        }
    }
    for Plan {
        rule, cands, kept, ..
    } in plans.iter_mut().filter(|p| p.rule.catch_all)
    {
        if let Some(cs) = cands.take() {
            let cs: Vec<Cand> = cs
                .into_iter()
                // Uninstalled by a command: kept even when claimed, and never split up.
                .filter(|c| c.action.is_some() || !claims.covers(&c.path))
                .flat_map(|c| {
                    if c.action.is_none() && !c.whole && claims.contains_claimed(&c.path) {
                        split_around(rule, &c, &c.path, &claims)
                    } else {
                        vec![c]
                    }
                })
                .filter(guarded)
                .collect();
            for c in &cs {
                claims.add(&c.path);
            }
            *cands = Some(cs);
        }
        for o in kept.iter() {
            claims.add(o);
        }
    }
    let mut planned: Vec<(RuleDef, Option<Vec<Cand>>)> =
        plans.into_iter().map(|p| (p.rule, p.cands)).collect();

    // Phase 2
    planned.retain(|(rule, _)| wanted(rule));
    planned
        .into_par_iter()
        .for_each_with(tx.clone(), |tx, (rule, cands)| {
            let items = match cands {
                Some(cs) => measure(&rule, cs),
                None => match rule.kind {
                    Kind::Simulators => xcode::simulators(&rule),
                    Kind::SimRuntimes => xcode::runtimes(&rule),
                    Kind::Docker => docker::find(&rule),
                    Kind::Homebrew => brew::find(&rule),
                    Kind::PnpmStore => projects::pnpm_prune_items(),
                    // Found in phase 1 (Some above); Projects is replaced before.
                    Kind::Path
                    | Kind::Versions
                    | Kind::EditorExtensions
                    | Kind::Orphans
                    | Kind::Projects
                    | Kind::ProjectBuilds
                    | Kind::Sparkle
                    | Kind::Ollama
                    | Kind::Tools => Vec::new(),
                },
            };
            if !items.is_empty() {
                let _ = tx.send(Msg::Finding(finding(&rule, items)));
            }
            let _ = tx.send(Msg::RuleDone);
        });
    let _ = tx.send(Msg::Done);
}

fn finding(rule: &RuleDef, mut items: Vec<Item>) -> Finding {
    items.sort_by_key(|i| std::cmp::Reverse(i.size));
    Finding {
        rule_id: rule.id.clone(),
        group: rule.group.clone(),
        app: rule.app.clone(),
        name: rule.name.clone(),
        note: rule.note.clone(),
        safety: rule.safety,
        items,
    }
}

fn measure(rule: &RuleDef, cands: Vec<Cand>) -> Vec<Item> {
    let min = rule.min_size_mb.unwrap_or(0) * 1_000_000;
    cands
        .into_par_iter()
        .filter_map(|c| {
            let mut detail = c.detail;
            // pnpm's node_modules are clones of its store: `du` counts the shared bytes, but
            // deleting frees only the private ones.
            let size = if projects::is_pnpm_node_modules(&c.path) {
                let (all, real) = size::size_and_private(&c.path);
                let shared = all.saturating_sub(real);
                let note = format!(
                    "pnpm: +{} shared with the store or other projects, freed once no copy is left",
                    crate::util::fmt_size(shared)
                );
                detail = if detail.is_empty() {
                    note
                } else {
                    format!("{detail} · {note}")
                };
                real
            } else {
                size::size_of(&c.path)
            };
            if (size == 0 && !c.keep_empty) || size < min {
                return None;
            }
            Some(Item {
                label: c.label,
                size,
                modified: c.modified.or_else(|| size::recent_activity(&c.path)),
                detail,
                measured: c.action.is_some().then(|| c.path.clone()),
                action: c.action.unwrap_or(Action::Delete(c.path)),
                safety: c.safety.unwrap_or(rule.safety),
            })
        })
        .collect()
}

/// Returned apart so the rule keeps it and no other rule offers it either.
fn drop_in_use(cs: Vec<Cand>, running: &crate::procs::Running) -> (Vec<Cand>, Vec<PathBuf>) {
    let (busy, free): (Vec<Cand>, Vec<Cand>) = cs
        .into_iter()
        .partition(|c| running.using(&c.path).is_some());
    (free, busy.into_iter().map(|c| c.path).collect())
}

/// Still offered, so you see it, but deleting waits until its app is quit.
fn say_whose_app_runs(cs: &mut [Cand], running: &crate::procs::Running) {
    for c in cs.iter_mut().filter(|c| c.action.is_none()) {
        if let Some(app) = running.app_owning(&c.path) {
            let note = format!("{app} is running: quit it first");
            c.detail = if c.detail.is_empty() {
                note
            } else {
                format!("{note} · {}", c.detail)
            };
        }
    }
}

fn guarded(c: &Cand) -> bool {
    c.action.is_some() || crate::guard::guard(&c.path).is_ok()
}

/// The `projects` rule is replaced by the tools rules, one rule per project in home and the pnpm
/// store rule.
pub fn load_all() -> Vec<RuleDef> {
    let walk = projects::home_walk();
    let projects = projects::project_rules(crate::util::home(), &walk);
    assemble(crate::rules::parse_builtin(), projects)
}

/// `rules` as written (disabled ones too). The tools, projects and pnpm store take the `projects`
/// rule's place, or go last without one; `disabled = true` on it turns the projects and the pnpm
/// store off, not the tools.
fn assemble(rules: Vec<RuleDef>, projects: Vec<RuleDef>) -> Vec<RuleDef> {
    let projects_off = rules.iter().any(|r| r.kind == Kind::Projects && r.disabled);
    let mut extra: Vec<RuleDef> = tools::tool_rules();
    if !projects_off {
        extra.extend(projects);
        extra.push(pnpm_store_rule());
    }
    let mut extra = Some(extra);
    let mut out = Vec::new();
    for r in rules {
        if r.kind == Kind::Projects {
            out.extend(extra.take().unwrap_or_default());
        } else if !r.disabled {
            out.push(r);
        }
    }
    out.extend(extra.unwrap_or_default());
    out
}

fn pnpm_store_rule() -> RuleDef {
    let mut store = RuleDef::new(
        "pnpm-store".into(),
        "Projects".into(),
        "pnpm store".into(),
        Kind::PnpmStore,
    );
    store.app = "pnpm".into();
    store.note = "Deleting node_modules frees only what is not shared with the store; pruning frees the rest.".into();
    store
}

/// How rule paths match: `*` stays within one folder name.
const GLOB_OPTS: glob::MatchOptions = glob::MatchOptions {
    case_sensitive: true,
    require_literal_separator: true,
    require_literal_leading_dot: false,
};

pub fn glob_paths(patterns: &[String]) -> Vec<PathBuf> {
    let opts = GLOB_OPTS;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in patterns {
        for e in crate::rules::expand_pattern(p) {
            let full = expand_tilde(&e);
            let Some(s) = full.to_str() else { continue };
            if let Ok(paths) = glob::glob_with(s, opts) {
                for path in paths.flatten() {
                    if seen.insert(path.clone()) {
                        out.push(path);
                    }
                }
            }
        }
    }
    out
}

pub fn exclude_patterns(rule: &RuleDef) -> Vec<glob::Pattern> {
    rule.exclude
        .iter()
        .flat_map(|p| crate::rules::expand_pattern(p))
        .filter_map(|p| glob::Pattern::new(expand_tilde(&p).to_str()?).ok())
        .collect()
}

pub fn excluded(pats: &[glob::Pattern], p: &Path) -> bool {
    pats.iter().any(|x| x.matches_path(p))
}

pub fn old_enough(rule: &RuleDef, t: Option<SystemTime>) -> bool {
    match (rule.older_than_days, t) {
        (None, _) => true,
        (Some(days), Some(t)) => crate::util::age_days(t) >= days,
        // Its time cannot be read: no age to go by, so not offered.
        (Some(_), None) => false,
    }
}

fn path_kind(rule: &RuleDef, kept: &mut Vec<PathBuf>) -> Vec<Cand> {
    let ex = exclude_patterns(rule);
    glob_paths(&rule.paths)
        .into_iter()
        .filter(|p| !excluded(&ex, p) && !crate::guard::is_protected_name(p))
        .filter_map(|p| {
            // Symlinks are not followed; deleting one frees nothing.
            let md = std::fs::symlink_metadata(&p).ok()?;
            if md.is_symlink() {
                return None;
            }
            let t = size::recent_activity(&p);
            if !old_enough(rule, t) {
                kept.push(p);
                return None;
            }
            let mut c = Cand::new(p);
            c.modified = t;
            if let Some((label, why)) = labels::describe(&c.path) {
                c.label = label;
                c.detail = why;
            }
            Some(c)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_and_projects_take_the_place_of_the_projects_rule() {
        let rules = crate::rules::parse_builtin();
        let mut project = RuleDef::new(
            "build:~/p".into(),
            "Projects".into(),
            "p".into(),
            Kind::ProjectBuilds,
        );
        project.paths = vec!["/p".into()];
        let all = assemble(rules.clone(), vec![project.clone()]);
        assert!(!all.iter().any(|r| r.kind == Kind::Projects));
        let pos = |k: Kind| all.iter().position(|r| r.kind == k).unwrap();
        assert!(pos(Kind::Tools) < pos(Kind::ProjectBuilds));
        assert!(pos(Kind::ProjectBuilds) < pos(Kind::PnpmStore));
        // Turned off: no projects, still the tools.
        let mut off = rules;
        for r in &mut off {
            if r.kind == Kind::Projects {
                r.disabled = true;
            }
        }
        let all = assemble(off, vec![project]);
        assert!(all.iter().any(|r| r.kind == Kind::Tools));
        assert!(
            !all.iter()
                .any(|r| matches!(r.kind, Kind::ProjectBuilds | Kind::PnpmStore))
        );
    }

    #[test]
    fn braces() {
        assert_eq!(
            crate::rules::expand_pattern("a/{b,c}/d"),
            vec!["a/b/d", "a/c/d"]
        );
        assert_eq!(
            crate::rules::expand_pattern("{x,y}{1,2}"),
            vec!["x1", "x2", "y1", "y2"]
        );
        assert_eq!(crate::rules::expand_pattern("plain"), vec!["plain"]);
    }

    /// The rules that would delete `rel` (it, or a folder holding it), with the safety each gives
    /// it. Pattern matching only: nothing on disk.
    fn offered_by(rules: &[RuleDef], rel: &str) -> Vec<(String, crate::model::Safety)> {
        let target = crate::util::home().join(rel);
        let mut out = Vec::new();
        for r in rules.iter().filter(|r| r.kind == Kind::Path && !r.disabled) {
            let ex = exclude_patterns(r);
            let pats: Vec<glob::Pattern> = r
                .paths
                .iter()
                .flat_map(|p| crate::rules::expand_pattern(p))
                .filter_map(|p| glob::Pattern::new(expand_tilde(&p).to_str()?).ok())
                .collect();
            let hit = target.ancestors().any(|a| {
                a.starts_with(crate::util::home())
                    && !excluded(&ex, a)
                    && pats.iter().any(|p| p.matches_path_with(a, GLOB_OPTS))
            });
            if hit {
                out.push((r.id.clone(), r.safety, r.catch_all));
            }
        }
        // Catch-alls go last and take only what no other rule took.
        let taken = out.iter().any(|(_, _, c)| !c);
        out.into_iter()
            .filter(|(_, _, c)| !(taken && *c))
            .map(|(id, s, _)| (id, s))
            .collect()
    }

    /// What other cleaners learned the hard way (Mole's fixes): these are never offered, or offered
    /// only as risky.
    #[test]
    fn what_cleaners_learned_to_keep_is_never_offered_as_harmless() {
        let rules = crate::rules::parse_builtin();
        for rel in [
            // The IDE's record of your edits, beside its caches.
            "Library/Caches/JetBrains/IntelliJIdea2024.1/LocalHistory",
            // Google apps rewrite these nonstop once deleted.
            "Library/Caches/GIPPseudonymousID",
            "Library/Caches/CCTClearcutLogger",
            // macOS cannot make it again: crash reports stop being saved.
            "Library/Logs/DiagnosticReports",
        ] {
            assert_eq!(offered_by(&rules, rel), vec![], "{rel}");
        }
        for rel in [
            // Chats saved with /chat save.
            ".gemini/tmp/0123abcd/checkpoint-mywork.json",
            // PDM project environments link into it.
            "Library/Caches/pdm/packages",
            // Work Codex did that may never have been applied.
            ".codex/worktrees/task-1",
            // Old LM Studio kept chats and models here.
            ".cache/lm-studio/conversations",
            // The JDK that JAVA_HOME points at.
            "Library/Caches/Coursier/arc",
            // A live socket.
            "Library/Caches/docker-secrets-engine/engine.sock",
        ] {
            let by = offered_by(&rules, rel);
            assert!(!by.is_empty(), "{rel}: no rule offers it any more");
            assert!(
                by.iter().all(|(_, s)| *s == crate::model::Safety::Risky),
                "{rel}: {by:?}"
            );
        }
    }

    /// Comes back, but not by itself, or with something lost: never safe, since `s` selects every
    /// safe item at once.
    #[test]
    fn what_breaks_or_loses_history_is_never_safe() {
        let rules = crate::rules::parse_builtin();
        for rel in [
            // Plug'n'Play projects run from it.
            ".yarn/berry/cache/lodash-npm-4.17.21-6382451519-eb835a2e51.zip",
            // What /rewind restores.
            ".claude/file-history/0123abcd",
            ".claude/paste-cache/0123abcd",
        ] {
            let by = offered_by(&rules, rel);
            assert!(!by.is_empty(), "{rel}: no rule offers it any more");
            assert!(
                by.iter().all(|(_, s)| *s != crate::model::Safety::Safe),
                "{rel}: {by:?}"
            );
        }
        // Crash reports themselves still go.
        assert!(!offered_by(&rules, "Library/Logs/DiagnosticReports/a.ips").is_empty());
    }

    #[test]
    fn in_use_candidates_are_dropped_and_kept() {
        let running = crate::procs::Running::from_paths(&[(42, "/v/2.1.333")]);
        let cs = vec![
            Cand::new("/v/2.1.333".into()),
            Cand::new("/v/2.1.332".into()),
        ];
        let (left, busy) = drop_in_use(cs, &running);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].path, Path::new("/v/2.1.332"));
        assert_eq!(busy, vec![PathBuf::from("/v/2.1.333")]);
    }

    /// What each rule offers after settling, with the rules in this order.
    fn settled(rules: &[(&str, Vec<PathBuf>, Vec<PathBuf>)]) -> Vec<(String, Vec<PathBuf>)> {
        let mut ov = Overlaps::default();
        for (i, (_, _, kept)) in rules.iter().enumerate() {
            for p in kept {
                ov.add(p, i, true);
            }
        }
        for (i, (_, offers, _)) in rules.iter().enumerate() {
            for p in offers {
                ov.offer(p, i, false);
            }
        }
        let mut out: Vec<(String, Vec<PathBuf>)> = rules
            .iter()
            .enumerate()
            .map(|(i, (id, offers, _))| {
                let rule = RuleDef::new(id.to_string(), "g".into(), "n".into(), Kind::Path);
                let cs = offers.iter().map(|p| Cand::new(p.clone())).collect();
                let mut got: Vec<PathBuf> = settle(&rule, cs, &ov, i)
                    .into_iter()
                    .map(|c| c.path)
                    .collect();
                got.sort();
                (id.to_string(), got)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn overlaps_settle_the_same_whatever_the_order() {
        let _tmp_d = crate::testutil::TempDir::new("settle");
        let d = _tmp_d.0.clone();
        let app = d.join("Caches/com.app");
        std::fs::create_dir_all(app.join("org.sparkle-project.Sparkle")).unwrap();
        std::fs::create_dir_all(app.join("Cache_Data")).unwrap();
        let ide = d.join("Caches/IDE");
        std::fs::create_dir_all(ide.join("2024.3/index")).unwrap();
        let caches = (
            "app-caches",
            vec![app.clone(), ide.join("2024.3/index")],
            vec![],
        );
        let sparkle = (
            "sparkle",
            vec![app.join("org.sparkle-project.Sparkle")],
            vec![],
        );
        // A versions rule keeping the newest version keeps everything in it.
        let versions = ("versions", vec![], vec![ide.join("2024.3")]);
        let a = settled(&[caches.clone(), sparkle.clone(), versions.clone()]);
        let b = settled(&[versions, sparkle, caches]);
        assert_eq!(a, b);
        assert_eq!(
            a,
            vec![
                // Split around the deeper Sparkle folder; nothing in the kept version.
                ("app-caches".to_string(), vec![app.join("Cache_Data")]),
                (
                    "sparkle".to_string(),
                    vec![app.join("org.sparkle-project.Sparkle")]
                ),
                ("versions".to_string(), vec![]),
            ]
        );
    }

    #[test]
    fn a_shielded_folder_does_not_split_the_one_holding_it() {
        let _tmp_d = crate::testutil::TempDir::new("shield");
        let d = _tmp_d.0.clone();
        let old = d.join("node-versions/v20.19.0");
        let globals = old.join("installation/lib/node_modules");
        std::fs::create_dir_all(globals.join("npm")).unwrap();
        std::fs::create_dir_all(old.join("installation/bin")).unwrap();
        let mut ov = Overlaps::default();
        ov.shield(&globals, 1); // tools:npm shields its global folder…
        ov.offer(&old, 0, false); // node-versions offers the old version
        ov.offer(&globals.join("gitnexus"), 1, true); // …and uninstalls one by command
        ov.offer(&globals.join("npm"), 2, false); // another rule offering inside it
        let rule = |id: &str| RuleDef::new(id.into(), "g".into(), "n".into(), Kind::Path);
        let whole = settle(&rule("node-versions"), vec![Cand::new(old.clone())], &ov, 0);
        let inside = settle(&rule("other"), vec![Cand::new(globals.join("npm"))], &ov, 2);
        // The old version still goes whole; nothing offers what is shielded.
        assert_eq!(whole.iter().map(|c| &c.path).collect::<Vec<_>>(), [&old]);
        assert!(inside.is_empty());
    }

    #[test]
    fn build_output_in_a_folder_offered_whole_goes_with_it() {
        let _tmp_d = crate::testutil::TempDir::new("npx");
        let d = _tmp_d.0.clone();
        let npx = d.join(".npm/_npx");
        let nm = npx.join("1d6e82a4/node_modules");
        std::fs::create_dir_all(&nm).unwrap();
        std::fs::write(npx.join("1d6e82a4/package.json"), "{}").unwrap();
        let mut ov = Overlaps::default();
        ov.offer(&npx, 0, false); // js-caches offers the npx cache
        ov.offer(&nm, 1, true); // the walk found a project in it
        let cache = RuleDef::new("js-caches".into(), "g".into(), "n".into(), Kind::Path);
        let build = RuleDef::new(
            "build:x".into(),
            "g".into(),
            "n".into(),
            Kind::ProjectBuilds,
        );
        let whole = settle(&cache, vec![Cand::new(npx.clone())], &ov, 0);
        let inner = settle(&build, vec![Cand::new(nm.clone())], &ov, 1);
        assert_eq!(whole.iter().map(|c| &c.path).collect::<Vec<_>>(), [&npx]);
        assert!(inner.is_empty());
    }

    #[test]
    fn split_pieces_keep_what_the_whole_was() {
        let _tmp_d = crate::testutil::TempDir::new("split");
        let d = _tmp_d.0.clone();
        std::fs::create_dir_all(d.join("caches/modules")).unwrap();
        std::fs::write(d.join("gradle.properties"), "token=x").unwrap();
        let mut claims = Claims::default();
        claims.add(&d.join("caches"));
        let mut whole = Cand::new(d.clone());
        whole.label = "gradle — data".into();
        whole.detail = "may hold logins".into();
        whole.safety = Some(Safety::Risky);
        let rule = tools::tool_rules().remove(0);
        let parts = split_around(&rule, &whole, &d, &claims);
        assert_eq!(parts.len(), 1, "the claimed caches stay out");
        assert_eq!(parts[0].label, "gradle — data › gradle.properties");
        assert_eq!(parts[0].safety, Some(Safety::Risky));
        assert_eq!(parts[0].detail, "may hold logins");
    }

    #[test]
    fn claims_cover_descendants_and_know_ancestors() {
        let mut c = Claims::default();
        c.add(Path::new("/a/b/c"));
        assert!(c.covers(Path::new("/a/b/c")));
        assert!(c.covers(Path::new("/a/b/c/d")));
        assert!(!c.covers(Path::new("/a/b")));
        assert!(!c.covers(Path::new("/a/b/cd")));
        assert!(c.contains_claimed(Path::new("/a/b")));
        assert!(c.contains_claimed(Path::new("/a")));
        assert!(!c.contains_claimed(Path::new("/a/x")));
    }
}

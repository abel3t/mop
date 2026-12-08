//! Overlaps between rules, settled the same way whatever the rules' order.

use super::{Cand, exclude_patterns, excluded, old_enough};
use crate::rules::{Kind, RuleDef};
use crate::size;
use crate::util::tilde;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What every rule but the catch-alls offered or kept, to settle overlaps without depending on the
/// rules' order.
#[derive(Default)]
pub(super) struct Overlaps {
    /// path -> (rule, kept) for each rule that offered or kept it.
    at: HashMap<PathBuf, Vec<(usize, bool)>>,
    /// Every strict ancestor of such a path -> the rules with something inside. Shields and offers
    /// that go whole are left out: they split no folder.
    below: HashMap<PathBuf, HashSet<usize>>,
}

impl Overlaps {
    pub(super) fn add(&mut self, p: &Path, rule: usize, kept: bool) {
        self.at
            .entry(p.to_path_buf())
            .or_default()
            .push((rule, kept));
        for a in p.ancestors().skip(1) {
            self.below.entry(a.to_path_buf()).or_default().insert(rule);
        }
    }

    /// No other rule offers `p` or anything in it; folders above it are not split for it.
    pub(super) fn shield(&mut self, p: &Path, rule: usize) {
        self.at
            .entry(p.to_path_buf())
            .or_default()
            .push((rule, true));
    }

    /// `p` is offered. Add after everything kept: an offer inside something another rule keeps is
    /// dropped, so it splits nothing; one that `whole` goes with the folder holding it doesn't
    /// either.
    pub(super) fn offer(&mut self, p: &Path, rule: usize, whole: bool) {
        if self.kept_above(p, rule) {
            return;
        }
        if whole {
            self.at
                .entry(p.to_path_buf())
                .or_default()
                .push((rule, false));
        } else {
            self.add(p, rule, false);
        }
    }

    /// Another rule kept `p` or a folder above it.
    pub(super) fn kept_above(&self, p: &Path, me: usize) -> bool {
        p.ancestors().any(|a| {
            self.at
                .get(a)
                .is_some_and(|v| v.iter().any(|&(r, kept)| kept && r != me))
        })
    }

    pub(super) fn offered_by_other(&self, p: &Path, me: usize) -> Option<usize> {
        self.at
            .get(p)?
            .iter()
            .filter(|&&(r, kept)| !kept && r != me)
            .map(|&(r, _)| r)
            .min()
    }

    pub(super) fn offered_above(&self, p: &Path, me: usize) -> bool {
        p.ancestors().skip(1).any(|a| {
            self.at
                .get(a)
                .is_some_and(|v| v.iter().any(|&(r, kept)| !kept && r != me))
        })
    }

    pub(super) fn inside(&self, p: &Path, me: usize) -> bool {
        self.below
            .get(p)
            .is_some_and(|rs| rs.iter().any(|&r| r != me))
    }
}

/// Settle one rule's offers against the others': what another rule keeps covers everything inside
/// it; between two offers the deeper path wins and the folder holding it is offered in the pieces
/// around it. The same path offered by two rules goes to the one listed first (the rules' test
/// makes sure that does not happen).
pub(super) fn settle(rule: &RuleDef, cs: Vec<Cand>, ov: &Overlaps, me: usize) -> Vec<Cand> {
    let taken = |p: &Path| ov.kept_above(p, me) || ov.offered_by_other(p, me).is_some();
    let inside = |p: &Path| ov.inside(p, me);
    cs.into_iter()
        .flat_map(|c| {
            // Removed by a command: never split.
            if c.action.is_some() {
                return vec![c];
            }
            if c.whole {
                return if ov.kept_above(&c.path, me) {
                    vec![]
                } else {
                    vec![c]
                };
            }
            if ov.kept_above(&c.path, me)
                || ov.offered_by_other(&c.path, me).is_some_and(|o| o < me)
            {
                return vec![];
            }
            // Build output inside a folder offered whole goes with it.
            if rule.kind == Kind::ProjectBuilds && ov.offered_above(&c.path, me) {
                return vec![];
            }
            if ov.inside(&c.path, me) {
                return split_by(rule, &c, &c.path, &taken, &inside);
            }
            vec![c]
        })
        .collect()
}

/// Paths the other rules handle, for the catch-alls.
#[derive(Default)]
pub(super) struct Claims {
    claimed: HashSet<PathBuf>,
    ancestors: HashSet<PathBuf>,
}

impl Claims {
    pub(super) fn add(&mut self, p: &Path) {
        self.claimed.insert(p.to_path_buf());
        for a in p.ancestors().skip(1) {
            // Already there, and so is everything above it.
            if !self.ancestors.insert(a.to_path_buf()) {
                break;
            }
        }
    }

    pub(super) fn covers(&self, p: &Path) -> bool {
        p.ancestors().any(|a| self.claimed.contains(a))
    }

    pub(super) fn contains_claimed(&self, p: &Path) -> bool {
        self.ancestors.contains(p)
    }
}

/// Pieces keep `whole`'s safety, label and why, so a risky folder stays risky in pieces.
pub(super) fn split_around(rule: &RuleDef, whole: &Cand, dir: &Path, claims: &Claims) -> Vec<Cand> {
    split_by(rule, whole, dir, &|p| claims.covers(p), &|p| {
        claims.contains_claimed(p)
    })
}

/// `taken`: a path another rule handles; `inside`: one holding such a path.
fn split_by(
    rule: &RuleDef,
    whole: &Cand,
    dir: &Path,
    taken: &dyn Fn(&Path) -> bool,
    inside: &dyn Fn(&Path) -> bool,
) -> Vec<Cand> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let ex = exclude_patterns(rule);
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        // Pieces are held to what the whole was: never a protected name or something the rule
        // excludes.
        if taken(&p) || p.is_symlink() || crate::guard::is_protected_name(&p) || excluded(&ex, &p) {
            continue;
        }
        if inside(&p) {
            out.extend(split_by(rule, whole, &p, taken, inside));
            continue;
        }
        let t = size::recent_activity(&p);
        if old_enough(rule, t) {
            let mut c = Cand::new(p);
            c.modified = t;
            c.safety = whole.safety;
            c.detail = whole.detail.clone();
            if whole.label != tilde(&whole.path)
                && let Ok(rel) = c.path.strip_prefix(&whole.path)
            {
                c.label = format!("{} › {}", whole.label, rel.display());
            }
            out.push(c);
        }
    }
    out
}

use super::{Deleter, DeleterOut, ListNav, Nav};
use crate::model::{Action, Finding, Item, Safety};
use crate::scan::Msg;
use crate::util::fmt_size;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::Color;
use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver};

mod render;
#[cfg(test)]
mod tests;

struct FState {
    f: Finding,
    checked: Vec<bool>,
}

struct Group {
    name: String,
    findings: Vec<FState>,
}

impl Group {
    fn size(&self) -> u64 {
        crate::model::distinct_size(self.findings.iter().flat_map(|f| &f.f.items))
    }
}

/// Named, not numbered: groups re-sort as findings arrive.
#[derive(Clone, PartialEq, Eq)]
enum Level {
    Groups,
    Findings(String),
    Items(String, String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row {
    Group(usize),
    Finding(usize, usize),
    Item(usize, usize, usize),
}

/// Stable identity of a row across re-sorting.
#[derive(PartialEq, Eq)]
enum Anchor {
    Group(String),
    Finding(String),
    Item(String, String),
}

pub struct FindingsView {
    rx: Receiver<Msg>,
    scanning: bool,
    total: usize,
    done: usize,
    group_order: Vec<String>,
    groups: Vec<Group>,
    level: Level,
    rows: Vec<Row>,
    nav: ListNav,
    height: usize,
    /// Items are named by rule and action, not by position: findings keep arriving (and re-sorting)
    /// while it is open.
    deleter: Option<(Deleter, Vec<(String, Action)>)>,
    status: Option<(String, Color)>,
    freed: u64,
}

impl FindingsView {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        // Loading the rules walks all of home: off the UI thread.
        std::thread::spawn(move || {
            let rules = crate::scan::load_all();
            let mut order: Vec<String> = Vec::new();
            for r in &rules {
                if !order.contains(&r.group) {
                    order.push(r.group.clone());
                }
            }
            let _ = tx.send(Msg::Groups(order));
            crate::scan::run(rules, tx);
        });
        Self::blank(rx, Vec::new(), None)
    }

    #[cfg(test)]
    pub fn from_findings(findings: Vec<Finding>) -> Self {
        let (tx, rx) = mpsc::channel();
        let order = findings.iter().map(|f| f.group.clone()).collect();
        for f in findings {
            tx.send(Msg::Finding(f)).unwrap();
        }
        tx.send(Msg::Done).unwrap();
        let mut v = Self::blank(rx, order, None);
        v.update();
        v
    }

    fn blank(rx: Receiver<Msg>, group_order: Vec<String>, status: Option<(String, Color)>) -> Self {
        FindingsView {
            rx,
            scanning: status.is_none(),
            total: 0,
            done: 0,
            group_order,
            groups: Vec::new(),
            level: Level::Groups,
            rows: Vec::new(),
            nav: ListNav::default(),
            height: 10,
            deleter: None,
            status,
            freed: 0,
        }
    }

    pub fn update(&mut self) {
        if let Some((d, _)) = &mut self.deleter {
            d.update();
        }
        let mut changed = false;
        loop {
            let m = match self.rx.try_recv() {
                Ok(m) => m,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                // Gone without saying Done: the scan stopped (a panic).
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if self.scanning {
                        self.scanning = false;
                        self.status = Some((
                            "The scan stopped unexpectedly: only what it found so far is listed"
                                .into(),
                            Color::Red,
                        ));
                    }
                    break;
                }
            };
            match m {
                Msg::Groups(order) => self.group_order = order,
                Msg::Total(n) => self.total = n,
                Msg::RuleDone => self.done += 1,
                Msg::Done => {
                    self.scanning = false;
                }
                Msg::Finding(f) => {
                    self.add(f);
                    changed = true;
                }
            }
        }
        if changed {
            self.rebuild();
        }
    }

    fn add(&mut self, f: Finding) {
        let gi = match self.groups.iter().position(|g| g.name == f.group) {
            Some(i) => i,
            None => {
                let order = |n: &str| {
                    self.group_order
                        .iter()
                        .position(|g| g == n)
                        .unwrap_or(usize::MAX)
                };
                let pos = self
                    .groups
                    .iter()
                    .position(|g| order(&g.name) > order(&f.group))
                    .unwrap_or(self.groups.len());
                self.groups.insert(
                    pos,
                    Group {
                        name: f.group.clone(),
                        findings: Vec::new(),
                    },
                );
                pos
            }
        };
        // Nothing is chosen for you: you select what goes.
        let checked = vec![false; f.items.len()];
        let g = &mut self.groups[gi];
        g.findings.push(FState { f, checked });
        g.findings.sort_by_key(|f| std::cmp::Reverse(f.f.size()));
    }

    /// Rows may be stale (things were just deleted), so every index is checked.
    fn anchor(&self) -> Option<Anchor> {
        Some(match *self.rows.get(self.nav.cursor)? {
            Row::Group(g) => Anchor::Group(self.groups.get(g)?.name.clone()),
            Row::Finding(g, f) => {
                Anchor::Finding(self.groups.get(g)?.findings.get(f)?.f.rule_id.clone())
            }
            Row::Item(g, f, i) => {
                let fs = self.groups.get(g)?.findings.get(f)?;
                Anchor::Item(fs.f.rule_id.clone(), fs.f.items.get(i)?.label.clone())
            }
        })
    }

    fn anchor_of(&self, r: Row) -> Anchor {
        match r {
            Row::Group(g) => Anchor::Group(self.groups[g].name.clone()),
            Row::Finding(g, f) => Anchor::Finding(self.groups[g].findings[f].f.rule_id.clone()),
            Row::Item(g, f, i) => {
                let fs = &self.groups[g].findings[f];
                Anchor::Item(fs.f.rule_id.clone(), fs.f.items[i].label.clone())
            }
        }
    }

    fn group_index(&self, name: &str) -> Option<usize> {
        self.groups.iter().position(|g| g.name == name)
    }

    fn finding_index(&self, group: &str, rule: &str) -> Option<(usize, usize)> {
        let g = self.group_index(group)?;
        let f = self.groups[g]
            .findings
            .iter()
            .position(|f| f.f.rule_id == rule)?;
        Some((g, f))
    }

    fn rebuild(&mut self) {
        let anchor = self.anchor();
        self.rebuild_at(anchor);
    }

    /// A level whose group or finding is gone (all deleted) gives way to the one above it.
    fn rebuild_at(&mut self, anchor: Option<Anchor>) {
        // Biggest first; a stable sort keeps ties in the rules' order.
        self.groups.sort_by_key(|g| std::cmp::Reverse(g.size()));
        let rows: Option<Vec<Row>> = match &self.level {
            Level::Groups => Some((0..self.groups.len()).map(Row::Group).collect()),
            Level::Findings(g) => self.group_index(g).map(|gi| {
                (0..self.groups[gi].findings.len())
                    .map(|fi| Row::Finding(gi, fi))
                    .collect()
            }),
            Level::Items(g, r) => self.finding_index(g, r).map(|(gi, fi)| {
                (0..self.groups[gi].findings[fi].f.items.len())
                    .map(|ii| Row::Item(gi, fi, ii))
                    .collect()
            }),
        };
        let Some(rows) = rows else {
            let (up, at) = match std::mem::replace(&mut self.level, Level::Groups) {
                Level::Items(g, r) => (Level::Findings(g), Some(Anchor::Finding(r))),
                Level::Findings(g) => (Level::Groups, Some(Anchor::Group(g))),
                Level::Groups => (Level::Groups, None),
            };
            self.level = up;
            return self.rebuild_at(at);
        };
        self.rows = rows;
        if let Some(a) = anchor
            && let Some(pos) = (0..self.rows.len()).find(|&i| self.anchor_of(self.rows[i]) == a)
        {
            self.nav.cursor = pos;
        }
        self.nav.clamp(self.rows.len());
    }

    fn selected(&self) -> (u64, usize) {
        let picked: Vec<&crate::model::Item> = self
            .groups
            .iter()
            .flat_map(|g| &g.findings)
            .flat_map(|f| f.checked.iter().zip(&f.f.items))
            .filter(|(c, _)| **c)
            .map(|(_, it)| it)
            .collect();
        (
            crate::model::distinct_size(picked.iter().copied()),
            picked.len(),
        )
    }

    fn total_found(&self) -> u64 {
        crate::model::distinct_size(
            self.groups
                .iter()
                .flat_map(|g| &g.findings)
                .flat_map(|f| &f.f.items),
        )
    }

    fn clear_all(&mut self) {
        for f in self.groups.iter_mut().flat_map(|g| &mut g.findings) {
            f.checked.iter_mut().for_each(|c| *c = false);
        }
    }

    /// Picks among the items on screen, never more: a group or a rule may hold things the user
    /// has not seen.
    fn pick_shown(&mut self, pick: impl Fn(&Item) -> bool) {
        let Level::Items(g, r) = &self.level else {
            self.status = Some((
                "Open a list first: you pick among the items you can see".into(),
                Color::Yellow,
            ));
            return;
        };
        let Some((g, f)) = self.finding_index(g, r) else {
            return;
        };
        let fs = &mut self.groups[g].findings[f];
        for (i, it) in fs.f.items.iter().enumerate() {
            fs.checked[i] = pick(it);
        }
    }

    /// Space on an item picks it; on a group or a rule it opens it, so what is picked is always
    /// seen first.
    fn toggle_or_open(&mut self) {
        match self.rows.get(self.nav.cursor) {
            Some(&Row::Item(g, f, i)) => {
                let c = &mut self.groups[g].findings[f].checked[i];
                *c = !*c;
                self.nav.cursor = (self.nav.cursor + 1).min(self.rows.len().saturating_sub(1));
            }
            Some(_) => self.open(),
            None => {}
        }
    }

    fn open(&mut self) {
        let Some(&row) = self.rows.get(self.nav.cursor) else {
            return;
        };
        self.level = match row {
            Row::Group(g) => Level::Findings(self.groups[g].name.clone()),
            Row::Finding(g, f) => Level::Items(
                self.groups[g].name.clone(),
                self.groups[g].findings[f].f.rule_id.clone(),
            ),
            Row::Item(..) => return,
        };
        self.nav = ListNav::default();
        self.rebuild_at(None);
    }

    fn back(&mut self) -> bool {
        let (up, at) = match &self.level {
            Level::Groups => return false,
            Level::Findings(g) => (Level::Groups, Anchor::Group(g.clone())),
            Level::Items(g, r) => (Level::Findings(g.clone()), Anchor::Finding(r.clone())),
        };
        self.level = up;
        self.rebuild_at(Some(at));
        true
    }

    fn breadcrumb(&self) -> String {
        self.crumbs().join(" › ")
    }

    fn crumbs(&self) -> Vec<String> {
        match &self.level {
            Level::Groups => vec!["Scan".into()],
            Level::Findings(g) => vec!["Scan".into(), g.clone()],
            Level::Items(g, r) => {
                let name = self
                    .finding_index(g, r)
                    .map(|(gi, fi)| self.groups[gi].findings[fi].f.name.clone())
                    .unwrap_or_else(|| r.clone());
                vec!["Scan".into(), g.clone(), name]
            }
        }
    }

    /// The breadcrumb in `width` columns: the middle gives way first (`Scan › … › shop`), then the
    /// start of the whole line (`…build output)`).
    fn breadcrumb_fitting(&self, width: usize) -> String {
        let full = self.breadcrumb();
        if full.chars().count() <= width {
            return full;
        }
        let crumbs = self.crumbs();
        let last = crumbs.last().cloned().unwrap_or_default();
        let short = format!("Scan › … › {last}");
        if crumbs.len() > 2 && short.chars().count() <= width {
            return short;
        }
        let keep = width.saturating_sub(1);
        let tail: String = {
            let c: Vec<char> = full.chars().collect();
            c[c.len().saturating_sub(keep)..].iter().collect()
        };
        format!("…{tail}")
    }

    fn start_delete(&mut self) {
        let mut items = Vec::new();
        let mut ids = Vec::new();
        for f in self.groups.iter().flat_map(|g| &g.findings) {
            for (ii, c) in f.checked.iter().enumerate() {
                if *c {
                    items.push(f.f.items[ii].clone());
                    ids.push((f.f.rule_id.clone(), f.f.items[ii].action.clone()));
                }
            }
        }
        if items.is_empty() {
            self.status = Some((
                "Nothing selected: open a list, then space picks an item".into(),
                Color::Yellow,
            ));
            return;
        }
        self.deleter = Some((Deleter::new(items, None), ids));
    }

    fn finish_delete(&mut self, report: crate::delete::Report, ids: Vec<(String, Action)>) {
        let failed: HashSet<usize> = report.failures.iter().map(|f| f.index).collect();
        for (_, (rule, action)) in ids
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !failed.contains(i))
        {
            for fs in self.groups.iter_mut().flat_map(|g| &mut g.findings) {
                if fs.f.rule_id != rule {
                    continue;
                }
                if let Some(i) = fs.f.items.iter().position(|it| it.action == action) {
                    fs.f.items.remove(i);
                    fs.checked.remove(i);
                }
            }
        }
        for g in &mut self.groups {
            g.findings.retain(|f| !f.f.items.is_empty());
        }
        self.groups.retain(|g| !g.findings.is_empty());
        self.freed += report.freed;
        self.status = Some(if report.failures.is_empty() {
            (format!("Freed {}", fmt_size(report.freed)), Color::Green)
        } else {
            (
                format!(
                    "Freed {} · {} failed (see log)",
                    fmt_size(report.freed),
                    report.failures.len()
                ),
                Color::Yellow,
            )
        });
        self.rebuild();
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Nav {
        if let Some((d, _)) = &mut self.deleter {
            match d.on_key(key) {
                DeleterOut::Pending => {}
                DeleterOut::Cancelled => self.deleter = None,
                DeleterOut::Finished(r) => {
                    if let Some((_, ids)) = self.deleter.take() {
                        self.finish_delete(r, ids);
                    }
                }
            }
            return Nav::Stay;
        }
        self.status = None;
        if self.nav.handle(key, self.rows.len(), self.height) {
            return Nav::Stay;
        }
        match key.code {
            KeyCode::Char(' ') => self.toggle_or_open(),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open(),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                self.back();
            }
            KeyCode::Esc if !self.back() => return Nav::Home,
            KeyCode::Char('a') => self.pick_shown(|_| true),
            KeyCode::Char('s') => self.pick_shown(|i| i.safety == Safety::Safe),
            KeyCode::Char('n') => self.clear_all(),
            KeyCode::Char('x') | KeyCode::Char('d') | KeyCode::Delete => self.start_delete(),
            KeyCode::Char('r') if !self.scanning => *self = FindingsView::new(),
            KeyCode::Char('q') => return Nav::Home,
            _ => {}
        }
        Nav::Stay
    }
}

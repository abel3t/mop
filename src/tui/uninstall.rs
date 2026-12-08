use super::{
    ACCENT, DIM, Deleter, DeleterOut, ListNav, Nav, footer, header, position, safety_span,
    size_span, spinner,
};
use crate::apps::{App, Leftover, installed_apps, leftovers};
use crate::model::{Action, Item, Safety};
use crate::size;
use crate::util::{fmt_size, norm, pad, pad_left, run, tilde};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

struct AppRow {
    app: App,
    size: Option<u64>,
}

struct RRow {
    item: Item,
    why: String,
    checked: bool,
    sized: bool,
}

struct Review {
    app_idx: usize,
    rows: Vec<RRow>,
    nav: ListNav,
    app_running: bool,
}

enum Bg {
    AppSize(std::path::PathBuf, u64),
    Casks(HashMap<String, String>),
    LeftoverSize(std::path::PathBuf, u64),
}

pub struct UninstallView {
    /// For background work started later (a review's sizes).
    tx: mpsc::Sender<Bg>,
    apps: Vec<AppRow>,
    visible: Vec<usize>,
    filter: String,
    filtering: bool,
    by_size: bool,
    nav: ListNav,
    height: usize,
    rx: Receiver<Bg>,
    /// "Foo.app" -> Homebrew cask token
    casks: HashMap<String, String>,
    review: Option<Review>,
    deleter: Option<Deleter>,
    status: Option<(String, Color)>,
}

impl UninstallView {
    pub fn new() -> Self {
        let apps: Vec<AppRow> = installed_apps()
            .into_iter()
            // System apps are sealed and cannot be removed; Safari is one, though it shows in
            // /Applications.
            .filter(|a| !a.path.starts_with("/System") && a.bundle_id != "com.apple.Safari")
            .map(|app| AppRow { app, size: None })
            .collect();
        let (tx, rx) = mpsc::channel();
        let paths: Vec<_> = apps.iter().map(|a| a.app.path.clone()).collect();
        let tx2 = tx.clone();
        std::thread::spawn(move || {
            paths.par_iter().for_each_with(tx2, |tx, p| {
                let _ = tx.send(Bg::AppSize(p.clone(), size::size_of(p)));
            });
        });
        let tx3 = tx.clone();
        std::thread::spawn(move || {
            let _ = tx3.send(Bg::Casks(crate::homebrew::casks()));
        });
        let mut v = UninstallView {
            tx: tx.clone(),
            apps,
            visible: Vec::new(),
            filter: String::new(),
            filtering: false,
            by_size: false,
            nav: ListNav::default(),
            height: 10,
            rx,
            casks: HashMap::new(),
            review: None,
            deleter: None,
            status: None,
        };
        v.refilter();
        v
    }

    fn refilter(&mut self) {
        let keep = self.visible.get(self.nav.cursor).copied();
        let f = norm(&self.filter);
        self.visible = (0..self.apps.len())
            .filter(|&i| {
                f.is_empty()
                    || norm(&self.apps[i].app.name).contains(&f)
                    || self.apps[i]
                        .app
                        .bundle_id
                        .to_lowercase()
                        .contains(&self.filter.to_lowercase())
            })
            .collect();
        if self.by_size {
            self.visible.sort_by(|a, b| {
                self.apps[*b]
                    .size
                    .unwrap_or(0)
                    .cmp(&self.apps[*a].size.unwrap_or(0))
            });
        }
        self.nav.cursor = keep
            .and_then(|k| self.visible.iter().position(|&i| i == k))
            .unwrap_or(0);
    }

    pub fn update(&mut self) {
        if let Some(d) = &mut self.deleter {
            d.update();
        }
        let mut resort = false;
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Bg::AppSize(p, s) => {
                    if let Some(a) = self.apps.iter_mut().find(|a| a.app.path == p) {
                        a.size = Some(s);
                        resort = self.by_size;
                    }
                }
                Bg::Casks(c) => {
                    self.casks = c;
                    // A review opened before the list came: its cask row now.
                    if let Some(r) = &self.review
                        && !r
                            .rows
                            .iter()
                            .any(|x| matches!(x.item.action, Action::BrewUninstall { .. }))
                        && let Some(row) = self.cask_row(r.app_idx)
                        && let Some(r) = &mut self.review
                    {
                        r.rows.insert(0, row);
                    }
                }
                Bg::LeftoverSize(p, size) => {
                    if let Some(r) = &mut self.review
                        && let Some(x) = r
                            .rows
                            .iter_mut()
                            .find(|x| x.item.path() == Some(p.as_path()))
                    {
                        x.item.size = size;
                        x.sized = true;
                    }
                }
            }
        }
        if resort {
            self.refilter();
        }
    }

    fn cask_row(&self, idx: usize) -> Option<RRow> {
        let app = &self.apps[idx].app;
        let bundle_file = app.path.file_name()?.to_string_lossy().to_string();
        let token = self.casks.get(&bundle_file)?;
        Some(RRow {
            item: Item {
                label: format!("Homebrew cask \"{token}\" (brew uninstall --cask)"),
                measured: None,
                size: 0,
                modified: None,
                detail: String::new(),
                // `true`: a cask. Autoremove is off for every brew uninstall.
                action: crate::homebrew::uninstall_action(true, vec![token.clone()]),
                safety: Safety::Safe,
            },
            why: "installed with Homebrew; keeps `brew list` accurate".into(),
            checked: false,
            sized: true,
        })
    }

    fn open_review(&mut self) {
        let Some(&idx) = self.visible.get(self.nav.cursor) else {
            return;
        };
        let mut rows: Vec<RRow> = self.cask_row(idx).into_iter().collect();
        let app = &self.apps[idx].app;
        let others: Vec<String> = self
            .apps
            .iter()
            .filter(|a| a.app.path != app.path)
            .map(|a| a.app.bundle_id.clone())
            .collect();
        let found: Vec<Leftover> = leftovers(app, &others);
        // Measured off this thread: an app's data can be many GB, and the screen shows the list at
        // once, each size as it comes.
        let paths: Vec<std::path::PathBuf> = found.iter().map(|l| l.path.clone()).collect();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            paths.par_iter().for_each_with(tx, |tx, p| {
                let _ = tx.send(Bg::LeftoverSize(p.clone(), size::size_of(p)));
            });
        });
        for l in found {
            rows.push(RRow {
                item: Item {
                    label: tilde(&l.path),
                    measured: None,
                    size: 0,
                    modified: size::modified(&l.path),
                    detail: l.why.clone(),
                    action: Action::Delete(l.path.clone()),
                    safety: l.safety,
                },
                why: l.why,
                // Nothing is chosen for you: you select what goes.
                checked: false,
                sized: false,
            });
        }
        self.review = Some(Review {
            app_idx: idx,
            rows,
            nav: ListNav::default(),
            app_running: is_running(app),
        });
    }

    fn start_delete(&mut self) {
        let Some(r) = &self.review else { return };
        let items: Vec<Item> = r
            .rows
            .iter()
            .filter(|x| x.checked)
            .map(|x| x.item.clone())
            .collect();
        if items.is_empty() {
            self.status = Some(("Nothing selected".into(), Color::Yellow));
            return;
        }
        let warn = r.app_running.then(|| {
            format!(
                "{} is running — quit it first or it may recreate files.",
                self.apps[r.app_idx].app.name
            )
        });
        self.deleter = Some(Deleter::new(items, warn));
    }

    fn finish_delete(&mut self, report: crate::delete::Report) {
        let Some(r) = self.review.take() else { return };
        let app = &self.apps[r.app_idx].app;
        let bundle_gone = !app.path.exists();
        self.status = Some(if report.failures.is_empty() {
            (
                format!("Removed {} — freed {}", app.name, fmt_size(report.freed)),
                Color::Green,
            )
        } else {
            (
                format!(
                    "Freed {} · {} failed: {}",
                    fmt_size(report.freed),
                    report.failures.len(),
                    report.failures[0].error
                ),
                Color::Yellow,
            )
        });
        if bundle_gone {
            self.apps.remove(r.app_idx);
            self.visible.clear();
            self.refilter();
        } else {
            self.review = Some(r);
            if let Some(r) = &mut self.review {
                let failed: std::collections::HashSet<String> =
                    report.failures.iter().map(|f| f.label.clone()).collect();
                r.rows
                    .retain(|x| !x.checked || failed.contains(&x.item.label));
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Nav {
        if let Some(d) = &mut self.deleter {
            match d.on_key(key) {
                DeleterOut::Pending => {}
                DeleterOut::Cancelled => self.deleter = None,
                DeleterOut::Finished(rep) => {
                    self.deleter = None;
                    self.finish_delete(rep);
                }
            }
            return Nav::Stay;
        }
        self.status = None;

        if let Some(r) = &mut self.review {
            if r.nav.handle(key, r.rows.len(), self.height) {
                return Nav::Stay;
            }
            match key.code {
                KeyCode::Char(' ') => {
                    if let Some(x) = r.rows.get_mut(r.nav.cursor) {
                        x.checked = !x.checked;
                    }
                    r.nav.cursor = (r.nav.cursor + 1).min(r.rows.len().saturating_sub(1));
                }
                KeyCode::Char('a') => {
                    let all = r.rows.iter().all(|x| x.checked);
                    r.rows.iter_mut().for_each(|x| x.checked = !all);
                }
                KeyCode::Char('o') => {
                    if let Some(p) = r
                        .rows
                        .get(r.nav.cursor)
                        .and_then(|x| x.item.path().map(std::path::Path::to_path_buf))
                    {
                        let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('x') | KeyCode::Enter | KeyCode::Delete => {
                    self.start_delete()
                }
                KeyCode::Esc
                | KeyCode::Char('q')
                | KeyCode::Left
                | KeyCode::Char('h')
                | KeyCode::Backspace => self.review = None,
                _ => {}
            }
            return Nav::Stay;
        }

        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                    self.refilter();
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                    self.refilter();
                }
                KeyCode::Char(c) => {
                    self.filter.push(c);
                    self.refilter();
                }
                // Letters are typed into the filter, so only arrows move.
                KeyCode::Up | KeyCode::Down => {
                    self.nav.handle(key, self.visible.len(), self.height);
                }
                _ => {}
            }
            return Nav::Stay;
        }

        if self.nav.handle(key, self.visible.len(), self.height) {
            return Nav::Stay;
        }
        match key.code {
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open_review(),
            KeyCode::Char('s') => {
                self.by_size = !self.by_size;
                // The apps are listed by name, so their indices in order are name order again.
                if !self.by_size {
                    self.visible.sort();
                }
                self.refilter();
            }
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.refilter();
            }
            KeyCode::Esc | KeyCode::Char('q') => return Nav::Home,
            _ => {}
        }
        Nav::Stay
    }

    pub fn draw(&mut self, f: &mut Frame, tick: u64) {
        let [top, bar, body, detail, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(5),
            // A review says two things about the item, a line more than the list says about the
            // app.
            Constraint::Length(if self.review.is_some() { 4 } else { 3 }),
            Constraint::Length(1),
        ])
        .areas(f.area());
        let measuring = self.apps.iter().filter(|a| a.size.is_none()).count();
        let mut right = vec![Span::styled(
            format!("{} apps", self.apps.len()),
            Style::new().fg(DIM),
        )];
        if measuring > 0 {
            right.push(Span::styled(
                format!("  {} measuring {measuring}", spinner(tick)),
                Style::new().fg(ACCENT),
            ));
        }
        let title = match &self.review {
            Some(r) => format!("Uninstall › {}", self.apps[r.app_idx].app.name),
            None => "Uninstall".into(),
        };
        header(f, top, &title, Line::from(right));

        if self.review.is_some() {
            self.draw_review(f, bar, body, detail);
        } else {
            self.draw_list(f, bar, body, detail, tick);
        }

        if let Some((msg, color)) = &self.status {
            f.render_widget(
                Line::styled(format!(" {msg}"), Style::new().fg(*color).bold()),
                foot,
            );
        } else if self.review.is_some() {
            footer(
                f,
                foot,
                &[
                    ("↑↓", "move"),
                    ("space", "toggle"),
                    ("a", "all/none"),
                    ("o", "Finder"),
                    ("d/enter", "remove selected"),
                    ("esc/←", "back to list"),
                ],
            );
        } else if self.filtering {
            footer(
                f,
                foot,
                &[("type", "filter"), ("enter", "done"), ("esc", "clear")],
            );
        } else {
            footer(
                f,
                foot,
                &[
                    ("↑↓", "move"),
                    ("/", "filter"),
                    ("enter", "review"),
                    ("s", "sort"),
                    ("q", "back"),
                ],
            );
        }
        if let Some(d) = &self.deleter {
            d.draw(f, tick);
        }
    }

    fn draw_list(&mut self, f: &mut Frame, bar: Rect, body: Rect, detail: Rect, tick: u64) {
        let filter_line = if self.filtering || !self.filter.is_empty() {
            Line::from(vec![
                Span::styled(" / ", Style::new().fg(ACCENT).bold()),
                Span::raw(self.filter.clone()),
                Span::styled(
                    if self.filtering { "▏" } else { "" },
                    Style::new().fg(ACCENT),
                ),
                Span::styled(
                    format!(
                        "   {}",
                        position(&self.nav, self.visible.len(), body.height as usize)
                    ),
                    Style::new().fg(DIM),
                ),
            ])
        } else {
            Line::styled(
                format!(
                    "   {}sorted by {}",
                    match position(&self.nav, self.visible.len(), body.height as usize) {
                        p if p.is_empty() => p,
                        p => format!("{p}  · "),
                    },
                    if self.by_size { "size" } else { "name" }
                ),
                Style::new().fg(DIM),
            )
        };
        f.render_widget(filter_line, bar);
        self.height = body.height as usize;
        let w = body.width as usize;
        let name_w = (w.saturating_sub(14) * 40 / 100).max(16);
        let range = self.nav.window(self.visible.len(), body.height as usize);
        for (line_no, vi) in range.enumerate() {
            let a = &self.apps[self.visible[vi]];
            let sel = vi == self.nav.cursor;
            let size = match a.size {
                Some(s) => size_span(s, 10),
                None => Span::styled(
                    pad_left(spinner(tick + vi as u64), 10),
                    Style::new().fg(ACCENT),
                ),
            };
            let bundle_file = a
                .app
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let brew = if self.casks.contains_key(&bundle_file) {
                " brew"
            } else {
                ""
            };
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    pad(&a.app.name, name_w),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
                size,
                Span::styled(
                    pad(
                        &format!("  {}{brew}", a.app.bundle_id),
                        w.saturating_sub(name_w + 12),
                    ),
                    Style::new().fg(DIM),
                ),
            ]);
            let style = if sel {
                Style::new().bg(Color::Rgb(40, 44, 60))
            } else {
                Style::new()
            };
            f.render_widget(
                line.style(style),
                Rect {
                    y: body.y.saturating_add(super::cells(line_no)),
                    height: 1,
                    ..body
                },
            );
        }
        let block = Block::new()
            .borders(Borders::TOP)
            .border_style(Style::new().fg(DIM));
        let lines = match self.visible.get(self.nav.cursor) {
            Some(&i) => {
                let app = &self.apps[i].app;
                vec![Line::from(vec![
                    Span::styled(tilde(&app.path), Style::new().bold()),
                    Span::styled(format!("  {}", app.bundle_id), Style::new().fg(DIM)),
                ])]
            }
            None => vec![Line::styled("No apps match.", Style::new().fg(DIM))],
        };
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
            detail,
        );
    }

    fn draw_review(&mut self, f: &mut Frame, bar: Rect, body: Rect, detail: Rect) {
        let height = body.height as usize;
        self.height = height;
        let Some(r) = self.review.as_mut() else {
            return;
        };
        let total: u64 = r.rows.iter().map(|x| x.item.size).sum();
        let chosen: u64 = r
            .rows
            .iter()
            .filter(|x| x.checked)
            .map(|x| x.item.size)
            .sum();
        let mut spans = vec![
            Span::styled(
                format!("  {} items · {} total · ", r.rows.len(), fmt_size(total)),
                Style::new().fg(DIM),
            ),
            Span::styled(
                format!("{} selected", fmt_size(chosen)),
                Style::new().fg(Color::Magenta).bold(),
            ),
        ];
        if r.app_running {
            spans.push(Span::styled(
                "   ⚠ app is running — quit it first",
                Style::new().fg(Color::Yellow).bold(),
            ));
        }
        f.render_widget(Line::from(spans), bar);
        let w = body.width as usize;
        let label_w = w.saturating_sub(6 + 8 + 10 + 26).max(20);
        let range = r.nav.window(r.rows.len(), height);
        for (line_no, i) in range.enumerate() {
            let x = &r.rows[i];
            let line = Line::from(vec![
                Span::raw(format!("  {} ", if x.checked { "[x]" } else { "[ ]" })),
                Span::raw(pad(&x.item.label, label_w)),
                Span::styled(format!("{} ", pad(&x.why, 25)), Style::new().fg(DIM)),
                safety_span(x.item.safety, 8),
                if x.sized {
                    size_span(x.item.size, 10)
                } else {
                    Span::styled(pad_left("…", 10), Style::new().fg(DIM))
                },
            ]);
            let style = if i == r.nav.cursor {
                Style::new().bg(Color::Rgb(40, 44, 60))
            } else {
                Style::new()
            };
            f.render_widget(
                line.style(style),
                Rect {
                    y: body.y.saturating_add(super::cells(line_no)),
                    height: 1,
                    ..body
                },
            );
        }
        let block = Block::new()
            .borders(Borders::TOP)
            .border_style(Style::new().fg(DIM));
        let lines = r
            .rows
            .get(r.nav.cursor)
            .map(|x| {
                vec![
                    Line::styled(x.item.action.describe(), Style::new().bold()),
                    Line::styled(
                        if x.item.safety == Safety::Safe {
                            "Belongs to this app.".to_string()
                        } else {
                            "May contain settings you want to keep.".to_string()
                        },
                        Style::new().fg(DIM),
                    ),
                ]
            })
            .unwrap_or_default();
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
            detail,
        );
    }
}

fn is_running(app: &App) -> bool {
    let pattern = format!("{}/Contents/MacOS/", app.path.display());
    run("pgrep", &["-f", &pattern], Duration::from_secs(5)).is_some_and(|o| o.ok)
}

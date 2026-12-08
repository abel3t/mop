use super::{FindingsView, Level, Row};
use crate::model::Finding;
use crate::tui::{ACCENT, DIM, footer, header, plural, position, safety_span, size_span, spinner};
use crate::util::{fmt_age, fmt_size, pad, pad_left};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

impl FindingsView {
    pub fn draw(&mut self, f: &mut Frame, tick: u64) {
        let [top, body, detail, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(6),
            Constraint::Length(1),
        ])
        .areas(f.area());

        let (sel, nsel) = self.selected();
        let mut right = vec![
            Span::styled(fmt_size(self.total_found()), Style::new().bold()),
            Span::styled(" found · ", Style::new().fg(DIM)),
            Span::styled(fmt_size(sel), Style::new().fg(Color::Magenta).bold()),
            Span::styled(
                if nsel == 0 {
                    " selected".to_string()
                } else {
                    format!(" selected ({nsel})")
                },
                Style::new().fg(DIM),
            ),
        ];
        if self.freed > 0 {
            right.push(Span::styled(
                format!(" · freed {}", fmt_size(self.freed)),
                Style::new().fg(Color::Green),
            ));
        }
        if self.scanning {
            right.push(Span::styled(
                if self.total == 0 {
                    format!("  {} looking through your home folder", spinner(tick))
                } else {
                    format!("  {} scanning {}/{}", spinner(tick), self.done, self.total)
                },
                Style::new().fg(ACCENT),
            ));
        }
        let right = Line::from(right);
        // " mop " and spaces around the title.
        let room = (top.width as usize).saturating_sub(right.width() + 9);
        header(f, top, &self.breadcrumb_fitting(room), right);

        let list = Rect {
            y: body.y + 1,
            height: body.height.saturating_sub(1),
            ..body
        };
        self.height = list.height as usize;
        self.draw_rows(f, body, list);
        self.draw_detail(f, detail);

        if let Some((msg, color)) = &self.status {
            f.render_widget(
                Line::styled(format!(" {msg}"), Style::new().fg(*color).bold()),
                foot,
            );
        } else {
            // Picking happens only among items on screen.
            let keys: &[(&str, &str)] = match self.level {
                Level::Items(..) => &[
                    ("↑↓←→", "move"),
                    ("space", "select"),
                    ("s", "safe ones"),
                    ("d", "delete"),
                    ("q", "home"),
                ],
                _ => &[("↑↓←→", "move"), ("d", "delete"), ("q", "home")],
            };
            footer(f, foot, keys);
        }
        if let Some((d, _)) = &self.deleter {
            d.draw(f, tick);
        }
    }

    fn draw_rows(&mut self, f: &mut Frame, body: Rect, list: Rect) {
        let w = body.width as usize;
        // Two spare at the right edge.
        let fixed = 22 + 8 + 10 + 10 + 2;
        let label_w = w.saturating_sub(fixed).max(20);
        f.render_widget(
            Line::styled(
                format!(
                    "{}{}{}{}{}",
                    pad(
                        &format!(
                            "  {}",
                            position(&self.nav, self.rows.len(), list.height as usize)
                        ),
                        label_w
                    ),
                    pad(
                        if matches!(self.level, Level::Findings(_)) {
                            "from"
                        } else {
                            ""
                        },
                        22
                    ),
                    pad(
                        if matches!(self.level, Level::Groups) {
                            ""
                        } else {
                            "safety"
                        },
                        8
                    ),
                    pad_left(
                        if matches!(self.level, Level::Items(..)) {
                            "age"
                        } else {
                            ""
                        },
                        10
                    ),
                    pad_left("size", 10)
                ),
                Style::new().fg(DIM),
            ),
            Rect { height: 1, ..body },
        );
        if self.rows.is_empty() {
            let msg = if self.scanning {
                "Scanning…"
            } else {
                "Nothing to delete. 🎉"
            };
            f.render_widget(Paragraph::new(format!("  {msg}")).fg(DIM), list);
            return;
        }
        let range = self.nav.window(self.rows.len(), list.height as usize);
        for (line_no, idx) in range.enumerate() {
            let row = self.rows[idx];
            let sel = idx == self.nav.cursor;
            let line = match row {
                Row::Group(g) => {
                    let g = &self.groups[g];
                    let n: usize = g.findings.iter().map(|f| f.checked.len()).sum();
                    let chosen = crate::model::distinct_size(
                        g.findings
                            .iter()
                            .flat_map(|f| f.f.items.iter().zip(&f.checked))
                            .filter(|(_, c)| **c)
                            .map(|(i, _)| i),
                    );
                    Line::from(vec![
                        Span::raw(pad(&format!("▸ {}", g.name), label_w)),
                        Span::styled(
                            pad(
                                &if chosen > 0 {
                                    format!("{} selected", fmt_size(chosen))
                                } else {
                                    String::new()
                                },
                                30,
                            ),
                            Style::new().fg(Color::Magenta),
                        ),
                        Span::styled(pad_left(&plural(n, "item"), 10), Style::new().fg(DIM)),
                        size_span(g.size(), 10),
                    ])
                }
                Row::Finding(g, fi) => {
                    let fs = &self.groups[g].findings[fi];
                    let on = fs.checked.iter().filter(|c| **c).count();
                    let head = match on {
                        0 => format!("▸ {}", fs.f.name),
                        _ => format!("▸ {} ({on} selected)", fs.f.name),
                    };
                    // A project's row names the folders it offers, so it never reads as the project
                    // itself.
                    let what = if is_project(&fs.f) {
                        let names: Vec<&str> =
                            fs.f.items.iter().map(|i| i.label.as_str()).collect();
                        format!("  {}", names.join(" · "))
                    } else {
                        String::new()
                    };
                    let head_w = unicode_width::UnicodeWidthStr::width(head.as_str());
                    Line::from(vec![
                        Span::raw(pad(&head, head_w.min(label_w))),
                        Span::styled(
                            pad(&what, label_w.saturating_sub(head_w)),
                            Style::new().fg(DIM),
                        ),
                        Span::styled(format!("{} ", pad(&fs.f.app, 21)), Style::new().fg(DIM)),
                        safety_span(fs.f.safety, 8),
                        Span::styled(
                            pad_left(&plural(fs.f.items.len(), "item"), 10),
                            Style::new().fg(DIM),
                        ),
                        size_span(fs.f.size(), 10),
                    ])
                }
                Row::Item(g, fi, ii) => {
                    let fs = &self.groups[g].findings[fi];
                    let it = &fs.f.items[ii];
                    let cb = if fs.checked[ii] { "[x]" } else { "[ ]" };
                    Line::from(vec![
                        Span::raw(pad(&format!("  {cb} {}", it.label), label_w + 22)),
                        safety_span(it.safety, 8),
                        Span::styled(pad_left(&fmt_age(it.modified), 10), Style::new().fg(DIM)),
                        size_span(it.size, 10),
                    ])
                }
            };
            let style = if sel {
                Style::new()
                    .bg(Color::Rgb(40, 44, 60))
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            f.render_widget(
                line.style(style),
                Rect {
                    y: list.y.saturating_add(crate::tui::cells(line_no)),
                    height: 1,
                    ..list
                },
            );
        }
    }

    fn draw_detail(&self, f: &mut Frame, area: Rect) {
        let block = Block::new()
            .borders(Borders::TOP)
            .border_style(Style::new().fg(DIM));
        let mut lines = Vec::new();
        match self.rows.get(self.nav.cursor) {
            Some(Row::Group(g)) => {
                let g = &self.groups[*g];
                lines.push(Line::from(Span::styled(
                    g.name.clone(),
                    Style::new().bold(),
                )));
                let n = g.findings.len();
                lines.push(Line::styled(
                    format!(
                        "{n} {} · → to see {}",
                        if n == 1 { "kind" } else { "kinds" },
                        if n == 1 { "it" } else { "them" }
                    ),
                    Style::new().fg(DIM),
                ));
            }
            Some(Row::Finding(g, fi)) => {
                let fs = &self.groups[*g].findings[*fi];
                let mut about = vec![Span::styled(fs.f.name.clone(), Style::new().bold())];
                if !fs.f.app.is_empty() {
                    about.push(Span::styled(
                        format!(" · {}", fs.f.app),
                        Style::new().fg(DIM),
                    ));
                }
                about.push(Span::styled(
                    format!("   mop list {}", fs.f.rule_id),
                    Style::new().fg(DIM),
                ));
                lines.push(Line::from(about));
                lines.push(Line::raw(fs.f.note.clone()));
            }
            Some(Row::Item(g, fi, ii)) => {
                let fs = &self.groups[*g].findings[*fi];
                let it = &fs.f.items[*ii];
                lines.push(Line::from(vec![
                    Span::styled(it.label.clone(), Style::new().bold()),
                    Span::styled(
                        format!("  {}", fmt_size(it.size)),
                        Style::new().fg(Color::Magenta),
                    ),
                ]));
                if !it.detail.is_empty() {
                    lines.push(Line::raw(it.detail.clone()));
                }
                lines.push(Line::styled(it.action.describe(), Style::new().fg(DIM)));
                lines.push(Line::styled(fs.f.note.clone(), Style::new().fg(DIM)));
            }
            None => {}
        }
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
            area,
        );
    }
}

/// Build output of one project (its rule is made per project).
fn is_project(f: &Finding) -> bool {
    f.rule_id.starts_with("build:")
}

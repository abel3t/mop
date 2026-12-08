use super::{ACCENT, DIM, Start, footer};
use crate::util::{fmt_size, home};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub enum Choice {
    None,
    Quit,
    Open(Start),
}

#[derive(Default)]
pub struct HomeView {
    cursor: usize,
}

const ENTRIES: &[(&str, &str, &str)] = &[
    ("1", "Scan", "Free up disk space"),
    ("2", "Uninstall", "Remove apps and their leftovers"),
];

impl HomeView {
    pub fn on_key(&mut self, key: KeyEvent) -> Choice {
        let pick = |i: usize| match i {
            0 => Choice::Open(Start::Scan),
            _ => Choice::Open(Start::Uninstall),
        };
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.cursor = (self.cursor + ENTRIES.len() - 1) % ENTRIES.len()
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.cursor = (self.cursor + 1) % ENTRIES.len()
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => return pick(self.cursor),
            KeyCode::Char(c @ '1'..='2') => return pick(c as usize - '1' as usize),
            KeyCode::Char('q') | KeyCode::Esc => return Choice::Quit,
            _ => {}
        }
        Choice::None
    }

    pub fn draw(&self, f: &mut Frame) {
        let banner = banner(f.area().width);
        let [_, top, _, body, _, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(super::cells(banner.len())),
            Constraint::Length(1),
            Constraint::Length(super::cells(ENTRIES.len())),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(f.area());
        f.render_widget(Paragraph::new(banner), top);

        let lines: Vec<Line> = ENTRIES
            .iter()
            .enumerate()
            .map(|(i, (k, name, desc))| {
                let sel = i == self.cursor;
                let marker = if sel { "▶ " } else { "  " };
                let name_style = if sel {
                    Style::new().fg(ACCENT).bold()
                } else {
                    Style::new().bold()
                };
                Line::from(vec![
                    Span::styled(format!(" {marker}"), Style::new().fg(ACCENT)),
                    Span::styled(format!("{k}  "), Style::new().fg(DIM)),
                    Span::styled(format!("{name:<11}"), name_style),
                    Span::styled(
                        desc.to_string(),
                        Style::new().fg(if sel { Color::White } else { DIM }),
                    ),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), body);
        footer(
            f,
            foot,
            &[("↑↓", "move"), ("enter / 1-2", "open"), ("q", "quit")],
        );
    }
}

const LOGO: [&str; 5] = [
    r" _ __ ___   ___  _ __  ",
    r"| '_ ` _ \ / _ \| '_ \ ",
    r"| | | | | | (_) | |_) |",
    r"|_| |_| |_|\___/| .__/ ",
    r"                |_|    ",
];

fn banner(width: u16) -> Vec<Line<'static>> {
    let disk = crate::util::disk_space(home())
        .map(|(free, total)| format!(" · {} free of {}", fmt_size(free), fmt_size(total)))
        .unwrap_or_default();
    let version = format!("v{}{disk}", env!("CARGO_PKG_VERSION"));
    let beside: [Vec<Span<'static>>; 5] = [
        vec![],
        vec![Span::styled(
            env!("CARGO_PKG_REPOSITORY"),
            Style::new().fg(ACCENT).bold(),
        )],
        vec![Span::raw("Find what fills your Mac. You pick what goes.")],
        vec![Span::styled(version.clone(), Style::new().fg(DIM))],
        vec![],
    ];
    // The logo with its margins, then the longest line beside it: the repository or the tagline (45
    // columns, and one spare).
    let logo_width = LOGO[0].len() + 3;
    let text_width = env!("CARGO_PKG_REPOSITORY").len().max(46);
    if (width as usize) < logo_width + text_width {
        return vec![Line::from(vec![
            Span::styled(" mop ", Style::new().fg(ACCENT).bold()),
            Span::styled(version, Style::new().fg(DIM)),
        ])];
    }
    LOGO.iter()
        .zip(beside)
        .map(|(l, b)| {
            let mut spans = vec![Span::styled(format!(" {l}  "), Style::new().fg(ACCENT))];
            spans.extend(b);
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn render(w: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, 14)).unwrap();
        term.draw(|f| HomeView::default().draw(f)).unwrap();
        let buf = term.backend().buffer();
        buf.content
            .chunks(w as usize)
            .map(|r| {
                r.iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_banner_shows_where_mop_lives_and_its_version() {
        let wide = render(90);
        println!("{wide}");
        assert!(wide.contains(env!("CARGO_PKG_REPOSITORY")));
        assert!(wide.contains(&format!("v{}", env!("CARGO_PKG_VERSION"))));
        assert!(wide.contains("1  Scan"));
        // Too narrow for the logo.
        let narrow = render(50);
        println!("{narrow}");
        assert!(narrow.contains(" mop v"));
        assert!(!narrow.contains("|_|"));
        assert!(narrow.contains("2  Uninstall"));
    }
}

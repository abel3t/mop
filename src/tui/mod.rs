mod findings;
mod home;
#[cfg(test)]
mod tests;
mod uninstall;

use crate::delete::{self, Report};
use crate::model::{Item, Safety};
use crate::util::{fmt_size, pad, pad_left, tilde};
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

pub enum Start {
    Home,
    Scan,
    Uninstall,
}

pub enum Nav {
    Stay,
    Home,
    Quit,
}

enum Screen {
    Home(home::HomeView),
    Scan(Box<findings::FindingsView>),
    Uninstall(Box<uninstall::UninstallView>),
}

/// ratatui's panic hook gives the terminal back, right for a panic on this thread (mop is ending)
/// but not on a worker's: the screen would keep drawing over a restored terminal. A worker's panic
/// is left to the screen that waits on it, which reports the stop.
fn keep_screen_on_worker_panic() {
    let restore_and_report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            restore_and_report(info);
        }
    }));
}

pub fn run(start: Start) -> std::io::Result<()> {
    let mut screen = open(start);
    let mut terminal = ratatui::init();
    keep_screen_on_worker_panic();
    let mut tick: u64 = 0;
    let result = loop {
        match &mut screen {
            Screen::Home(_) => {}
            Screen::Scan(v) => v.update(),
            Screen::Uninstall(v) => v.update(),
        }
        if let Err(e) = terminal.draw(|f| match &mut screen {
            Screen::Home(v) => v.draw(f),
            Screen::Scan(v) => v.draw(f, tick),
            Screen::Uninstall(v) => v.draw(f, tick),
        }) {
            break Err(e);
        }
        tick = tick.wrapping_add(1);
        // Wake without a key too: spinners turn and workers' results show.
        match event::poll(Duration::from_millis(80)) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => break Err(e),
        }
        let key = match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => k,
            Ok(_) => continue,
            Err(e) => break Err(e),
        };
        // Ctrl-C quits, except mid-delete: stopping there would leave a folder half gone, a brew
        // uninstall running and the history log short.
        if key.code == KeyCode::Char('c')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && DELETING.load(Ordering::SeqCst) == 0
        {
            break Ok(());
        }
        let nav = match &mut screen {
            Screen::Home(v) => match v.on_key(key) {
                home::Choice::None => Nav::Stay,
                home::Choice::Quit => Nav::Quit,
                home::Choice::Open(s) => {
                    screen = open(s);
                    Nav::Stay
                }
            },
            Screen::Scan(v) => v.on_key(key),
            Screen::Uninstall(v) => v.on_key(key),
        };
        match nav {
            Nav::Stay => {}
            Nav::Home => screen = Screen::Home(home::HomeView::default()),
            Nav::Quit => break Ok(()),
        }
    };
    ratatui::restore();
    result
}

fn open(start: Start) -> Screen {
    match start {
        Start::Home => Screen::Home(home::HomeView::default()),
        Start::Scan => Screen::Scan(Box::new(findings::FindingsView::new())),
        Start::Uninstall => Screen::Uninstall(Box::new(uninstall::UninstallView::new())),
    }
}

pub const ACCENT: Color = Color::Cyan;
pub const DIM: Color = Color::DarkGray;
const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn spinner(tick: u64) -> &'static str {
    SPINNER[usize::try_from(tick % SPINNER.len() as u64).unwrap_or(0)]
}

pub fn safety_color(s: Safety) -> Color {
    match s {
        Safety::Safe => Color::Green,
        Safety::Caution => Color::Yellow,
        Safety::Risky => Color::Red,
    }
}

pub fn safety_span(s: Safety, width: usize) -> Span<'static> {
    Span::styled(pad(s.label(), width), Style::new().fg(safety_color(s)))
}

pub fn size_span(bytes: u64, width: usize) -> Span<'static> {
    let style = if bytes >= 1_000_000_000 {
        Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD)
    } else if bytes >= 100_000_000 {
        Style::new().fg(Color::White)
    } else {
        Style::new().fg(DIM)
    };
    Span::styled(pad_left(&fmt_size(bytes), width), style)
}

pub fn header(f: &mut Frame, area: Rect, title: &str, right: Line) {
    let [l, r] = Layout::horizontal([
        Constraint::Min(10),
        Constraint::Length(cells(right.width()).saturating_add(1)),
    ])
    .areas(area);
    f.render_widget(
        Line::from(vec![
            Span::styled(" mop ", Style::new().bg(ACCENT).fg(Color::Black).bold()),
            Span::raw(" "),
            Span::styled(title.to_string(), Style::new().bold()),
        ]),
        l,
    );
    f.render_widget(right.right_aligned(), r);
}

pub fn footer(f: &mut Frame, area: Rect, keys: &[(&str, &str)]) {
    let mut spans = vec![Span::raw(" ")];
    for (k, d) in keys {
        spans.push(Span::styled(k.to_string(), Style::new().fg(ACCENT).bold()));
        spans.push(Span::styled(format!(" {d}   "), Style::new().fg(DIM)));
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)).wrap(Wrap { trim: true }),
        area,
    );
}

fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

pub fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

/// Up/down wrap around, so you can always get back to the top.
#[derive(Default, Clone)]
pub struct ListNav {
    pub cursor: usize,
    pub offset: usize,
}

impl ListNav {
    pub fn clamp(&mut self, len: usize) {
        if len == 0 {
            self.cursor = 0;
            self.offset = 0;
        } else if self.cursor >= len {
            self.cursor = len - 1;
        }
    }

    /// `u` and `d` page only with Ctrl: a bare `d` is delete.
    pub fn handle(&mut self, key: KeyEvent, len: usize, page: usize) -> bool {
        if len == 0 {
            return false;
        }
        let page = page.max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.cursor = if self.cursor == 0 {
                    len - 1
                } else {
                    self.cursor - 1
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1) % len,
            KeyCode::PageUp | KeyCode::Char('u')
                if key.code == KeyCode::PageUp || key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.cursor = self.cursor.saturating_sub(page)
            }
            KeyCode::PageDown | KeyCode::Char('d')
                if key.code == KeyCode::PageDown
                    || key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.cursor = (self.cursor + page).min(len - 1)
            }
            KeyCode::Home | KeyCode::Char('g') => self.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => self.cursor = len - 1,
            _ => return false,
        }
        true
    }

    pub fn window(&mut self, len: usize, height: usize) -> std::ops::Range<usize> {
        self.clamp(len);
        let height = height.max(1);
        if self.cursor < self.offset {
            self.offset = self.cursor;
        }
        if self.cursor >= self.offset + height {
            self.offset = self.cursor + 1 - height;
        }
        self.offset = self.offset.min(len.saturating_sub(height));
        self.offset..(self.offset + height).min(len)
    }
}

/// "12/80" when the list is longer than the `shown` rows; nothing when it all fits.
pub fn position(nav: &ListNav, len: usize, shown: usize) -> String {
    if len <= shown {
        String::new()
    } else {
        format!("{}/{}", nav.cursor + 1, len)
    }
}

enum ExecMsg {
    Progress(usize, usize, String),
    Done(Report),
}

enum DState {
    Confirm,
    Running {
        rx: Receiver<ExecMsg>,
        i: usize,
        n: usize,
        label: String,
    },
    Done(Report),
}

pub enum DeleterOut {
    Pending,
    Cancelled,
    Finished(Report),
}

/// Deletions running now. Ctrl-C does not quit while any is: the key goes to the screen, which
/// ignores it.
static DELETING: AtomicUsize = AtomicUsize::new(0);

/// One deletion counted in `DELETING`. Counted down when dropped, so a deleting thread that panics
/// still lets Ctrl-C quit again.
struct Deleting;

impl Deleting {
    fn start() -> Self {
        DELETING.fetch_add(1, Ordering::SeqCst);
        Deleting
    }
}

impl Drop for Deleting {
    fn drop(&mut self) {
        DELETING.fetch_sub(1, Ordering::SeqCst);
    }
}

fn stopped(items: &[Item]) -> Report {
    let why = format!(
        "mop stopped while deleting: what was deleted is in {}",
        tilde(&delete::log_path())
    );
    Report {
        failures: items
            .iter()
            .enumerate()
            .map(|(index, it)| delete::Failure {
                index,
                label: it.label.clone(),
                error: why.clone(),
            })
            .collect(),
        ..Report::default()
    }
}

/// Confirm → run → report, as a modal over any screen.
pub struct Deleter {
    items: Vec<Item>,
    state: DState,
    warning: Option<String>,
}

impl Deleter {
    pub fn new(items: Vec<Item>, warning: Option<String>) -> Self {
        Deleter {
            items,
            state: DState::Confirm,
            warning,
        }
    }

    pub fn update(&mut self) {
        if let DState::Running { rx, i, n, label } = &mut self.state {
            loop {
                match rx.try_recv() {
                    Ok(ExecMsg::Progress(a, b, l)) => {
                        *i = a;
                        *n = b;
                        *label = l;
                    }
                    Ok(ExecMsg::Done(r)) => {
                        self.state = DState::Done(r);
                        return;
                    }
                    Err(TryRecvError::Empty) => return,
                    // The deleting thread stopped without a report: nothing is known to be done, so
                    // every item stays, marked.
                    Err(TryRecvError::Disconnected) => {
                        self.state = DState::Done(stopped(&self.items));
                        return;
                    }
                }
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> DeleterOut {
        match &mut self.state {
            DState::Confirm => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    let (tx, rx) = mpsc::channel();
                    let items = self.items.clone();
                    let busy = Deleting::start();
                    std::thread::spawn(move || {
                        let _busy = busy;
                        let ptx = tx.clone();
                        let report = delete::execute(&items, &move |i, n, l| {
                            let _ = ptx.send(ExecMsg::Progress(i, n, l.to_string()));
                        });
                        let _ = tx.send(ExecMsg::Done(report));
                    });
                    self.state = DState::Running {
                        rx,
                        i: 0,
                        n: self.items.len(),
                        label: String::new(),
                    };
                    DeleterOut::Pending
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    DeleterOut::Cancelled
                }
                _ => DeleterOut::Pending,
            },
            DState::Running { .. } => DeleterOut::Pending,
            DState::Done(_) => match std::mem::replace(&mut self.state, DState::Confirm) {
                DState::Done(r) => DeleterOut::Finished(r),
                DState::Confirm | DState::Running { .. } => unreachable!("matched Done above"),
            },
        }
    }

    pub fn draw(&self, f: &mut Frame, tick: u64) {
        let area = f.area();
        // Border and padding on both sides.
        let frame = 4;
        let room = area.width.saturating_sub(2 + frame) as usize;
        let mut lines: Vec<Line> = Vec::new();
        let (title, color) = match &self.state {
            DState::Confirm => {
                let total = crate::model::distinct_size(&self.items);
                let risky = self
                    .items
                    .iter()
                    .filter(|i| i.safety == Safety::Risky)
                    .count();
                let label_w = self
                    .items
                    .iter()
                    .take(12)
                    .map(|i| unicode_width::UnicodeWidthStr::width(i.label.as_str()))
                    .max()
                    .unwrap_or(0)
                    .min(room.saturating_sub(2 + 2 + 9));
                for it in self.items.iter().take(12) {
                    lines.push(Line::from(vec![
                        Span::styled("• ", Style::new().fg(safety_color(it.safety))),
                        Span::raw(pad(&it.label, label_w)),
                        Span::raw("  "),
                        size_span(it.size, 9),
                    ]));
                }
                if self.items.len() > 12 {
                    lines.push(Line::styled(
                        format!("  … and {} more", self.items.len() - 12),
                        Style::new().fg(DIM),
                    ));
                }
                lines.push(Line::default());
                if risky > 0 {
                    lines.push(Line::styled(
                        format!("⚠ {} may hold your data", plural(risky, "risky item")),
                        Style::new().fg(Color::Red).bold(),
                    ));
                }
                if let Some(w) = &self.warning {
                    lines.push(Line::styled(
                        format!("⚠ {w}"),
                        Style::new().fg(Color::Yellow).bold(),
                    ));
                }
                lines.push(Line::styled(
                    format!("Cannot be undone · log: {}", tilde(&delete::log_path())),
                    Style::new().fg(DIM),
                ));
                lines.push(Line::default());
                lines.push(Line::from(vec![
                    Span::styled(" y ", Style::new().bg(Color::Red).fg(Color::White).bold()),
                    Span::raw(" delete   "),
                    Span::styled(" n ", Style::new().bg(DIM).fg(Color::White).bold()),
                    Span::raw(" cancel"),
                ]));
                let n = plural(self.items.len(), "item");
                (format!("Delete {n} · {}?", fmt_size(total)), Color::Red)
            }
            DState::Running { i, n, label, .. } => {
                lines.push(Line::from(format!(
                    "{} Deleting {}/{}",
                    spinner(tick),
                    (i + 1).min(*n),
                    n
                )));
                lines.push(Line::styled(
                    crate::util::truncate(label, room),
                    Style::new().fg(DIM),
                ));
                lines.push(Line::styled(
                    "Ctrl-C waits until this finishes.",
                    Style::new().fg(DIM),
                ));
                ("Deleting".to_string(), ACCENT)
            }
            DState::Done(r) => {
                lines.push(Line::from(vec![
                    Span::raw("Freed "),
                    Span::styled(fmt_size(r.freed), Style::new().fg(Color::Green).bold()),
                    Span::raw(format!(" · {} done", r.done)),
                    if r.failures.is_empty() {
                        Span::raw("")
                    } else {
                        Span::styled(
                            format!(" · {} failed", r.failures.len()),
                            Style::new().fg(Color::Red),
                        )
                    },
                ]));
                for delete::Failure {
                    label, error: err, ..
                } in r.failures.iter().take(8)
                {
                    lines.push(Line::default());
                    lines.push(Line::styled(
                        format!("✗ {label}"),
                        Style::new().fg(Color::Red),
                    ));
                    lines.push(Line::styled(format!("  {err}"), Style::new().fg(DIM)));
                }
                lines.push(Line::default());
                lines.push(Line::styled("Press any key", Style::new().fg(DIM)));
                ("Done".to_string(), Color::Green)
            }
        };
        let widest = lines
            .iter()
            .map(Line::width)
            .chain([title.chars().count() + 4])
            .max()
            .unwrap_or(0);
        let w = cells(widest.clamp(40, room) + usize::from(frame));
        let wrapped: usize = lines
            .iter()
            .map(|l| {
                l.width()
                    .max(1)
                    .div_ceil(w.saturating_sub(frame).max(1) as usize)
            })
            .sum();
        let rect = centered(area, w, cells(wrapped).saturating_add(2).max(5));
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(color))
                    .padding(Padding::horizontal(1))
                    .title(Span::styled(
                        format!(" {title} "),
                        Style::new().fg(color).bold(),
                    )),
            ),
            rect,
        );
    }
}

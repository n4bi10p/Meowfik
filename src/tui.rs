use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use meowfik::{Command, Run, State, Store};
use ratatui::{
    prelude::*,
    widgets::{Block, Padding, Paragraph, Wrap},
};
use std::time::Duration;
use uuid::Uuid;

const BG: Color = Color::Rgb(20, 21, 27);
const PANEL: Color = Color::Rgb(31, 33, 42);
const INK: Color = Color::Rgb(235, 235, 242);
const DIM: Color = Color::Rgb(157, 161, 180);
const MINT: Color = Color::Rgb(115, 226, 191);
const LILAC: Color = Color::Rgb(191, 170, 255);
const AMBER: Color = Color::Rgb(255, 201, 121);
const RED: Color = Color::Rgb(255, 147, 157);

fn status(s: State) -> (&'static str, Color) {
    match s {
        State::Pending => ("Approval needed", AMBER),
        State::Queued => ("Approved · queued", LILAC),
        State::Applied => ("Checking receipt", LILAC),
        State::Completed => ("Applied to fixture", MINT),
        State::Denied => ("Denied", RED),
        State::Cancelled => ("Cancelled", DIM),
        State::Expired => ("Approval expired", AMBER),
    }
}
fn fits(r: Rect) -> bool {
    r.width >= 54 && r.height >= 20
}

fn draw(frame: &mut Frame, run: &Run, now: u64, sidebar: bool, notice: &str) {
    let area = frame.area();
    frame.render_widget(Block::default().bg(BG), area);
    if !fits(area) {
        frame.render_widget(
            Paragraph::new("Resize to 54 × 20 to review. [q] quit")
                .fg(AMBER)
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    let outer = area.inner(Margin::new(2, 1));
    let [header, _, body, _, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(14),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(outer);
    let [title, mode] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(14)]).areas(header);
    frame.render_widget(
        Line::from(vec![
            "=^..^= ".fg(MINT),
            "meowfik".bold().fg(INK),
            "   /   ".fg(DIM),
            "Retry timeout".fg(INK),
        ]),
        title,
    );
    frame.render_widget(Line::from("● LOCAL DEMO").fg(MINT).right_aligned(), mode);
    let (label, tone) = status(run.state);
    let wide = outer.width >= 84;
    let main = if wide && sidebar {
        let [left, _, right] = Layout::horizontal([
            Constraint::Min(0),
            Constraint::Length(2),
            Constraint::Length(23),
        ])
        .areas(body);
        let side = vec![
            "Session".bold().fg(INK).into(),
            "  ".into(),
            "Workspace".fg(DIM).into(),
            "local / fixture".fg(INK).into(),
            "".into(),
            "Agent".fg(DIM).into(),
            "Scripted worker".fg(INK).into(),
            "".into(),
            "Run".fg(DIM).into(),
            format!("#{}", run.id.chars().take(8).collect::<String>())
                .fg(LILAC)
                .into(),
            "".into(),
            format!("Event  {:03}", run.seq).fg(DIM).into(),
        ];
        frame.render_widget(
            Paragraph::new(side)
                .block(Block::default().bg(PANEL).padding(Padding::new(2, 1, 1, 0))),
            right,
        );
        left
    } else {
        body
    };
    let [intro, diff, _, decision] = Layout::vertical([
        Constraint::Length(6),
        Constraint::Length(5),
        Constraint::Min(0),
        Constraint::Length(3),
    ])
    .areas(main);
    let transcript = vec![
        Line::from(vec![
            "▌ You  ".fg(LILAC).bold(),
            format!("Set the timeout to {} ms.", run.after).fg(INK),
        ]),
        "".into(),
        "  Meowfik".bold().fg(MINT).into(),
        "  One setting. Here's the exact change.".fg(INK).into(),
        "".into(),
        "  ✓ Read virtual config.toml".fg(DIM).into(),
    ];
    frame.render_widget(Paragraph::new(transcript), intro);
    let patch = vec![
        Line::from(vec![
            "config.toml".fg(INK).bold(),
            "    +1 ".fg(MINT),
            "−1".fg(RED),
        ]),
        format!("- timeout_ms = {}", run.before).fg(RED).into(),
        format!("+ timeout_ms = {}", run.after).fg(MINT).into(),
    ];
    frame.render_widget(
        Paragraph::new(patch).block(Block::default().padding(Padding::new(2, 1, 1, 1)).bg(PANEL)),
        diff,
    );
    let timer = if run.state == State::Pending {
        format!("   {}s", run.expires.saturating_sub(now))
    } else {
        String::new()
    };
    let keys = match run.state {
        State::Pending => "[a] Approve once   [d] Deny   [c] Cancel",
        State::Queued => "[c] Cancel",
        State::Applied => "Checking worker receipt…",
        _ => "[n] New proposal",
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec!["▌ ".fg(tone), label.fg(tone).bold(), timer.fg(DIM)]),
            "".into(),
            format!("  {keys}").fg(INK).into(),
        ]),
        decision,
    );
    let footer = if !notice.is_empty() {
        notice
    } else if wide {
        "[q] Quit    [tab] Session      SQLite fixture only · No files edited"
    } else {
        "[q] Quit    SQLite fixture only"
    };
    frame.render_widget(Line::from(footer).fg(DIM), foot);
}

pub fn open(store: &mut Store, principal: &str) -> Result<()> {
    if store.current()?.is_none() {
        store.send(
            principal,
            &Uuid::new_v4().to_string(),
            Command::StartTurn,
            super::now(),
        )?;
    }
    let mut term = ratatui::try_init()?;
    let result = run_loop(&mut term, store, principal);
    ratatui::restore();
    result
}

fn run_loop(term: &mut ratatui::DefaultTerminal, store: &mut Store, principal: &str) -> Result<()> {
    let mut sidebar = true;
    let mut notice = String::new();
    loop {
        let now = super::now();
        store.recover(now)?;
        let run = store.current()?.context("missing demo run")?;
        term.draw(|f| draw(f, &run, now, sidebar, &notice))?;
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.code == KeyCode::Char('q')
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            return Ok(());
        }
        notice.clear();
        if !fits(term.get_frame().area()) {
            continue;
        }
        let command = match key.code {
            KeyCode::Tab => {
                sidebar = !sidebar;
                continue;
            }
            KeyCode::Char(c @ ('a' | 'd')) if run.state == State::Pending => Command::Approve {
                run_id: run.id,
                allow: c == 'a',
            },
            KeyCode::Char('c') if matches!(run.state, State::Pending | State::Queued) => {
                Command::Cancel { run_id: run.id }
            }
            KeyCode::Char('n') if !run.state.active() => Command::StartTurn,
            _ => continue,
        };
        if let Err(e) = store.send(
            principal,
            &Uuid::new_v4().to_string(),
            command,
            super::now(),
        ) {
            notice = e.to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    #[test]
    fn approval_requires_a_visible_diff() {
        let mock = Run {
            id: "demo".into(),
            seq: 1,
            state: State::Pending,
            before: 3000,
            after: 5000,
            expires: 120,
        };
        for (width, height) in [(96, 22), (54, 20), (50, 18)] {
            let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
            term.draw(|frame| draw(frame, &mock, 1, true, "")).unwrap();
            let text: String = term
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert_eq!(text.contains("Approve once"), width >= 54);
            assert_eq!(text.contains("+ timeout_ms = 5000"), width >= 54);
            assert_eq!(text.contains("Scripted worker"), width >= 88);
        }
    }
}

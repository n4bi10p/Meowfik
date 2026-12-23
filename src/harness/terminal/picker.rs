use super::*;
use ratatui::widgets::{Block, BorderType, Borders, Clear};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Threads,
    Workers,
}

#[derive(Clone)]
pub struct Choice {
    pub id: String,
    pub worker: Option<String>,
    detail: String,
}

pub struct Picker {
    pub kind: Kind,
    choices: Vec<Choice>,
    query: String,
    index: usize,
    current: String,
}

impl Picker {
    pub fn new(kind: Kind, rows: Value, current: String) -> Self {
        let mut choices = Vec::new();
        if kind == Kind::Workers {
            choices.push(Choice {
                id: String::new(),
                worker: None,
                detail: "Chat without workspace tools".into(),
            });
        }
        if let Value::Array(rows) = rows {
            for row in rows {
                let field = if kind == Kind::Threads {
                    "thread"
                } else {
                    "device"
                };
                let Some(id) = row[field].as_str().filter(|id| valid(id)) else {
                    continue;
                };
                let (worker, detail) = if kind == Kind::Threads {
                    let mut detail = clean(row["state"].as_str().unwrap_or_default());
                    if let Some(parent) = row["forked_from"].as_str().filter(|name| valid(name)) {
                        detail.push_str(&format!(" · fork of {parent}"));
                    }
                    if let Some(count) = row["queued"].as_u64().filter(|count| *count != 0) {
                        detail.push_str(&format!(" · {count} waiting"));
                    }
                    if row["parent_run"].as_str().is_some() {
                        detail.push_str(" · child run");
                    }
                    (
                        row["worker"]
                            .as_str()
                            .filter(|s| valid(s))
                            .map(str::to_owned),
                        detail,
                    )
                } else {
                    let mut grants = vec![if row["edits"] == true {
                        "reviewed edits"
                    } else {
                        "read only"
                    }];
                    if row["search"] == true {
                        grants.push("search");
                    }
                    if row["git"] == true {
                        grants.push("Git")
                    }
                    if row["worktrees"] == true {
                        grants.push("worktree parent");
                    }
                    if row["linked_worktree"] == true {
                        grants.push("linked checkout");
                    }
                    if row["check"] == true {
                        grants.push("checks")
                    }
                    if row["checkpoints"] == true {
                        grants.push("checkpoints")
                    }
                    if row["preview"] == true {
                        grants.push("browser preview");
                    }
                    if row["public_browser"] == true {
                        grants.push("public browser");
                    }
                    if row["browser_frames"] == true {
                        grants.push("browser viewport");
                    }
                    (Some(id.to_owned()), grants.join(" · "))
                };
                choices.push(Choice {
                    id: id.to_owned(),
                    worker,
                    detail,
                });
            }
        }
        Self {
            kind,
            choices,
            query: String::new(),
            index: 0,
            current,
        }
    }

    fn visible(&self) -> Vec<Choice> {
        let mut result: Vec<_> = self
            .choices
            .iter()
            .filter(|entry| entry.id.contains(&self.query) || entry.detail.contains(&self.query))
            .cloned()
            .collect();
        if self.kind == Kind::Threads && valid(&self.query) {
            if let Some(exact) = result.iter().position(|t| t.id == self.query) {
                result[..=exact].rotate_right(1);
            } else {
                result.push(Choice {
                    id: self.query.clone(),
                    worker: None,
                    detail: "Open or start thread".into(),
                });
            }
        }
        result
    }

    pub fn key(&mut self, key: KeyCode) -> Option<Choice> {
        match key {
            KeyCode::Enter => return self.visible().get(self.index).cloned(),
            KeyCode::Up => self.index = self.index.saturating_sub(1),
            KeyCode::Down => {
                self.index = (self.index + 1).min(self.visible().len().saturating_sub(1))
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.index = 0;
            }
            KeyCode::Char(c)
                if self.query.len() < 100
                    && (c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ')) =>
            {
                self.query.push(c);
                self.index = 0;
            }
            _ => (),
        }
        None
    }

    pub fn draw(&self, frame: &mut Frame) {
        let screen = frame.area();
        let width = screen.width.saturating_sub(6).min(76);
        let height = screen.height.saturating_sub(4).min(15);
        if width < 20 || height < 6 {
            return;
        }
        let area = Rect::new(
            screen.x + (screen.width - width) / 2,
            screen.y + (screen.height - height) / 3,
            width,
            height,
        );
        let title = if self.kind == Kind::Threads {
            " Threads "
        } else {
            " Workers "
        };
        let block = Block::default()
            .title(title.bold().fg(GOLD))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(RULE))
            .bg(PANEL);
        let inner = block.inner(area).inner(Margin::new(1, 0));
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let row = |y: u16| Rect::new(inner.x, inner.y + y, inner.width, 1);
        let query = if self.query.is_empty() {
            if self.kind == Kind::Threads {
                "Filter or enter a thread name"
            } else {
                "Filter by worker ID or capability"
            }
        } else {
            &self.query
        };
        frame.render_widget(Line::from(vec!["› ".fg(GOLD), query.fg(INK)]), row(0));
        let visible = self.visible();
        let capacity = inner.height.saturating_sub(3) as usize;
        let start = self.index.saturating_sub(capacity.saturating_sub(1));
        for (n, choice) in visible.iter().enumerate().skip(start).take(capacity) {
            let selected = n == self.index;
            let marker = if selected {
                "›"
            } else if self.current == choice.id {
                "●"
            } else {
                " "
            };
            let id = if choice.id.is_empty() {
                "No worker"
            } else {
                &choice.id
            };
            frame.render_widget(
                Line::from(vec![
                    format!("{marker} ").fg(GOLD),
                    id.fg(INK),
                    format!("  {}", choice.detail).fg(MUTED),
                ])
                .bg(if selected { RAISED } else { PANEL }),
                row(1 + (n - start) as u16),
            );
        }
        if visible.is_empty() {
            frame.render_widget("No matches".fg(MUTED), row(1))
        }
        frame.render_widget(
            "↑↓ select   ↵ open   esc close".fg(MUTED),
            row(inner.height - 1),
        );
        let x = (self.query.len() + 2).min(inner.width.saturating_sub(1) as usize) as u16;
        frame.set_cursor_position(Position::new(inner.x + x, inner.y));
    }
}

use super::*;
use ratatui::widgets::{Block, Paragraph, Wrap};

fn row(area: Rect, y: u16) -> Rect {
    Rect::new(area.x, y, area.width, 1)
}
fn inset(area: Rect, x: u16) -> Rect {
    area.inner(Margin::new(x, 0))
}
fn pair(f: &mut Frame, area: Rect, left: Line, right: Line) {
    if left.width() + right.width() + 2 <= area.width as usize {
        f.render_widget(right.right_aligned(), area)
    }
    f.render_widget(left, area)
}
fn keys(items: &[(&'static str, &'static str)]) -> Line<'static> {
    Line::from(
        items
            .iter()
            .enumerate()
            .flat_map(|(i, &(key, label))| {
                [
                    if i == 0 { "" } else { "   " }.into(),
                    key.fg(INK),
                    format!(" {label}").fg(MUTED),
                ]
            })
            .collect::<Vec<_>>(),
    )
}
impl View {
    fn header(&self, f: &mut Frame, thread: &str, area: Rect) {
        let left = Line::from(vec![
            "◆ ".fg(GOLD),
            "Meowfik".bold(),
            "  /  ".fg(DIM),
            thread.to_owned().fg(MUTED),
        ]);
        let right = if self.reconnecting {
            Line::from(vec!["◌ ".fg(GOLD), "Reconnecting".fg(INK)])
        } else {
            Line::from(vec![
                "● ".fg(MINT),
                "Gateway online".fg(MUTED),
                concat!("   v", env!("CARGO_PKG_VERSION")).fg(DIM),
            ])
        };
        pair(f, row(area, area.y), left, right);
        f.render_widget(
            Line::from("─".repeat(area.width as usize)).fg(RULE),
            row(area, area.y + 1),
        );
    }

    fn palette(&self, f: &mut Frame, area: Rect) {
        let choices = self.editor.choices();
        let count = area.height as usize;
        let start = (self.editor.selected + 1).saturating_sub(count);
        f.render_widget(Block::default().bg(TILE), area);
        for (i, (cmd, desc)) in choices.iter().enumerate().skip(start).take(count) {
            let focused = i == self.editor.selected;
            let line = Line::from(vec![
                if focused { " › " } else { "   " }.fg(GOLD),
                format!("{cmd:<13}")
                    .fg(if focused { GOLD } else { INK })
                    .bold(),
                (*desc).fg(if focused { INK } else { MUTED }),
            ])
            .bg(if focused { RAISED } else { TILE });
            f.render_widget(line, row(area, area.y + (i - start) as u16));
        }
    }

    fn composer(
        &self,
        f: &mut Frame,
        area: Rect,
        worker: Option<&str>,
        input: &(Vec<String>, usize, usize),
    ) {
        let (review, compact) = (self.review_visible(), area.height < 5);
        let rail = if review { MINT } else { GOLD };
        f.render_widget(Block::default().bg(PANEL), area);
        for y in area.y..area.bottom() {
            f.render_widget("▎".fg(rail), row(area, y))
        }
        let inside = inset(area, 3);
        if review {
            let y = area.y + area.height / 2;
            let hint = if f.area().width < 48 || f.area().height < 12 {
                Line::from("Resize to 48 × 12 to approve").fg(GOLD)
            } else if self
                .approval
                .as_ref()
                .is_some_and(|data| data["browser_agent"] == true)
            {
                keys(&[
                    ("ctrl+y", "approve once"),
                    ("ctrl+d", "deny"),
                    ("ctrl+b", "take control"),
                    ("ctrl+e", "steer"),
                ])
            } else {
                keys(&[
                    ("ctrl+y", "approve once"),
                    ("ctrl+d", "deny"),
                    ("ctrl+e", "steer"),
                ])
            };
            pair(f, row(inside, y), hint, keys(&[("pgup/dn", "review")]));
            return;
        }
        let (rows, x, y) = input;
        let h = if compact { 1 } else { area.height as usize - 4 };
        let first = (*y + 1).saturating_sub(h);
        let start = area.y + u16::from(!compact);
        if self.editor.text.is_empty() {
            let prompt = match self.mode {
                ComposeMode::Steer(_) => "Enter the replacement prompt…",
                ComposeMode::Queue => "Enter a follow-up to queue…",
                ComposeMode::Fork(_) => "Enter a new thread name and optional source run ID…",
                ComposeMode::Send if self.model.as_deref() == Some("Tools only") => {
                    "Type / to run a command…"
                }
                ComposeMode::Send => "Ask Meowfik anything…",
            };
            f.render_widget(prompt.fg(MUTED), row(inside, start));
        } else {
            for (i, line) in rows.iter().skip(first).take(h).enumerate() {
                f.render_widget(line.as_str().fg(INK), row(inside, start + i as u16));
            }
        }
        let model = self.model.as_deref().unwrap_or("Gateway");
        let worker = worker
            .map(|id| format!("Worker {}", id.chars().take(8).collect::<String>()))
            .unwrap_or_else(|| "No worker".into());
        let mode = match self.mode {
            ComposeMode::Steer(_) => "Steering",
            ComposeMode::Queue => "Queueing",
            ComposeMode::Fork(_) => "Forking",
            ComposeMode::Send if self.run.is_some() => "Working",
            ComposeMode::Send if self.model.as_deref() == Some("Tools only") => "Local",
            ComposeMode::Send => "Agent",
        };
        let status = Line::from(vec![
            mode.fg(GOLD).bold(),
            "  ".into(),
            if model == "Tools only" {
                "No model".to_owned()
            } else {
                model.to_owned()
            }
            .fg(INK),
            "  ·  ".fg(DIM),
            worker.fg(MUTED),
        ]);
        let hint = match self.mode {
            ComposeMode::Steer(_) => keys(&[("↵", "replace turn"), ("esc", "back")]),
            ComposeMode::Queue => keys(&[("↵", "queue follow-up"), ("esc", "back")]),
            ComposeMode::Fork(_) => keys(&[("↵", "create fork"), ("esc", "back")]),
            ComposeMode::Send => keys(&[("↵", "send")]),
        };
        pair(
            f,
            row(inside, area.bottom() - if compact { 1 } else { 2 }),
            status,
            hint,
        );
        f.set_cursor_position(Position::new(
            inside.x + (*x as u16).min(inside.width - 1),
            start + (*y - first) as u16,
        ));
    }

    fn footer(&self, f: &mut Frame, area: Rect, palette: bool, home: bool) {
        if !self.notice.is_empty() {
            f.render_widget(self.notice.as_str().fg(RED), area);
            return;
        }
        if let Some(confirmation) = self.confirmation.as_deref() {
            f.render_widget(confirmation.fg(MINT), area);
            return;
        }
        if !self.review_visible()
            && let Some(usage) = self.editor.usage()
        {
            f.render_widget(usage.fg(MUTED), area);
            return;
        }
        let left = if palette {
            keys(&[("↑↓", "select"), ("tab", "fill"), ("esc", "close")])
        } else if self.mode == ComposeMode::Send && self.run.is_some() {
            keys(&[
                ("ctrl+g", "queue"),
                ("ctrl+e", "steer"),
                ("ctrl+f", "fork"),
                ("ctrl+x", "cancel run"),
            ])
        } else {
            keys(&[
                ("/", "commands"),
                ("ctrl+t", "threads"),
                ("ctrl+w", "workers"),
                ("F4", "models"),
            ])
        };
        let right = if palette {
            Line::from(format!(
                "{} / {}",
                self.editor.selected + 1,
                self.editor.choices().len()
            ))
            .fg(MUTED)
        } else if self.scroll > 0 && !self.review_visible() {
            Line::from(format!("↑ {} lines   pgdn ↓", self.scroll)).fg(GOLD)
        } else if let Some((input, output)) = self.usage {
            Line::from(format!("{input} in  {output} out")).fg(MUTED)
        } else if home || self.review_visible() {
            keys(&[("esc", "exit")])
        } else {
            keys(&[("pgup/dn", "scroll"), ("esc", "exit")])
        };
        pair(f, area, left, right)
    }

    pub(super) fn draw(&mut self, f: &mut Frame, thread: &str, worker: Option<&str>) {
        let screen = f.area();
        f.render_widget(Block::default().bg(BG).fg(INK), screen);
        if screen.width < 26 || screen.height < 10 {
            f.render_widget(
                Paragraph::new("Enlarge terminal to 26 × 10")
                    .fg(GOLD)
                    .wrap(Wrap { trim: true }),
                screen,
            );
            return;
        }
        let margin = if screen.width < 56 { 1 } else { 3 };
        let outer = inset(screen, margin);
        let roomy = screen.height >= 26;
        self.header(
            f,
            thread,
            Rect {
                y: screen.y + u16::from(roomy),
                ..outer
            },
        );
        let home = self.messages.is_empty() && self.run.is_none();
        let review = self.review_visible();
        let width = outer.width.min(if home { 80 } else { 104 });
        let column = inset(outer, (outer.width - width) / 2);
        let input = self.editor.rows((column.width - 6) as usize);
        let edit_h = if screen.height < 17 {
            2
        } else if review {
            3
        } else {
            4 + input.0.len().min(5) as u16
        };
        let top = screen.y + 3 + u16::from(roomy);
        let end = screen.bottom() - 1 - u16::from(roomy);
        let menu_h = if review {
            0
        } else {
            (self.editor.choices().len() as u16)
                .min(6)
                .min((end - top).saturating_sub(edit_h + 3))
        };
        let menu = menu_h > 0;
        let y = if home && screen.height >= 24 {
            (top + (end - top + 6 - edit_h) / 2).min(end - edit_h - 2)
        } else {
            end - edit_h - 1
        };
        let compose = Rect::new(column.x, y, column.width, edit_h);
        let mut body = Rect::new(column.x, top, column.width, (y - top).saturating_sub(1));
        if menu {
            body.height = body.height.saturating_sub(menu_h);
            self.palette(f, Rect::new(column.x, y - menu_h, column.width, menu_h));
        }
        if home {
            let logo = brand::logo(body.width);
            let height = logo.len() as u16;
            if body.height > height {
                let offset = body.bottom() - height - 1;
                f.render_widget(
                    Paragraph::new(logo),
                    Rect::new(body.x, offset, body.width, height),
                );
            }
            if roomy && !menu && column.width >= 38 && compose.bottom() + 5 < screen.bottom() {
                let hint = if self.model.as_deref() == Some("Tools only") {
                    Line::from(vec![
                        "Try  ".fg(MUTED),
                        "/remember ".fg(GOLD),
                        "board is ARM64".fg(INK),
                    ])
                } else {
                    Line::from(vec![
                        "Press ".fg(MUTED),
                        "/".fg(GOLD),
                        " to explore commands".fg(MUTED),
                    ])
                };
                f.render_widget(hint.centered(), row(column, compose.bottom() + 4))
            }
        } else {
            let mut text = if review {
                self.review()
            } else {
                self.transcript()
            };
            for line in &mut text {
                if line.style.bg.is_some() && line.width() < body.width as usize {
                    line.push_span(" ".repeat(body.width as usize - line.width()));
                }
            }
            let log = Paragraph::new(text).wrap(Wrap { trim: false });
            let n = log.line_count(body.width);
            if !review && n + 11 <= body.height as usize && body.width >= 74 {
                let logo = brand::logo(body.width);
                let offset = ((body.height as usize - n - 10) / 3).min(3) as u16;
                f.render_widget(
                    Paragraph::new(logo),
                    Rect::new(body.x, body.y + offset, body.width, 6),
                );
                body.y += offset + 9;
                body.height -= offset + 9;
            }
            self.page = usize::from(body.height.saturating_sub(1).clamp(1, 12));
            let bottom = n.saturating_sub(body.height as usize);
            let scroll = self.scroll.min(bottom);
            let offset = if review { scroll } else { bottom - scroll };
            f.render_widget(log.scroll((offset.min(u16::MAX as usize) as u16, 0)), body);
            self.scroll = scroll;
        }
        self.composer(f, compose, worker, &input);
        self.footer(
            f,
            row(column, compose.bottom() + u16::from(roomy)),
            menu,
            home,
        );
        if let Some(picker) = &self.picker {
            picker.draw(f);
        }
    }
}

mod brand;
mod editor;
mod layout;
mod transcript;

use super::*;
use client::Client;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, KeyCode, KeyEventKind, KeyModifiers,
};
use ratatui::prelude::*;
use std::{collections::VecDeque, io::IsTerminal};

const BG: Color = Color::Rgb(17, 17, 19);
const TILE: Color = Color::Rgb(28, 28, 31);
const PANEL: Color = Color::Rgb(37, 37, 41);
const RAISED: Color = Color::Rgb(58, 51, 45);
const RULE: Color = Color::Rgb(53, 53, 58);
const DIM: Color = Color::Rgb(127, 127, 137);
const MUTED: Color = Color::Rgb(163, 163, 173);
const INK: Color = Color::Rgb(241, 239, 235);
const GOLD: Color = Color::Rgb(255, 186, 120);
const MINT: Color = Color::Rgb(133, 215, 169);
const RED: Color = Color::Rgb(255, 146, 141);

#[derive(Default)]
struct View {
    messages: VecDeque<Vec<Line<'static>>>,
    editor: editor::Editor,
    scroll: usize,
    page: usize,
    notice: String,
    approval: Option<Value>,
    run: Option<String>,
    partial: String,
    legacy_gateway: bool,
    model: Option<String>,
    usage: Option<String>,
    help_requested: bool,
}

enum Action {
    Exit,
    Submit(String),
    Continue,
}
impl View {
    fn approval_id(&self) -> Option<&str> {
        self.approval.as_ref()?.get("id")?.as_str()
    }

    fn key(&mut self, key: event::KeyEvent) -> Action {
        use Action::*;
        use KeyCode::*;
        if key.kind == KeyEventKind::Release {
            return Continue;
        }
        self.notice.clear();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let edit = &mut self.editor;
        match (key.code, ctrl) {
            (Esc, _) if self.approval.is_none() && !edit.choices().is_empty() => {
                edit.dismissed = true
            }
            (Esc, _) | (Char('c'), true) => return Exit,
            (PageUp | PageDown, _) => {
                let forward = (key.code == PageDown) == self.approval.is_some();
                self.scroll = if forward {
                    self.scroll.saturating_add(self.page)
                } else {
                    self.scroll.saturating_sub(self.page)
                };
            }
            (Char('y' | 'd'), true)
                if self.approval.is_some() && key.kind == KeyEventKind::Press =>
            {
                let name = if key.code == Char('y') {
                    "approve"
                } else {
                    "deny"
                };
                if let Some(id) = self.approval_id() {
                    return Submit(format!("/{name} {id}"));
                }
            }
            (Char('x'), true) => {
                if let Some(id) = &self.run {
                    return Submit(format!("/cancel {id}"));
                }
            }
            _ if self.approval.is_some() => (),
            (Char('u'), true) => edit.set(String::new()),
            (Char('p'), true) if edit.text.is_empty() => edit.set("/".into()),
            (Backspace | Delete | Left | Right | Home | End, _) => edit.edit(key.code),
            (Up | Down, _) => edit.navigate(key.code == Up),
            (Tab, _) => {
                edit.choose();
            }
            (Char(c), false) if !c.is_control() => edit.insert(&clean(&c.to_string())),
            (Enter, _) if key.modifiers.contains(KeyModifiers::SHIFT) => edit.insert("\n"),
            (Enter, _) if !edit.text.trim().is_empty() => {
                let choices = edit.choices();
                if !choices.is_empty() && choices[edit.selected].0 != edit.text {
                    edit.choose();
                } else {
                    return Submit(edit.text.trim().to_owned());
                }
            }
            _ => (),
        }
        Continue
    }
}
pub async fn open(client: Client, thread: String, worker: Option<String>) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "use chat or log for pipes"
    );
    let mut socket = client.feed(&thread, 0).await?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Event>>(128);
    let reader = tokio::spawn(async move {
        loop {
            let event = client::receive(&mut socket).await;
            let failed = event.is_err();
            if tx.send(event).await.is_err() || failed {
                break;
            }
        }
    });
    // Older gateways lack session metadata. The event stream still works there.
    let session = tokio::time::timeout(Duration::from_secs(2), client.session())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Value::Null);
    let model = session
        .get("model")
        .map(|m| clean(m.as_str().unwrap_or("Tools only")).replace(['\n', '\t'], " "));
    let mut term = ratatui::init();
    let result = async {
        crossterm::execute!(std::io::stdout(), EnableBracketedPaste)?;
        let mut view = View {
            legacy_gateway: session.is_null(),
            model,
            ..View::default()
        };
        let mut dirty = true;
        loop {
            for _ in 0..128 {
                let Ok(e) = rx.try_recv() else { break };
                view.accept(e?);
                dirty = true;
            }
            if dirty {
                term.draw(|f| view.draw(f, &thread, worker.as_deref()))?;
                dirty = false;
            }
            if !event::poll(Duration::ZERO)? {
                tokio::time::sleep(Duration::from_millis(25)).await;
                continue;
            }
            dirty = true;
            let key = match event::read()? {
                event::Event::Key(key) => key,
                event::Event::Paste(s) if view.approval.is_none() => {
                    let paste =
                        clean(&s.replace("\r\n", "\n").replace('\r', "\n")).replace('\t', "    ");
                    if view.editor.text.len() + paste.len() > 16384 {
                        view.notice = "Paste exceeds 16 KiB".into()
                    } else {
                        view.editor.insert(&paste)
                    }
                    continue;
                }
                _ => continue,
            };
            let text = match view.key(key) {
                Action::Exit => return Ok(()),
                Action::Continue => continue,
                Action::Submit(text) => text,
            };
            let decision = text
                .split_once(' ')
                .filter(|(v, _)| matches!(*v, "/approve" | "/deny" | "/cancel"));
            if let Some(("/approve", target)) = decision {
                let size = term.size()?;
                if view.approval_id() != Some(target) || size.width < 48 || size.height < 12 {
                    view.notice = "Open this review in a terminal at least 48 × 12".into();
                    continue;
                }
            }
            let result = if let Some((verb, target)) = decision {
                client.decide(&verb[1..], target).await
            } else {
                client
                    .submit(Turn {
                        thread: thread.clone(),
                        worker: worker.clone(),
                        text,
                        id: uuid(),
                    })
                    .await
            };
            match result {
                Ok(_) => {
                    if key.code == KeyCode::Enter {
                        view.editor.set(String::new());
                    }
                    view.scroll = 0;
                    view.notice.clear()
                }
                Err(e) => view.notice = clean(&e.to_string()),
            }
        }
    }
    .await;
    reader.abort();
    let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests;

mod background;
mod brand;
mod editor;
mod layout;
mod models;
mod picker;
mod transcript;
mod viewport;

use super::*;
use client::Client;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, KeyCode, KeyEventKind, KeyModifiers,
};
use feed::{Feed, Update};
use picker::{Kind, Picker};
use ratatui::prelude::*;
use std::{
    collections::{HashMap, VecDeque},
    io::IsTerminal,
};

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
    confirmation: Option<String>,
    approval: Option<Value>,
    run: Option<String>,
    mode: ComposeMode,
    partial: String,
    legacy_gateway: bool,
    reconnecting: bool,
    model: Option<String>,
    model_revision: Option<String>,
    usage: Option<(u64, u64)>,
    response: transcript::Response,
    picker: Option<Picker>,
}

enum Action {
    Exit,
    Submit(String),
    Pick(Kind),
    Continue,
}
#[derive(Clone, Default, PartialEq, Eq)]
enum ComposeMode {
    #[default]
    Send,
    Steer(String),
    Queue,
    Fork(String),
}
struct PendingTurn {
    text: String,
    mode: ComposeMode,
    id: String,
    model_revision: Option<String>,
}

impl View {
    fn approval_id(&self) -> Option<&str> {
        self.approval.as_ref()?.get("id")?.as_str()
    }

    fn review_visible(&self) -> bool {
        self.approval.is_some() && self.mode == ComposeMode::Send
    }

    fn leave_mode(&mut self) {
        if let ComposeMode::Fork(draft) = std::mem::take(&mut self.mode) {
            self.editor.set(draft);
        }
        self.scroll = 0;
    }

    fn key(&mut self, key: event::KeyEvent) -> Action {
        use Action::*;
        use KeyCode::*;
        if key.kind == KeyEventKind::Release {
            return Continue;
        }
        self.notice.clear();
        self.confirmation = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let review = self.review_visible();
        let edit = &mut self.editor;
        match (key.code, ctrl) {
            (Esc, _) if self.mode != ComposeMode::Send => {
                self.leave_mode();
            }
            (Char('f'), true)
                if key.kind == KeyEventKind::Press && self.mode == ComposeMode::Send =>
            {
                self.mode = ComposeMode::Fork(std::mem::take(&mut edit.text));
                edit.set(String::new());
                self.scroll = 0;
            }
            (Char('f'), true)
                if key.kind == KeyEventKind::Press && matches!(self.mode, ComposeMode::Fork(_)) =>
            {
                self.leave_mode();
            }
            (Char('e'), true)
                if key.kind == KeyEventKind::Press
                    && !matches!(self.mode, ComposeMode::Fork(_)) =>
            {
                if matches!(self.mode, ComposeMode::Steer(_)) {
                    self.mode = ComposeMode::Send;
                } else if let Some(run) = &self.run {
                    self.mode = ComposeMode::Steer(run.clone());
                }
                self.scroll = 0;
            }
            (Char('g'), true)
                if key.kind == KeyEventKind::Press
                    && !matches!(self.mode, ComposeMode::Fork(_)) =>
            {
                self.mode = if self.mode == ComposeMode::Queue {
                    ComposeMode::Send
                } else {
                    ComposeMode::Queue
                };
                self.scroll = 0;
            }
            (Esc, _) if !review && !edit.choices().is_empty() => edit.dismissed = true,
            (Esc, _) | (Char('c'), true) => return Exit,
            (Char('t'), true) => return Pick(Kind::Threads),
            (Char('w'), true) => return Pick(Kind::Workers),
            (F(4), false) => return Pick(Kind::Models),
            (PageUp | PageDown, _) => {
                let forward = (key.code == PageDown) == review;
                self.scroll = if forward {
                    self.scroll.saturating_add(self.page)
                } else {
                    self.scroll.saturating_sub(self.page)
                };
            }
            (Char('y' | 'd'), true) if review && key.kind == KeyEventKind::Press => {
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
            (Char('b'), true) if review && key.kind == KeyEventKind::Press => {
                if let Some(session) = self
                    .approval
                    .as_ref()
                    .filter(|data| data["browser_agent"] == true)
                    .and_then(|data| data["browser_session"].as_str())
                {
                    return Submit(format!("/browser take {session}"));
                }
            }
            _ if review => (),
            (Char('u'), true) => edit.set(String::new()),
            (Char('p'), true) if edit.text.is_empty() => edit.set("/".into()),
            (Backspace | Delete | Left | Right | Home | End, _) => edit.edit(key.code),
            (Up | Down, _) if !matches!(self.mode, ComposeMode::Fork(_)) => {
                edit.navigate(key.code == Up);
            }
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

fn fork_request(source: &str, worker: Option<&str>, arguments: &str) -> Result<Fork> {
    let mut parts = arguments.split_whitespace();
    let thread = parts
        .next()
        .filter(|name| valid(name))
        .context("Use /fork NEW_THREAD [RUN]")?;
    let at = parts.next();
    ensure!(parts.next().is_none(), "Use /fork NEW_THREAD [RUN]");
    Ok(Fork {
        source: source.into(),
        thread: thread.into(),
        worker: worker.map(str::to_owned),
        at: at.map(str::to_owned),
    })
}
type EventReceiver = tokio::sync::mpsc::Receiver<Result<Update>>;
type EventReader = tokio::task::JoinHandle<()>;

async fn subscribe(client: &Client, thread: &str) -> Result<(EventReceiver, EventReader)> {
    let mut feed = Feed::open(client.clone(), thread.to_owned(), 0).await?;
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Update>>(128);
    let reader = tokio::spawn(async move {
        loop {
            let update = feed.next().await;
            let failed = update.is_err();
            if tx.send(update).await.is_err() || failed {
                break;
            }
        }
    });
    Ok((rx, reader))
}

pub async fn open(client: Client, mut thread: String, mut worker: Option<String>) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "use chat or log for pipes"
    );
    let (mut rx, mut reader) = subscribe(&client, &thread).await?;
    // Older gateways lack session metadata. The event stream still works there.
    let session = tokio::time::timeout(Duration::from_secs(2), client.session())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Value::Null);
    let model = session
        .get("model")
        .map(|m| clean(m.as_str().unwrap_or("Tools only")).replace(['\n', '\t'], " "));
    let model_selection = session["model_selection"] == true;
    let mut term = ratatui::init();
    let result = async {
        crossterm::execute!(std::io::stdout(), EnableBracketedPaste)?;
        let mut view = View {
            legacy_gateway: session.is_null(),
            model: model.clone(),
            ..View::default()
        };
        if model_selection {
            models::refresh(&mut view, &client, &thread, worker.as_deref()).await;
        }
        let mut dirty = true;
        let mut viewport: Option<viewport::Panel> = None;
        let mut pending: Option<PendingTurn> = None;
        let mut drafts = HashMap::new();
        loop {
            for _ in 0..128 {
                let Ok(e) = rx.try_recv() else { break };
                match e? {
                    Update::Event(event) => view.accept(event),
                    Update::Disconnected => {
                        view.reconnecting = true;
                        if let Some(panel) = &mut viewport {
                            panel.disconnect();
                        }
                    }
                    Update::Connected => {
                        if view.reconnecting && model_selection {
                            models::refresh(&mut view, &client, &thread, worker.as_deref()).await;
                        }
                        view.reconnecting = false;
                    }
                }
                dirty = true;
            }
            if let Some(panel) = &mut viewport {
                dirty |= panel.settle(&client, &thread).await;
            }
            if dirty {
                term.draw(|f| match &viewport {
                    Some(panel) => panel.draw(f, view.reconnecting, view.review_visible()),
                    None => view.draw(f, &thread, worker.as_deref()),
                })?;
                dirty = false;
            }
            if !event::poll(Duration::ZERO)? {
                if let Some(panel) = &mut viewport
                    && !view.reconnecting
                {
                    dirty |= panel.watch(&client, &thread);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
                continue;
            }
            dirty = true;
            let key = match event::read()? {
                event::Event::Key(key) => key,
                event::Event::Paste(s)
                    if viewport.is_none() && !view.review_visible() && view.picker.is_none() =>
                {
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
            if let Some(panel) = &mut viewport {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match (key.code, key.modifiers) {
                    (KeyCode::Esc, _) => viewport = None,
                    (KeyCode::Char('c'), modifiers)
                        if modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        return Ok(());
                    }
                    (KeyCode::Char('r'), KeyModifiers::NONE) if !view.reconnecting => {
                        panel.refresh(&client, &thread);
                    }
                    (KeyCode::Char('l'), KeyModifiers::NONE) if !view.reconnecting => {
                        panel.toggle_live();
                    }
                    (KeyCode::Char('t' | 'h'), KeyModifiers::NONE) if !view.reconnecting => {
                        let action = if key.code == KeyCode::Char('t') {
                            browser::ControlCommand::Take
                        } else {
                            browser::ControlCommand::Handback
                        };
                        panel.change_control(&client, &thread, action);
                    }
                    (KeyCode::PageUp | KeyCode::PageDown, KeyModifiers::NONE)
                        if !view.reconnecting =>
                    {
                        let direction = if key.code == KeyCode::PageUp {
                            browser::Direction::Up
                        } else {
                            browser::Direction::Down
                        };
                        panel.scroll(&client, &thread, direction);
                    }
                    _ => {}
                }
                continue;
            }
            if let Some(picker) = &mut view.picker {
                if key.kind == KeyEventKind::Release {
                    continue;
                }
                if key.code == KeyCode::Esc {
                    view.picker = None;
                    continue;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    if key.code == KeyCode::Char('c') {
                        return Ok(());
                    }
                    continue;
                }
                if let Some(choice) = picker.key(key.code) {
                    let kind = picker.kind;
                    view.picker = None;
                    if kind == Kind::Models {
                        let action = if choice.id.is_empty() {
                            client::ModelAction::Reset
                        } else {
                            client::ModelAction::Use { profile: choice.id }
                        };
                        match models::call(&client, &thread, worker.as_deref(), action).await {
                            Ok(catalog) => {
                                models::apply(&mut view, catalog);
                                pending = None;
                                view.notice = "Model selected for future turns".into();
                            }
                            Err(error) => view.notice = clean(&error.to_string()),
                        }
                    } else if kind == Kind::Workers {
                        if worker != choice.worker {
                            worker = choice.worker;
                            pending = None;
                            if model_selection {
                                models::refresh(&mut view, &client, &thread, worker.as_deref())
                                    .await;
                            }
                        }
                    } else if thread != choice.id {
                        match tokio::time::timeout(
                            Duration::from_secs(3),
                            subscribe(&client, &choice.id),
                        )
                        .await
                        {
                            Ok(Ok((new_rx, new_reader))) => {
                                reader.abort();
                                reader = new_reader;
                                rx = new_rx;
                                if drafts.len() >= 64 {
                                    drafts.clear()
                                }
                                drafts.insert(
                                    thread,
                                    (
                                        std::mem::take(&mut view.editor.text),
                                        pending.take(),
                                        worker.take(),
                                        std::mem::take(&mut view.mode),
                                    ),
                                );
                                thread = choice.id;
                                let (draft, request, saved_worker, mode) =
                                    drafts.remove(&thread).unwrap_or((
                                        String::new(),
                                        None,
                                        choice.worker,
                                        ComposeMode::Send,
                                    ));
                                pending = request;
                                worker = saved_worker;
                                view = View {
                                    legacy_gateway: session.is_null(),
                                    model: model.clone(),
                                    mode,
                                    ..View::default()
                                };
                                view.editor.set(draft);
                                if model_selection {
                                    models::refresh(&mut view, &client, &thread, worker.as_deref())
                                        .await;
                                }
                            }
                            Ok(Err(error)) => view.notice = clean(&error.to_string()),
                            Err(_) => view.notice = "Could not subscribe to that thread".into(),
                        }
                    }
                }
                continue;
            }
            let text = match view.key(key) {
                Action::Exit => return Ok(()),
                Action::Continue => continue,
                Action::Pick(kind) => {
                    if kind == Kind::Models {
                        match models::call(
                            &client,
                            &thread,
                            worker.as_deref(),
                            client::ModelAction::List,
                        )
                        .await
                        {
                            Ok(catalog) => {
                                models::open_picker(&mut view, catalog)?;
                            }
                            Err(error) => view.notice = clean(&error.to_string()),
                        }
                        continue;
                    }
                    let records = tokio::time::timeout(Duration::from_secs(3), async {
                        match kind {
                            Kind::Threads => client.threads().await,
                            Kind::Workers => client.workers().await,
                            Kind::Models => unreachable!(),
                        }
                    })
                    .await;
                    match records {
                        Ok(Ok(rows)) => {
                            let current = if kind == Kind::Threads {
                                thread.clone()
                            } else {
                                worker.clone().unwrap_or_default()
                            };
                            view.picker = Some(Picker::new(kind, rows, current));
                        }
                        Ok(Err(error)) => view.notice = clean(&error.to_string()),
                        Err(_) => view.notice = "Gateway lookup timed out".into(),
                    }
                    continue;
                }
                Action::Submit(text) => text,
            };
            if view.reconnecting {
                view.notice = "Wait for the gateway to reconnect".into();
                continue;
            }
            let mode = if key.code == KeyCode::Enter {
                view.mode.clone()
            } else {
                ComposeMode::Send
            };
            if matches!(mode, ComposeMode::Send | ComposeMode::Queue)
                && let Some(command) = models::parse(&text)
            {
                let result = match command {
                    Ok(command) => models::call(&client, &thread, worker.as_deref(), command).await,
                    Err(error) => Err(error),
                };
                match result {
                    Ok(catalog) => {
                        if matches!(text.trim(), "/model" | "/model refresh") {
                            models::open_picker(&mut view, catalog)?;
                        } else {
                            view.local_status(&catalog.display());
                            models::apply(&mut view, catalog);
                        }
                        view.editor.set(String::new());
                        view.mode = ComposeMode::Send;
                        pending = None;
                    }
                    Err(error) => view.notice = clean(&error.to_string()),
                }
                continue;
            }
            if mode == ComposeMode::Send
                && let Some(command) = background::parse(&text, &thread)
            {
                let result = match command {
                    Ok(command) => command.execute(&client).await,
                    Err(err) => Err(err),
                };
                match result {
                    Ok(result) => {
                        view.local_status(&clean(&result));
                        view.editor.set(String::new());
                        pending = None;
                    }
                    Err(error) => view.notice = clean(&error.to_string()),
                }
                continue;
            }
            let fork_args = match &mode {
                ComposeMode::Fork(_) => Some(text.as_str()),
                ComposeMode::Send if text == "/fork" => Some(""),
                ComposeMode::Send => text.strip_prefix("/fork "),
                _ => None,
            };
            if let Some(args) = fork_args {
                let result = match fork_request(&thread, worker.as_deref(), args) {
                    Ok(request) => {
                        let target = request.thread.clone();
                        client.fork(request).await.map(|_| target)
                    }
                    Err(error) => Err(error),
                };
                match result {
                    Ok(target) => {
                        if mode == ComposeMode::Send {
                            view.editor.set(String::new());
                            pending = None;
                        }
                        view.leave_mode();
                        view.confirmation = Some(format!("Forked {target} · Ctrl+T to open"));
                    }
                    Err(error) => view.notice = clean(&error.to_string()),
                }
                continue;
            }
            if let Some((action, live, session)) = text
                .strip_prefix("/browser ")
                .and_then(|tail| tail.split_once(' '))
                .and_then(|(verb, session)| {
                    let live = verb == "watch";
                    let action =
                        browser::ControlCommand::from_text(if live { "frame" } else { verb })?;
                    Some((action, live, session.trim()))
                })
                && (mode == ComposeMode::Send
                    || (mode == ComposeMode::Queue
                        && matches!(action, browser::ControlCommand::Frame)))
            {
                let review_worker = view
                    .approval
                    .as_ref()
                    .filter(|data| data["browser_session"] == session)
                    .and_then(|data| data["worker"].as_str());
                let Some(target) = review_worker.or(worker.as_deref()) else {
                    view.notice = "Select the retained browser worker".into();
                    continue;
                };
                if matches!(action, browser::ControlCommand::Frame) {
                    if uuid::Uuid::parse_str(session).is_err() {
                        view.notice = "Enter a valid browser session ID".into();
                        continue;
                    }
                    let mut panel = viewport::Panel::new(target, session, live);
                    panel.refresh(&client, &thread);
                    viewport = Some(panel);
                    view.editor.set(String::new());
                    view.mode = ComposeMode::Send;
                    continue;
                }
                match client
                    .browser(
                        target,
                        browser::Control {
                            action,
                            session: session.into(),
                            thread: thread.clone(),
                        },
                    )
                    .await
                {
                    Ok(result) => {
                        if result["closed"] == true {
                            view.local_status("Browser page closed.");
                        } else {
                            match serde_json::from_value::<browser::State>(result) {
                                Ok(state) => view.local_status(&state.display()),
                                Err(_) => view.notice = "Invalid browser control reply".into(),
                            }
                        }
                        if key.code == KeyCode::Enter {
                            view.editor.set(String::new());
                        }
                    }
                    Err(error) => view.notice = clean(&error.to_string()),
                }
                continue;
            }
            let decision = text.split_once(' ').filter(|(v, _)| {
                mode == ComposeMode::Send && matches!(*v, "/approve" | "/deny" | "/cancel")
            });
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
                let uses_model = model_selection
                    && (model_routes::uses_model(&text) || mode == ComposeMode::Queue);
                let retry = pending
                    .as_ref()
                    .is_some_and(|draft| draft.text == text && draft.mode == mode);
                if uses_model && !retry && view.model_revision.is_none() {
                    models::refresh(&mut view, &client, &thread, worker.as_deref()).await;
                    if view.model_revision.is_none() {
                        view.notice =
                            "Select an available profile with /model before sending".into();
                        continue;
                    }
                }
                let request = pending
                    .take()
                    .filter(|draft| draft.text == text && draft.mode == mode)
                    .unwrap_or_else(|| PendingTurn {
                        text: text.clone(),
                        mode: mode.clone(),
                        id: uuid(),
                        model_revision: view.model_revision.clone().filter(|_| uses_model),
                    });
                let id = request.id.clone();
                let model_revision = request.model_revision.clone();
                pending = Some(request);
                client
                    .submit(Turn {
                        thread: thread.clone(),
                        worker: worker.clone(),
                        worker_scope: None,
                        model_revision,
                        enqueue: mode == ComposeMode::Queue,
                        steer: match mode {
                            ComposeMode::Steer(run) => Some(run),
                            _ => None,
                        },
                        text,
                        id,
                    })
                    .await
            };
            match result {
                Ok(_) => {
                    if key.code == KeyCode::Enter {
                        view.editor.set(String::new());
                        view.mode = ComposeMode::Send;
                        pending = None;
                    }
                    view.scroll = 0;
                    view.notice.clear()
                }
                Err(e) => {
                    let message = e.to_string();
                    if model_selection && message.ends_with(model_routes::CHANGED) {
                        pending = None;
                        models::refresh(&mut view, &client, &thread, worker.as_deref()).await;
                        view.notice = model_routes::CHANGED.into();
                    } else {
                        view.notice = clean(&message);
                    }
                }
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

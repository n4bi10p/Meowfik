use super::*;

fn field(data: &Value, key: &str) -> String {
    clean(data[key].as_str().unwrap_or_default()).replace(['\n', '\t'], " ")
}

fn label(icon: &'static str, title: &'static str, color: Color) -> Line<'static> {
    Line::from(vec![icon.fg(color), "  ".into(), title.fg(color).bold()])
}

fn message(text: &str, user: bool) -> Vec<Line<'static>> {
    let mut code = false;
    text.split('\n')
        .map(|s| {
            let fence = s.trim_start().starts_with("```");
            if fence {
                code = !code;
            }
            if user {
                Line::from(vec!["▌".fg(GOLD), "  ".into(), s.to_owned().fg(INK)]).bg(TILE)
            } else if fence || code {
                Line::from(format!("   {s}"))
                    .fg(if fence { MUTED } else { INK })
                    .bg(TILE)
            } else {
                Line::from(format!("   {s}")).fg(INK)
            }
        })
        .collect()
}

fn help() -> Vec<Line<'static>> {
    let mut lines = vec![label("✦", "Commands", GOLD)];
    for (group, commands) in [
        ("Conversation", "/fork /model /compare /cost"),
        (
            "Memory",
            "/remember /remember-workspace /recall /memory /correct /forget",
        ),
        (
            "Background",
            "/goals /goal /schedule /inbox /delegate /integrate",
        ),
        (
            "Workspace",
            "/list /read /search /replace /patch /undo /git /check /worktree",
        ),
        ("Browser", "/websearch /fetch /browse /browser /preview"),
        ("Extensions", "/skills /skill /mcp /mcp-resource"),
    ] {
        lines.push(Line::from(vec![
            format!("   {group:<14}").fg(MUTED),
            commands.fg(INK),
        ]))
    }
    lines.push(Line::from("   Type / to choose a command. Tab fills it in.").fg(MUTED));
    lines
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Response {
    #[default]
    Chat,
    Help,
    Memory,
    Search,
}

#[derive(Deserialize)]
struct Fact {
    id: u64,
    revision: Option<u64>,
    scope: Option<String>,
    fact: String,
    source: Option<FactSource>,
}

#[derive(Deserialize)]
struct FactSource {
    run: String,
    thread: Option<String>,
}

fn facts(body: &str) -> Option<Vec<Line<'static>>> {
    let facts: Vec<Fact> = serde_json::from_str(body).ok()?;
    let mut lines = vec![label("◇", "Memory", GOLD)];
    if facts.is_empty() {
        lines.push(Line::from("   No matching facts").fg(MUTED));
    }
    for fact in facts {
        let scope = match fact.scope.as_deref() {
            Some("workspace") if fact.source.is_some() => " · workspace preference",
            Some("workspace") => " · this workspace",
            Some("thread") => " · shared in thread",
            Some("legacy") => " · legacy, review only",
            _ => "",
        };
        lines.push(
            Line::from(format!(
                "   #{} · revision {}{scope}",
                fact.id,
                fact.revision.unwrap_or(1)
            ))
            .fg(MUTED),
        );
        lines.extend(message(&clean(&fact.fact), false));
        if let Some(source) = fact.source {
            let source_run = clean(&source.run);
            let details = source.thread.map_or_else(
                || source_run.clone(),
                |thread| format!("{} · {source_run}", clean(&thread)),
            );
            lines.push(Line::from(format!("   Source {details}")).fg(MUTED));
        }
    }
    Some(lines)
}

fn search_results(body: &str) -> Option<Vec<Line<'static>>> {
    let result: Value = serde_json::from_str(body).ok()?;
    let matches = result["matches"].as_array()?;
    let mut lines = vec![label("◇", "Workspace search", GOLD)];
    if matches.is_empty() {
        lines.push(Line::from("   No matches in scanned files").fg(MUTED));
    }
    for item in matches {
        let path = field(item, "path");
        let line = item["line"].as_u64()?;
        lines.push(Line::from(vec![
            format!("   {path}:{line}  ").fg(GOLD),
            field(item, "text").fg(INK),
        ]));
    }
    if result["truncated"] == true {
        lines.push(Line::from("   Reached a scan or result limit. Narrow the query.").fg(MUTED));
    }
    Some(lines)
}

fn entry(e: &Event, response: Response) -> Vec<Line<'static>> {
    let data = &e.data;
    let body = clean(data.as_str().unwrap_or_default()).replace('\t', "    ");
    let mut out = Vec::new();
    match e.kind.as_str() {
        "user" => {
            out.push(label("›", "You", MUTED));
            out.extend(message(&body, true));
        }
        "completed" if response == Response::Help => return help(),
        "completed" | "delta" => {
            if response == Response::Memory
                && let Some(lines) = facts(&body)
            {
                return lines;
            }
            if response == Response::Search
                && let Some(lines) = search_results(&body)
            {
                return lines;
            }
            out.push(label("✦", "Meowfik", GOLD));
            out.extend(message(&body, false));
        }
        "tool" | "skill" => {
            let name = field(data, "name");
            let path = field(data, "path");
            out.push(Line::from(vec![
                "  ↳  ".fg(MUTED),
                name.fg(GOLD),
                format!("  {path}").fg(INK),
            ]))
        }
        "receipt" | "recovered_receipt" => {
            let path = field(data, "path");
            let tool = field(data, "tool");
            let target = if path.is_empty() { tool } else { path };
            let message = if e.kind == "recovered_receipt" {
                "receipt recovered"
            } else {
                "receipt recorded"
            };
            out.push(Line::from(format!("  ✓  {target}  ·  {message}")).fg(MINT));
            if let Some(operation) = data["operation"].as_str() {
                out.push(Line::from(format!("     Operation {}", clean(operation))).fg(MUTED));
            }
        }
        "failed" if body.starts_with("offline tools only.") => {
            out.push(label("◇", "Chat model offline", GOLD));
            out.push(
                Line::from(
                    "   Local commands still work. Start the gateway with a provider to chat.",
                )
                .fg(INK),
            );
            out.push(Line::from("   Setup: meowfik serve --provider openrouter").fg(MUTED));
        }
        "failed" => {
            out.push(label("×", "Run failed", RED));
            out.extend(message(&body, false));
        }
        "approved" => out.push(label("✓", "Approved once", MINT)),
        "forked" => {
            out.push(label("◇", "Forked conversation", GOLD));
            let turns = data["turns"].as_u64().unwrap_or_default();
            let unit = if turns == 1 { "exchange" } else { "exchanges" };
            out.extend(message(
                &format!("From {} · {turns} completed {unit}", field(data, "source")),
                false,
            ));
        }
        "queued" => {
            out.push(label("·", "Follow-up queued", MUTED));
            out.extend(message(&clean(&e.run), false));
        }
        "child_started" => {
            out.push(label("↳", "Child started", GOLD));
            out.extend(message(
                &format!("{} · Ctrl+T to follow or review", field(data, "thread")),
                false,
            ));
        }
        "child_context" => {
            out.extend(message(
                &format!("Parent thread {}", field(data, "thread")),
                false,
            ));
        }
        "child_finished" => {
            let (status, color) = match data["state"].as_str() {
                Some("completed") => ("Child completed", MINT),
                Some("denied") => ("Child action denied", RED),
                Some("cancelled") => ("Child cancelled", MUTED),
                _ => ("Child failed", RED),
            };
            out.push(label("↳", status, color));
        }
        "cancelled" if data["reason"] == "steered" => {
            out.push(label("■", "Replaced by a new prompt", MUTED))
        }
        "cancelled" => out.push(label("■", "Cancelled", MUTED)),
        "denied" => out.push(label("×", "Denied", RED)),
        "context_trimmed" => out.push(label("·", "Shortened model context", MUTED)),
        "executing" => out.push(label("→", "Executing approved action", GOLD)),
        "approval" => out.push(label("◇", "Review requested", GOLD)),
        _ => return out,
    }
    out
}

impl View {
    pub(super) fn local_status(&mut self, text: &str) {
        self.push(message(text, false));
        self.scroll = 0;
    }

    fn push(&mut self, lines: Vec<Line<'static>>) {
        if lines.is_empty() {
            return;
        }
        self.messages.push_back(lines);
        // The durable journal remains complete. Bound the cost of redraws for long tool output.
        let mut rows: usize = self.messages.iter().map(Vec::len).sum();
        while self.messages.len() > 1 && (self.messages.len() > 120 || rows > 2048) {
            if let Some(old) = self.messages.pop_front() {
                rows -= old.len()
            }
        }
    }

    pub(super) fn accept(&mut self, e: Event) {
        if e.kind == "queued"
            || (e.terminal() && self.run.as_ref().is_some_and(|run| run != &e.run))
        {
            self.push(entry(&e, self.response));
            return;
        }
        if e.terminal() {
            self.approval = None;
            self.run = None;
            self.scroll = 0;
        }
        match e.kind.as_str() {
            "user" => {
                self.run = Some(e.run.clone());
                self.usage = None;
                self.notice.clear();
                let text = clean(e.data.as_str().unwrap_or_default());
                self.response = match text.split_whitespace().next() {
                    Some("/help") => Response::Help,
                    Some("/memory" | "/recall") => Response::Memory,
                    Some("/search") => Response::Search,
                    _ => Response::Chat,
                };
                self.editor.history.push_front(text);
                self.editor.history.truncate(100);
            }
            "approval" => {
                self.notice.clear();
                self.approval = Some(e.data.clone());
                self.scroll = 0;
            }
            "approved" | "executing" => {
                self.approval = None;
                self.scroll = 0;
            }
            "delta" => {
                self.partial.push_str(&clean(&e.line()));
                return;
            }
            "completed" => self.partial.clear(),
            "failed"
                if self.legacy_gateway
                    && e.data
                        .as_str()
                        .is_some_and(|s| s.starts_with("offline tools only.")) =>
            {
                self.model = Some("Tools only".into());
            }
            "usage" => {
                let input = e.data["input"].as_u64().unwrap_or_default();
                let output = e.data["output"].as_u64().unwrap_or_default();
                let (prev_input, prev_output) = self.usage.unwrap_or_default();
                self.usage = Some((
                    prev_input.saturating_add(input),
                    prev_output.saturating_add(output),
                ));
                return;
            }
            "model" if self.legacy_gateway => {
                self.model = Some(clean(e.data.as_str().unwrap_or_default()))
            }
            _ => (),
        }
        if !self.partial.is_empty() {
            let mut partial = vec![label("✦", "Meowfik", GOLD)];
            partial.extend(message(&self.partial, false));
            self.push(partial);
            self.partial.clear();
        }
        self.push(entry(&e, self.response))
    }

    pub(super) fn transcript(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for msg in &self.messages {
            if !lines.is_empty() {
                lines.push(Line::default())
            }
            lines.extend(msg.iter().cloned());
        }
        if !self.partial.is_empty() {
            lines.push(Line::default());
            lines.push(label("✦", "Meowfik", GOLD));
            lines.extend(message(&self.partial, false));
        } else if self.run.is_some() {
            lines.push(Line::default());
            lines.push(Line::from("✦  Working…").fg(GOLD));
        }
        lines
    }

    pub(super) fn review(&self) -> Vec<Line<'static>> {
        let Some(data) = &self.approval else {
            return vec![];
        };
        let path = field(data, "path");
        let worker = field(data, "worker");
        let target = if worker.is_empty() {
            path
        } else {
            format!("{path}  ·  {worker}")
        };
        let mut lines = vec![
            label("◇", "Approval required", GOLD),
            Line::from(format!("   {target}")).bold(),
            Line::from(format!("   Request  {}", field(data, "id"))).fg(MUTED),
            Line::default(),
        ];
        let diff = clean(data["diff"].as_str().unwrap_or_default());
        for row in diff.lines() {
            let (fg, bg) = match row.as_bytes().first() {
                Some(b'+') => (MINT, Color::Rgb(22, 46, 36)),
                Some(b'-') => (RED, Color::Rgb(52, 30, 34)),
                Some(b'@') => (GOLD, TILE),
                _ => (INK, TILE),
            };
            lines.push(
                Line::from(format!("  {}", row.replace('\t', "    ")))
                    .fg(fg)
                    .bg(bg),
            );
        }
        lines
    }
}

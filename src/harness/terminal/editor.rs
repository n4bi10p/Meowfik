use super::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub const COMMANDS: &[(&str, &str)] = &[
    ("/help", "Show all commands"),
    ("/cost", "Show today's model usage and cost estimates"),
    ("/model", "Show or select a model profile for future turns"),
    (
        "/compare",
        "Compare two model profiles on a built-in fixture",
    ),
    ("/fork", "Start a branch from a completed exchange"),
    ("/goals", "List goals and checkpoint status in this thread"),
    (
        "/schedule",
        "Manage goal reviews, registered checks and CI watches",
    ),
    ("/inbox", "Read your private review notifications"),
    (
        "/notify",
        "Manage reviewed webhook delivery for inbox notices",
    ),
    ("/sensors", "List gateway-hosted read-only sensors"),
    ("/sensor", "Request an approved read of a gateway sensor"),
    (
        "/attachments",
        "List bounded attachments owned in this thread",
    ),
    ("/goal", "Add, revise, complete or archive a goal"),
    ("/remember", "Save a fact in this thread"),
    ("/recall", "Search facts and workspace preferences"),
    ("/memory", "List saved facts and revisions"),
    ("/correct", "Replace a fact at its current revision"),
    ("/forget", "Remove a saved fact by ID"),
    ("/list", "List workspace files"),
    ("/read", "Read a file on the worker"),
    ("/search", "Find literal text in the workspace"),
    ("/replace", "Propose a text replacement"),
    ("/create", "Review creation of a new workspace file"),
    (
        "/remember-workspace",
        "Save a preference across this workspace's threads",
    ),
    ("/patch", "Review a small set of file replacements"),
    ("/undo", "Review a restore from a worker checkpoint"),
    ("/git", "Inspect Git status and file diffs"),
    (
        "/worktree",
        "List or review a new Git worktree on this worker",
    ),
    (
        "/delegate",
        "Review a coding task for a linked child worker",
    ),
    (
        "/integrate",
        "Review confirmed child edits for the primary checkout",
    ),
    ("/fetch", "Review a public HTTPS page read"),
    ("/websearch", "Review a public search query"),
    ("/browse", "Review a public page in worker Chromium"),
    ("/browser", "Open or control a retained Chromium page"),
    ("/preview", "Render the worker's registered HTML preview"),
    ("/check", "List or review a registered workspace check"),
    ("/skills", "List installed skills"),
    ("/skill", "Run a skill with a task"),
    ("/mcp", "Inspect or call an MCP tool"),
    (
        "/mcp-resource",
        "List or review an enrolled MCP text resource",
    ),
];

#[derive(Default)]
pub struct Editor {
    pub text: String,
    cursor: usize,
    pub selected: usize,
    pub dismissed: bool,
    pub history: VecDeque<String>,
    recall: Option<usize>,
    draft: String,
}

impl Editor {
    pub fn choices(&self) -> Vec<(&'static str, &'static str)> {
        if self.dismissed || !self.text.starts_with('/') || self.text.contains(char::is_whitespace)
        {
            return vec![];
        }
        COMMANDS
            .iter()
            .copied()
            .filter(|(name, _)| name.starts_with(&self.text))
            .collect()
    }
    pub fn set(&mut self, value: String) {
        self.cursor = value.len();
        self.text = value;
        self.selected = 0;
        self.dismissed = false;
        self.recall = None;
    }
    pub fn usage(&self) -> Option<&'static str> {
        let (command, _) = self.text.split_once(' ')?;
        Some(match command {
            "/model" => "/model · picker | /model refresh | /model use PROFILE | /model reset",
            "/compare" => "/compare LEFT RIGHT text|tool",
            "/schedule" => {
                "/schedule ci NAME MINUTES OWNER/REPO heads/BRANCH|COMMIT [START_AT] | add | check | list | pause | resume | cancel | reviews"
            }
            "/inbox" => "/inbox [unread | before ID | read ID]",
            "/notify" => {
                "/notify subscribe NAME DEST [SCHEDULE] | destinations | list | pause | resume | cancel | deliveries [STATE] | retry ID"
            }
            "/sensor" => "/sensor NAME",
            "/attachments" => "/attachments",
            "/fork" => "/fork <new thread> [completed source run ID]",
            "/patch" => r#"/patch [{"path":"file","old":"before","new":"after"}, ...]"#,
            "/create" => r#"/create {"path":"file","contents":"text"}"#,
            "/undo" => "/undo <operation ID from the file receipt>",
            "/fetch" => "/fetch <HTTPS page on a configured origin>",
            "/websearch" => "/websearch <public search query>",
            "/browse" => "/browse <HTTPS page on a configured worker origin>",
            "/browser" => {
                "/browser open URL | snapshot SESSION | frame SESSION | watch SESSION | take SESSION | handback SESSION | click JSON | fill JSON | follow JSON | close SESSION"
            }
            "/preview" => {
                "/preview | /preview click {\"snapshot\":\"ID\",\"button\":\"NAME\",\"heading\":\"RESULT\"}"
            }
            "/git" => "/git status | /git diff PATH | /git staged PATH",
            "/check" => "/check [NAME] | /check list",
            "/worktree" => "/worktree list | /worktree add NAME [REF]",
            "/delegate" => "/delegate list | auto TASK | worktree:NAME TASK | WORKER_ID TASK",
            "/integrate" => "/integrate CHILD_RUN [--branch NAME]",
            "/remember" => "/remember <fact>",
            "/remember-workspace" => "/remember-workspace <key> <value>",
            "/recall" => "/recall <search terms>",
            "/correct" => "/correct <fact ID> <revision> <replacement>",
            "/goal" => {
                "/goal add JSON | /goal revise ID REVISION JSON | /goal complete ID REVISION | /goal archive ID REVISION"
            }
            "/forget" => "/forget <fact ID>",
            "/list" => "/list [directory]",
            "/search" => "/search <literal text>",
            "/read" => "/read <relative path>",
            "/replace" => r#"/replace {"path":"file","old":"before","new":"after"}"#,
            "/skill" => "/skill <name> <task>",
            "/mcp" => "/mcp [tool] [JSON arguments]",
            "/mcp-resource" => "/mcp-resource [NAME]",
            _ => return None,
        })
    }
    pub fn choose(&mut self) -> bool {
        let Some(&(name, _)) = self.choices().get(self.selected) else {
            return false;
        };
        self.set(format!("{name} "));
        true
    }
    pub fn navigate(&mut self, up: bool) {
        let n = self.choices().len();
        if n > 0 {
            self.selected = (self.selected + if up { n - 1 } else { 1 }) % n;
            return;
        }
        if self.history.is_empty() {
            return;
        }
        let index = match (self.recall, up) {
            (None, false) => return,
            (None, true) => {
                self.draft = self.text.clone();
                0
            }
            (Some(0), false) => {
                let draft = std::mem::take(&mut self.draft);
                self.set(draft);
                return;
            }
            (Some(n), false) => n - 1,
            (Some(n), true) => (n + 1).min(self.history.len() - 1),
        };
        self.set(self.history[index].clone());
        self.recall = Some(index);
        self.dismissed = true;
    }
    pub fn insert(&mut self, text: &str) {
        if self.text.len() + text.len() > 16384 {
            return;
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.reset_selection();
    }
    fn reset_selection(&mut self) {
        self.recall = None;
        self.dismissed = false;
        self.selected = 0;
    }
    pub fn edit(&mut self, key: KeyCode) {
        let prev = self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len);
        match key {
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Left => self.cursor = prev,
            KeyCode::Right => self.cursor = next,
            KeyCode::Backspace => {
                self.text.drain(prev..self.cursor);
                self.cursor = prev;
                self.reset_selection();
            }
            KeyCode::Delete => {
                self.text.drain(self.cursor..next);
                self.reset_selection();
            }
            _ => (),
        }
    }

    // Wrap by terminal cells, keeping wide glyphs together and the caret visible.
    pub fn rows(&self, width: usize) -> (Vec<String>, usize, usize) {
        let mut rows = vec![String::new()];
        let mut col = 0;
        let mut caret = None;
        for (pos, g) in self.text.grapheme_indices(true) {
            let n = g.width();
            if g != "\n" && col + n > width {
                rows.push(String::new());
                col = 0
            }
            if pos == self.cursor {
                caret = Some((col, rows.len() - 1))
            }
            if g == "\n" {
                rows.push(String::new());
                col = 0;
                continue;
            }
            rows.last_mut().unwrap().push_str(g);
            col += n;
        }
        if col >= width && self.cursor == self.text.len() {
            rows.push(String::new());
            col = 0
        }
        let (x, y) = caret.unwrap_or((col, rows.len() - 1));
        (rows, x, y)
    }
}

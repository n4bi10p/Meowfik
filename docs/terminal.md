# Meowfik gateway and terminal

This is the current Linux implementation. The other architecture documents describe the target design. One gateway serves one trusted owner. Test it in a disposable workspace with no sensitive files.

## First run

Build from the project root and leave the gateway running in terminal A.

```sh
cargo build --release --locked
./target/release/meowfik serve
```

The gateway listens on `127.0.0.1:7887`. On an empty installation it writes an operator credential to `~/.local/share/meowfik/operator.token`. Use `MEOWFIK_HOME` to choose another private directory (0700). Keep it outside all shared workspaces. The gateway stores event text, diffs, approvals, receipts and FTS5 memory in plaintext in `gateway.sqlite3`. Treat the database and its WAL as sensitive.

In terminal B, from the same directory, start the TUI.

```sh
./target/release/meowfik tui
```

Try `/help`, `/remember target board is ARM64`, and `/recall board`. Use `/memory` to list up to 25 available facts with their IDs, revisions and scopes. `/correct 1 1 target board is the UNO Q` updates fact 1 only if it is still at revision 1. Use `/forget 1` to delete it from recall. Search returns at most five facts. Old messages that mention a fact remain in the journal.

With a registered worker selected, use `/remember-workspace target-platform ARM64` to save a preference for operator threads on that worker and workspace. The same command works through `meowfik chat --worker WORKER_ID`. Use `/recall target platform` from a new thread to see the value, revision and source. Each key has one current value per workspace. Change it with `/correct ID REVISION VALUE` and remove it with `/forget ID`. Use `/remember FACT` for information scoped to the current thread.

Save project-specific facts with the worker selected. Those facts and completed model exchanges stay with the worker's registered workspace within that thread. Facts saved with **No worker** are shared across the thread. When you switch workers, `/memory` labels facts as workspace-specific or shared. Older facts with uncertain provenance remain available for explicit review with **No worker**. Use `/correct` on a reviewed legacy fact to confirm it as shared, or save a separate copy with the intended worker selected. Earlier conversations with uncertain scope stay in the transcript for manual reference.

### Terminal controls

[Start screen](ui/tui-home.png) · [Conversation](ui/tui-session.png) · [Command picker](ui/tui-menu.png) · [Approval](ui/tui-approval.png)

These previews render captured tmux output. Fonts and spacing depend on your terminal.

The welcome screen centers the pixel cat and composer. In a conversation the composer stays at the bottom. The banner makes room for messages as the transcript grows. A green dot means the gateway is connected. **Local · No model** means the gateway has no inference provider. The client can connect to an older gateway, but it may only learn model status after a turn.

| Keys | Action |
|---|---|
| **/** or **Ctrl+P** in an empty draft | Open the command picker. Type to filter, use **↑** and **↓** to select and **Tab** to fill. The footer shows argument syntax. |
| **Ctrl+T**, **Ctrl+W** | Find or open a gateway thread, or pick an online worker. Type a new name in the thread picker to open an empty thread. Drafts are kept in memory when switching threads. |
| **↑** and **↓** outside the picker | Recall messages from the thread. Move down past the newest message to restore the draft. |
| **←**, **→**, **Home**, **End**, **Backspace**, **Delete** | Edit the draft. Pasting multiple lines keeps them together in terminals with bracketed paste support. |
| **Enter** | Submit a complete command or message. On a partial command it fills the highlighted choice. |
| **Ctrl+U**, **Ctrl+X** | Clear the draft or cancel the current run, respectively. |
| **Ctrl+E** | Edit a replacement prompt for the active run. Press **Enter** to steer or **Esc** to return to the current transcript or review. |
| **Ctrl+F** | Fork the current thread from a completed exchange. Enter a new thread name and, optionally, a completed run ID. |
| **Ctrl+G** | Compose a follow-up. Press **Enter** to queue it or **Esc** to return to the current transcript or review. |
| **PgUp**, **PgDn** | Scroll the conversation or inspect a long diff. |
| **Esc** | Dismiss the picker. With the picker closed, exit the client. |

The TUI uses an original pixel mascot with a warm accent inspired by the [Hermes banner](https://github.com/NousResearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/hermes_cli/banner.py) and a centered prompt inspired by [OpenCode’s home view](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/tui/src/routes/home.tsx).

Closing a terminal leaves submitted runs on the gateway. The CLI event stream and TUI reconnect from their last event after an interruption. Reopen the same thread to replay it from the beginning. A pending review takes over the transcript. Read the target and full diff or MCP arguments before pressing **Ctrl+Y** to approve once or **Ctrl+D** to deny. A review expires after 120 seconds.

## Exercise a real worker locally

In terminal C, create a separate credential and a temporary folder. Keep the worker running. The pairing command prints a device ID, never its secret.

```sh
bin=./target/release/meowfik
state="${MEOWFIK_HOME:-$HOME/.local/share/meowfik}"
"$bin" pair --role worker --out "$state/laptop.token"
project=$(mktemp -d /tmp/meowfik-workspace-XXXXXX)
printf 'before\n' > "$project/note.txt"
MEOWFIK_TOKEN_FILE="$state/laptop.token" "$bin" worker --root "$project" --allow-edits
```

In another terminal, use the ID printed by `workers`. The TUI in terminal B can approve the edit on the default thread, `main`.

```sh
bin=./target/release/meowfik
"$bin" workers
read -r -p 'Worker device ID > ' worker
"$bin" chat --worker "$worker" '/list'
"$bin" chat --worker "$worker" '/read note.txt'
"$bin" chat --worker "$worker" --id change-1 --detach '/replace {"path":"note.txt","old":"before","new":"after"}'
"$bin" threads
"$bin" log main
```

After approval, repeat the read to verify the content. Use `tui --worker ID --thread NAME` to request work directly in the TUI. Leave off `--allow-edits` for read-only service. Terminate the worker when finished. Use a different worker credential for each workspace and a distinct thread for each project.

| CLI operation | Behaviour |
|---|---|
| `chat --thread NAME --id KEY 'message'` | Stream a turn. Retrying identical input with the same key and operator returns the original run. Changing the payload under that key fails. |
| `chat --detach 'message'` | Print the run ID and starting event cursor immediately. |
| `log NAME --after N` | Read up to 128 later events as JSON. Use the last sequence as the next cursor. |
| `attach NAME --after N` | Replay and follow the WebSocket stream. Use `--json` on attach or chat for one event per output line. |
| `approve ID`, `deny ID` | Decide one approval ID. |
| `reconcile RUN` | Recover matching receipts for an interrupted file edit without executing a new write. |
| `cancel RUN` | Cancel a queued follow-up, inference, an undispatched operation, or a running sandbox check. An edit already dispatched may finish. |
| `chat --thread NAME --steer RUN 'replacement instruction'` | Replace the active run in that thread. Supply the same `--worker ID` if the original turn used a worker. |
| `chat --thread NAME --enqueue --detach 'follow-up'` | Save a follow-up and return its run ID. Omit `--detach` to follow it through completion. |
| `fork SOURCE NEW --worker ID [--at RUN]` | Start a new thread from the latest or named completed model exchange in the selected workspace. Omit `--worker` for a conversation without a worker. |
| `devices`, `pair --role viewer --out PATH`, `revoke DEVICE` | Local administration on the machine holding the gateway database. |

## Steer an active turn

Press **Ctrl+E** while a turn is running or waiting for approval, enter the complete replacement instruction, and press **Enter**. The gateway commits cancellation of the active run and admission of the replacement together. The previous approval expires immediately. Press **Esc** before submitting to return to the review without changing the run.

In the CLI, target the active run ID explicitly. The original worker must still be registered to the same workspace. Completed thread history stays available to the replacement prompt. A dispatched operation must finish before you can steer. Use `--id` when retrying a steering request after a connection error so the gateway can return the same replacement run.

## Queue a follow-up

Press **Ctrl+G**, enter the follow-up, and press **Enter**. The current turn and its review stay in place. The gateway starts queued turns in submission order within the thread when it has a free slot. Each turn still requests its own approvals. Find the queued run ID in the transcript or `meowfik log NAME`, then use `meowfik cancel RUN` to remove it.

A queued follow-up survives a gateway restart until it starts. If it uses a worker, select the online worker when queuing. The follow-up waits for that worker to return to the same workspace and for the original inference configuration, including its key, to be active. If the original configuration will be retired, cancel the pending item and submit it under the new configuration. Revoking the submitting operator or the selected worker cancels its pending items. An interrupted turn that already started follows the regular crash recovery path. Restoring a backup cancels the copied queue because an item may already have started on the source gateway.

## Fork a conversation

Press **Ctrl+F** in the source thread or type `/fork NEW [RUN]` at its composer. Leave out `RUN` to start from the latest completed exchange in the selected workspace. After creating the fork, press **Ctrl+T** and select the branch. In the CLI, continue with `meowfik chat --thread NEW --worker ID 'next instruction'` using the same worker and checkout.

A fork provides up to six completed exchanges as model context. Its first journal entry shows the source thread and fork point. Read the original exchanges in the source thread. Manage pending reviews, queued work, saved facts and goals in their own thread. The fork sends its first inference request when you submit a prompt there. Repeating the same fork request returns its original branch even if the source has since advanced.

## Review a patch set

Use `/patch` with a JSON array of up to four `{"path","old","new"}` replacements, one per existing text file. Meowfik requests one approval showing every diff and checks every base version after approval, before the first write. The worker also checks each file again as it applies the edits. A file receipt is recorded separately for each successful write.

Files are applied in order. If a concurrent change or failure stops a patch after some writes, inspect the recorded receipts and reconcile the interrupted run before deciding what to restore. A later failure can leave earlier files updated.

## Review a rollback

Start the worker with `--allow-edits --checkpoints` to keep up to 20 pre-edit text snapshots per worker credential in its private SQLite journal. These snapshots contain file contents. Keep the worker state directory private and outside the shared workspace.

Copy the operation ID from a file receipt in the TUI or `meowfik log THREAD`. On the same thread with the original worker selected, submit `/undo OPERATION_ID`. Meowfik checks that the file still matches the earlier edit and shows the reverse diff for a fresh approval. A later file change, a different thread or worker, or an expired snapshot prevents the undo. The rollback changes one file and creates its own receipt.

## Git and registered checks

On a worker with Bubblewrap, `worker --git-inspect` adds `/git status`, `/git diff PATH` and `/git staged PATH`. Diffs take one visible, existing UTF-8 file. A linked checkout also needs a `--git-common-dir` grant pointing to the primary checkout's `.git` directory.

Start the worker with `--search` for literal text search. Use `/search TODO` with that worker selected. It returns relative paths, line numbers and snippets. The scan skips hidden paths, symlinks, binary files and common generated directories. It caps scanning at 512 files and 4 MiB, returning up to 32 matches and indicating when it reaches a limit. The model can narrow a search to a subdirectory.

To register a repeatable test or lint command, write its literal argument vector in a trusted file outside the workspace and start `worker --check-config PATH`.

```json
["/usr/bin/python3", "-m", "unittest", "discover"]
```

Use `/check` from a thread with that worker selected. The operator reviews the command and isolation settings before each run. A failed check reports its exit status and output so the model can work from the failure. Models and project files cannot register a command or choose its arguments.

For several checks, use a catalog in the same `--check-config` file. Set the default and register up to sixteen names.

```json
{
  "default": "unit",
  "checks": [
    {"name": "unit", "argv": ["/usr/bin/python3", "-m", "unittest", "discover"]},
    {"name": "lint", "argv": ["/usr/bin/python3", "-m", "ruff", "check", "."]}
  ]
}
```

Use `/check list` to discover the names and `/check lint` to review that exact recipe. From the CLI, use `meowfik chat --worker WORKER_ID '/check lint'`. The model can also list and select registered names. It can review distinct checks in the same turn. A confirmed edit lets it propose a check again. Switching between a check's name and the default still counts as the same command. To repeat a check independently, submit it as a new turn. [OpenClaw command admission](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/src/gateway/node-registry.ts#L343).

Git and checks run in a Bubblewrap namespace with a read-only workspace and system tools, no host home, a cleared environment, no network, and a scratch directory limited to 64 MiB. The runner caps execution at ten seconds and captures up to 12 KiB per output stream. It uses `prlimit` for per-process CPU, virtual memory and file descriptor limits. Worker startup fails if the namespace probe fails. This is suited to short, self-contained checks with installed tooling and any needed dependencies already present. Avoid mounting private data inside the registered workspace.

### Work in an isolated Git checkout

On the worker host, choose a primary checkout and an existing parent directory for separate worktrees. The new checkout uses committed content from `HEAD`. Pass `--base REF` to choose a different local commit. The local worktree command accepts a primary repository without executable filter or include configuration. [Git worktree command reference](https://git-scm.com/docs/git-worktree).

For remote provisioning, enroll the primary worker with `--worktree-parent /path/to/worktrees`. Select that worker in the TUI and enter `/worktree add feature [REF]`, or run `meowfik chat --worker WORKER_ID '/worktree add feature'`. Omit `REF` to use the worker's `HEAD`. The approval shows the worker, destination, local branch and resolved commit. Approve with **Ctrl+Y** in the TUI or `meowfik approve APPROVAL_ID` in the CLI. `/worktree list` shows the primary repository and Meowfik branches registered under the enrolled parent. Use this command to check the worker after an interrupted creation before trying again.

You can also provision locally with the first command below. Pair and start a separate worker for the new checkout after either creation method.

```sh
meowfik worktree add feature --root /path/to/repo --under /path/to/worktrees
meowfik worktree list --root /path/to/repo
MEOWFIK_TOKEN_FILE=/path/to/feature-worker.token meowfik worker \
  --root /path/to/worktrees/feature --allow-edits --git-inspect \
  --git-common-dir /path/to/repo/.git
```

Use a separate worker credential and thread for the child checkout. Select that worker in the TUI with **Ctrl+W** and review edits there. Git inspection validates the linked checkout and mounts its authorized shared metadata read-only through Bubblewrap's `--ro-bind-fd`. Registered checks still receive the child checkout as their workspace.

To clean up, stop the worker and other writers in that checkout, then run `meowfik worktree remove feature --root /path/to/repo --under /path/to/worktrees`. Removal requires a clean checkout, including untracked and ignored files. The `meowfik/feature` branch keeps its commits. You can also enroll a linked checkout created by T3 Code and use T3 Code's worktree controls for its lifecycle. [Git worktree options](https://git-scm.com/docs/git-worktree#_options).

### Delegate a coding task

Select the primary worker and enter `/delegate list` to see online workers with verified checkouts under its enrolled worktree directory. The list shows each branch, worker ID, path, edit access and whether the checkout is busy. Listing works without a model.

With a hosted model configured, enter `/delegate auto Fix the failing fixture` when exactly one linked worker is ready. Use `/delegate worktree:feature Fix the failing fixture` to select the `meowfik/feature` branch, or `/delegate CHILD_WORKER Fix the failing fixture` to select an exact worker ID. If the selector has several ready workers, choose a more specific selector. From the CLI, pass the same command to `meowfik chat --worker PRIMARY_WORKER` as one argument. Older primary workers support selection by worker ID. Upgrade the primary worker for discovery and branch selection.

Review the child worker, exact checkout, branch, commit and task. After approval, open its `child-…` thread with **Ctrl+T** or `meowfik attach CHILD_THREAD`. Review edits and checks in the child thread. The parent stays active and reports the outcome and confirmed file writes. Cancel the parent with **Ctrl+X** or `meowfik cancel PARENT_RUN` to stop the child. A dispatched file write must finish before cancellation can proceed.

Each parent can launch one child with workspace tools from its linked worker. Both runs share the gateway's per-turn model request and output-token ceiling. Provisioning, provisioning approval and child launch are separate operator actions. A fresh approval is needed if a worker reconnects or the reviewed checkout changes before launch.

### Create a workspace file

Select a worker enrolled with `--allow-edits` and enter `/create {"path":"src/new.txt","contents":"hello\n"}` in the TUI or pass the command to `meowfik chat --worker WORKER_ID`. The containing directory must already exist. An updated worker advertises `file_create`, and model turns can select the `create` tool with the same review flow.

The review shows the new text and requires an absent destination. Publication uses an atomic no-replace rename, so an existing file, directory or symlink causes failure. The worker journals the creation and returns its content hash. A repeated operation returns its original receipt, including after restart. Creation supports empty files and reviewable UTF-8 text up to 32 KiB. A child-created file can be reviewed and integrated with `/integrate CHILD_RUN`. Checkpoint rollback currently covers replacements of existing files.

### Integrate confirmed child edits

In the completed parent thread, select the original primary worker and enter the `/integrate CHILD_RUN` command shown in the child report. The primary needs `--allow-edits` and `--worktree-parent`. Keep the linked worker online for the initial capture. In the CLI, use the same worker and thread with:

```sh
meowfik chat --thread PARENT_THREAD --worker PRIMARY_WORKER '/integrate CHILD_RUN'
```

Meowfik checks the child checkout and the receipts for up to four edited text files. For a divergent primary file, the primary worker previews a three-way merge using the exact approved child base. It can recover that base from the launch commit or a retained checkpoint on a child enrolled with `--checkpoints`. Restart an older primary worker with the updated binary to enable merge previews. [Git merge-file](https://git-scm.com/docs/git-merge-file).

The review lists files that merged cleanly and shows the proposed patch against the current primary working tree. Files that already contain the confirmed changes are skipped. Overlapping edits or a missing approved base stop the whole proposal before approval. After approval, Meowfik checks all destination versions again before writing and records one receipt per file. Resolve conflicts in the original checkouts, then start a fresh review.

### Integrate committed child history

Commit the desired changes in the child checkout. With the paired workers online, enter `/integrate CHILD_RUN --branch NAME` in the original parent thread on the primary worker. The CLI accepts the same command through `meowfik chat --thread PARENT_THREAD --worker PRIMARY_WORKER`. The primary worker needs `--allow-edits`, `--worktree-parent` and branch integration support.

Meowfik previews up to 50 incoming commits and a reviewable text patch under 64 KiB. It creates `meowfik-integrated/NAME` at the child tip for a fast-forward or at a two-parent merge commit for diverging history. Diverging history requires Git 2.38 or later. Both worktrees, their indexes and the checked-out branches stay intact. The review uses committed objects. A temporary bare repository keeps previews and conflicts out of the primary object store and runs merge and diff without the primary repository's custom drivers. [Git merge-tree](https://git-scm.com/docs/git-merge-tree).

Approve the new branch and exact result commit with **Ctrl+Y** or `meowfik approve APPROVAL_ID`. A changed input commit, existing destination or merge conflict requires a fresh proposal. The confirmed receipt contains the local branch and commit. If a connection drops during publication, inspect the branch locally before retrying. [Git update-ref](https://git-scm.com/docs/git-update-ref).

## Network and trust

Each device uses a separate 0600 token file. Set `MEOWFIK_TOKEN_FILE` on the client or worker. Issue credentials locally and deliver them over a protected channel outside the workspace. Operator devices can read all threads, submit work and decide approvals. Viewers can read all threads and workers can only receive jobs and return results. No per-project isolation exists between operators. The worker trusts the gateway to enforce approval. A compromised gateway can use any active worker grant.

For separate computers, put a tailnet-only HTTPS reverse proxy supporting WebSockets in front of the loopback listener. Restrict access to your devices. Set `MEOWFIK_URL=https://your-board.your-tailnet.ts.net` on the laptop, using the actual certificate hostname. The worker connects outbound. Use `worker --reconnect` to automatically re-register after a transient gateway failure. Reconnection never resends edits, and a revoked credential ends the worker connection. No public listener, proxy, DNS entry or Tailscale configuration is created by Meowfik. Plain HTTP is limited to the client’s loopback addresses. Remote deployment and real hardware still need testing.

The authenticated API provides `GET /v1/session` for the configured model name, `GET /v1/threads`, `GET /v1/workers`, `GET /v1/threads/{thread}/events?after=0`, `POST /v1/turns`, `POST /v1/decisions/{approve|deny|cancel}/{id}`, and WebSockets at `/v1/control?thread=main&after=0` and `/v1/worker?edits=false`. Use an Authorization bearer header. Only `GET /v1/health` is anonymous. A turn contains `thread`, a client-generated `id`, `text` and an optional `worker` device ID. It may include `steer` with an active run ID or `enqueue: true` to wait. A fork uses `POST /v1/threads/fork` with `source`, `thread`, and optional `worker` and `at` run ID. Thread records expose queue counts and fork lineage.

## Use the gateway from T3 Code

Build the release binary on the T3 Code server. Add a [local ACP command](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/docs/user/providers-acp.md) in **Settings → Providers**. Use the absolute path to `meowfik` as the executable. Enter each argument on its own row.

```text
acp
--root
/absolute/path/to/project
--worker
WORKER_DEVICE_ID
```

The worker must be running for the same canonical directory. Omit `--worker` for model chat without project files. Set `MEOWFIK_URL` and `MEOWFIK_TOKEN_FILE` in the provider's environment when using a remote gateway. Model API keys stay on the gateway.

The [ACP v1 bridge](https://agentclientprotocol.com/protocol/v1/prompt-turn) accepts text prompts, sends streaming updates, and handles cancellation. It rejects a different working directory, additional directories, and session-supplied MCP servers. The gateway's configured MCP tools and existing approval rules apply. When the bridge displays an approval request, switch to `meowfik tui --thread SESSION_ID` or use the CLI approval ID. T3 Code permission modes do not resolve Meowfik approvals.

ACP sessions are stored by gateway device credential, workspace and worker. T3 Code can list, load or resume sessions created through this bridge. A load replays the text transcript. Resume attaches without replay. Keep the same device token and workspace registration across bridge restarts. The underlying thread is also available from the CLI and TUI.

## Goals and checkpoint reviews

Use `/goals` in the TUI or `meowfik goals THREAD` for JSON. To see older entries, pass the last ID as `/goals ID` or `meowfik goals THREAD --before ID`. Goals belong to a thread and include an objective, acceptance condition and optional checkpoint. The gateway retains them in its SQLite state. Create or revise them from an operator session.

```text
/goal add {"objective":"Verify the UNO Q release","acceptance":"The board passes its offline smoke test","checkpoint":{"summary":"Collect board diagnostics","due_in_minutes":60}}
/goal revise 1 1 {"objective":"Verify the UNO Q release","acceptance":"The board passes its offline smoke test"}
/goal complete 1 2
/goal archive 1 3
```

Use the ID and current revision shown by `/goals`. A revision replaces the goal details and its checkpoint. Omit `checkpoint` to clear the reminder. Completion is an explicit operator decision. Archive hides a completed or open goal from the list.

Start the gateway with `serve --heartbeat-goals` to review due checkpoints every 15 seconds. On restart the first review picks up any missed due checkpoint once for its current revision. `/goals` shows a due marker after review and the JSON includes `noticed_at` in UTC epoch seconds. The review writes to SQLite without using a model, waking a worker or sending notifications.

### Schedule reviews and read the inbox

Start the gateway with `serve --run-schedules` to enable recurring local reviews. Create a schedule for a named thread using the operator credential that owns the goals. The default first review is due immediately. Use `--starts-at` with a UTC Unix timestamp to anchor it elsewhere. Daily reviews use a 1,440-minute interval.

```sh
meowfik schedule add progress --thread main --every-minutes 1440
meowfik schedule reviews progress
meowfik inbox list --unread
meowfik inbox read 1
meowfik schedule pause progress
```

In the TUI, use `/schedule add progress 1440` from the goal's thread, `/schedule reviews progress`, and `/inbox unread`. After reading a notice, enter `/inbox read ID` using the displayed ID. `/schedule list`, `/schedule pause NAME`, `/schedule resume NAME` and `/schedule cancel NAME` manage jobs owned by the active device.

An overdue schedule combines missed intervals into one review. Each review checks up to 64 due goal revisions in its thread. The gateway saves one private inbox item per goal revision and keeps the last 128 review records per schedule. Reopening the gateway preserves schedules and read receipts. Restoring a backup pauses copied schedules until their owner resumes them. Revoking the owner cancels its schedules. Reviews run in SQLite with zero provider requests.

Operators can poll `GET /v1/inbox?after=ID` in ascending ID order, or use `before=ID` for older items. Use `unread=true` to filter and `POST /v1/inbox/{id}/read` to acknowledge an item. `GET` and `POST /v1/schedules` list or create schedules. `GET /v1/schedules/{name}/reviews` lists occurrences. `POST /v1/schedules/{name}/state` accepts a JSON string of `pause`, `resume` or `cancel`. Inbox delivery is scoped to the authenticated device.

### Schedule a registered check

With `serve --run-schedules` and a worker enrolled with `--check-config`, select the worker and enter `/schedule check build 60` in the TUI. Use `/schedule check nightly-lint 60 --using lint` to select a named check. The initial review shows the exact command, worker, cadence and first run. Approve once to enroll that recurring sandboxed check. The first run is due on approval. Supply a UTC Unix timestamp after the interval to set a different start. The gateway pauses the schedule if the selected recipe changes or disappears.

```sh
meowfik chat --thread project --worker WORKER_ID '/schedule check build 60'
meowfik schedule reviews build
meowfik schedule pause build
```

Use `/schedule reviews build` in the TUI to see the check's exit status and bounded output. Review history is private to the schedule owner. The gateway coalesces missed ticks and runs one scheduled check at a time with zero model calls. An offline worker skips the occurrence. A changed workspace or registered command pauses the schedule and requires a new enrollment review. Revoking the owner or bound worker cancels the schedule. A restart marks an unfinished occurrence interrupted before dispatching any later occurrences. Restoring a backup pauses the copied schedule.

### Watch GitHub CI

Start the gateway with `serve --run-schedules --github-ci`. In the TUI, enter `/schedule ci build 15 OWNER/REPO heads/main` or use a full commit ID in place of `heads/main`. The CLI accepts the same command through `meowfik chat --thread project`. Approve the repository, ref, cadence and destination once to start the watch. The first observation is due at approval unless you supply a UTC Unix timestamp. Watches use intervals of at least five minutes.

Public repositories work without a token. For a private repository, set `--github-ci-token-env VARIABLE` to an existing credential with read access to Checks and Commit statuses. Branch watches also need Contents read access. The gateway reads check runs and legacy statuses for one resolved commit per observation, with a maximum of 100 entries per source. [GitHub check runs](https://docs.github.com/en/rest/checks/runs#list-check-runs-for-a-git-reference) · [Commit statuses](https://docs.github.com/en/rest/commits/statuses#get-the-combined-status-for-a-specific-reference) · [Git references](https://docs.github.com/en/rest/git/refs#get-a-reference).

Use `/schedule reviews build` to see each observation and `/inbox unread` to see changes. The first successful observation and later changes in commit or check state create a private inbox item. Reordered results leave the inbox alone. Failed or incomplete responses stay in review history. Pausing, cancelling or revoking the owner stops future requests. Gateway restart retires an unfinished observation and coalesces missed ticks into a later observation. The gateway limits CI polling to 16 observations per rolling hour across its watches and honors GitHub's rate-limit cooldowns. [GitHub REST rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api).

CI observation uses zero model requests. It performs read-only GETs and stores results on the gateway. Each watch keeps the approved API origin and credential source. Disabling GitHub CI or changing that configuration leaves the watch waiting for its original configuration or a fresh enrollment. `--github-ci-api` accepts an unauthenticated loopback fixture for local tests.

### Deliver inbox notices by webhook

Start the gateway with one or more `--notify-webhook NAME=HTTPS_URL` destinations. Add `--notify-secret-env NAME=ENV_VAR` to attach an HMAC-SHA256 signing secret sent as `x-meowfik-signature: sha256=<hex>` without storing the secret in SQLite. `--notify-webhook-test NAME=http://127.0.0.1:PORT/path` registers an unauthenticated loopback fixture for local tests.

```sh
meowfik chat --thread project '/notify subscribe ops alerts'
meowfik notify destinations
meowfik notify subscriptions
meowfik notify deliveries --state failed
meowfik notify retry 1
meowfik notify pause ops
```

In the TUI, run `/notify subscribe ops alerts` (or add a schedule name at the end to filter to one schedule), approve once, and use `/notify destinations`, `/notify list`, `/notify deliveries [STATE]`, `/notify retry ID`, `/notify pause NAME`, `/notify resume NAME` or `/notify cancel NAME`.

Every outbound POST carries `x-meowfik-delivery-id`, disables redirects and proxies, pins resolved public IPs for HTTPS destinations, enforces a 10-second timeout and caps attempts at 60 per rolling hour. Deliveries are recorded in a SQLite outbox scoped to the subscribing operator. Failed or restart-interrupted deliveries stay `failed` until an operator explicitly runs retry. Changing a destination URL or signing source defers pending deliveries until the original configuration returns or a fresh subscription is approved. Restoring a backup pauses copied subscriptions and stops pending deliveries.

Operators can call `GET /v1/notifications/destinations`, `GET /v1/notifications/subscriptions`, `POST /v1/notifications/subscriptions/{name}/state`, `GET /v1/notifications/deliveries?after=ID&state=STATE`, and `POST /v1/notifications/deliveries/{id}/retry`.

## Back up gateway state

Run the backup command on the gateway host while the gateway is running or stopped. It publishes a private, consistent [SQLite snapshot](https://www.sqlite.org/lang_vacuum.html) and refuses an existing destination.

```sh
meowfik backup --out ./gateway-backup.sqlite3
MEOWFIK_HOME=/path/to/fresh-state meowfik restore --from ./gateway-backup.sqlite3
MEOWFIK_HOME=/path/to/fresh-state meowfik pair --role operator --out /path/to/fresh-state/operator.token
```

Restore requires an unused state directory and verifies the backup before publishing it. Use the original operator token or create a new one before starting the restored gateway on an available port. The snapshot includes threads, approvals, memory, usage and device grant hashes. It excludes device token files, provider credentials, skills on disk and worker-side receipt journals. Keep the snapshot private.

### Export thread data and prune history

Export an operator-scoped thread bundle (`meowfik-export-v1`: events, owned goals, owned inbox notices and thread facts) to a new private `0600` JSON file without overwriting an existing destination. Prune expired terminal background records (delivered/failed/stopped deliveries, read inbox notices with no pending delivery, and non-running schedule reviews) owned by the active device. Active runs, receipts, unread notices, active goals and peer records stay untouched.

```sh
meowfik export --thread main --out ./main-export.json
meowfik prune --older-than-days 30 --dry-run
meowfik prune --older-than-days 30
```

Operators can also call `GET /v1/threads/{thread}/export` and `POST /v1/retention/prune` with `{"older_than_days":30,"dry_run":true}`.

### Read gateway sensors (offline worker safe)

Start the gateway with `--sensor-config /path/to/sensors.json` to expose up to 16 read-only gateway-local sensors (for example, Linux sysfs thermal files or bounded status text). Because the broker runs on the gateway, sensor reads work even when the laptop worker is offline. Host filesystem paths are never exposed in API responses, symlinks are rejected with `O_NOFOLLOW`, numeric `sysfs_milli` readings are validated against configured bounds, and per-sensor rate limits apply.

```sh
meowfik sensors list
meowfik sensors read cpu_temp
meowfik chat --thread board '/sensor cpu_temp'
```

`GET /v1/sensors` lists sensor metadata for operators and viewers; `GET /v1/sensors/{name}` reads a value for operators only. In the TUI, use `/sensors` to list configured sensors and `/sensor NAME` to request an approval-gated read.

### Attach bounded files to a thread

Operators can upload owner-scoped attachments up to 1 MiB per file (64 per operator device) under `attachments/` inside the gateway state directory. Files are stored privately (`0600`), verified with SHA-256 on download, isolated from viewers and peer operators, and checked against available disk headroom before writing. Attachment blobs are kept outside the SQLite snapshot.

```sh
meowfik attachments upload --thread main --file ./diagram.png --media-type image/png
meowfik attachments list --thread main
meowfik attachments get ATTACHMENT_ID --out ./copy.png
meowfik attachments delete ATTACHMENT_ID
```

The upload route allows up to 2 MiB JSON bodies; every other gateway route keeps the 64 KiB body limit. In the TUI, use `/attachments` to list attachments in the active thread. If deleting a blob fails, its metadata stays available for a cleanup retry. A missing blob can still be deleted from the catalog.

### Expose a read-only MCP server

Run `meowfik mcp-serve` with a `viewer` or `operator` credential (`MEOWFIK_TOKEN_FILE` and `MEOWFIK_URL`) to expose a strictly read-only MCP stdio server (`2025-06-18`) to external clients. It publishes only `meowfik_threads`, `meowfik_thread_events`, `meowfik_goals`, and `meowfik_sensors` (metadata only, no host paths). Mutations, approvals, raw terminals, credentials, and recursive agent calls are never exposed.

Clients initialize the session and send `notifications/initialized` before requesting tools. Malformed JSON-RPC envelopes return protocol errors. A result exceeding 64 KiB returns an explicit tool error so the client can advance its cursor. Successful tool results contain complete JSON. [MCP base protocol](https://modelcontextprotocol.io/specification/2025-06-18/basic).

## Model, profile and skills

Start the gateway with a built-in provider and enter its API key when prompted. For unattended use, supply the provider's key environment variable or use `--api-key-file` with a 0600 file. Bare `serve` still starts offline when no provider is configured.

```sh
meowfik providers
meowfik serve --provider openrouter
# In another terminal
meowfik model-status
meowfik tui
```

| Preset | Default model | Key variable |
|---|---|---|
| [OpenRouter](https://openrouter.ai/docs/quickstart) | `openrouter/auto` | `OPENROUTER_API_KEY` |
| [OpenAI](https://developers.openai.com/api/docs/models/gpt-5.4-mini) | `gpt-5.4-mini` | `OPENAI_API_KEY` |
| [DeepSeek](https://api-docs.deepseek.com/api/create-chat-completion/) | `deepseek-flash` | `DEEPSEEK_API_KEY` |
| [Meta Muse](https://dev.meta.ai/docs/protocols/chat-completions) | `muse-spark-1.3` | `MODEL_API_KEY` |

Choose a specific model with `--model ID`. Select a service in a process manager with `MEOWFIK_PROVIDER` and override the model with `MEOWFIK_MODEL`. `--prompt-key` explicitly requests a new key and defaults to OpenRouter. `--provider offline` disables inference.

### Meta Muse

`meowfik serve --provider muse` prompts for a hidden key or reads `MODEL_API_KEY`. `--api-key-file` accepts a private 0600 credential file. The preset pins `https://api.meta.ai/v1/chat/completions` and sends bearer authentication. [Authentication](https://dev.meta.ai/docs/authentication).

```sh
meowfik serve --provider muse --model muse-spark-1.3 \
  --reasoning-effort high --max-output-tokens 8192
```

Use `--model muse-wonder-1.0` or `--model muse-ember-1.1` to select another documented text model. `--reasoning-effort` accepts `minimal`, `low`, `medium`, `high`, `xhigh` and `max`. Omit it to use the model's default. Reasoning tokens consume the output allowance and contribute to billed output. Configure your output and daily limits accordingly. [Model guide](https://dev.meta.ai/docs/choose-a-model) · [Reasoning](https://dev.meta.ai/docs/reasoning).

The [Muse profile template](../templates/inference/muse.toml) offers Spark, Wonder and Ember profiles. Place a `muse.key` file beside the copied template, then select it with `--inference-config PATH --inference-profile spark`. Enroll the other names with `--enable-inference-profile wonder --enable-inference-profile ember` to switch in the CLI or TUI.

Muse uses the existing SSE stream, tool review, receipt and usage paths. Meowfik requests serial function calls using `parallel_tool_calls=false`. This adapter uses Chat Completions, which replays visible messages and tool results. Meta recommends Responses for cross-turn reasoning continuity. Native Responses, hosted tools and multimodal generation require additional adapters. Live account access remains unverified until a key is supplied. [Tool calling](https://dev.meta.ai/docs/tool-calling) · [Chat Completions](https://dev.meta.ai/docs/protocols/chat-completions).

### Custom endpoints

For a custom gateway, use a full Chat Completions URL and model ID. HTTPS is required for non-loopback destinations. `MEOWFIK_ENDPOINT`, `MEOWFIK_MODEL` and `MEOWFIK_API_KEY` still configure a custom gateway when no provider is selected.

```sh
meowfik serve --provider custom --endpoint http://127.0.0.1:8080/v1/chat/completions \
  --model local-model --no-api-key
```

For repeatable setup, use a trusted TOML file. Each profile specifies its own provider, model, optional limits and credential source. Keep keys in the named environment variable or a private file. Relative `key_file` paths resolve beside the TOML file.

```toml
default_profile = "work"

[profiles.work]
provider = "openrouter"
key_env = "OPENROUTER_API_KEY"
daily_output_tokens = 100000

[profiles.local]
provider = "custom"
endpoint = "http://127.0.0.1:8080/v1/chat/completions"
model = "local-model"
no_api_key = true
no_stream_usage = true
```

Run `meowfik serve --inference-config providers.toml` or select another gateway default with `--inference-profile local`. The same selectors are available through `MEOWFIK_INFERENCE_CONFIG` and `MEOWFIK_INFERENCE_PROFILE`. A selected file profile owns its endpoint and credential source. Legacy provider and endpoint variables leave it in effect. Explicit model and limit flags can override its ordinary settings. `meowfik model-status` shows the gateway default.

To enable live switching, add `--enable-inference-profile local` at gateway startup. Repeat the flag for each additional profile. An enrolled custom profile needs `key_env`, `key_file` or `no_api_key = true`. Use `meowfik model list`, `meowfik model use local` and `meowfik model reset`. Pass `--thread THREAD` and `--worker WORKER_ID` to select the same context as a worker-backed chat. In the TUI, use `/model list`, `/model use local` or `/model reset`. During a pending approval, **Ctrl+G** opens the composer for a model command.

The setting applies to future turns in that thread and worker workspace. The next inference request sends that scope's conversation context to the selected endpoint. Pending approvals and queued turns keep their accepted provider. When a saved profile changes or becomes unavailable after restart, select it again or reset to the default before sending a new model prompt. Waiting turns resume when their accepted configuration is available again. Cancel and resubmit an item to move it to another profile.

Enabled profiles share the lowest configured effective daily token and spending caps. A daily spending cap requires pricing for every enabled model.

The adapter reads SSE data lines and requires a finish reason and `[DONE]`. It rejects interrupted, repeated or parallel tool calls. `--no-stream-usage` omits the usage request field if the endpoint rejects it. `--no-model-tools` prevents inference from using workers or MCP. Use `--max-steps` and `--max-output-tokens` to change the defaults of six requests per turn and 2,048 generated tokens per request. `--context-bytes` limits serialized messages plus tool schemas, with a 128 KiB default. Under pressure, the gateway drops old conversation pairs first, then abbreviates large tool outputs while keeping the current request and tool-call associations intact. The TUI indicates when context was shortened. Check your provider's separate token limits. The run deadline is 360 seconds. Four concurrent runs are allowed, one per thread. Set `--daily-output-tokens N` to cap generated tokens across all turns for the UTC day. The gateway reserves the request's allowance before calling the provider and releases unused capacity when a complete stream reports usage. A disconnected or unmetered request retains its reservation through restart.

### Compare two model profiles

Choose two names from `meowfik model list`. In the TUI enter `/compare alpha beta text`. From the CLI use:

```sh
meowfik chat --thread comparison '/compare alpha beta text'
meowfik chat --thread comparison '/compare alpha beta tool'
meowfik log comparison
```

Each command sends one fixture request to each named endpoint and uses the shared daily token and spend budgets. The `text` fixture checks an exact answer. The `tool` fixture requires tools to be enabled on both profiles and checks a call to a fictional catalog tool. Only the versioned fixture message and, for the tool case, its synthetic schema are sent. The comparison leaves the selected model and ordinary chat context intact.

The summary shows each outcome and available timings and usage. The `comparison` event in the thread log adds the fixture version, endpoint origin and estimated cost when rates and counts are available. How a profile did on a single fixture is a capability check. Repeat with the same configuration when comparing latency, since the two requests run concurrently and share local capacity.

### Track and limit spend

Use `meowfik usage` for JSON or `/cost` in the TUI for today's token counts, model spend estimates and held reservations. Pricing is opt-in. Configure rates for a fixed model and use its provider's maximum billable input per request, including any hidden prompt and tool-schema tokens. Rates are in microdollars per million tokens and the daily limit is in microdollars. These are illustrative rates for a $1 daily ceiling.

```toml
[profiles.metered]
provider = "custom"
endpoint = "https://inference.example.org/v1/chat/completions"
model = "your-fixed-model"
key_env = "METERED_API_KEY"
daily_spend_microusd = 1000000

[profiles.metered.pricing]
input_token_ceiling = 32768
input_microusd_per_million = 1000000
output_microusd_per_million = 4000000
```

The gateway holds enough for the configured maximum billable input plus the allowed output before sending each request. It can shrink output to fit the combined token and currency limits. A complete stream with both counts settles the estimate at the configured rates. Missing usage keeps the full reservation for that UTC day. If a provider reports counts above the configured ceiling, or earlier requests that UTC day lack pricing, the currency cap pauses new requests for the rest of the day. Leave out `daily_spend_microusd` to estimate spend without applying a cap. OpenRouter profiles with pricing require a fixed upstream model and set the [request price filter](https://openrouter.ai/docs/guides/routing/provider-selection#max-price).

Meowfik's ceiling depends on accurate rates, a true upper bound for billable input and the endpoint honoring the requested output cap. Invoices can include fees outside this estimate. Set your [provider-side credit or key limit](https://openrouter.ai/docs/api_reference/limits) for account-wide enforcement.

**Data leaving the gateway** includes the selected profile, skill, relevant facts, recent conversation, enabled tool definitions and requested tool results. A selected worker permits the model to read accessible files without an extra prompt. A model can request a replacement, which requires your review. Use only workspaces whose contents you are comfortable sending to that provider.

The binary includes the starter IDENTITY, SOUL and AGENTS Markdown files. `serve --profile DIR` loads those three required files plus optional USER, TOOLS and MEMORY Markdown from a trusted directory. The built-in profile includes the starter USER and TOOLS guidance. The scheduler and browser templates are reserved for their respective features.

Start the workspace worker with `--project-instructions` to include its root `AGENTS.md` in model turns. The gateway reads it once per turn, only from the selected workspace, and caps it at 8 KiB. It is supplied as untrusted project context. Actual worker grants and approvals remain independent. `serve --skills DIR` loads up to 128 trusted `DIR/name/SKILL.md` files at startup, each up to 16 KiB. Use `/skills` to list and `/skill name task` to apply instructions to one turn. Skill files do not launch scripts or grant tools.

## Read a public web page

Start the gateway with one or more permitted origins, for example `meowfik serve --web-origin https://example.org`. Use `/fetch https://example.org/` from the CLI or TUI. The model can also propose a fetch when model tools are active. Each read shows the exact URL for approval before the gateway resolves or requests it.

The fetcher accepts HTTPS DNS names on port 443. It checks and pins the resolved public addresses, disables redirects and proxies, and requests the page without cookies or credentials. Responses are capped at 256 KiB. It returns source-linked text from HTML, plain text, Markdown or JSON. Treat the page content as untrusted. Dynamic browser sessions, forms and sign-in have separate milestones.

## Search the public web

Set `BRAVE_API_KEY` on the gateway and add `--web-search brave` to `meowfik serve`. Use `/websearch UNO Q ARM64 Debian` in the TUI or `meowfik chat '/websearch UNO Q ARM64 Debian'` from the CLI. The approval shows the exact query and destination before dispatch. Every approved request may use a search credit.

The gateway returns up to five candidate links and snippets. They stay unvisited until you open one separately. Public page reads still use `/fetch` with a registered origin and their own approval. Models with tools enabled can request the same search through `web_search`. This follows the managed-provider setup pattern in [OpenClaw](https://docs.openclaw.ai/tools/web) and uses the [Brave Web Search POST API](https://api-dashboard.search.brave.com/api-reference/web/search/post).

For a Brave-compatible service, set `--web-search custom --web-search-endpoint URL`. If the service requires a subscription token, set `--web-search-key-env NAME` to its environment variable. The custom route uses only its selected credential. The endpoint requires HTTPS outside explicit loopback addresses. Search redirects and automatic retries are disabled.

## Preview a local page in Chromium

On the worker host, install the pinned helper with `npm ci --prefix browser`. Use Node.js 20 or newer, current Chromium, and Bubblewrap with working unprivileged user namespaces. Register one self-contained HTML file under the workspace. This example uses the Google Chrome package path on Linux. Adjust the executable and installation paths for your machine.

```toml
html = "dist/index.html"
node = "/usr/bin/node"
playwright_core = "/home/operator/Meowfik/browser/node_modules/playwright-core"
chromium = "/opt/google/chrome/chrome"
```

Start the worker with `meowfik worker --root /path/to/project --browser-preview /path/to/browser.toml`. Select it in the TUI and enter `/preview`, or run `meowfik chat --worker WORKER_ID /preview`. The worker opens a fresh browser, runs the page's inline script and returns an accessibility snapshot. Register pages you trust to execute. Use the actual Chromium binary inside its package, such as `/usr/lib/chromium/chromium` on Debian.

The worker sends up to 32 KiB of workspace HTML into the sandbox through a private pipe. It runs Chromium with its sandbox enabled and Bubblewrap networking disabled. The preview handles the initial document request and blocks subresources, external navigation and service workers. Bundle scripts, styles and images inline. Use `/fetch` for a separate public page read. See [browser scope and acceptance](browser.md#worker-preview).

To exercise a button, copy the snapshot ID from `/preview` and supply the exact accessible button name and the heading expected to appear afterward. Review the request in the TUI or use `meowfik approve APPROVAL_ID` from another terminal.

```text
/preview click {"snapshot":"SNAPSHOT_ID","button":"Download options","heading":"Linux downloads"}
```

Each approved click starts a fresh browser and checks that its source and rendered state match the reviewed snapshot. It clicks a unique, actionable button once. It records a verified result only when the expected heading was absent before input and appears afterward. Collect a fresh `/preview` after a stale result or an interrupted action. The page state ends with the browser process.

If several rows have a button named “Download”, add `"row":"ARM64"` to select the row with that exact visible cell name. The review shows the cell name beside the button. Use a value that identifies one row in the snapshot.

## Render a public page in Chromium

Use the Chromium worker setup above and add `public_origins` to its trusted configuration. `html` is optional when the worker has at least one public origin.

```toml
public_origins = ["https://example.org"]
```

Select that worker and enter `/browse https://example.org/`. Approval covers the exact URL and bounded same-origin GET resources used by the page. The worker renders JavaScript in a fresh sandbox and reports what appears in its accessibility tree. Use `/browse` for a one-time snapshot or `/browser open https://example.org/` to keep the page open.

The worker requires an active systemd user manager and cgroup v2. Chromium runs with its own sandbox inside a network-isolated Bubblewrap process. A separate Rust broker resolves and pins public IPs, validates TLS and supplies same-origin resources through pipes. The broker accepts the reviewed document and bounded GET resources from its origin. Sites that need sign-in, cross-origin assets or redirects may render incompletely.

### Control a retained page

The open response prints a session ID, controller epoch and snapshot ID. A retained page belongs to the selected worker and thread. Use `/browser snapshot SESSION`, `/browser take SESSION`, `/browser handback SESSION` and `/browser close SESSION` in the TUI. These controls also work from the CLI, for example `meowfik browser take SESSION --thread main --worker WORKER_ID`. While an agent browser input approval is visible, Ctrl+B takes control and invalidates the pending review.

Use `/browser frame SESSION` for a still or `/browser watch SESSION` for a live TUI preview. **L** toggles live updates, **R** requests a fresh frame and **Esc** returns to the conversation. Live updates use one capture in flight at up to one frame per second. An already requested frame can finish after pausing. A capture error or gateway disconnect pauses the preview. During a pending approval, **Ctrl+G** opens the composer for either preview command. The review remains available when you return.

Export a new JPEG with `meowfik browser frame SESSION --worker WORKER_ID --thread main --out page.jpg`. The output includes the file's SHA-256 digest and capture metadata.

Inside the viewport, press **T** to take control, **Page Up** or **Page Down** to scroll the main document, and **H** to hand control back. Each scroll uses the current frame once and returns a fresh viewport. Movement advances the review epoch and retires older browser approvals. If a capture is busy, wait for the new frame before issuing input. Use **R** if the frame expires or the scroll result needs inspection. From the CLI, take control, capture a frame, then use its values in `meowfik browser scroll SESSION --worker WORKER_ID --thread main --epoch EPOCH --sequence SEQUENCE --direction down`.

After taking control, use the new epoch and snapshot from the response to request one click. Review it using the usual approval controls. The button is matched by its exact accessible name, and the requested heading must become visible after the click.

```text
/browser click {"session":"SESSION_ID","epoch":2,"action":{"snapshot":"SNAPSHOT_ID","button":"Download options","heading":"Linux downloads"}}
```

For repeated button names, set the optional `action.row` to an exact visible cell name. The worker checks that the cell identifies one row before showing a review. A changed snapshot requires a new review.

```text
/browser click {"session":"SESSION_ID","epoch":2,"action":{"snapshot":"SNAPSHOT_ID","row":"ARM64","button":"Download","heading":"ARM64 downloads"}}
```

Use `/browser fill` to filter a page that updates as a native search field changes. Take control first and use the current epoch and snapshot. The approval displays the page, exact accessible field name, public query and expected result heading. The query is saved in the thread. Success requires the requested field value and a newly visible heading. The worker delivers one input event. A form submission or document navigation requires a separate action.

```text
/browser fill {"session":"SESSION_ID","epoch":2,"action":{"snapshot":"SNAPSHOT_ID","field":"Filter builds","value":"ARM64","heading":"ARM64 results"}}
```

Run the same command through `meowfik chat --thread main --worker WORKER_ID` from the CLI. The model can propose the same reviewed action on an updated worker when it holds browser control.

To follow a visible link on the same origin, use its exact accessible name and absolute destination from the snapshot. Review the source and destination before approving. A successful navigation returns the new URL, epoch and snapshot for the next action. The same command works in `meowfik chat --thread main --worker WORKER_ID`.

```text
/browser follow {"session":"SESSION_ID","epoch":2,"action":{"snapshot":"SNAPSHOT_ID","link":"Downloads","url":"https://example.org/downloads"}}
```

Handback gives the model access to fresh observations again. The worker keeps one retained page for up to five idle minutes or 15 minutes total. A session can load up to eight reviewed documents. It closes when the worker disconnects. After an interrupted input, inspect the page if it is still available. Reopen a lost session and collect a fresh snapshot before sending new input.

## Optional MCP

`serve --mcp /absolute/path/to/server.json` starts a **trusted executable on the gateway** for discovery, then starts it again for each approved call. Example configuration for an already installed server follows.

```json
{"command":"/opt/meowfik/bin/notes-server","args":[],"allow":["lookup"]}
```

Use `/mcp` to inspect definitions and `/mcp lookup {"query":"board"}` to request a call. Repeat `--mcp FILE` for up to eight servers and give each configuration a distinct `"namespace"`. For example, use `/mcp notes.lookup {"query":"board"}` for namespace `notes`. Models see `mcp_notes__lookup`. Meowfik checks the selected server's live definitions again before dispatch.

The [stdio adapter](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports) supports [2025-06-18 initialization](https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle), up to four pages of [tools](https://modelcontextprotocol.io/specification/2025-06-18/server/tools) per server, up to 32 combined allowed tools, and text results. The server validates its own argument schema. Only the allowlist, object shape, size, definition stability and explicit approval are checked here.

The server receives a minimal PATH and no inherited model key. **It runs with the gateway OS user's privileges, without a sandbox.** Discovery executes code before any call approval. Never use untrusted commands, project-supplied configurations or writable server binaries. Leave MCP disabled when testing untrusted projects.

For a trusted remote server, replace `command` and `args` with an endpoint and an optional bearer token variable. The gateway uses that exact endpoint for discovery and for each reviewed call. HTTPS is required outside explicit loopback addresses.

```json
{"namespace":"notes","endpoint":"https://notes.example.org/mcp","token_env":"NOTES_MCP_TOKEN","allow":["lookup"]}
```

The remote adapter supports the [2025-06-18 Streamable HTTP transport](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports) with JSON or SSE replies and bounded sessions. The token stays in the request headers. Discovery, revalidation and session closure use the same endpoint, with redirects disabled. A result stream disconnect after dispatch records an uncertain outcome. OAuth, resource subscriptions and newer MCP revisions remain separate work.

### Read an MCP text resource

Add an `allow_resources` map of local names to exact server-advertised URIs. A resource-only server can omit `allow`. The same mapping works for stdio and Streamable HTTP. [MCP resources specification](https://modelcontextprotocol.io/specification/2025-06-18/server/resources).

```json
{"namespace":"notes","endpoint":"https://notes.example.org/mcp","token_env":"NOTES_MCP_TOKEN","allow_resources":{"guide":"memo://team/guide"}}
```

Enter `/mcp-resource` to list the registered names, then `/mcp-resource notes.guide` to review the exact server and URI. The provider can request a read by registered name, including during a skill turn. That approval explicitly describes the model disclosure. Meowfik rechecks the selected descriptor before sending `resources/read` to its configured server. The response must contain text for the approved URI and stay within 32 KiB. The receipt records the resource and result digest.

## Limits and recovery

- Workers use directory-relative file descriptors and reject traversal, symlinks, hard-linked files, hidden components and several key extensions. Lists allow 100 visible entries and text files up to 32 KiB. These checks cannot identify every secret. Keep mounts, credentials, shared writable trees and active repositories outside the fixture.
- Replacements require a unique match, recheck the source hash and use a same-directory rename. An external writer can still race the final check. The rename replaces the inode and may lose metadata such as ACLs. Only ordinary permission bits are copied.
- A restart fails unfinished turns. After reconnecting the original worker, use `meowfik reconcile RUN` to look up file receipts. This queries the worker's private SQLite journal without repeating the edit. A matching hash adds a recovered receipt to the thread while the interrupted turn stays failed. The output is historical evidence, so use `/read` to check current contents.
- If power fails between the rename and the worker's receipt commit, the result stays unknown. Inspect the file before issuing a new edit. Keep the worker's `MEOWFIK_HOME` and credential across restarts to reuse its journal.
- The legacy `demo`, `status`, `events` and `send` commands use a separate scripted database. The desktop prototype only understands that demo.

## Local verification baseline

On x86-64 Linux, the release gateway's offline coding smoke test started with 12,832 KiB RSS and peaked at 14,432 KiB. The TUI ran a failing sandbox check, approved a two-file patch, then reran the check successfully. An unrelated change in the checkout was preserved. The memory sample covers the gateway process alone. Separate release TUI runs verified a reviewed worktree edit and diff, a scheduled checkpoint and inbox acknowledgment with zero model requests, forking during a pending review, workspace-scoped recall, steering, a queued read after an approved edit, a local Chromium click, an approved remote MCP result, a reviewed search, and control handoff and same-origin navigation on a retained public page. The ARM64 release binary was 12,178,608 bytes on disk. Actual UNO Q resource use and tailnet deployment remain unverified.

Run `cargo test --locked`, `cargo fmt --check -p meowfik` and `cargo clippy --locked --all-targets -- -D warnings` to repeat the automated checks. The [gateway tests](../tests/gateway.rs) run separate gateway, operator and worker processes. They include a local streaming model fixture and a minimal stdio server. No API key or Tailscale connection is needed.

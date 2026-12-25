# Meowfik implementation plan

**Backend first.** Complete the Rust gateway, worker, CLI, TUI and agent harness before resuming Linux desktop or SwiftUI work. Keep existing app prototypes parked. Test every capability from the terminal first.

**Parallel execution.** Follow the [multi-model orchestration plan](docs/orchestration.md) for provider readiness, bounded work packages, file ownership, review and one build/deployment gate per batch. Requested model assignments stay conditional until T3 resolves their exact IDs; Grok Build is currently disabled.

The [live implementation](docs/terminal.md) now has authenticated REST and WebSocket sessions, a streaming model adapter, thread memory, opt-in Markdown skills and stdio MCP, and a workspace worker with reviewed single-file replacements. [Process tests](tests/gateway.rs) use loopback and disposable files. The physical UNO Q now runs the gateway with authenticated laptop worker calls and a verified tailnet HTTPS request. Live Muse hosted inference is verified; the 24-hour soak remains unverified. See [board installation](docs/uno-q.md).

**Inference setup.** Built-in OpenRouter, OpenAI, DeepSeek and Meta Muse presets accept a hidden key prompt or an existing credential. The custom adapter retains its environment configuration and accepts a full endpoint, model and request limits through CLI options. Named TOML profiles keep provider endpoints and credential sources together. See the [setup guide](docs/terminal.md#model-profile-and-skills).

**Live profile switching and model discovery.** The CLI and TUI select from operator-enrolled profiles and the connected endpoints' authenticated model catalogs for future turns in a thread and workspace. The searchable F4 / `/model` picker includes Muse Ember, caches provider lists, supports explicit refresh, and labels models that require unsupported media adapters or a pricing profile. See [model selection](docs/models.md). Active and queued work retains its accepted route. A stale selection requires review after restart, and the TUI preserves an unsent draft when another client changes its selected model.

**Model comparison.** The CLI and TUI can score two enrolled profiles on the same versioned text or synthetic tool-call fixture. Both requests share the daily budgets, and neither carries thread context, filesystem data or live tool access. Outcomes, latency, usage and configured cost estimates are available in the thread journal.

**Recovery and streaming.** Terminal subscriptions replay from a cursor, workers can reconnect without replaying jobs, and the original worker can confirm a lost file-edit receipt without repeating the write. Opt-in worker checkpoints support a reviewed rollback for a single confirmed edit.

**Workspace checks.** The worker can offer bounded literal search. Git status and per-file diffs run in a read-only Bubblewrap namespace. A trusted worker catalog can register tests and linters for explicit approval with the same isolation. Terminal users and model turns can discover and select named checks. The legacy single-check configuration supplies the default.

**Tool loop bounds.** The gateway stops consecutive or alternating reads when the targets and returned evidence repeat. A model can recheck the workspace after a confirmed edit with fresh approval. Duplicate effects stay blocked across the turn.

**Worker checks and model usage.** Running sandbox checks can be cancelled without disconnecting the worker. The gateway can enforce a daily output-token budget with reservations that survive restart and reduce the context size without splitting old message pairs or active tool calls.

**Currency reservations.** Named model profiles can track estimated inference spend and set a daily ceiling at configured rate and token bounds. The CLI and TUI show estimated spend and money held for requests with missing usage. A streaming fixture verifies concurrent enforcement and cancellation.

**Turn steering.** The CLI and TUI can replace an active run with a new prompt in one transaction. Undispatched approvals are retired, the worker workspace is matched, and an approved operation already executing keeps its original run and receipt path.

**Queued follow-ups.** The CLI and TUI can submit a follow-up while a turn is running or waiting for approval. Waiting items survive restart and start in order on the original workspace and inference configuration. Pending items can be cancelled by run ID or by revoking their operator or worker credential.

**Thread forks.** The CLI and TUI can start a branch at the latest completed exchange or a named completed run in the selected workspace. The branch resumes from a fixed conversation boundary after restart. Reviews, queued work and receipts continue through their original runs.

**Terminal integration.** The ACP v1 bridge starts scoped sessions, streams updates, and accepts cancellation. It lists, loads and resumes saved sessions within their registered workspace. It keeps approvals in the gateway so an operator can review them from the CLI or TUI.

**Memory.** Thread facts support listing, revision-checked corrections, and deletion without reusing IDs. Completed conversation history follows the registered worker root within each thread. `/remember-workspace KEY VALUE` saves a keyed preference for new operator threads on that worker and workspace. Recall carries the latest source and revision. Process tests verify recall after a restart, isolation across workspaces, deletion, and a scripted model choosing a reviewed browser filter from a preference corrected in another thread. Trusted personal files and opt-in workspace AGENTS.md are wired into prompts. Legacy records with ambiguous scope remain available for manual review.

**Goals and schedules.** Operators can save, revise and complete thread goals. Opt-in recurring UTC reviews coalesce missed intervals, save one checkpoint notice per revision in the schedule owner's private inbox, and make zero inference requests. An operator can enroll a default or named sandbox check and inspect its private occurrence history. The schedule pauses if the approved recipe changes or disappears. Approved GitHub CI watches observe a branch or commit and notify the owner when the commit or check state changes. Approved webhook subscriptions forward future inbox notices from a durable SQLite outbox with optional HMAC-SHA256 signing, explicit retries and no silent replay across restarts. A restart preserves schedules and records unfinished occurrences as interrupted. Additional job types and mobile push remain open.

**Isolated Git worktrees and child runs.** The local CLI manages clean linked checkouts, and an enrolled primary worker can list or create worktrees after review. `/delegate list` discovers verified paired workers and shows which checkouts are busy. `/delegate auto` selects a single ready worker, while `worktree:NAME` and worker IDs support explicit selection. Each reviewed launch gives a parent-owned coding task its own tool reviews, shared model limits and a joined result. Child workers use separate pairing. `/integrate` prepares a primary checkout review and merges independent edits using verified bases. `/integrate CHILD_RUN --branch NAME` reviews committed history for a new local branch using a fast-forward or two-parent merge. It preserves dirty worktrees and stops a conflicting merge before approval.

**Patch sets.** An operator can review up to four file replacements at once. The gateway preflights every base version and records one receipt per applied file.

**File creation.** `/create` and the model's `create` tool review new UTF-8 files up to 32 KiB in existing directories. Atomic no-replace publication rejects an occupied destination. Durable receipts prevent recreation after replay or restart. Child-created files use the parent integration review and conflict checks. File deletion, renaming, directory creation and interactive terminals remain open.

**Extensions.** The gateway can register multiple explicitly allowed stdio or Streamable HTTP MCP servers, distinguish namespaced tools, and recheck the selected schema after approval. The CLI, TUI and skill turns can request text resources by enrolled name with a separate review and a source receipt. Interrupted HTTP calls report uncertainty without redispatch. `meowfik mcp-serve` exposes a strictly read-only MCP stdio server (`meowfik_threads`, `meowfik_thread_events`, `meowfik_goals`, `meowfik_sensors`) with no admin, approval, credential or shell methods.

**Backups.** Online SQLite snapshots can be restored into a clean gateway directory. The restore smoke test checks a state snapshot taken while the original daemon is serving. `backup::create` refuses destinations without sufficient free disk headroom, and schema migrations automatically write a verified private `gateway.sqlite3.pre-vN` rollback snapshot before altering an existing database. `meowfik doctor --json` reports architecture, CPU, memory, SQLite/FTS5, user namespace limit, disk free space with low-disk flag, and host tool availability without secrets. Operators can export thread bundles (`meowfik export`) to new private JSON files and prune expired terminal deliveries, read inbox notices and finished schedule reviews (`meowfik prune --older-than-days N [--dry-run]`) without removing active work, receipts or peer records.

**Gateway sensors.** Opt-in `--sensor-config` enables up to 16 read-only gateway-local sensors (`sysfs_milli` with numeric bounds or bounded sanitized `text`), symlink rejection, per-sensor rate limiting, REST/CLI/TUI access while the laptop worker is offline, and approval-gated `/sensor NAME` turn reads. Host paths never leave the gateway config. Arduino Router RPC and timed actuators remain open.

**Attachments.** Operators can upload, list, download (`0600` no-clobber) and delete owner-scoped thread attachments up to 1 MiB each (64 per device, SHA-256 verified on read, stored under `attachments/` with low-disk refusal). Only the upload route accepts 2 MiB JSON bodies; all other routes remain capped at 64 KiB.

**Web search and browser.** `/websearch` returns unvisited public candidates after query review. `/fetch` reads text on opt-in HTTPS origins. `/browse` renders a reviewed public HTML page in isolated worker Chromium with pinned, same-origin resource access and bounded parallel loading. `/browser open` keeps the page available for verified button clicks, reviewed same-origin links and exclusive operator takeover. Button reviews can identify a unique row by its visible cell name. `/browser fill` can enter a reviewed public query in a native search field and verify the exact value and a new result heading. `/browser frame` shows a viewport in the TUI and exports a JPEG from the CLI. `/browser watch` refreshes the TUI preview up to once per second with one capture in flight. The active operator can scroll the main document using a fresh viewport. `/preview` covers registered workspace HTML. Higher frame rates for app clients, general form input and private sign-in remain open.

**Next backend work** covers interactive browser control, broader agent quality evaluations, background work, and live provider and board measurements.

**Implementation review.** Recovery checks cover rejecting corrupted or symlinked migration rollback snapshots, keeping failed attachment deletions retryable, and completing MCP initialization before tool calls. MCP responses report oversized results explicitly. Backup and restore require disk headroom. Attachment blobs still require separate backup alongside the SQLite snapshot.

**Goal.** Build a personal Rust agent that answers directly, adds no topic-based refusals of its own and keeps the same conversation available on the CLI, T3 Code and iPhone. The [default persona](templates/profile/SOUL.md) is candid and uncensored. A hosted model can still decline a request. Execution permissions stay independent of voice and model choice.

## Earlier local demo

[Rust types and persistence](src/lib.rs) cover `StartTurn`, `Attach`, `Approve`, `Cancel` and `WorkerResult`. [Recovery tests](tests/recovery.rs) use temporary SQLite databases, explicit timestamps and a scripted worker. They cover retries, conflicting command IDs, missing events, stale approvals, simultaneous decisions and restart after a simulated write. The journal and virtual edit share a SQLite transaction. Real filesystem edits will need separate reconciliation.

The [scripted Ratatui demo](src/tui.rs) uses OpenCode's collapsible session layout and a Codex-style one-time approval. The iPhone design follows T3 Code's project sidebar, thread view and composer. Both keep the exact diff next to the decision.

## System decisions

| Component | Responsibility |
|---|---|
| [UNO Q gateway](docs/architecture.md) | Own threads, approvals, model routing, usage and schedules on 4 GB ARM64 Debian. Expose the service privately over Tailscale. |
| [Shared protocol](docs/protocol.md) | Use authenticated HTTPS and WebSocket connections, revocable device grants, durable events and worker receipts. Pause work when the selected worker goes offline. |
| Laptop worker | Own checkouts, Git, terminals, sandboxed commands and interactive Chromium. Recheck permissions and file versions before execution. |
| Linux desktop | Keep the standalone GTK4 app separate from the board build. Move the local review UI onto the authenticated event stream in the final app phase. Keep the worker independent so closing the window leaves ongoing work alive. |
| [Agent runtime](docs/runtime.md) | Stream hosted inference, validate tools, enforce budgets and distinguish provider refusals from execution failures. Support ACP for T3 Code, MCP for tools and scoped skills for instructions. |
| [Personal memory](docs/memory.md) | Keep editable guidance in Markdown, [settings in TOML](templates/profile/defaults.toml) and scoped facts, goals and evidence in SQLite with FTS5. Require fresh evidence for current state. |
| [Integrated browser](docs/browser.md) | Fetch public text on the board. Use Playwright on the laptop for dynamic pages, with live phone preview, exclusive takeover and verification after each action. |

## Week one

- [x] Day 1 — Set up Cargo, build for Linux x86-64 and ARM64 and add local diagnostics.
- [ ] Day 1 — Verify diagnostics on the UNO Q and finalize network protocol fixtures.
- [x] Day 2 — Implement the local ticket, versioned SQLite schema and restart recovery.
- [x] Day 3 — Pair two CLI clients, stream events and test device revocation.
- [x] Day 4 — Connect a separate local worker process and restrict reads to a disposable workspace.
- [x] Day 5 — Load the default persona and test streaming, tool validation and interrupted responses with a scripted provider.
- [x] Day 5 — Exercise estimated spend limits and streaming cancellation with a controlled provider.
- [ ] Day 5 — Exercise pricing, usage and cancellation with a live hosted provider and provider-side credit limits.
- [x] Day 6 — Preview and approve one version-checked patch from the second client.
- [ ] Day 7 — Interrupt the connection and restart mid-edit. Measure board resource use and test recovery on the physical device.
- [x] Day 7 — Reconcile receipts and restore a live gateway snapshot into fresh state.
- [x] Local coding acceptance — In the release TUI, run a failing check, approve a two-file patch, then verify a passing check and an unrelated working-tree change.

## Release checklist

| Stage | Exit condition |
|---|---|
| M0 · Foundation | Two CLI clients share a durable run and recover without duplicate actions. |
| M1 · Coding | Fix a failing test in a sandbox and preserve unrelated edits. |
| M1B · Memory | Correct a preference, reboot and verify that other profiles cannot retrieve it. |
| M2 · Terminal integration | Expose authenticated sessions through ACP for T3 Code and resume from the CLI and TUI. |
| M2B · Browser | Use the corrected preference on a dynamic page, transfer control to the local operator and verify the result without repeating a submission. |
| M3 · Extensions | A skill calls an MCP tool through the same authorization path as a built-in tool. |
| M4 · Long sessions | Compact, steer, switch compatible providers and resume without losing pending decisions. |
| M5 · Background work | Isolate child worktrees, enforce parent budgets and deduplicate scheduled reviews. |
| M6 · Personal tools | Add approved browser profiles and transfers, voice, attachments, channels and bounded hardware operations. |
| M7 · Distribution | Restore a clean installation, revoke a lost device and pass a 24-hour board soak test. |
| M8 · Apps last | Connect the Linux desktop and SwiftUI clients to the proven harness and test cross-device handoff. |

The final app release must pass [both end-to-end journeys](README.md#two-end-to-end-tests). Track detailed pass conditions in the [delivery roadmap](docs/roadmap.md). The [acceptance scenarios](docs/fixtures/acceptance.json) describe expected behavior and still need executable tests.

For implementation references, see the [source map](docs/references.md) and [pinned revisions](docs/references.lock.json).

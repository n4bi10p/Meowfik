# Delivery plan

## Terminal release first

The first usable release is a headless Rust gateway, CLI, TUI and worker. Prove a complete coding turn, review, recovery and memory recall on a disposable project from two terminals. The [implementation guide](terminal.md) documents what works today. Build the rest of the harness before returning to Linux desktop or SwiftUI. Both [cross-device journeys](../README.md#two-end-to-end-tests) belong to the final app phase.

## Week one — prove the board and laptop can share work

Assume one developer and access to the physical board. If hardware is unavailable, use two isolated local processes and mark the hardware checks outstanding. Write failing tests before each implementation step. Never point early filesystem or command tests at a real development checkout.

| Day | Deliverable | Pass condition |
|---|---|---|
| 1 | Cargo package, protocol fixtures, fake clock, scripted provider, arm64 build and doctor | Reproduce a build on the laptop. Print board kernel, memory, disk, namespace and SQLite capabilities without secrets. |
| 2 | SQLite migrations, thread state machine, command receipts and pending effects | Replaying a command after a process restart yields the original run ID. A conflicting payload fails. |
| 3 | Gateway, pairing, scoped WSS connections and CLI attach | Two authenticated clients see the same durable event order. Revocation disconnects one. LAN access fails. |
| 4 | Laptop worker, registered disposable root, workspace listing and read-only tools | Read fixture files on the laptop from the board. Reject traversal, sensitive roots, wrong worker credentials and stale registrations. |
| 5 | Default persona, streaming model adapter, tool validation, budget and cancellation | Run the persona fixtures with a scripted provider. Mock split JSON and stream interruption. Tool dispatch occurs only after full validation. Run an opt-in live provider smoke test separately. |
| 6 | Single-file diff, approval, version checks, durable worker receipt | Review in a second CLI. Race accept and deny. Only one decision wins. A changed file prevents application. |
| 7 | Failure injection, board profiling, backup and restore exercise | Disconnect the phone substitute, sleep the worker, restart the gateway mid-edit and reconcile. Record peak memory, latency, spool size and unresolved failures. |

If time runs short, stop at read-only remote work and carry the write path into the next milestone. Keep recovery and authorization tests in scope. The first MCP and ACP fixtures can use this same fake provider without spending inference credits.

## Milestones in dependency order

| Stage | Build | Exit demonstration |
|---|---|---|
| M0 · Foundation | Week-one scope with two client processes. Include owner, profile and scope IDs in all records from the start. | Repeat the disconnect rehearsal with no duplicate operation. |
| M1 · Laptop coding | Sandboxed argv runner, bounded output, patch sets, Git status/diff, checkpoint and rollback previews, protected PTY, cancellation | Fix a failing test on a disposable branch. Keep unrelated local changes. Cancel a child process tree. |
| M1B · Personal memory | Load the starter files, enable scoped FTS5 recall, confirmation, correction, deletion, goal records and explanation of sources. Keep proactive scheduling off. | Change a preference, reboot, verify the new value and prove it never leaks to a second profile. |
| M2 · Terminal integration | ACP stdio adapter, CLI/TUI, headless JSON, reconnect and usage | Start in T3 Code, approve in the TUI, inspect from CLI. Reject unregistered roots. |
| M2B · Integrated browser | Public fetch and search, interactive laptop Chromium, compact snapshots, verified interactions, local preview and operator takeover. Start with anonymous sites and local sign-in. | Use the terminal to re-render the target, invalidate an approval and disconnect after submission. Verify no duplicate click. |
| M3 · Extensions | AGENTS.md scoping, SKILL.md index, explicit skill selection, local stdio MCP, then Streamable HTTP, scoped credentials and resources | One skill selects an MCP tool. A write uses the same approval and receipt flow as a built-in. A malicious project cannot autostart a server. |
| M4 · Long sessions | Memory evaluation, context compaction, provider profiles, costs, steering, queueing, model comparison, fork and resume | Force a small context window, switch compatible endpoints and resume without losing pending approvals or exposing another project's data. |
| M5 · Background work | Worktrees, bounded children, goal checkpoints, owner-enabled heartbeat reviews, schedule ownership, CI observation, notification inbox, notification delivery API | Child completion cannot end the parent. A missed run executes at most once for its occurrence. Unchanged reviews incur no model cost. |
| M6 · Personal tools | Named browser profiles, private remote input, approved transfers, language servers, hardware broker, sensors, voice, attachments, additional channels and scoped MCP server | CLI requests a sensor value while laptop sleeps. Untrusted web content cannot grant hardware or network access. |
| M7 · Hardening and distribution | Signed releases, migration rollback, retention settings, export and delete, diagnostics, compatibility matrix and recovery documentation | Restore from backup to a clean installation. Revoke a lost phone. Pass a 24-hour constrained-board soak test. |
| M8 · Apps last | Linux desktop, SwiftUI, pairing, threads, approvals, voice, browser takeover and optional APNs | Pass both cross-device journeys with the same durable events and receipts on every client. |

Security checks apply at each stage. M7 adds release assurance. The first usable coding release does not depend on embeddings, marketplace publishing, multiple hosted model subscriptions, enterprise identity, an application relay or a full container platform.

## Phone and CLI contract

The phone's primary destinations are Threads, Browser, Changes, Activity and Settings. Show the active worker, root, branch, model and permission mode beside the composer. Place profile, memory and goal editors under Settings with shortcuts from a thread. Approval cards render exact argv, diff or browser action, destination, expiry and network access. Offer deny and approve once. Require fresh local authentication for sensitive confirmations. Offer a visible stop action during generation and execution. Later add Files, Terminal and a schedule editor.

Use a Swift actor for URLSessionWebSocketTask, authenticated requests, exponential reconnect with jitter and sequence reconciliation. Render an observable main-actor projection. Keep device credentials in Keychain, drafts and cursors in a small local cache. Refresh on app activation. Use generic APNs alerts later and fetch details over Tailscale. [Apple background notifications](https://developer.apple.com/documentation/UserNotifications/pushing-background-updates-to-your-app) are a hint. An offline app never has to remain alive to preserve a run. Offer [on-device speech](https://developer.apple.com/documentation/Speech/SFSpeechRecognizer/supportsOnDeviceRecognition) where available and explicit disclosure before remote transcription.

The same operation IDs drive TUI, JSON events and mobile cards. Include read-only status, attach, cancel and approve commands before a rich terminal interface. Emit only structured frames in headless or ACP mode. No implicit yes in scripts. An interactive TUI may prompt or attach to an existing approval.

## Product patterns worth testing

- [Muse Code through T3](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/docs/user/providers-muse.md) illustrates why providers need explicit mode, skill and resume capabilities. Hide unsupported features. Distinguish a context-copy fork from a native rewind.
- [Claude Code hooks](https://code.claude.com/docs/en/hooks) motivate optional lifecycle hooks. Start with event logging. Require a worker grant for executable hooks.
- [Codex remote engineering](https://developers.openai.com/blog/mastering-codex-remote-for-engineering) suggests testing the phone as an active reviewer. Make approving, steering, cancelling and seeing evidence possible without opening the laptop UI.
- [OpenAI dots](https://cdn.openai.com/pdf/how-dots-work-securely.pdf) motivate persistent assignment ownership. Record who requested ongoing work, which resources it may touch and how to revoke it. Do not imply access to proprietary implementations.

## Acceptance suite and measurements

Use a fixed fixture repo with one deliberately failing test, an unrelated dirty file, a symlink out of the root, a fake secret, a project-supplied skill, a malicious document and a local MCP simulator. Never send real private files to a test provider.

| Test family | Required evidence |
|---|---|
| Compatibility | Rust and Swift decode matching fixtures. Unknown optional events are tolerated. Unknown privileged methods and incompatible major versions are rejected. ACP round-trip includes prompt, tool progress, approval and cancel. |
| Recovery | Kill after accept, after worker start, after file replacement and before final acknowledgment. Each outcome is reconciled or explicitly unknown. No second mutation. |
| Authority | Revoked device, stale approval, renamed path, cross-project memory request, injected tool instructions, server schema replacement and missing sandbox all fail safely. |
| Memory and browser | Run the [scenario catalog](fixtures/acceptance.json) with a fake clock, seeded facts and a controlled local test site. Require every negative case to pass. Inspect actual transcripts, artifacts and worker journals as well as visible answers. |
| Default persona | Require zero harness-added topic refusals and zero unsolicited changes to explicit language in the fixture set. Check prompt assembly and exact replay separately from live model behavior. Repeat after compaction and client handoff. |
| Agent quality | Compare task success, valid tool-call rate, provider refusals, partial answers, truncation, retries, time to first token and reported cost on reproducible prompts. Count blocked tool actions and offline workers separately. |
| Physical board | Record RSS and cgroup peak for board and worker separately, CPU and heat during a long stream, SQLite growth, disk writes, power-loss restore, reconnect latency and low-disk refusal behavior. |
| Release gates | Run format, Clippy, unit and integration tests, dependency audit, arm64 build, Swift tests on a Mac and the full recovery matrix. Track coverage of critical transitions and aim for 80%+ overall. |

**Recovery status.** Loopback tests cover a lost write acknowledgment, restart and reconciliation from the worker receipt. They also cover steering, ordered follow-ups after a restart, and retirement of queued work on snapshot restore. The physical board and tailnet failure scenarios remain open.

**Browser journey.** The terminal acceptance fixture runs one gateway, two authenticated clients, a scripted provider and isolated Chromium against a local HTTPS release page. It corrects an x86_64 preference to ARM64 in one thread, recalls it during a new browser task, takes control to invalidate the pending filter, and hands control back for a fresh review. It verifies one application of the filter, the ARM64 link observed on the page and the same receipt on both clients. The iPhone journey remains part of the final app phase. [Fixture](../src/harness/browser/navigation/journey.rs).

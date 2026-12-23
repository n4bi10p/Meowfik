# Gateway contract and recovery

Proposed protocol v1. The CLI, SwiftUI app and ACP adapter use the same commands. Use HTTPS for pairing, health, snapshots and large artifacts. Use one multiplexed authenticated WebSocket per client for commands, receipts, subscriptions and live deltas. Workers have a separate authenticated endpoint and a narrower vocabulary. Treat every incoming payload as untrusted.

## Names and storage

| Entity | Meaning and constraint |
|---|---|
| Gateway, device, worker | Stable locally generated IDs. Reconnecting creates a new connection generation. A worker can report only its own registered workspaces and operations. |
| Workspace | Immutable binding of worker ID, root ID and registration generation. A new registration requires explicit remapping. |
| Project, thread | Project selects a workspace. Threads can bind to separate worktrees within it. Store the exact target on every turn. |
| Turn, run, attempt | One user request, one root run and zero or more child runs. A provider retry creates a new attempt. Only a root run can finish the user turn. |
| Command, event | A request has a unique client command ID. A committed event has a monotonic sequence within a thread. |
| Tool call, approval, operation | Proposal in a run, a single-use decision, and a worker-owned execution receipt. Distinguish provider tool IDs from internal IDs. |

SQLite tables on the board should include devices, worker registrations, workspaces, threads, turns, runs, attempts, messages, events, command receipts, pending effects, approvals, operations, usage, schedules, memories, memory_fts and artifact metadata. Enforce uniqueness on (principal, command ID), (thread, sequence) and operation ID. The worker keeps a separate durable operation journal. Keep a schema version per store. Store only bounded previews and references in events.

## Protocol surface

| Endpoint or method | Meaning |
|---|---|
| GET /v1/health | Minimal readiness, no credentials, paths or host details |
| POST /v1/pair/exchange | One-use enrollment with rate limits and local confirmation |
| GET /v1/threads/{id}/snapshot | Authorized thread state, current approvals, run status and high-water sequence in one read transaction |
| GET /v1/artifacts/{id} | Authorize by project and run, enforce size, expiry and type |
| WS /v1/control | Operator and read-only client RPC with per-method authorization |
| WS /v1/worker | Outbound worker connection. Registration, heartbeat, bounded dispatch, progress, cancel and reconciliation |
| POST /v1/browser/{worker}/control | Operator-only control of a retained page. Match the thread and session ID on the worker. Takeover advances the controller epoch and invalidates older click approvals. The `frame` action returns a bounded JPEG with capture time, sequence and controller metadata. |
| POST /v1/browser/{worker}/scroll | Active operator control of the root viewport. Bind one scroll direction to the current epoch and most recent unused frame sequence. Return observed offsets, the current epoch and a bounded frame when capture succeeds. |
| WS /v1/browser/stream | Planned binary preview with a tab-bound subscription, bounded frame window and viewer acknowledgments. Control stays on the authenticated command channel. |
| browser.open, browser.snapshot, browser.click, browser.pause, browser.take_over, browser.resume | Operator actions on the control connection. Scope by worker, project, session, tab and current controller epoch. See [browser evidence](browser.md). |
| memory.inspect, memory.confirm, memory.correct, memory.forget, goals.revise, schedules.enable | Require an authorized owner, explicit scope and expected version for changes. A worker or model cannot impersonate the owner. See [private profile](memory.md). |
| hello, subscribe, resume | Negotiate versions and capabilities. Subscribe after a per-thread cursor. Detect missing sequences. |
| projects.list, threads.create, turns.start | Select an explicit workspace, create a conversation, start one turn |
| turns.steer, turns.enqueue, runs.cancel | Record new instructions at the next safe boundary, queue a follow-up or cancel |
| approvals.decide, operations.inspect | Decide once and inspect the reconciled outcome |
| terminal.open, terminal.input, terminal.resize, terminal.close | Separate operator-only PTY capability with explicit host and workspace |

Example request from a paired phone. The short IDs below stand for opaque generated IDs.

```json
{
  "v": 1,
  "kind": "command",
  "id": "cmd-81",
  "method": "turns.start",
  "params": {
    "thread_id": "th-7",
    "workspace_id": "ws-laptop-9",
    "mode": "supervised",
    "text": "Fix the failing parser test and show me the patch."
  }
}
```

Receipt after committing the request and the work to be performed.

```json
{"v":1,"kind":"receipt","id":"cmd-81","run_id":"run-6","state":"accepted","seq":41}
```

Later durable event. The diff artifact is immutable and available to an authorized reviewer.

```json
{
  "v": 1, "kind": "event", "thread_id": "th-7", "seq": 49,
  "name": "approval.requested",
  "data": {
    "run_id": "run-6", "operation_id": "op-31", "approval_id": "ap-2",
    "worker_id": "laptop", "workspace_id": "ws-laptop-9",
    "tool": "files.apply_patch", "path": "src/parser.rs",
    "artifact_id": "diff-28", "expires_in_seconds": 120
  }
}
```

## One edit under unreliable networking

1. Client retries a lost receipt with the **same** command ID. A duplicate with an identical payload returns the original receipt. Reusing an ID with a different payload is an error. Store a canonical payload digest for comparison.
2. The board serializes state transitions per thread. Commit event, state changes, command receipt and pending effect in one transaction. Perform external I/O only after commit. Deliver effects with stable operation IDs. Acknowledgment means accepted.
3. The worker reads the current file through the registered root. It stages a diff and reports a base fingerprint. The board records a proposal bound to worker, workspace generation, operation, canonical arguments, artifact digest, base fingerprint, effective policy version, requester and expiry.
4. Phone and CLI can both see the proposal. Either may decide with the required role. A transaction atomically consumes the pending decision and queues exactly one operation. The losing client gets the recorded decision. A changed diff, file, workspace or policy invalidates permission. Timeout or denial ends that operation.
5. The worker verifies its local policy and lease, records acceptance durably before execution, checks the file again, stages the replacement and captures the outcome. Repeated delivery of the same operation returns its recorded state. A fresh worker connection invalidates delayed messages from the previous generation.
6. If the connection drops after execution, ask for the existing receipt. If there is no trustworthy terminal result, mark the operation **outcome unknown**. Compare before and after fingerprints or obtain operator reconciliation. An irreversible command may have run. Never replay it on a guess.
7. Commit the result and append the tool result to the provider conversation. A later failed model completion cannot erase a successful edit. Run tests under their own execution permission. Return the diff, exit status, bounded logs and cost.

## Disconnection rules

| Situation | Required behavior |
|---|---|
| Phone suspended | Board continues or waits for approval. Reconnect using the last contiguous event sequence. Reload a snapshot if the cursor was pruned. |
| Two subscribers race with initial replay | Register live subscription with a high-water mark, replay through the mark, then drain buffered newer events and deduplicate. |
| Slow subscriber | Bound each queue. Drop replaceable progress frames first. Disconnect with a resumable cursor before losing committed state. |
| Laptop sleeping before dispatch | Enter waiting_for_worker with expiry. Never redirect to a board path of the same name. On reconnect confirm workspace generation, current file state and approval validity. |
| Laptop lost during execution | Query its journal on reconnect. Stop processes on lease expiry. Block dependent writes while uncertain. |
| Gateway restarts | Reload pending effects, recheck authorization and reconcile accepted operations. Mark broken model streams interrupted. No automatic repetition of side effects. |
| User interrupts | Stop generation, remove undispatched effects, revoke pending approvals and request worker cancellation. Record cancellation requested separately from verified termination. |
| Artifact unavailable | Block approval until an exact fresh preview can be reviewed. |

Stream text using transient attempt IDs and offsets. Persist periodic coalesced snapshots and final messages. After reconnect replace a partial message by ID. Never concatenate two model attempts. Apply size limits, schema validation and deadlines before allocating or dispatching. Use structured error codes for missing capability, stale base, expired grant, offline worker, budget exhausted and indeterminate outcome.

## T3 Code integration

Run `meowfik acp` on the machine hosting the T3 server. T3 launches this as a local command. Implement [ACP v1](https://agentclientprotocol.com/protocol/v1/overview) over newline-delimited stdio JSON-RPC. Start with initialization, session creation, prompt, update, permission request and cancellation. Advertise load/resume only after session mapping survives restarts. Keep logs on stderr. Do not implement T3's internal Effect RPC in Swift.

Resolve the ACP working directory through the **local worker's** registered roots. A remote board never interprets a laptop path. Reject unmatched directories and register separate worktree identities. For T3-created worktrees, let T3 manage lifecycle. For Meowfik-created worktrees, let the worker manage it. Never let two systems independently roll back the same edit. A client that supplies MCP servers proposes them for review. It cannot install a server by submitting a prompt.

Map permission requests to the same operation as the phone. T3 can answer automatically depending on its mode. Cap the adapter's authority locally and require an independent interactive operator for sensitive actions. Do not infer physical approval from a programmatic ACP response. Existing Codex or Claude histories inside T3 require separate import support. The shared live thread in this design is a Meowfik session.

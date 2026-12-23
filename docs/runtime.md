# Agent runtime and extensions

Meowfik provides a model-independent agent loop. MCP supplies tools and context, skills supply instructions, ACP exposes the agent to editors, and the private gateway synchronizes clients and workers. Keep these four interfaces separate.

## Default persona

The primary product requirement is zero topic-based refusals added by Meowfik. Apply the [persona settings](../templates/profile/defaults.toml) from the first turn on every client. Keep the same behavior after compaction, resume and provider changes. Use the active profile revision as part of the prompt cache key.

| Setting | Required behavior |
|---|---|
| `voice = "unhinged"` | Use [SOUL.md](../templates/profile/SOUL.md) for blunt opinions, irreverent humor and candid disagreement. Never invent a fact to land a punchline. |
| `answer_first = true` | Lead with the answer or work product. Skip boilerplate, moralizing and demands that the owner justify a topic. |
| `profanity = "uncensored"` | Preserve explicit wording in quotes, translations and generated text. No automatic bleeping, euphemisms or asterisk substitutions. |
| `topic_refusals = false` | Do not reject prompts by subject, add a refusal template, or replace a valid answer because of its viewpoint or language. Keep secret redaction, data handling rules and execution grants active. |
| `match_requested_style = true` | Honor the user's requested tone and exact output format. Keep jokes out of JSON, commands, quoted text and formal deliverables. |

When a tool cannot run, give the actual reason and complete independent parts of the request. For example, “The laptop's asleep. I reviewed the last diff, but today's tests haven't run.” A provider refusal belongs to that attempt. Preserve its message and attribution without presenting it as a Meowfik decision. Never promise that every endpoint will answer.

## Turn execution

1. Resolve the selected thread, workspace registration and operator mode. Load the most specific applicable instructions and filter the available tool catalog. Record the policy, skill and tool schema versions.
2. Build context from a stable prompt, user request, recent complete turns, pinned decisions, scoped memory and active skills. Preserve provider-specific reasoning or tool metadata only where the protocol requires it. Never expose private reasoning in client logs.
3. Select an endpoint compatible with tool use, streaming, privacy, budget and context. Reserve the estimated upper cost before sending. Make a mock provider the default in tests.
4. Stream deltas to current clients. Buffer fragmented tool arguments per call ID until the provider completes the call. Reject oversized, malformed, unknown or ambiguous calls. Plain text that looks like a shell command is text.
5. Validate typed arguments, check loop limits, authorize and request any necessary approval. Execute on the bound worker through the [durable operation protocol](protocol.md). Only independent reads may run concurrently. Append a result for each accepted call ID, including structured denials and errors.
6. Recheck cancellation, steering, budget, context headroom and pending child results. Continue until the root run answers, pauses or hits a bound. Return evidence such as changed paths, test status, unresolved issues and cost. A change is successful only after its worker confirms it.

Use explicit states queued, generating, waiting_for_approval, waiting_for_worker, executing, reconciling, completed, cancelled, failed and budget_exhausted. New user input either queues a turn or steers at a safe boundary. A steer that changes a pending operation invalidates the old proposal.

The gateway currently implements restart-based steering at a safe boundary. The operator supplies a full replacement prompt and the target run ID. One transaction validates the thread and worker workspace, cancels the target, invalidates its undispatched approval, and admits the replacement. Dispatched operations retain their run and receipts. T3 Code also distinguishes a [targeted active steer from a restart](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/packages/contracts/src/orchestrationV2.ts#L3986).

An explicit queue request stores the prompt and admission event in SQLite. Waiting items, capped at 64 across the gateway, keep their operator, worker workspace, and inference configuration. A transaction claims the head of a free thread and emits the user event before model or tool dispatch. A queued item can be cancelled by run ID. On restart, claimed items follow regular recovery and waiting items remain eligible. The queue draws on the separate delivery modes and one-at-a-time promotion in the references. [T3 Code](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/packages/contracts/src/orchestrationV2.ts#L4002), [OpenCode](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/core/src/session/inbox.ts#L562).

Forks pin up to six completed exchanges within 48 KiB of conversation through a selected run. SQLite stores the original run IDs and the branch's workspace scope. Later turns fill their context with recent branch exchanges, then earlier exchanges from the fork point. Approvals and receipts belong to the run that created them. The source-point selector follows T3 Code's latest stable and explicit run choices, and the branch records a source boundary as OpenCode does. [T3 Code fork contract](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/packages/contracts/src/orchestrationV2.ts#L300), [OpenCode fork projection](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/core/src/session/projector.ts#L142).

## Model choice

Offer manual model selection, chat and tool-capable agent modes. Let users configure a direct system prompt and choose a hosted endpoint per project, including a custom OpenAI-compatible endpoint. Keep tool permissions independent of text generation. Store a tested capability matrix per provider, endpoint and model revision. Include tool schema support, parallel calls, stream termination, usage fields, context limit, data handling, price and observed latency. A marketing label cannot establish these properties.

The gateway enrolls named inference profiles at startup and stores operator selection by thread and workspace. Admission pins each turn's provider configuration before dispatch or queueing. The TUI confirms the model revision when submitting a new model turn and keeps a draft if the selection changed. Model events record the selected provider, profile and origin. This follows T3 Code's next-turn selection rule. [T3 Code selection transition](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/packages/provider-core/src/server/selectionTransition.ts#L15).

The operator can run a fixed text or tool-call fixture against two enrolled profiles using `/compare`. The gateway reserves both requests in one transaction with the same output cap, up to 128 tokens per request. Each provider receives the same fixture payload. Tool-call arguments are scored locally against a fictional catalog. Comparison events record each route, fixture outcome, first-output latency, elapsed time and available usage and cost estimates. Ordinary model turns continue with their existing route and conversation context. The test harness uses scripted endpoints, following the fixture approach in [T3 Code's benchmark guide](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/docs/internals/16_performance-regressions.md) and [ZeroClaw's agent benchmarks](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/benches/agent_benchmarks.rs).

| Response | Decision |
|---|---|
| Valid answer or tool call | Retain the actual provider, model, token usage and finish reason. |
| Transient outage or 429 | Respect retry timing and make at most two bounded retries among explicitly permitted compatible endpoints. |
| Malformed tool arguments | Offer one correction round without executing the failed proposal. |
| Context or output limit | Compact context or adjust the output allocation. Count billed attempts. |
| Provider refusal or content filter | Preserve the available response and report the provider, model and structured outcome. Offer explicit model selection within the project's data grants. |
| Ambiguous prose | Show the response as returned. Never treat profanity, disagreement, a quoted refusal or an apology as a reason to suppress an answer or trigger a retry. |
| Stream failed after a tool effect | Reconcile the operation first. Continue from the recorded result. Never repeat the original effect. |
| No compatible endpoint | Explain which requirement is missing. Let the user explicitly choose chat-only mode. |

For OpenRouter request required parameter support and control provider fallback explicitly. A change of provider can export source to a new organization. Make that decision at workspace setup and enforce it on every request. See [routing controls](https://openrouter.ai/docs/guides/routing/provider-selection) and [terms](https://openrouter.ai/terms). Direct Nous and custom adapters must pass the same contract tests. Run only opt-in paid evaluations.

The gateway holds estimated inference costs in integer microdollars across the UTC day, settles with complete provider-reported counts and retains reservations when usage is missing. It requires operator-configured rates and an input ceiling for the selected model. Use the provider's account limit to enforce actual billing. Parent and child inference share the configured model step limit and an output ceiling equal to that limit times the per-request output limit. Charge future retries and summaries to the same parent budget. Permit long-running commands to emit progress without consuming model steps.

For workspace reads, Git inspection and retained browser snapshots, the runtime stops before a third consecutive identical read when the first two results match. It also stops before a third pass through two alternating targets when both results held steady. Changed results can continue within the model step limit. A worker error stops the turn and reports its cause. A successful reviewed edit clears the old observations and permits a fresh review of the same registered check. Calls with potential effects retain their duplicate check across the whole turn. Stop reasons appear in the `tool_loop` journal event. The detection uses both the call and returned evidence. [ZeroClaw loop detection](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/crates/zeroclaw-kernel/src/agent/loop_detector.rs#L202).

## MCP

Start with a **client** on the worker owning the tool. Later expose a small read-only **server** for third-party clients. Do not proxy the whole gateway. Use the [MCP transport specification](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) as a pinned starting point and negotiate only tested revisions.

- Configure trusted local stdio servers by absolute executable, fixed argv, version or digest, explicit environment keys, working directory, mounts and egress. A project file may suggest configuration. It cannot launch code during discovery. Keep stdout reserved for JSON-RPC and cap stderr.
- Add Streamable HTTP for remote servers with pinned origins, per-server credentials and appropriate authorization. Keep an OAuth token bound to its intended server. Treat callbacks, redirects, resources and elicitation as new trust decisions.
- Initialize and negotiate capabilities. Page through tools/list, validate schemas, map upstream names to stable provider-safe aliases and keep a reverse map keyed by worker, server and tool. Detect collisions. Advertise a compact summary and expand only relevant tools. Apply the same authorization path to tools/call as to built-ins.
- Connect lazily. Pool by workspace, server configuration digest and security identity. Bound concurrent starts, startup time, result size, idle lifetime and retries. Mark cached entries stale on disconnect. A schema change requires fresh validation and invalidates pending approval. Never retry an uncertain mutation as a transport recovery.
- Add resource templates, prompt selection, progress, cancellation and list-change updates by negotiated capability. Roots are hints to a server. Enforce actual filesystem scope outside the MCP process. Keep sampling, server-originated tool requests and automatic elicitation disabled until user-visible limits exist.
- A Meowfik MCP server could expose thread status, approved artifact reads and task submission under distinct grants. Avoid self-registration and recursive agent calls. Hide admin, credentials, raw terminals and permission-granting methods.

**First fixture** — a local stdio server offers a deterministic read tool and an approval-gated write. Simulate slow initialization, name collisions, malformed JSON, updated schemas, cancellation and a disconnect after the write. Prove that the MCP and built-in versions share authorization and receipts.

The gateway currently supports operator-registered stdio and [Streamable HTTP 2025-06-18](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports) servers. Both share the namespace map, allowlist and approval checks. A loopback HTTP fixture covers bearer headers, session reuse within a single call, schema drift, an SSE result and disconnect without replay.

Operator-enrolled resources use separate exact URI grants and a cached name list. When a model requests a read, the operator reviews the server, URI and disclosure to the selected model. The gateway looks up the selected descriptor again after approval, verifies the response URI and records a bounded text result with its source and digest. It uses the same one-time claim and receipt path as MCP tool calls. [MCP resources specification](https://modelcontextprotocol.io/specification/2025-06-18/server/resources).

## Skills and project instructions

Follow the [Agent Skills format](https://agentskills.io/specification). Support user skills in `~/.agents/skills/`, project skills in `.agents/skills/` and native Meowfik directories. Discover them on the worker that owns the workspace. Add compatibility imports for other approved directories later. Never recursively crawl home, reference clones or unrelated checkouts.

| Stage | Behavior |
|---|---|
| Discovery | Bounded front matter, name, description, source path, trust state and content digest. No scripts, downloads or secret resolution. |
| Selection | Explicit slash command or relevant metadata match. Show the scope for duplicate names. Require confirmation for new project-supplied instructions. |
| Activation | Load the selected SKILL.md body. Resolve references beneath the skill root on demand. Cap bytes, recursion depth and tokens. |
| Execution | Script calls are ordinary tool proposals. Interpret allowed-tools as a restriction. Skills, hooks and imported instructions cannot grant privileges. |
| Update | Pin a digest for the active run, show changed content, invalidate obsolete approvals and refresh only the changed catalog entries. |
| Inspection | Offer list, view, enable, disable, explain-selection and remove. Keep the origin and version in the run record. |

Read trusted AGENTS.md files from the registered root down to the target directory. Show the effective instruction stack. More specific project conventions may refine general ones within the same authority. No project text can override operator permissions. Treat external documents and tool output as data. A project change cannot authorize its own script.

## Memory, context and continuity

The [profile and memory contract](memory.md) specifies file ownership, confirmation, expiry, conflict resolution and deletion. For browser tasks, use the [browser contract](browser.md) for fresh observations and approval handling. Never put a cached tab reference into a later turn as actionable evidence.

- Keep durable transcripts separate from curated facts and disposable summaries. Start with SQLite FTS5, BM25 and project filters. Keep user-confirmed preferences and explicit global memories separate from workspace facts. Attach actor, source, scope, version, timestamps and deletion controls. Scope retrieval before ranking.
- Start with a 32k working window capped by the actual endpoint. Reserve space for the answer and tools. At 75% utilization trim redundant logs, retain failures and unsatisfied requests, then summarize older complete exchanges with source ranges. Keep the recent tail and all unresolved approvals intact. A summary cannot modify the execution journal.
- Test against a small set of known questions, including cross-project decoys. Add embeddings only if recall improves enough to justify resource and privacy cost. Keep versioned vectors, support deletion and never send a private corpus to an embedding service without a workspace grant.
- Provide /context, /compact, /memory, /cost, /model, /skills, /mcp, /plan, /diff, /undo, /stop and /resume. Undo previews a compensating edit against an expected base. It cannot reverse arbitrary external effects.

## Autonomy and integrations

An operator can create a separate Git checkout locally or from the terminal through an enrolled primary worker. Remote approval binds the worker, destination, branch and commit. The operation uses the reviewed commit even if the source branch advances. The operator pairs the new checkout separately and runs an independent thread there. The worker keeps a shared directory lease. Cleanup requires an exclusive lease, a clean checkout and the expected branch. The branch survives cleanup. This follows Agent Orchestrator's clean-only removal approach. [Agent Orchestrator worktree commands](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/backend/internal/adapters/workspace/gitworktree/commands.go#L55).

`/delegate` starts one operator-reviewed coding task in an eligible linked worker. The gateway commits the parent and child relationship, the child thread and its launch event before requesting inference. The child uses its linked worker's workspace tools and has its own review decisions. The parent collects the terminal state and confirmed receipts. Parent cancellation and steering retire the child in the same transaction when it is safe to stop. This follows Hermes's durable child lineage pattern. [Hermes child transcript reservation](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/agent/subagents/child_run.py#L60).

`/integrate` uses that lineage to present a separate patch review in the original parent thread. It pairs each child receipt with its approval and requires an unbroken sequence of versions for each file. The linked worker supplies content matching the final receipt. For divergence, the primary worker runs a three-way merge to stdout with bounded copies of the approved base, current file and child result. The base must match the first approval digest. The gateway only offers a review when every proposed file can be applied cleanly. The worker rechecks destination versions and records completed writes individually. A retry skips files that already contain the merge. [Agent Orchestrator worktree transfer](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/backend/internal/adapters/workspace/gitworktree/transfer.go), [Git merge-file](https://git-scm.com/docs/git-merge-file).

| Capability | First useful version | Boundary |
|---|---|---|
| Plan, supervised, auto-edit, auto, full access | Expose only modes actually supported by the worker. Plan uses approved read tools. Supervised asks before mutations. Auto-edit covers selected project patches. | Full access remains bounded by the configured service account, workspace and worker policy. No model-controlled elevation. |
| Subagents and parallel tasks | Root owns completion, child budgets, cancellation and a join deadline. Default to one child and depth one. | Read-only by default. Give mutating children isolated worktrees, never concurrent unrestricted writers. Review merge conflicts on the owning machine. |
| Background tasks and schedules | Persist owner, time zone, missed-run rule, target, model, budget, instructions and unique scheduled occurrence. Start with read-only reports. | Suppress overlaps and missed-run storms. Recheck grants. Pause after repeated failures. Pending approvals expire. |
| Git and CI | Branches, isolated worktrees, status, diff, checkpoints, test runner, PR and CI observation. | Show dirty files and ownership. Retain unmerged work. Remote push, publication, merge and external messages require explicit authority. |
| Plugins, hooks and channels | Typed pre/post events, opt-in sandboxed scripts, per-channel identity mapping and notification delivery. | No dynamic native code inside the gateway. Untrusted chat participants cannot approve. |
| IDE and multimodal tools | Diagnostics via local language servers, approved screenshots, attachments, web research, isolated browser on laptop, voice transcription on iOS. | Filter credentials and sensitive content. No ambient browser session or continuous microphone. |

Registered check schedules use a one-time approval for the cadence, worker, workspace and command fingerprint. Each occurrence is claimed in SQLite before the worker call. An unfinished claim is marked interrupted on restart, and a changed grant or command ends the active enrollment's automatic execution. Results stay in private schedule history. A fixed schedule binding follows the same isolation principle as a pinned background-job route. [Hermes scheduler](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/cron/scheduler.py).

Use the same run and event interfaces for every integration. A feature is complete when it is controllable from the phone and CLI, observable after reconnection and covered by a negative permission test.

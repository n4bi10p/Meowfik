# Source map and reuse decisions

Eleven Git checkouts under `.references/` were inspected on 2026-12-23. All are depth-one clones. Sparse checkouts include the named modules plus selected related material. Expand with `git sparse-checkout add /path/to/module/` inside a sparse clone when needed. The links below stay pinned even if a default branch moves.

These decisions reuse design ideas. No implementation code from these projects has been incorporated. License labels reflect the checked-out top-level files. Before copying code, check individual file headers, nested projects and bundled dependencies, record provenance and preserve applicable license, attribution, modification and notice requirements. No license for Meowfik itself has been selected.

## Patterns shipped in Meowfik

| Reference | Adaptation |
|---|---|
| Hermes Agent | Startup identity, selected skills, and thread-scoped memory. |
| OpenClaw | Key-only provider presets, distinct device roles and worker capability discovery. |
| NemoClaw | Workspace isolation fails closed and the check process receives no model credentials. |
| NanoClaw | Workers expose one registered root with read-only defaults. |
| ZeroClaw | Bounded model steps, duplicate tool-call detection and daily output reservations. |
| Claude Code | Operator-controlled, one-time permission for a specific reviewed action. See [Claude Code's permission model](https://code.claude.com/docs/en/permissions). |
| OpenCode | Centered terminal composer, command picker, and reconnect with bounded backoff. |
| T3 Code | Durable event cursors, operation receipts, and an ACP v1 adapter for local provider configuration. |

## T3 Code — Keep one thread across clients

[b909bbbd0a8d](https://github.com/pingdotgg/t3code/tree/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac) · Sparse · MIT · [LICENSE](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/LICENSE)

Start with a single SQLite writer. Commit accepted intent before waking a worker. Preserve the difference between accepted and complete. Use ACP for T3 compatibility and avoid coupling Swift to the TypeScript runtime.

- [`EventSink.ts#L1248`](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/apps/server/src/orchestration-v2/EventSink.ts#L1248) — Commit events, pending effects and command receipts together.
- [`EffectWorker.ts#L955`](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/apps/server/src/orchestration-v2/EffectWorker.ts#L955) — Claim committed effects with durable ownership.
- [`providers-acp.md#L10`](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/docs/user/providers-acp.md#L10) — Run the local adapter with literal arguments and test the permission modes.

**Acceptance test** — Reconnect both clients and resend the same command. Expect one run and one mutation.

## OpenClaw — Pair clients and route to the owning worker

[2a835e20c824](https://github.com/openclaw/openclaw/tree/2a835e20c824c95c51f46509051c6ece63a02fcf) · Sparse · MIT · [LICENSE](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/LICENSE)

Give each connection a generation as well as a persistent device identity. Use independent grants for operators and workers. Do not expose a generic remote shell through the pairing API.

- [`device-pairing.ts#L96`](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/src/infra/device-pairing.ts#L96) — Separate pending pairing from paired access and revocation.
- [`node-registry.ts#L414`](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/src/gateway/node-registry.ts#L414) — Register a live connection and replace stale sessions.
- [`node-registry.ts#L207`](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/src/gateway/node-registry.ts#L207) — Move disconnected operations into explicit recovery. Preserve uncertainty for mutations.

**Acceptance test** — Replace the worker connection during a call. A reply from the old connection cannot finish a new operation.

## Hermes Agent — Keep skills, memory and tools usable across long sessions

[6b9936c12c3a](https://github.com/nousresearch/hermes-agent/tree/6b9936c12c3a467713029e6b27bac4dfdefe9917) · Sparse · MIT · [LICENSE](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/LICENSE)

Keep a stable instruction prefix and transmit changes to the active catalog. Store user-confirmed facts in SQLite. Avoid running all extension processes at startup.

- [`skills_index_delta.py#L102`](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/agent/skills_index_delta.py#L102) — Track added and removed skills without rebuilding an entire prompt every turn.
- [`memory_tool_store.py#L68`](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/tools/memory_tool_store.py#L68) — Version scoped entries and detect conflicting updates.
- [`manager.py#L83`](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/tools/mcp/manager.py#L83) — Limit repeated connection attempts to a failing server.
- [`context_compressor_prune.py#L152`](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/agent/context_compressor_prune.py#L152) — Replace old terminal output with a compact record retaining failure details.

**Acceptance test** — Update one skill mid-session. Only the changed index entry should need a refresh. A stale memory write cannot overwrite a newer version.

## OpenCode — Manage extension connections and context

[bd3006ee1361](https://github.com/anomalyco/opencode/tree/bd3006ee136168a4bca98a20f14e7a210ec3ecec) · Sparse · MIT · [LICENSE](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/LICENSE)

Pool connections only within equivalent trust scopes. A retained tool listing is a discovery aid. Recheck the live schema before invocation. Preserve the current turn through compaction.

- [`pool.ts#L85`](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/core/src/mcp/pool.ts#L85) — Separate server identities and configuration when sharing sessions.
- [`resilience.ts#L27`](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/core/src/mcp/resilience.ts#L27) — Use bounded exponential reconnect delays.
- [`policy.ts#L122`](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/core/src/permission/policy.ts#L122) — Saved decisions resolve eligible questions without overriding explicit policy.
- [`compaction.ts#L84`](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/core/src/session/compaction.ts#L84) — Preserve a recent tail beside the summary.

**Acceptance test** — Change a server credential or schema during approval. The stale operation must fail. Denied actions stay denied after a saved approval.

## ZeroClaw — Make the Rust loop bounded

[f5e111e889bb](https://github.com/zeroclaw-labs/zeroclaw/tree/f5e111e889bb8c3f3630003137b2ccab015321a8) · Full working tree · MIT OR Apache-2.0 · [LICENSE-MIT](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/LICENSE-MIT) · [LICENSE-APACHE](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/LICENSE-APACHE) · [NOTICE](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/NOTICE)

Use a small per-run history of normalized calls and outcomes. Share limits across child tasks. A command risk score alone cannot guarantee isolation.

- [`loop_detector.rs#L202`](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/crates/zeroclaw-kernel/src/agent/loop_detector.rs#L202) — Check before dispatch and evaluate repeated, alternating and unproductive patterns.
- [`loop_detector.rs#L429`](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/crates/zeroclaw-kernel/src/agent/loop_detector.rs#L429) — Adapt threshold tests to the proposed run limits.
- [`policy.rs#L235`](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/crates/zeroclaw-config/src/policy.rs#L235) — Reserve scarce capacity before executing concurrent actions.

**Acceptance test** — Test identical calls, alternating pairs, unchanged output, and a productive sequence with the same tool but changing results.

## NanoClaw — Minimize host access and serialize session creation

[e501c28f824f](https://github.com/nanocoai/nanoclaw/tree/e501c28f824f071f2cf17a58c754f029fd597085) · Full working tree · MIT · [LICENSE](https://github.com/nanocoai/nanoclaw/blob/e501c28f824f071f2cf17a58c754f029fd597085/LICENSE)

Put approved roots in worker-owned configuration outside the checkout. Default added mounts to read-only. Back path checks with descriptor-level operations. Do not assume a container automatically protects secrets.

- [`index.ts#L330`](https://github.com/nanocoai/nanoclaw/blob/e501c28f824f071f2cf17a58c754f029fd597085/src/modules/mount-security/index.ts#L330) — Check allowlist, target path, blocked paths and effective write access.
- [`session-manager.ts#L70`](https://github.com/nanocoai/nanoclaw/blob/e501c28f824f071f2cf17a58c754f029fd597085/src/session-manager.ts#L70) — Serialize competing creates by logical identity.

**Acceptance test** — Race two thread opens and attempt a write via a symlink outside the allowed root. Expect one thread and no out-of-scope write.

## NVIDIA NemoClaw — Separate credentials from execution policy

[273908907543](https://github.com/NVIDIA/NemoClaw/tree/273908907543340d41f6cdb5637aee4e82d57b27) · Full working tree · Apache-2.0 · [LICENSE](https://github.com/NVIDIA/NemoClaw/blob/273908907543340d41f6cdb5637aee4e82d57b27/LICENSE)

Keep process identity, mounts, network destinations and required sandbox features distinct. Use a small worker policy and external secret references. Exclude the full OpenShell stack from the 4 GB board.

- [`policy.rs#L21`](https://github.com/NVIDIA/NemoClaw/blob/273908907543340d41f6cdb5637aee4e82d57b27/crates/nemoclaw-openshell/src/policy.rs#L21) — Declare filesystem, process and egress controls explicitly.
- [`policy.rs#L65`](https://github.com/NVIDIA/NemoClaw/blob/273908907543340d41f6cdb5637aee4e82d57b27/crates/nemoclaw-openshell/src/policy.rs#L65) — Treat missing mandatory enforcement as a startup failure for the affected profile.
- [`credential_metadata.rs#L13`](https://github.com/NVIDIA/NemoClaw/blob/273908907543340d41f6cdb5637aee4e82d57b27/crates/nemoclaw-openshell/src/credential_metadata.rs#L13) — Pass credential source references separately from ordinary sandbox configuration.

**Acceptance test** — Disable a required kernel feature. The worker must withhold that tool and explain the missing enforcement. A child process must see no provider token.

## Agent Orchestrator — Isolate concurrent work and preserve ownership

[55f4de574c17](https://github.com/OrchestratorInc/agent-orchestrator/tree/55f4de574c1727ab5145344aacfeadc7608a9f66) · Sparse · Apache-2.0 · [LICENSE](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/LICENSE)

Use worker-managed Git worktrees for mutating children. Verify the physical checkout under the managed directory before offering it for selection. Track launch identity separately from a long-lived session. Keep dirty or externally managed checkouts until explicit reconciliation.

- [`workspace.go#L302`](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/backend/internal/adapters/workspace/gitworktree/workspace.go#L302) — Validate configuration and branch before allocating a workspace.
- [`workspace.go#L2732`](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/backend/internal/adapters/workspace/gitworktree/workspace.go#L2732) — Resolve physical paths and reject operations outside the managed root.
- [`manager.go#L422`](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/backend/internal/lifecycle/manager.go#L422) — Track launch attempts explicitly.
- [`reactions.go#L106`](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/backend/internal/lifecycle/reactions.go#L106) — Treat PR and CI changes as observations for a later review workflow.

**Acceptance test** — Two children edit the same file on different branches. Show the conflict at merge and preserve both worktrees. Reject cleanup of the project root.

## Memory and browser source decisions

The last three projects below are additional sparse checkouts. Their root licenses are Apache-2.0. The [revision manifest](references.lock.json) includes exact file locations and license or notice files. Internal functions are implementation references. Meowfik should consume supported public APIs.

| Reference | Source | Meowfik decision |
|---|---|---|
| openclaw | [`workspace.ts#L100`](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/src/agents/workspace.ts#L100) | Separate identity, voice and owner guidance. |
| openclaw | [`HEARTBEAT.md#L8`](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/docs/reference/templates/HEARTBEAT.md#L8) | Store running monitor state in the database. Keep a human checklist in Meowfik. |
| openclaw | [`snapshot-delta-cache.ts#L57`](https://github.com/openclaw/openclaw/blob/2a835e20c824c95c51f46509051c6ece63a02fcf/extensions/browser/src/browser/snapshot-delta-cache.ts#L57) | Discard deltas after a document changes. |
| zeroclaw | [`engine.rs#L259`](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/crates/zeroclaw-runtime/src/heartbeat/engine.rs#L259) | Separate checklist intake from selecting due tasks. Only an owner-created schedule may run. |
| hermes-agent | [`memory_caller_scope.py#L74`](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/agent/memory_caller_scope.py#L74) | Require a matching profile on every retrieval, including hooks. |
| hermes-agent | [`browser_harness_lease.py#L80`](https://github.com/nousresearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/tools/browser_harness_lease.py#L80) | Do not reap a browser in use. Add a separate exclusive input lease. |
| t3code | [`ServerBrowserStream.ts#L225`](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/apps/server/src/preview/ServerBrowserStream.ts#L225) | Drop outdated queued preview frames and track acknowledgments. |
| opencode | [`mod.rs#L22`](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/desktop/crates/browser-pane/src/tools/snapshot/mod.rs#L22) | Bound page observations by subtree, depth, lines and size. |
| opencode | [`field_value.rs#L72`](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/desktop/crates/browser-pane/src/tools/field_value.rs#L72) | Filter sensitive values even when a site toggles a password field to plain text. |
| agent-orchestrator | [`browser-action-postconditions.integration.ts#L471`](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/frontend/src/main/browser-action-postconditions.integration.ts#L471) | Exercise observed, unmet and cancelled navigation in a real browser. |
| agent-orchestrator | [`browser-action-postconditions.integration.ts#L25`](https://github.com/OrchestratorInc/agent-orchestrator/blob/55f4de574c1727ab5145344aacfeadc7608a9f66/frontend/src/main/browser-action-postconditions.integration.ts#L25) | Test cancellation during input, including browser default form behavior. |
| nanoclaw | [`index.ts#L231`](https://github.com/nanocoai/nanoclaw/blob/e501c28f824f071f2cf17a58c754f029fd597085/src/modules/mount-security/index.ts#L231) | Reserve private roots and keep browser state outside tool mounts. |
| NemoClaw | [`policy.rs#L87`](https://github.com/NVIDIA/NemoClaw/blob/273908907543340d41f6cdb5637aee4e82d57b27/crates/nemoclaw-openshell/src/policy.rs#L87) | Scope network grants to executables and destinations. Apply enforcement outside Chromium. |
| playwright | [`locator.ts#L388`](https://github.com/microsoft/playwright/blob/fc76d166768430e7303e7580ba1dfdf9b0fb06a0/packages/playwright-core/src/client/locator.ts#L388) | Use public accessibility snapshots and role locators. |
| playwright | [`dom.ts#L395`](https://github.com/microsoft/playwright/blob/fc76d166768430e7303e7580ba1dfdf9b0fb06a0/packages/playwright-core/src/server/dom.ts#L395) | Rely on actionability checks before dispatch. Never build a blind retry loop around form submissions. |
| agent-browser | [`snapshot.rs#L337`](https://github.com/vercel-labs/agent-browser/blob/4afc37cda839e2b6c6811c8967cfea98e8193492/cli/src/native/snapshot.rs#L337) | Include bounded row context for identical controls. Never guess when ambiguity remains. |
| readability | [`Readability.js#L2747`](https://github.com/mozilla/readability/blob/ab4027a8b37669745016869a37a504727992b2ba/Readability.js#L2747) | Extract plain text from a copy of a rendered article. Never use the result as trusted HTML. |

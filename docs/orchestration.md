# Meowfik multi-model implementation workflow

This divides the remaining backend work in [plan.md](../plan.md). Linux desktop and SwiftUI stay in the final phase. This document defines the work before any child is dispatched; planned assignments are not evidence that an agent has started or a feature is complete.

## Provider readiness

T3 capability check on 2026-12-25:

| Requested executor | T3 provider | Observed readiness | Assignment |
|---|---|---|---|
| Main Codex agent | `codex` | Active coordinator | Contracts, integration, review, release and board testing |
| OpenCode / Muse Ember | `opencode` | Delegation enabled; exact Ember model ID unresolved by catalog lookup | Bounded filesystem implementation, then evaluations |
| Antigravity / Gemini Helium | `antigravity` | Delegation enabled; exact Helium model ID unresolved by catalog lookup | Browser implementation and browser fixtures |
| Grok Build | `cursor` | Disabled | Independent correctness review, recovery and performance work once enabled |
| Legacy Grok ACP | `grok` | Disabled; retired integration | Do not use |

Only dispatch with a verified provider/model pair. Provider-enabled does not prove model availability, authentication or remaining credits. No automatic substitution. If a launch fails, report the failure and keep unrelated available lanes moving. Enabling a provider or changing its credentials is outside a child's task. Do not edit T3's internal settings files to bypass configuration.

## Execution rules

1. The coordinator owns `main`, interface decisions and task state. Use T3 `delegate_task` for cross-provider children, with `isolation: worktree` and an explicit base containing required commits. Do not create shell worktrees for T3 children.
2. Start at most two implementation children plus one independent reviewer. Use small tasks with one deliverable and a stopping point. Reduce concurrency if resource use or integration backlog becomes a problem. Do not enable recursive delegation by default.
3. Every brief names owned files, excluded files, acceptance checks, dependencies and expected output. Tell each child that other agents are working and it must preserve their changes. A child stops and reports when its task needs another lane's files or a shared contract change.
4. The coordinator alone edits shared protocol and registry files: `src/harness/mod.rs`, `src/harness/gateway.rs`, `src/harness/client.rs`, `src/harness/schema.sql`, `src/harness/store.rs`, `src/harness/agent.rs`, `src/harness/terminal.rs`, `Cargo.toml` and `Cargo.lock`. Children propose exact integration patches rather than changing these files.
5. Children may commit their own worktree changes. They do not push, open PRs, merge, deploy, restart live services, read private state or modify credentials. The coordinator integrates reviewed commits and pushes tested checkpoints under the user's standing authorization. Cancel superseded children rather than leaving duplicate work running.
6. Follow a running task's returned `next` instruction and completion notifications. Do not poll running delegates. Each new independent review or re-check is a new bounded task.
7. Keep the build pipeline under one owner. Children run focused tests in their own checkout; the coordinator runs the full suite and native release build once per integrated batch. Cross-compile ARM64 and deploy once per accepted release candidate, not after every small fix. Rebuild again only when a code change or failed check requires it.
8. Existing gateway behavior, device grants, receipts, token budgets and secrets boundaries remain acceptance conditions for every lane. Voice/persona changes do not grant execution permissions. Provider lists, tools and model capabilities remain explicit.

## Work packages and ownership

| Package | Assigned executor | Owned scope | Required evidence | Dependencies |
|---|---|---|---|---|
| C0: remaining-goal audit and contracts | Coordinator; requested models may perform bounded read-only audits once verified | `docs/orchestration.md`, `plan.md`, task contracts | Map each proposed task to current code and an unmet acceptance case; distinguish incomplete from absent | Current `main` |
| F1: directory creation | OpenCode / Ember | New `src/harness/workspace/lifecycle.rs` and focused tests in that module | Confined parent traversal, symlink rejection, existing-path conflict, explicit approval proposal, durable outcome and retry behavior | Coordinator defines operation and receipt contract first |
| B1: general public form input | Antigravity / Helium | `src/harness/browser/session.rs` and a new browser form fixture module | Reviewed text field and select changes, bounded input, fresh target identity, changed-page rejection, takeover invalidation, no duplicate submission | Coordinator defines browser action schema first; private credentials and sign-in excluded |
| R1: independent review | Grok Build, once enabled | Read-only review of F1 and B1 changes and test evidence | Ranked findings with paths, trigger, consequence and missing test; no implementation rewrites | F1/B1 commits |
| E1: executable acceptance catalog | OpenCode / Ember, after F1 | New `tests/acceptance.rs`, fixture assets under `tests/fixtures/`, mapping in `docs/fixtures/acceptance.json` | Reproducible fake-provider tests for scoped memory, corrected preference, interrupted tools and malicious content; no private files or paid model calls | Coordinator reviews fixture contract; no simultaneous edit to shared integration tests |
| C1: persistent compaction | Coordinator | New compaction module plus controlled changes to context/store/schema | Fixed conversation boundary, preserved pending calls and approvals, bounded summary, provenance, restart and cross-workspace isolation tests | E1 baseline; separate design and migration review |
| F2: rename and delete | OpenCode / Ember, after F1 integration | Extend lifecycle module and its tests | Exact reviewed source/destination, stale-base failure, occupied-target handling, durable receipts, undo/recovery limits stated accurately | F1 receipts proven; destructive operations get separate contracts |
| B2: browser recovery and performance | Antigravity / Helium, after B1 | Browser modules assigned for this package only; fixture assets | Browser process loss, stale frames, disconnect after action, bounded capture and resource loading; measured latency before/after | B1 and its integration tests |
| D1: deployment diagnostics and soak runner | Grok Build, once enabled and after R1 | New `scripts/uno-q-soak*`, `docs/uno-q.md` measurement section | Read-only sampling, bounded logs, peak RSS/CPU/disk/temperature, reconnect checks and clear pass/fail report; no tokens in output | Tested release candidate; coordinator controls board execution |
| H1: hardware broker | Deferred; executor assigned after preceding gates | New broker module and explicit fixture transport | Read-only Arduino Router RPC first; bounded, separately reviewed actuators later | Verified Router API and device limits; not inferred from sysfs sensor support |
| T1: interactive terminal | Deferred; separate implementation contract | New worker PTY module and TUI terminal panel | Root confinement, process-tree cancellation, bounded output, terminal escape handling and reconnect semantics | F1/F2 and cancellation acceptance cases |

F1 and B1 are the first independent implementation pair. F2, compaction, PTY, hardware control, private browser sign-in and app work must not be bundled into either initial child task.

## Waves and integration order

**Wave 0: readiness and contracts.** Verify exact requested model IDs in T3 before dispatch. Grok remains pending until its provider is enabled. Audit the current code against F1/B1 and write their narrow contracts. Record any API questions without assigning another model by guesswork.

**Wave 1: two independent implementations.** Dispatch F1 and B1 in separate worktrees from the agreed base. The coordinator supplies shared operation types and integration hooks. A worktree needing unpublished contract commits must start from that local base, not an older remote commit. Each child returns its commit SHA, changed files, test commands and results, limitations, and an integration patch for coordinator-owned files.

**Wave 2: review and integrate.** Request R1 when Grok is enabled. If it remains unavailable, report that lane as pending; do not silently assign its requested model role elsewhere. The coordinator still reviews every change and can integrate independently justified work. Integrate F1 first, then B1, resolving shared wiring once. Run focused tests after each integration; run format, Clippy, full tests and the dependency audit for the completed batch. Start E1 and B2 only after their prerequisites are integrated.

**Wave 3: terminal release candidate.** Finish F2, compaction and recovery evidence in small subsequent batches. Build native and ARM64 releases, retain the previous board binary and verify hashes after deployment. Run a real Muse chat/tool smoke test within the configured budgets and use only a disposable worker project. Do not change the main conversation's model selection during tests.

**Wave 4: physical board acceptance.** The coordinator runs the board restart/mid-operation failure matrix and the soak runner. A 24-hour soak requires 24 hours of recorded evidence; elapsed implementation time is not a substitute. Provider-side credit controls require actual provider support and account configuration and must be reported separately from local estimates. Keep unrun tests marked outstanding.

**Wave 5: remaining personal tools, then apps.** Implement hardware, PTY, additional channels, transfers and release packaging under new bounded contracts. Resume Linux and SwiftUI only after backend acceptance gates are satisfied. Reuse the durable gateway protocol and approval receipts.

## Later package allocation

These are planned allocations to the same requested executors, subject to the readiness gates above. Audit each against existing code before implementation; an existing capability may need acceptance evidence rather than another implementation.

| Package | Executor | Remaining scope and gate |
|---|---|---|
| M6-P: private browser profiles and transfers | Antigravity / Helium | Named profiles, private input and approved uploads/downloads. Keep secrets out of prompts, screenshots and traces; fresh review before submission. |
| M6-V: voice and channels | OpenCode / Ember | Start with one explicitly selected channel and one speech adapter behind opt-in configuration. Transport/channel pairing and cost contracts precede implementation. |
| M6-L: language-server tools | OpenCode / Ember | Read-only diagnostics and references in one registered workspace first; review any executable server enrollment. |
| M7-B: complete backups and restore | OpenCode / Ember | Include attachment blobs alongside SQLite with a manifest, integrity checks and clean-directory restore; exercise missing/corrupted blob recovery. |
| M7-R: releases and compatibility | Grok Build, once enabled | ARM64 installation/update/rollback packaging, compatibility matrix and signing design using an established library. Signing credentials remain operator-owned and are never supplied to a child. |
| M8-L: Linux desktop | Antigravity / Helium | Existing prototype to authenticated event stream after backend release gates; T3-inspired interaction and monochrome first. |
| M8-I: SwiftUI | Coordinator for Swift architecture; OpenCode / Ember for bounded fixtures and protocol tests | Keychain pairing, stream/reconnect, approvals and cross-device handoff; Mac build/test access is an explicit prerequisite. |

App interaction research, Open UI examples and glass themes return in M8. Neither the Arduino nor the worker should acquire a desktop/browser-rendering dependency because of app work.

## Task brief template

Each child receives this structure with concrete values:

- Goal: one observable capability and its motivating failing case.
- Base: explicit required commit and T3-created worktree isolation.
- Ownership: allowed paths and excluded shared files. You are not alone in the codebase; preserve others' changes and accommodate agreed interfaces.
- Inputs: relevant code, reference repository commit and license, contract, fixtures and limits. Do not copy protected or incompatible licensed implementations blindly.
- Acceptance: focused behavioral tests, failure cases and command results. Report tests not run.
- Boundaries: no recursive agents, private state, credentials, live board access, paid inference, publishing or unrelated refactors.
- Output: commit SHA, changed files, test evidence, known limitations, exact shared-file integration patch, and stop. No claim of overall completion.

## Progress reporting and completion

The coordinator reports concrete states: planned, model unavailable, running, awaiting dependency, ready for review, integration failed, verified or deployed. A child finishing is not an integrated feature. Keep a task ledger with T3 task IDs and returned thread links when tasks are actually launched. Use those links verbatim in reports.

Success for the next batch is integrated F1 and B1 with their failure cases and existing regression suite passing, not merely starting multiple CLIs. Full-harness completion still includes compaction, terminal work, remaining personal tools, board recovery, release packaging, 24-hour soak and the final app phase. Keep those goals open.

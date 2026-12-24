# What Meowfik remembers

**Decision.** Use small Markdown files for human guidance, validated TOML for settings and one SQLite database on the UNO Q for changing state. The search index is replaceable. The database owns the facts, their provenance, goal changes, approvals and operation outcomes. Markdown is easy to review on a phone. An indexed query avoids scanning files or sending the entire profile to a provider every turn.

## Private profile

Ship [starter templates](../templates/profile/) with the release. A future `meowfik init` will copy missing files once into a private directory such as `$XDG_CONFIG_HOME/meowfik/profiles/<profile-id>/`, falling back to `~/.config`. Store the database in the service's private state directory. Default directories to 0700 and files to 0600. Never overwrite a customized file during upgrade. Keep private data outside project Git roots, worker mounts, browser profiles and MCP roots.

| File | Authority and load trigger |
|---|---|
| [IDENTITY.md](../templates/profile/IDENTITY.md) | Owner-defined name and role. Include the short version in ordinary chats. |
| [SOUL.md](../templates/profile/SOUL.md) | Unhinged, uncensored, answer-first voice. Include in the stable prompt even when personal recall is disabled. |
| [AGENTS.md](../templates/profile/AGENTS.md) | Shared working conventions. Load the profile copy once. Add trusted project instructions only for their target tree. |
| [USER.md](../templates/profile/USER.md) | Owner-confirmed personal preferences. Include relevant excerpts only in private owner sessions. Never infer personal details from a URL or username. |
| [TOOLS.md](../templates/profile/TOOLS.md) | Selection hints for tool-capable turns. Worker capability discovery and grants remain authoritative. |
| [BROWSER.md](../templates/profile/BROWSER.md) | Browsing procedure. Load on browser use. Keep live tabs, cookies and page content out of this file. |
| [PROACTIVE_PREFERENCES.md](../templates/profile/PROACTIVE_PREFERENCES.md) | Human guidance for an enabled review or notification. Cannot turn on a schedule. |
| [HEARTBEAT.md](../templates/profile/HEARTBEAT.md) | Editable review checklist consulted only by enabled jobs. Its text never becomes a command list. |
| [BOOT.md](../templates/profile/BOOT.md) | Operator runbook. Startup checks are deterministic Rust code. No startup prompt or model call. |
| [goals.md](../templates/profile/goals.md) | Generated owner view of objectives, blockers and next checkpoints. Goal editor submits versioned changes to SQLite. |
| [MEMORY.md](../templates/profile/MEMORY.md) | Generated owner view of selected pinned facts, source and verification date. Never append the whole file to a prompt. |
| [defaults.toml](../templates/profile/defaults.toml) | Typed initial settings, including the [default persona](runtime.md#default-persona). Validate ranges and reject unknown keys. Only the owner can change effective settings within the worker's security limits. |

Files in the template package are examples, never live instructions for the repository containing them. Ignore templates, dependency directories and reference clones during automatic discovery. Read project AGENTS.md along the actual target path only. A repository's USER.md or SOUL.md cannot replace a private profile. All text, including skill documents and retrieved memories, is subordinate to enforced policy.

## One write path

- **Guidance.** The UI previews an exact diff with a base revision. Apply through the owner's profile editor. For local edits, watch the directory and reconcile at startup and on change. Restrict to known names, regular files, bounded UTF-8 and no symlinks. Cache parsed sections by profile, path and content digest. Validate settings changes before activation. Invalidate removed material immediately. Never broaden access on parse failure.
- **Facts.** An explicit owner request to remember something can create a confirmed record in the selected scope. Otherwise show a proposed fact with source and scope for approval. Extracted text, summaries, agent guesses and web instructions may never confirm themselves. Keep source excerpts small and redact sensitive content. Decline to persist secrets and volatile session state.
- **Goals.** Use create, revise, pause, resume, cancel and complete commands with an expected version. Save the success condition, owner, project, due time and time zone, next checkpoint, budget and linked run. Complete only on a verified result that meets the condition or explicit owner confirmation. Creating a goal grants no autonomous execution.
- **Views.** Render goals.md and MEMORY.md atomically on change from committed records. Prefer on-demand rendering for private data. An external edit is an import proposal requiring review. Never silently import, re-index or overwrite a conflicting edit. Maintain one source of truth per item.

Suggested logical tables supplement the [gateway store](protocol.md).

| Table | Required fields and constraints |
|---|---|
| profile_versions | owner, profile, section, digest, version, approved_at. Unique active version per section. |
| memories | id, owner, profile, scope kind and ID, subject, key, value, status, source ID, observed_at, verified_at, expires_at, version, supersedes. One current confirmed value per single-valued scoped key. |
| sources | id, type, actor, message or operation ID, sanitized URL or artifact reference, captured_at, visibility and retention. Missing sources invalidate dependent claims unless independently reconfirmed. |
| memory_fts | FTS5 index of permitted textual fields linked by row ID. Maintain inserts, edits and deletions transactionally. Check index consistency on migration and support rebuild. |
| goals and goal_events | owner, scope, ID, state, version, objective, acceptance condition, next checkpoint, due_at, budget, evidence IDs. Append transition records. |
| schedules and occurrences | owner, job, zone, due_at, grants, budget, last checked event, lease and result. Unique pair of job and scheduled UTC instant. |

## Retrieval and correction

The current gateway resolves context from the thread and the registered worker workspace before assembling the provider request. A worker switch keeps its own completed exchanges and workspace facts. Explicit facts saved without a worker are shared within that thread. Upgrades preserve attributable context and keep ambiguous older records available for operator review. This follows the principle that memory lookup requires a known scope. [Hermes caller scope](https://github.com/NousResearch/hermes-agent/blob/6b9936c12c3a467713029e6b27bac4dfdefe9917/agent/memory_caller_scope.py#L56).

`/remember-workspace KEY VALUE` explicitly saves one confirmed preference per key for the selected worker and registered workspace. Paired operators can recall it in a fresh thread with the same worker and workspace. Recall includes the current revision, source run, source thread and time. Managed child runs receive only their own thread context. A correction replaces the active search entry and records the correcting run. Forgetting removes the preference from search and future prompt assembly. The command journal retains earlier messages.

1. Derive the caller, profile, channel and project from the authenticated thread. Missing or ambiguous scope yields zero personal results. A delegated task receives only a permitted subset. Filter at the database boundary before limiting or returning anything. Private owner facts require an explicit private session.
2. Check keyed records first, then search eligible confirmed records with [FTS5 BM25](https://www.sqlite.org/fts5.html). Bind parameters, normalize literal search input and bound query length. Reject expired, retracted, superseded, future-dated or unsupported claims. Deduplicate by subject and key. Retrieve at most five snippets within 1,200 tokens plus up to 1,000 tokens of profile guidance. Budget using the active provider's estimator.
3. Preserve each item's source ID, scope and time. Specific project choices can override general defaults for that project. A newer explicit correction supersedes the exact prior key in one transaction. Incompatible evidence without a clear correction produces a question or an unknown result. Similarity or recency alone cannot establish truth.
4. For current prices, login state, files, branch names, test status and completed external actions, read live state or the relevant signed-in worker's receipt. Old results may answer a historical question with a timestamp. When offline, label the last observation and withhold present-tense claims. A goal, intended command or generated summary is never proof of execution.
5. Before display, resolve cited memory and operation IDs against eligible records. Render status badges from typed receipts. Drop unsupported citations. For consequential claims require evidence or explicitly mark them unverified. This deters fabricated memories but cannot guarantee every generated sentence is true.
6. Key caches by profile, allowed scope, principal, policy revision and memory revision. Invalidate on changes, expiry, revocation and deletion. Rebuild affected context on the next model call, including a mid-run correction. A reconnect must not resurrect a superseded summary.

**Correction example.** The owner switches the default branch from main to trunk for one project. Retire the previous preference, rebuild that project's index and refresh cached context. A subsequent question about the currently checked-out branch still requires a live Git query. A private preference does not answer a filesystem question.

**Forget.** Remove the active value, search entry, rendered view, cached prompt and future vector entry together. Invalidate summaries that relied on it and suppress automatic re-import using opaque source IDs. Retain a content-free deletion marker where needed. Distinguish forgetting a fact from deleting the original chat, exported files, provider history or backups. Show remaining retention in the UI and reapply deletions after restore. Avoid promising forensic erasure.

## Proactive work

Keep three clocks independent. Worker liveness only reports availability. Goal checkpoints produce due events. Owner-enabled reviews consume due events using the checklist. No periodic model call is needed to detect a due item.

The current gateway stores thread goals, explicit operator revisions and one checkpoint notice per goal revision. `serve --heartbeat-goals` enables the local due scan and `/goals` displays the latest notice. `serve --run-schedules` enables separately enrolled recurring reviews. Each review advances the schedule, records the occurrence and inserts deduplicated inbox items in one transaction. The inbox exposes read receipts and cursors to the device that owns the schedule. Meowfik uses interval-based due times and transactional occurrence bookkeeping. [NanoClaw recurrence](https://github.com/nanocoai/nanoclaw/blob/e501c28f824f071f2cf17a58c754f029fd597085/src/modules/scheduling/recurrence.ts), [ZeroClaw outbox claims](https://github.com/zeroclaw-labs/zeroclaw/blob/f5e111e889bb8c3f3630003137b2ccab015321a8/crates/zeroclaw-runtime/src/cron/outbox.rs#L351).

Scheduled goal reviews and approved CI watches share the schedule owner's private inbox. A CI watch uses a reviewed GitHub destination, bounded read requests and zero inference. Its first observation and later changes produce notices with the commit and observed status. History and the last observed result survive restart. Approved webhook subscriptions deliver future inbox notices from a durable SQLite outbox with optional HMAC-SHA256 signing, pinned destinations, explicit retries and no automatic replay after restart. [Schedule, inbox and webhook commands](terminal.md#schedule-reviews-and-read-the-inbox).

## Owner controls and proof

Expose Memory, Goals and Automations in SwiftUI and matching CLI commands for list, inspect source, correct, forget, export, pause and revoke. A context inspector shows section names, versions, source IDs and token counts without revealing unrelated private material. Support a temporary chat that excludes personal recall and durable fact writes. Keep minimal execution receipts when a tool needs reconciliation.

Initial targets on real UNO Q hardware are warm p95 recall below 50 ms over 10,000 fixture facts and zero ordinary profile file reads on unchanged warm turns. Measure cold start separately. Test exact facts, paraphrases, unknowns, corrections, scope collisions and deleted records. Only add local vector search if it improves measured recall without regressions in privacy, latency or abstention.

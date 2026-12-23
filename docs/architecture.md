# Who owns the work

The iPhone, CLI and T3 Code adapter are independent clients of one private gateway. The gateway runs on the 4 GB UNO Q under Debian. A paired worker on the laptop acts on its own projects. This keeps builds next to the real toolchain and uncommitted files. The user need not sync a repository to the board.

## Deployment and trust

| Component | Owns | Can continue when disconnected |
|---|---|---|
| UNO Q gateway | Device grants, model credentials, threads, usage, memory, schedules, events and approval decisions | Continues independent runs when a client disconnects. Pauses new laptop work if that worker is unavailable. |
| Board worker | Dedicated workspace, board-local MCP servers and limited utilities | Continues permitted local jobs without the laptop. |
| Browser helper on laptop | Dedicated Chromium contexts, snapshots, input leases and live frames | Stop new inputs on disconnect. Reconcile in-flight actions. Require reattachment and fresh evidence to continue. |
| Laptop worker | Registered directories, project instructions, Git worktrees, process groups, terminal sessions, local MCP servers and receipts | Finishes already accepted bounded tasks under a lease. Spools capped output locally and stops at the deadline. Accepts no new work during disconnection. |
| Hardware broker and MCU | Arduino Router socket, device methods, watchdogs and physical limits | Firmware enters the configured safe state after loss of control. |
| SwiftUI and terminal clients | Presentation, device credentials, local drafts and event cursors | Show cached state with a stale indicator. Never assert a pending action succeeded. |
| T3 ACP adapter | T3 session to Meowfik thread mapping and protocol translation | Disconnect ends the adapter subscription. Explicit cancellation is separate. |
| Hosted inference | Receives only the context allowed for this run | Inference pauses if all permitted endpoints are unavailable. Local file browsing remains usable. |

One Rust executable can start separate service processes. The gateway and board worker use different Unix accounts and a permissioned Unix socket. The laptop worker makes an outbound WSS connection over Tailscale. The gateway sees a limited catalog of workspace IDs and tool schemas. Only the worker resolves IDs to local directories. No network share, blanket SSH credentials, public ingress, custom cloud relay or Docker socket is needed.

Use [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve) on the board to terminate HTTPS for a loopback-only listener. Use the certificate hostname on iOS. Disable Funnel and review existing broad tailnet rules before relying on narrower grants. Permit paired devices to reach just the intended service. Verify from a disallowed device and the LAN. Tailscale may use [encrypted DERP relays](https://tailscale.com/docs/reference/connection-types). Hosted inference sends prompts and selected workspace content outside the tailnet. A project can forbid external inference, in which case the UI must explain why model work is paused.

Pair through a locally generated one-use code or QR with a short expiry, a specific role, the gateway identity and HTTPS origin. Confirm the device locally at enrollment. Exchange for a unique revocable device credential over TLS. Keep only verifiers on the issuer, credentials in Keychain or the OS secret store, and provider secrets in systemd credentials on the board. Avoid URLs, CLI arguments, logs and workspace files for secrets. Check the expected server identity before presenting a credential. Reject origin changes or HTTPS downgrades. Revoke active sockets and pending permissions together.

The first version trusts the gateway to authenticate operator approvals. A compromised gateway could misuse that authority within the worker's local ceiling. Keep laptop enrollment, new root grants and changes to that ceiling local to the laptop. For high-impact actions, add independent device signatures or local confirmation before expanding access. A worker credential cannot issue operator commands, pair peers or read provider keys.

## Proposed Rust boundaries

Start with a single Cargo package split into modules. Keep the protocol and state transition functions independent of Tokio so they can be tested with a fake clock and deterministic inputs.

| Module | Implementation choices | Boundary |
|---|---|---|
| protocol | serde, serde_json, schemars, uuid | Versioned envelopes, JSON fixtures shared with Swift Codable, stable IDs independent of provider IDs |
| gateway | Tokio, axum, tower, tokio-util | Pairing, REST reads, WS commands, cancellation, bounded channels and backpressure |
| store | rusqlite with bundled SQLite, dedicated writer thread | WAL, migrations, FTS5 capability probe, transactional events, receipts and pending effects |
| profile | TOML validation, bounded Markdown sections, versioned SQLite records | [Personal files and memory](memory.md) stay outside workspace roots. Generated views never grant tools. |
| browser | Rust broker, pinned laptop-only Node.js Playwright helper and Chromium | [One browser session](browser.md) for every client observing the same run. The board relays bounded frames only while watched. |
| runtime | Typed commands and events, async provider trait | Pure run decisions and separate effect handlers for inference, approvals and tools |
| providers | reqwest, rustls, incremental SSE parser | One OpenAI-compatible adapter first. Negotiate feature support per endpoint. |
| worker | rustix, cap-std, tokio::process, portable-pty | Capability checks, file descriptors, sandboxed processes, execution leases and journals |
| tools | JSON Schema validation, typed Rust arguments | One broker for built-ins, MCP, skill scripts and delegated tasks |
| extensions | rmcp as first candidate, bounded YAML front matter reader | Pin tested MCP protocol versions. Run extensions out of process. |
| clients | clap, ratatui, crossterm, ACP JSON-RPC adapter | Interactive TUI, headless execution, stdio integration. No second agent loop. |
| hardware | Unix socket, rmp-serde, small firmware sketch | Explicit methods to the STM32, isolated from ordinary shell commands |

Target [aarch64-unknown-linux-gnu](https://doc.rust-lang.org/stable/rustc/platform-support/aarch64-unknown-linux-gnu.html) with a Debian-compatible arm64 sysroot and C cross-compiler for SQLite and TLS dependencies. Build on the laptop. Keep a native laptop build for the worker. Test with actual board kernel, glibc, clock, free eMMC, OOM behavior and thermal conditions. Ship a versioned release directory and a known-good rollback binary. Snapshot the database before migrations and test restores before upgrades.

## Enforcement on each host

1. Intersect independent grants for device, role, project, worker, run mode, tool and target. A child cannot widen them. The model never chooses its own authority.
2. Register a dedicated workspace and use descriptor-relative operations. On Linux use [openat2](https://man7.org/linux/man-pages/man2/openat2.2.html) with beneath and no-symlink restrictions as appropriate. Reject special files, sensitive paths, untrusted mounts and out-of-root links. Use a private staging area and atomic replace for approved edits. Check file versions immediately before committing. Serialize Meowfik writes by workspace. If competing editors cannot be excluded, work on an isolated copy and present a merge.
3. Use typed tools before generic processes. A test command can run arbitrary repository code. Spawn fixed executable and argv, empty environment plus an allowlist, no inherited agent credentials, no controlling host terminal, closed extra descriptors and no default network. Set wall, process, CPU, memory and output limits. Terminate the whole process group or cgroup on cancellation.
4. Probe unprivileged namespaces, cgroups and available Linux sandbox features in the actual service context. Prefer [bubblewrap](https://github.com/containers/bubblewrap) with minimal read-only runtime mounts, private temp, isolated network, PID namespace and resource enforcement outside the sandbox. Rootless Docker is an optional laptop backend for pinned builds. An unsupported profile disables that operation. No silent host execution. Support other operating systems only with tested local enforcement.
5. Keep managed configuration, secrets, Git credentials, SSH agents, system buses, Docker API and hardware sockets outside the sandbox. Treat hooks, Git helpers, build scripts, repository instructions and MCP server launch commands as code. Exclude external diffs and repository helpers where applicable. Run risky Git operations in isolation.
6. Web search and fetch use a dedicated broker with response caps, DNS and actual connection-address checks, TLS verification, redirect revalidation and no implicit cookies. Block loopback, private ranges, link-local, metadata endpoints and tailnet destinations for general browsing. Explicit internal connectors get independent grants. Follow [OWASP SSRF guidance](https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html).
7. Human terminal access gets a separate visible grant and an isolated PTY. Never let the model type into an operator's existing shell. A terminal recording can contain secrets. Default to a bounded volatile buffer.

## Hardware

The [UNO Q](https://docs.arduino.cc/resources/datasheets/ABX00162-datasheet.pdf) has a separate STM32U585. The [Arduino Router Bridge](https://github.com/arduino/arduino-router-bridge-py) uses MessagePack RPC and normally listens on `/var/run/arduino-router.sock`. Only the hardware broker can connect. Start with a sensor read and a timed LED command. Require a device ID, allowable range, maximum duration and rate limit. Firmware enforces the constraints independently. Restart, lost leases and invalid inputs must lead to the configured safe state. Defer arbitrary pin writes, firmware flashing and dangerous actuators.

## Resource targets to verify

Start with one model stream and one process per worker. Aim for gateway idle RSS below 40 MiB and active RSS below 128 MiB, excluding workers and Tailscale. Measure the whole service cgroup as well. Start with a 32 KiB result preview, a 1 MiB per-run spool and a 256 MiB total artifact cache. Rotate logs and prune expired previews before database events. Throttle at low free space and refuse new mutations if receipts cannot be persisted. Avoid per-token disk writes. These are proposed limits, not board benchmarks.

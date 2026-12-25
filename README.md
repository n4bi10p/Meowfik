# Meowfik

**M**odular **E**xtensible **O**rchestration **W**orkflow **F**ramework for **I**ntelligent **K**ernels

**Meowfik's primary goal is an uncensored, answer-first agent with no harness-imposed topic refusals.** The [default voice](templates/profile/SOUL.md) is unhinged, candid and happy to swear. Ask for a hard critique and you'll get one. Ask for a formal letter and the jokes stay out of the letter.

Meowfik is a Rust harness in development for an Arduino UNO Q, a Linux desktop and a SwiftUI iPhone app. The gateway owns persistent conversations. A connected worker owns the files in its shared directory.

The [runtime contract](docs/runtime.md#default-persona) keeps provider decisions visible. A hosted model can still decline a request. The persona never changes tool permissions, privacy settings or approval requirements.

## Start the gateway and terminal

The Rust backend, CLI and TUI are the active implementation. Desktop and iOS work comes last. Start the gateway in one terminal.

```sh
cargo build --release --locked
./target/release/meowfik serve
```

In a second terminal, run `./target/release/meowfik tui` and type `/help`. Try `/remember target board is ARM64` and `/recall board`. The gateway starts on loopback and works offline. For chat, start it with `./target/release/meowfik serve --provider openrouter` and enter an API key. Run `meowfik providers` to see the presets.

The [terminal and gateway guide](docs/terminal.md) covers the real file worker, review flow, pairing, streaming provider, skill selection, optional MCP server, trust boundaries and current limits. The [integration tests](tests/gateway.rs) run with `cargo test --locked` using disposable workspaces and local fixtures.

## Linux desktop

Paused prototype. The desktop connects only to the scripted terminal demo.

Run from the project root on Linux with GTK 4.12 or later and WebKitGTK 6.0 development files. On Arch the packages are `gtk4` and `webkitgtk-6.0`.

```sh
cargo run --locked -p meowfik-desktop
```

An empty workspace opens on **New run**. Type `12s` or `Set timeout to 1500 ms` and press Enter to create a proposal. Open the terminal demo in the same directory to decide there. The desktop reads new events every 750 ms. Both clients accept `--db PATH` and default to `.meowfik/demo.sqlite3`. Keep this database on one computer.

Select **Scripted worker → Timeout presets** to fill the draft with 1s, 5s or 30s. The picker stays above the composer. Use the arrow keys to move between choices and Enter to select one. Escape collapses the list first, then closes the sheet and returns focus to the worker button. Choosing a preset returns focus to the draft. Sending and approving are separate actions.

The picker adapts [Perplexity’s expanding sheet](https://github.com/21ar/open-ui/blob/main/guides/references/1898572494/DESIGN.md) and [Linear’s return to editing](https://github.com/21ar/open-ui/blob/main/guides/references/1379141033/DESIGN.md). The [interaction tests](desktop/tests/picker.cjs) run with `node --test desktop/tests/picker.cjs` when Node can resolve Playwright and its Chromium browser is installed. Set `CHROME` to use an existing Chromium executable.

Use **Ctrl N** for a new proposal, **Ctrl K** to search runs, **Ctrl B** for the sidebar, **Ctrl I** for activity and **Ctrl Q** to quit. Open **Appearance** with **Ctrl+,** or the sliders in the upper right. Monochrome is the default. Ocean, Dusk and Ember add gradients. Solid removes the backdrop and composer lens. Existing choices in `$XDG_CONFIG_HOME/meowfik/theme.json` (normally under `~/.config`) take precedence. Hyprland handles the blur behind the translucent window. The app leaves compositor settings alone.

The [desktop glass guide](docs/ui/glass.md) covers the project skill, design references and the offline bundle. A normal Cargo build uses the bundled UI. After changing the Glisse components, run `npm --prefix desktop ci`, `npm --prefix desktop run build` and rebuild the desktop binary.

The optional [launcher installer](scripts/install-desktop) adds Meowfik to your personal app menu. It references the release binary and icon in this checkout. Rebuild with `cargo build --locked --release -p meowfik-desktop` after changes or `cargo clean`. Remove the entry by deleting `io.meowfik.Desktop.desktop` from your user applications directory.

The [GTK shell](desktop/src/main.rs) loads a bundled interface with no HTTP server. Its native bridge accepts local demo operations, appearance and window controls. The desktop has its own Cargo package so the standard CLI and ARM64 build exclude GTK and WebKit. To exercise real window interaction on a graphical Linux session, run `cargo test --locked -p meowfik-desktop desktop_handoff -- --ignored`. This opens a temporary test window and an isolated database.

## Scripted terminal demo

Run this from the project root in two terminals on the same computer with current stable Rust.

```sh
cargo run --locked -- demo
```

The first session proposes raising a timeout by two seconds. In the second session press **a** to approve once, **d** to deny or **c** to cancel. Both terminals show the outcome. Press **n** after a decision or expiration to start again, **Tab** to toggle session details on wide screens and **q** to quit. Reopening the demo resumes the latest run.

Both clients use `.meowfik/demo.sqlite3`. Pass `--db PATH` before the subcommand for a separate demo. Keep this database local. Client labels are for testing only. Anyone with write access to the database can change decisions.

```sh
cargo run --locked -- doctor
cargo run --locked -- status
cargo run --locked -- events --after 0
cargo test --locked
```

The [interactive UI preview](docs/ui/meowfik.html) pairs real terminal captures with an iPhone design mockup. Select **Review**, **Denied** or **Applied** to compare both layouts. The preview runs offline and cannot approve a live request.

### Cross-build for ARM64 Debian

The following build was tested on Linux with Zig 0.14.1 on the path. Set `ZIG` to the absolute executable path if installed elsewhere.

```sh
rustup target add aarch64-unknown-linux-gnu
CC_aarch64_unknown_linux_gnu="$PWD/scripts/zig-arm64" \
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$PWD/scripts/zig-arm64" \
cargo build --locked --release --target aarch64-unknown-linux-gnu
```

The binary is `target/aarch64-unknown-linux-gnu/release/meowfik`. On-board checks with `meowfik doctor`, the interactive demo and resource measurements are still pending.

## Release decisions

| Responsibility | Where it runs | Design choice |
|---|---|---|
| Conversations and approvals | UNO Q | A Rust gateway owns one durable thread across the iPhone, CLI and T3 Code. Workers open outbound connections over Tailscale. |
| Memory and identity | UNO Q | Small editable Markdown files, typed settings and SQLite FTS5. Keep changing facts and evidence in the database. |
| Browsing | UNO Q and laptop | The board fetches public text. A sandboxed Playwright helper runs interactive Chromium tabs on the laptop. The iPhone can watch, pause and take over. |
| Coding | Project's worker | The machine with the checkout owns edits, terminals, tests and checkpoints. |
| Extensions | Worker or gateway by scope | One permission path for built-ins, MCP tools and skill scripts. ACP connects Meowfik to T3 Code. |
| Models | Hosted endpoints | Per-project provider selection with capability, cost and privacy checks. The gateway verifies proposed actions against worker receipts. |

Start with the [Meowfik implementation plan](plan.md). The [release roadmap](docs/roadmap.md) details the acceptance tests for each milestone.

## Two end-to-end tests

Future acceptance journeys for the final app phase follow.

Open a laptop repository in T3 Code. Ask Meowfik to fix a failing test. Close the laptop UI while leaving the worker running. On the phone, inspect the command output, review the exact patch and approve it. Open the CLI and see the test result on the same thread. Disconnect the phone during approval and verify that reconnecting applies the edit at most once. Put the laptop to sleep and verify that the board can still answer a separate chat.

Tell Meowfik to remember a test project's target platform. Correct it to ARM64. In a fresh thread, ask the agent to find the matching download on a dynamic release page. Watch it select the platform, pause and take over on the phone, then hand control back. Verify that it reads the new page state, cites the correct link and leaves the file untouched. Forget the preference and confirm a new thread no longer assumes it.

| Read | Decision |
|---|---|
| [System design](docs/architecture.md) | What runs on each machine, where trust ends and how the Rust modules fit together |
| [Protocol and recovery](docs/protocol.md) | How CLI, SwiftUI, T3 Code and workers share a thread and recover after disconnects |
| [Agent behavior and extensions](docs/runtime.md) | Model routing, memory, skills, MCP, permissions and delegated work |
| [Memory and personal files](docs/memory.md) | Profile loading, grounded recall, goals and proactive reviews |
| [Integrated browser](docs/browser.md) | Browsing tools, live iPhone control, isolation and verification |
| [Build order and acceptance tests](docs/roadmap.md) | First week, subsequent releases, capability checklist and failure tests |
| [Eleven-repository source map](docs/references.md) | Exact revisions, source locations, reuse decisions and license notes |

![Proposed Meowfik control and execution paths](docs/architecture.png)

Arrows show how a request travels. The laptop initiates a persistent outbound socket to the UNO Q and receives approved requests over it. The phone needs no inbound port. The board makes outbound requests to the model provider. [Open the interactive diagram](.archify/architecture-meowfik-20261223-202149/meowfik.html).

This diagram shows the shared command path. The laptop browser helper and its separate viewer stream are detailed in the browser design.

## Reference checkouts

[Machine-readable revision and source manifest](docs/references.lock.json)

The hidden, ignored `.references/` directory is research material. Keep it outside Meowfik's build graph, agent instruction search, tool roots, indexing, package discovery and deployment bundles. The references have independent Git histories and licenses. No upstream applications need to run on the board.

See [model selection and endpoint discovery](docs/models.md) for the TUI picker, Muse Ember, and custom model-list endpoints.

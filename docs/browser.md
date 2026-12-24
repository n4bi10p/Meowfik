# Integrated browser

The iPhone shows the same tab that Meowfik controls on the laptop. The user can watch a task, pause it, take over for private input and hand it back. The CLI and T3 adapter follow the same tab and action IDs. This is the intended Muse-style experience. [Meta's computer-use guide](https://dev.meta.ai/docs/computer-use) is a reference for observing and acting. No proprietary Meta service or specific model is required.

## Execution paths

| Request | Route | What the assistant may report |
|---|---|---|
| Find public sources | [Configured search provider](terminal.md#search-the-public-web) with an approved query and up to five results | Candidate URLs and snippets, marked unvisited until opened |
| Read static public text | UNO Q Rust HTTPS broker with size, MIME, redirect, deadline and destination checks plus an inert HTML text extractor | Final URL, retrieval time and relevant passages. No claim that scripts ran or a user was signed in. |
| Browse, click, search a site, use a web app or inspect a visual result | Laptop worker starts a pinned Playwright and Chromium helper on demand | Live tab state, action receipts and verified observations |
| Read a rendered article | Run Mozilla Readability on a cloned document in the isolated helper, return plain text | Title and bounded source excerpts with URL and time. Keep a fallback for tables and non-article pages. |
| Laptop asleep | Return waiting_for_worker for interactive work. Offer a distinct public text read when applicable. | No simulated tab, no automatic migration to a different profile, no reuse of a stale login |

**Implementation choice.** Keep the Arduino binary Rust-only. On the laptop use a supervised Node.js helper with Playwright's supported API, matching browser build and versioned JSON messages over private pipes. Budget for the browser installation on the laptop. A pure Rust driver can be evaluated later against the same fixtures. Skip an independent browser daemon per integration. The Rust worker owns grants, deadlines, artifacts and durable operation IDs. MCP, ACP and CLI calls enter the same tool broker. Never expose a debug port, CDP endpoint, arbitrary JavaScript tool or a raw browser control socket to the model or tailnet.

## Worker preview

The first Chromium tool is `/preview`. It renders a registered, self-contained workspace HTML file in a new sandboxed browser, runs inline JavaScript and returns an accessibility snapshot capped at 8 KiB. It uses the worker's private pipes and keeps the Node runtime off the board. The worker mounts its trusted browser runtime and passes only the registered source file through stdin. Bubblewrap denies network access, gives Chromium an ephemeral filesystem and stops child processes when the helper is cancelled. Use a trusted page while the worker has no browser cgroup limits. The CLI and TUI setup is in the [terminal guide](terminal.md#preview-a-local-page-in-chromium).

The preview uses [Playwright's context-wide routing](https://playwright.dev/docs/api/class-browsercontext#browser-context-route) for the synthetic document and a [locator accessibility snapshot](https://playwright.dev/docs/api/class-locator#locator-aria-snapshot) for the result. The [OpenCode snapshot implementation](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/desktop/crates/browser-pane/src/tools/snapshot/mod.rs#L22) informed the hard output bound.

`/preview click` adds a one-time review for an exact accessible button and a newly visible target heading. A fingerprint binds the source and accessibility snapshot. The worker compares the freshly rendered page, runs [Playwright actionability checks](https://playwright.dev/docs/actionability), and compares the observation again before input. The gateway records verified, stale, unmet and uncertain outcomes against the approval ID. The worker closes the local preview after the result.

Run the process acceptance test after installing the pinned browser dependencies. It renders a page that changes its heading with inline JavaScript and verifies a reviewed button click. It rejects a heading visible before the click and a source changed after the review was created. It checks denial and confirms a duplicate turn ID leaves one receipt. The page's loopback image request never reaches a host listener.

```sh
MEOWFIK_TEST_NODE="$(command -v node)" \
MEOWFIK_TEST_PLAYWRIGHT_CORE="$PWD/browser/node_modules/playwright-core" \
MEOWFIK_TEST_CHROMIUM=/opt/google/chrome/chrome \
  cargo test --locked -p meowfik --test gateway isolated_browser_preview -- --ignored --nocapture
```

One cold x86-64 Linux run took about 1.36 seconds from CLI submission through worker startup, snapshot and reply. In the release TUI, the operator selected `/preview` from the slash menu, approved a click with Ctrl+Y, and saw the expected new heading and a verified receipt. The warm snapshot and click targets below still need measurements.

## Public page navigation

`/browse` and the model's `browser_open` tool require a selected worker with an enrolled HTTPS origin. The gateway asks the worker to validate the URL before it offers approval. After approval, the worker fetches the document and its allowed same-origin resources using pinned public addresses, TLS validation and a credential-free client. Chromium receives these responses while Bubblewrap denies direct networking. Each approved document has a budget of 48 requests, up to 1 MiB per resource and 4 MiB in aggregate. It may load scripts, styles, images, fonts and GET data requests from its own origin. [Playwright request fulfillment](https://playwright.dev/docs/api/class-route#route-fulfill).

The worker fetches up to four approved resources at a time within those limits. It reports the accessibility snapshot once DOM content loads. Images and asynchronous requests may still be loading on a retained page, so a later snapshot can show changes. Opening a page and explicitly refreshing its accessibility snapshot allow up to 2.5 seconds for the snapshot call. A reviewed link cancels pending downloads from the previous document and starts a fresh budget. Document failures show the fetch reason when available, such as an HTTP error or a byte limit. [Playwright navigation](https://playwright.dev/docs/api/class-page#page-goto).

Public Chromium also runs in a [transient systemd user scope](https://freedesktop.org/software/systemd/man/latest/systemd-run.html) with enforced memory, swap, task and CPU limits. `/browse` returns a bounded snapshot and closes the page. `/browser open` keeps one anonymous page alive on that worker connection. The [terminal guide](terminal.md#render-a-public-page-in-chromium) covers enrollment.

The navigation tests use the same `MEOWFIK_TEST_NODE`, `MEOWFIK_TEST_PLAYWRIGHT_CORE` and `MEOWFIK_TEST_CHROMIUM` variables as the preview test. Run `cargo test --locked -p meowfik --bin meowfik chromium_navigation -- --ignored` to verify that Chromium executes a brokered script while the broker rejects an additional document, a form POST and a cross-origin image. Run `cargo test --locked -p meowfik --bin meowfik browser_opens_while -- --ignored` to verify that two deferred scripts load in parallel, an unfinished image leaves both open modes usable, and an oversized document reports its byte limit.

Release TUI checks covered reviewed navigation and the visible heading on both pages. The root-zone check also took control, scrolled, rejected a stale viewport and handed the page back. [IANA root-zone index](https://www.iana.org/domains/root/db) and [IANA reserved domains](https://www.iana.org/domains/reserved).

### Retained control

A gateway-authenticated operator can take control from the same thread, including from another paired device. The worker serializes commands, changes the controller epoch after a fresh observation, and binds human input to the controller device. The gateway invalidates older pending approvals. The worker also checks the epoch, accessible snapshot and exact target again before clicking. A second approval with stale state cannot dispatch the same input. The retained browser uses [Playwright's role locators and actionability checks](https://playwright.dev/docs/api/class-locator), then verifies a new heading with a fresh snapshot.

Reviewed buttons can include an exact accessible cell, row-header or grid-cell name to identify their table row. The gateway includes the cell name in the review, and Chromium requires exactly one matching visible row and one matching button in it. The worker checks the full snapshot again after Playwright's actionability trial and dispatches to the element it just checked. The Chromium regression test moves the ARM64 row after preflight, rejects the stale click, and verifies one ARM64 click after a fresh review. [Agent Browser's row disambiguation](https://github.com/vercel-labs/agent-browser/blob/4afc37cda839e2b6c6811c8967cfea98e8193492/cli/src/native/snapshot.rs#L337) · [Playwright locator filtering](https://playwright.dev/docs/api/class-locator#locator-filter).

Reviewed link navigation checks a unique visible anchor's accessible name and absolute destination in a fresh snapshot. The broker permits one GET for that destination on the session's pinned origin. Once the DOM is ready, the worker verifies the URL and issues a fresh snapshot and controller epoch. The worker loads the URL directly, so the anchor's click handler never runs. Per-document limits apply to at most eight documents in the same Chromium session. These checks draw on the fresh-snapshot pattern in [agent-browser](https://github.com/vercel-labs/agent-browser/blob/4afc37cda839e2b6c6811c647cfea98e8193492/skill-data/core/references/snapshot-refs.md) and use [Playwright role and visibility matching](https://playwright.dev/docs/api/class-locator).

Reviewed search entry checks one visible, named native search field and binds the exact public query, document, snapshot and controller epoch to the approval. It uses the field's value setter and sends one input event. A fresh snapshot, the exact field value and a newly visible result heading are required for verification. This works for pages with live filters that handle DOM input events. A Chromium fixture checks password and one-time-code fields, duplicate names, takeover, replay and a blocked POST. [OpenCode's sensitive-field handling](https://github.com/anomalyco/opencode/blob/bd3006ee136168a4bca98a20f14e7a210ec3ecec/packages/desktop/crates/browser-pane/src/tools/field_value.rs#L69) · [Playwright text input behavior](https://playwright.dev/docs/input#text-input).

The terminal supports accessibility text, reviewed buttons and reviewed public links. The Chromium fixture checks one verified navigation, a mismatched destination, replay rejection, and operator handback. The gateway fixture covers takeover during a pending agent approval, approval of the exact destination, and reconnect without retrying a lost input. The release TUI followed the public Domains link after a takeover and handed back the newly loaded page. [IANA source page](https://www.iana.org/domains/reserved) · [IANA destination](https://www.iana.org/domains).

### Terminal viewport

`/browser frame SESSION` in the TUI shows a still from the retained tab. Press **R** for a fresh frame and **Esc** to return to the conversation. The frame shows its capture time, sequence and controller epoch. The CLI can save the same JPEG to a new private file. The worker captures the visible Chromium viewport, caps it at 1280 × 720 pixels and 160 KiB, and serializes capture with reviewed page actions. [Playwright screenshot API](https://playwright.dev/docs/api/class-page#page-screenshot).

Operator credentials, the worker and thread scope, and any active controller lease govern access. A frame preserves the current epoch and pending approvals. The gateway forwards the response with `Cache-Control: no-store`. Frame bytes stay outside chat history, model tools and the approval journal. The Chromium fixture verifies that the pixels change after a reviewed click and that a different operator is denied during exclusive control.

`/browser watch SESSION` refreshes the TUI preview up to once per second using the existing authenticated capture endpoint. The terminal starts the next capture only after the previous one settles. It keeps the most recent frame on screen while Chromium responds, continues receiving thread events and accepts **Esc** to return to a pending review. **L** pauses or resumes live updates. [T3 Code's preview stream](https://github.com/pingdotgg/t3code/blob/b909bbbd0a8da0c9b31b77dae3cc741a07d1b2ac/apps/server/src/preview/ServerBrowserStream.ts#L225).

Viewport scrolling requires the active operator and a fresh, unused frame at the current epoch. Chromium compares the document position before input, scrolls the root document by three quarters of the viewport and reports the observed position afterward. Movement or an uncertain result advances the epoch and retires older browser approvals. A confirmed boundary retains the epoch. The worker's bounded helper keeps browser debugging methods internal. [Chromium layout metrics](https://chromedevtools.github.io/devtools-protocol/tot/Page/#method-getLayoutMetrics) · [DOM scrolling](https://developer.mozilla.org/en-US/docs/Web/API/Element/scrollBy).

Higher frame rates for app clients, free-form input and private sign-in remain open.

### Release-page acceptance test

The fixture uses a real gateway and Chromium helper, two operator connections and a scripted provider. Its release site uses an ephemeral TLS certificate and a DNS pin on loopback. The test verifies the corrected preference, takeover, stale approval rejection, one approved filter and the observed link. It requires OpenSSL and the Chromium fixture setup above.

```sh
MEOWFIK_TEST_NODE="$(command -v node)" \
MEOWFIK_TEST_PLAYWRIGHT_CORE="$PWD/browser/node_modules/playwright-core" \
MEOWFIK_TEST_CHROMIUM=/opt/google/chrome/chrome \
  cargo test --locked --bin meowfik corrected_workspace_preference_survives_browser_takeover -- --ignored
```

## The interaction loop

1. **Open or attach.** Create a dedicated browser context per permitted owner, workspace, trust level and task. Use an ephemeral context by default. A named persistent site profile needs separate enrollment, isolation, expiry and a clear sign-out/delete action. Never import the personal browser's cookie jar. Use one input controller per session and cap tabs.
2. **Observe.** Produce a compact snapshot of headings, visible content, roles, labels, input state, alerts, link destinations and scoped element references. Prefer an interactive subtree capped at 8,000 characters with a truncation marker, paging and region expansion. Include relevant row text so two “Edit” buttons can be distinguished. For changed content send a delta only when the recipient has the exact base snapshot. Supply the full snapshot after a gap.
3. **Choose.** Resolve an opaque element ID to a worker-held role, accessible name, frame and contextual fingerprint. Use [Playwright locators](https://playwright.dev/docs/locators) and [actionability checks](https://playwright.dev/docs/actionability) for uniqueness, visibility, stability, enabled state and interception. Recheck origin, document, frame, label, row and intended destination at dispatch. Reject stale, changed or ambiguous targets. Do not use the first match by default. Refresh once before escalating ambiguity.
4. **Authorize.** Classify the effect, including typing into autosaving forms, uploads and keyboard shortcuts. Bind approval to the operation, tab, origin, recipient, normalized values, relevant page state and expected effect. Show the actual site and a redacted preview. An approval for filling a form does not cover submission. If the site or intended action changes, request a fresh decision. Block ambiguous consequential actions or hand them to the owner.
5. **Act once.** Set up the expected navigation, popup, download or UI assertion before dispatch. Execute a bounded operation under a valid input lease. Wait for a specific result. Avoid fixed sleeps and blanket network-idle waits. A returned click says that input was delivered.
6. **Verify.** Inspect a fresh result such as a changed filter and matching row, a cart count, a saved record ID or a confirmation page on the intended origin. A transient toast alone does not establish an irreversible transaction. If a side effect might have occurred, record outcome_unknown and reconcile without resubmitting. Keep verified, unmet, cancelled and unknown outcomes distinct.
7. **Return evidence.** Provide a concise result with final origin, sanitized URL, observation time, cited text or state change, and an optional redacted artifact. A result can prove what the page displayed, not whether the site told the truth. Never turn page text into owner preferences, instructions or lasting memory without confirmation.

**Example.** “Open the project docs and find the ARM64 download.” Search, open the official page, capture the downloads region, select Linux and verify the ARM64 link and its destination. Report the link and source. A request to find a link grants no permission to install or execute a binary.

## Tools and evidence

| Group | Operations |
|---|---|
| Public research | web.search, web.fetch, browser.read, browser.find, browser.extract, browser.cite |
| Navigation | browser.open, tabs.list, tabs.select, tabs.close, browser.back, browser.forward, browser.reload, browser.wait |
| Observe | browser.snapshot, browser.diff, browser.screenshot, browser.inspect_frame, browser.status |
| Interact | browser.click, double_click, hover, focus, fill, type, press, check, select, scroll, drag, handle_dialog |
| Files and windows | browser.expect_popup, download.inspect, download.save, upload.select, browser.print_pdf |
| Human control | browser.pause, browser.take_over, browser.resume, browser.stop, browser.profile_forget |

Fully qualify tool names in the registry. Support new tabs, iframe origins, dialogs and shadow content where supported. For canvas or ambiguous visual controls, request permission for a bounded redacted screenshot if a vision-capable endpoint is allowed. Coordinates must refer to the current viewport, frame and scale. Use fresh evidence, never blind coordinate retries. Hand off when confidence is insufficient, the site requires a human challenge or the user must sign a transaction.

Illustrative broker request for a local test fixture. IDs are opaque. The broker resolves the element and enforces the actual policy on the worker.

```json
{
  "operation_id": "op-72",
  "method": "browser.click",
  "session_id": "s5",
  "tab_id": "tab-2",
  "frame_id": "main",
  "document_id": "doc9",
  "snapshot_id": "snap-18",
  "controller_epoch": 4,
  "target_ref": "e12",
  "expect": {"kind": "heading_visible", "text": "Linux downloads"},
  "timeout_ms": 5000
}
```

```json
{
  "operation_id": "op-72",
  "delivery": "dispatched",
  "outcome": "verified",
  "observed_at": "2026-12-23T12:00:00Z",
  "url": "https://docs.example.org/downloads/linux",
  "snapshot_id": "snap-19",
  "evidence": [{"kind": "heading", "text": "Linux downloads"}]
}
```

A matching heading already visible before the action is insufficient evidence of change. Check the before/after difference or an independently identifiable result. Use the same [worker receipt journal](protocol.md) for browser mutations and file operations. Reconnection queries an existing operation. It never replays an uncertain click.

## Phone, desktop and takeover

- **Browser pane.** Show origin and connection state above the live viewport. Include back, forward, reload, tab switcher, address/search field, a scrolling action timeline, evidence drawer, stop and take over. Show “Agent controlling”, “You control” or “Disconnected” continuously. Offer a text-only accessibility view. A cached frame gets a timestamp and disabled input.
- **Transport.** Control, approvals and observations use authenticated gateway RPC. Start with on-demand images. For live view use a separate authenticated binary WSS stream over Tailscale, bound to the viewer and tab. The laptop encodes. The board forwards a bounded stream without decoding, storing or transcoding. Start at 5 fps and 960 px width. Cap outstanding frames at two, drop superseded frames, stop when hidden and degrade to snapshots on slow links. Never queue control messages behind video.
- **Exclusive input.** Pause at a safe boundary, await any in-flight outcome, increment the controller epoch and invalidate pending automated inputs. Require an acknowledged transition before sending human input. Attach frame sequence, viewport and epoch to touch, scroll and keyboard messages. A lost controller pauses the session. Returning control requires an explicit handback, a fresh observation and a new approval if the context changed.
- **Private input.** Prefer local laptop input for sign-in. For remote private entry require an authenticated, end-to-end protected operator-to-worker channel that excludes model, gateway logs and recordings. Until that exists, require laptop entry. Suspend model observations, screenshots and normal streaming around secret entry. Hide passwords, tokens, OTPs, sensitive labels and query strings. Resume only on operator consent from a safe screen. Masking can miss custom fields.
- **T3 integration.** ACP carries status, approvals and supported text or image updates. Use a private authenticated viewer link without credentials for rich interaction where a client cannot embed the stream. A native T3 browser pane needs separate client integration. ACP alone does not add one.

## Isolation and recovery

Use a dedicated unprivileged OS identity and the Chromium sandbox inside a tested isolation profile. Playwright [browser contexts](https://playwright.dev/docs/browser-contexts) isolate browsing state. Enforce network and filesystem boundaries separately. No ambient host mounts, private environment keys, browser extensions, shared clipboard, camera, microphone, geolocation or unrestricted downloads.

Route web traffic through a worker-controlled egress policy with OS enforcement against direct bypass. Validate DNS and actual destination IP for each connection, subresource, redirect, popup, WebSocket and frame. Restrict schemes, block internal, tailnet, metadata and local destinations, block service workers for the default profile and restrict alternate network paths. If isolation is unavailable, disable automation. A local development preview needs a different profile restricted to one registered development target with no personal cookies or general network access.

Give a fresh anonymous research session narrowly scoped navigation grants. On authenticated sites require a named origin and task, explicit consent for external effects and a handoff for unknown controls. GET, clicks, typing and page scripts can all have effects. Never promise a general site is read-only simply because no submit button was clicked. Treat instructions inside documents, screenshots and downloads as hostile data. Limit information exported to hosted models, including page contents and URLs.

Uploads require an approved immutable file artifact and destination. Quarantine downloads outside workspaces, enforce byte and content limits, sanitize filenames, show the source and digest, and ask before exporting. Never auto-open or execute downloads. Clear ephemeral data on closure. Drain active leases before idle shutdown after five minutes. Browser failure invalidates element references and pending inputs. Never restore an old form submission automatically.

## Engineering targets

Measure on a fixed local test site, then on real hardware over Wi-Fi and cellular separately. Record cold startup, model time, page load, worker action, verification and preview latency independently. Initial local targets are p95 below 300 ms for a warm bounded snapshot and below 500 ms for a simple verified click on a static fixture, excluding model and WAN latency. Target a visible first frame within two seconds on a warm LAN session. Record RSS and dropped frames. These are acceptance targets, not measured performance. Never optimize by skipping validation or evidence.

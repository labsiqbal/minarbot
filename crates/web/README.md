# Leptos web client

Axum serves one Leptos document, `app.html`, for every workspace route and
the pairing form, and `hub.html` for hosted Hub. If the document or startup
module is missing, Axum serves an HTTP 503 recovery page. Browser
startup failures leave recovery instructions visible on the same URL. Rebuild
from source or reinstall the current release and reload. Restart hosted Hub
after rebuilding its assets. Pairing can proceed with the native form.

Old launcher files may still contain `MINARBOT_APPEARANCE_CLIENT`. The server
ignores it, and the `ui` query has no effect.
The browser still reads preferences from `minarbot-presentation-v1` on the same
origin. Conversation, workflow, and Memory journals keep their existing formats.

## Build

From the repository root:

```sh
cargo xtask leptos
```

The command builds the separate workspace with its pinned Rust toolchain and
verifies the wasm-bindgen and Binaryen CLI archives against upstream digests.
It splits WebAssembly, runs `wasm-opt -Oz`, and emits the app and Hub
documents, hashed assets, and the Hub asset allowlist in `app/dist/_leptos`. It also copies
pairing CSS, the web manifest, and its icons from `public/` to `app/dist`.
JavaScript libraries the client cannot do without live unchanged in
`vendor/<name>-<version>/` with their license and `provenance.json`; the build
checks each against its recorded digest and copies it to
`app/dist/_leptos/<name>-<version>/`. The Computer screen imports noVNC from
there when it first mounts.

`assets/` holds tokens, kit CSS, palettes, settings navigation, icons, Inter
fonts, and notices. `cargo xtask leptos` bundles `app.css` and `hub.css` with
Lightning CSS (imports inlined at their first import, type sizes in `rem`,
hashed fonts) and writes `themes.css` and each document's route config from
the palettes, settings sections, MCP scopes and Lucide icons. It writes each
document's start script, wasm-bindgen glue, chunk loader and snippets as flat
hashed modules, all named with one hash of the group's module set. Runtime
theme and text size changes run in Rust.

The build receipt reports raw and compressed sizes for primary and split WASM.
Gzip budgets cover the primary module: 430,000 bytes for the app and 240,000
for hosted Hub. Route code loads as split chunks.

## Bootstrap and navigation

The hashed ES module loads wasm-bindgen glue, fetches WASM with two bounded
attempts, and hides the recovery view after a successful mount. Axum serves
WASM with `application/wasm` and immutable hashed assets. Only client documents
allow `wasm-unsafe-eval` in CSP.

`app::mount_app` mounts `shell::WorkspaceShell` once and keeps it across every
route change. Its outlet renders one lazy chunk per route kind
(`router::RouteKind`): chat, automation, first run, a project, and Settings
over the page it opened from. Routines, Workflows and the calendar share one
kind, so each keeps its state while the others show.

`router` owns history: `router::open` changes route in the app (or loads a
document for paths outside it), `Router::replace` rewrites the current entry,
one `popstate` listener follows Back and Forward, and one interceptor turns
same-origin links to app routes into in-app navigation. Settings pages
register in `routes::SettingsRoute`; use `settings::section_url` to preserve
`from`. A lazy chunk's view builds once: reads while it builds do not rebuild
it. Do not write signals in `on_cleanup`; routes now unmount in place.

## Pane widths

From 768 px up, the sidebar (220-480 px, default 300) and the conversation
details panel (280-600 px, default 360) have a `separator` handle on their
inner edge: drag it, use the arrow keys (Shift for 64 px steps, Home and End
for the bounds), or double-click it for the default width. `panel_resize`
keeps both widths per browser in local storage, bounds them so the chat
keeps 420 px, and writes `--sidebar-width` and `--details-width` on the root
element before the shell first renders. A pane never resized has no
property and keeps its stylesheet width.

## Phone layout

Below 768 px (`router::PHONE`, the same width as `assets/ui/phone.css`) the
shell shows one page at a time with tabs for Projects, Agents, Automations and
Settings. The Projects tab at `/` (`RouteKind::ProjectList`) shows the sidebar.
Picking a device filters the list. The Agents tab opens on that device, and
returning to Projects keeps the selection. A chat or project has a back button
(`Router::up`). The list at `/settings` opens sections that each have a back
button. Menus and dialogs open as bottom sheets and the conversation panel as a
full-screen sheet. Wider screens keep the desktop layout. Every phone rule sits
in the media query.

A host app drives the router with two cancelable window events, both
cancelled when handled: `minarbot:open` (detail: a route) opens a route in the
app, and `minarbot:back` closes the top menu, sheet or dialog, or steps back
through the app's history. The Android app sends them for a notification tap
and its Back button.

## Route ownership

| Route kind | Public paths and surfaces | Chunk |
| --- | --- | --- |
| First run | Fresh install at `/` (`data-initial="setup"`), until an agent can chat | `app_setup` |
| Settings | `/settings` (the section list on a phone, General elsewhere) and `/settings/:section` including General, Appearance, Providers, Skills, minarbot.com, Connected apps, Email, MCP connections, Vault, Machines, Devices, Computer, Updates, Usage, Shared data, Backup & restore, External access | `app_settings`, over the page it opened from |
| Pairing | `/pair` on a secure origin | Axum pairing form with the app startup module, `app_pairing` |
| Conversation | Configured workspace at `/`, `/agents/:id`, `/agents/:id/conversations/:thread`, `/rooms/:id`, Guide, Files, Changes, workspace browser and results | `app_conversation` |
| Inbox and remote agents | `/agents/:id/inbox` and `/machines/:id/agents/:id` | `app_conversation` |
| Agent-scoped Workflows | `/workflows?agent=:id&from=:chat`, over the chat | `app_scoped_workflows` |
| Standalone Computer | `/?computer=:agent` without the shell | `app_computer` |
| Agent lifecycle and Memory | Agent creation, profiles, templates, conversation and Advanced profile Memory and History summary | Shell, with each dialog loaded on demand |
| Projects | `/projects/:id`, Overview, Calendar, Connected apps, Environment and MCP | `app_project` |
| Automation | `/routines`, `/workflows`, `/calendar` | `app_automation` |
| Embedded automation | Upcoming routines, inbound reports and inline run steps (`app_workflow_step`) | Loaded on demand inside chat and automation |
| Hosted Hub | Accounts and project hosts, `/`, `/login`, `/invite`, `/join`, `/nodes/link` | `hub.html` |

Unknown workspace paths return HTTP 404. The hosted listener reads
`web.distPath` from its configuration. See the [Hub boundary](../../docs/hub-boundary.md).

## Polling

Screens that read on a timer use `connection_ui::poll` or
`poll_with_backoff`. A poll pauses while the tab is hidden, runs again when the
tab becomes visible or the window regains focus, and after a failed read waits
twice as long each time, up to 60 s. Chat polls its history and active work in
`conversation/polling.rs`. A held queue edit expires after 30 s, so its editor
renews the lease every 10 s, or about every 20 s while hidden or after a failed
renewal. Server-sent event streams keep the browser's own reconnect.

## Verify

The Rust browser smokes in `crates/minarbot-e2e/tests/e2e/browser_smokes.rs`
drive this client in headless Chrome. Build the client first, then run them
with the e2e suite (see [testing](../../docs/testing.md#browser-smokes)):

```sh
~/.cache/minarbot-cargo-slot.sh cargo xtask leptos
~/.cache/minarbot-cargo-slot.sh cargo build -p minarbot-server -p minarbot-testkit -p minarbot-launcher
~/.cache/minarbot-cargo-slot.sh cargo test -p minarbot-e2e browser_smokes
```

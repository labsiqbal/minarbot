# Testing

Test each behaviour at the lowest layer that proves it. Rust unit tests cover
logic, validation, migrations, permissions, encryption and error mapping.
Rust integration tests in `crates/minarbot-e2e` cover HTTP contracts, storage,
restarts and multi-step server flows. Agent-turn tests use the kit's fake
peers and scripted model only for agent replies, tool calls, waits, resume,
streaming and approvals. UI smokes cover browser journeys.

All tests are Rust; integration tests use `crates/minarbot-testkit`.

## Build and run

The e2e tests start `target/<profile>/minarbot-server`, the kit's fake peer
binaries and, for the update cases, `minarbot-launcher`, which every fixture
release ships as its own launcher, so build them
first, and the [browser smokes](#browser-smokes) serve the Leptos client, so build it
too. On shared hosts, run everything through the slot script:

```sh
~/.cache/minarbot-cargo-slot.sh cargo xtask leptos
~/.cache/minarbot-cargo-slot.sh cargo build -p minarbot-server -p minarbot-testkit -p minarbot-launcher
~/.cache/minarbot-cargo-slot.sh cargo test -p minarbot-testkit -p minarbot-e2e
```

CI runs the tests with [cargo-nextest](https://nexte.st) (`.config/nextest.toml`,
profile `ci`), one process per test. On `main` pushes, every job runs in full:
`linux` (formatting, Clippy, file-size and string-slice checks, Leptos client
build, workspace unit/doc tests, `browser_smokes::`, and `install-smoke`),
`web-native` (the web client's formatting, Clippy and native tests), four parallel `e2e`
shards (two tests at a time each), `tauri-desktop`, and `tauri-mobile`. On pull
requests, `changes` filters checks to the touched areas (docs-only PRs skip
builds, `crates/web/` PRs run Leptos + `xtask` asset checks + `browser_smokes::`,
and `desktop/` / `mobile/` run only their Tauri jobs), while `concurrency`
cancels superseded PR runs and `CI Gate` aggregates all active jobs as the
single required check for GitHub Auto-Merge. A pull request that changes Rust
outside the web client also runs `macos`: Clippy on the server, the launcher
and `xtask` on a Mac runner, starting from the Mac runtime's build
cache. When no
Mac runner picks the job up, GitHub gives up on it and `CI Gate` passes with a
warning; a lint failure there still blocks the merge. In `profile.ci`, process-spawning suites
(`minarbot-launcher` and `e2e`) retry up to twice with a 2 s fixed backoff to
absorb shared-runner jitter while keeping deterministic unit tests at zero
retries. `cargo test` works the same locally.

The `dependencies` job (`.github/workflows/dependencies.yml`) checks the four
Cargo workspaces (the root, `crates/web`, `desktop/tauri`, `mobile/tauri`)
against `deny.toml` with a pinned [cargo-deny](https://github.com/EmbarkStudios/cargo-deny):
it fails on a crate with a RustSec advisory, a yanked version, a licence
outside the allowed list, or a source other than crates.io. It runs on pull
requests that touch a manifest, a lock file or `deny.toml`, on `main`, and
daily on its own. To run it locally:

```sh
cargo deny --manifest-path <workspace>/Cargo.toml --config deny.toml --locked check
```

Fix a finding by updating the crate (`cargo update -p <crate>`, in the
workspace whose lock file holds it). Add an exception to `deny.toml` only when
no fixed release exists, with the reason it is safe to ship meanwhile.
The `linux` job restores the Leptos client from a cache keyed on a hash of every
file its build reads and runs `cargo xtask leptos` only when that key is new.
When the client build starts reading a file outside the key's paths, add it
to `.github/web-client-key.sh`, which the release workflow uses too.
To repeat one CI shard:

```sh
cargo nextest run --workspace --profile ci --test-threads 2 --partition count:1/4 \
  -E 'binary(e2e) and not test(/^browser_smokes::/)'
```

Under nextest each test is its own process, so `--test-threads` sets how many
servers run at once.

`MINARBOT_SERVER_BINARY` overrides the server path, `MINARBOT_LAUNCHER_BINARY`
the launcher path, and `MINARBOT_FAKE_BIN_DIR` the fake peer directory. One test process runs at most half as many servers as the
host has CPUs, from 2 to 8 (`MINARBOT_TEST_SERVERS` overrides this), so waits
stay meaningful on a loaded host. A helper that writes one-shot input to a
command wraps the write in `input_written`: the command may reject its
arguments and exit before it reads stdin. A stored or streamed partial answer
withholds a tail that could begin a secret, such as the turn's random
base64url MCP token, so scripted partial text that a test matches exactly
ends in a character outside that alphabet (`.` or a space). `crates/minarbot-e2e/tests/e2e/main.rs` is the only test binary, with
one module per area.

## Local preview

Run `cargo xtask preview --local --port 4417` for a separate preview without setting up Tailscale. Use an unused port. The first run builds both the server and the web client. Run subsequent commands from the same checkout and pass the same port.

- Add `--web-only` for interface changes. It keeps the server binary built in this checkout.
- Add `--server-only` for server changes. It keeps the existing web client in `app/dist`.
- Run the full preview after changing a shared API. Add `--stop` to stop the preview.
- For browser smokes alone, use `cargo xtask leptos --dev`. Cargo checks both web groups. With unchanged Wasm and start scripts, the packager verifies the existing module files, then rebuilds styles, configuration and documents. Missing or changed modules cause a fresh package. Optimized builds never use this preview cache.

## Keeping CI and releases quick

A change that adds a test, a crate, a top-level folder, a CI job or a release
step keeps each of these true:

- **Scope.** A pull request runs only the checks its files can break. The
  `changes` job in `.github/workflows/ci.yml` maps each path to its checks, and
  a path without a case runs everything. A new crate or folder gets its case in
  the same change: `cargo test -p xtask ci_scope` fails until it has one.
- **Layer.** A new test sits at the lowest layer that proves the behaviour
  (see the top of this guide). A feature gets one or two e2e journeys.
- **Cache.** A workflow step that compiles starts from a cache. Each Cargo
  workspace a job builds is in that job's `Swatinem/rust-cache` `workspaces`, a
  tool installed from source is cached under its pinned version, and a build
  whose inputs can be hashed is skipped when the hash is unchanged, as the
  web client is.
- **Parallel.** A job `needs` only the jobs whose artifacts it downloads.
- **Budget.** GitHub keeps 10 GB of caches per repository and evicts the least
  recently used beyond that. Read
  `gh api repos/labsiqbal/minarbot/actions/cache/usage` before adding a cache,
  and let only `main` save a compiled `target` directory.
- **Measured.** A pull request that changes a workflow states the job times
  before and after, from
  `gh run view <run> --json jobs -q '.jobs[] | [.name, .startedAt, .completedAt] | @tsv'`.

## Kit overview

| Module | Use it for |
| --- | --- |
| `server` | `TestRoot` (one temp dir and database). `ServerConfig` accepts only the server test options the kit knows (others fail with `not ported: option X`). Builders: `fixed_clock` (on by default), `real_clock`, `model`, `gateway`, `executable`, `providers_unopened`, `issuer`, `workspace`, `script_directory`, `concurrency`, `path_prefix`, `sync_key`, `computer_bridge`, `canonical_bridge`, `pdf_bridge` and `composio`. `Server` has `get`, `post`, `post_expect`, `get_expect`, `call`, `wait_get`, `wait_row`, `wait_status`, `restart`, `restart_with`, `shutdown`, `crash`, `start_stopped`, `edit_database`, `refresh_machines` and `output`. `TestRoot::start_error_beside` runs a failing start on the caller's slot; `server::start_pair` starts two servers on both slots at once. |
| `http` | `Reply` (status and JSON), `SseReader`, and `SplitRequest` for a request whose last body bytes are held back. |
| `wait` | `until`, `until_within`, `until_value` (the timeout shows the last value; each pauses at least as long as its last check took, so polling never starves the server) and `never`. |
| `db` | `Inspector` (read-only, works while the server runs) and `Fixture` (writable, only for seeding the API cannot do and for fault triggers). |
| `workspace` | `TempWorkspace`. |
| `browser` | `smoke` runs a UI journey in headless Chrome over CDP and fails it on console errors, exceptions and failed or 4xx/5xx requests, saving a screenshot. `Browser` has `phone` (a mobile viewport with touch), `goto`, `reload`, `find`/`find_in` (role and exact accessible name), `query`, `gone`, `click`, `double_click`, `drag` (a left-button drag sideways), `fill`, `select`, `key` (named keys, `Shift+` for Shift), `wait_text`, `wait_no_text`, `text`, `evaluate`, `problems`/`take_problems` and `screenshot`. `client_dist` is the built Leptos client for the `dist` option; `find_browser` is the Chrome it uses. |
| `model` | `ScriptedModel`: an OpenAI-compatible model that tests script with `push(Reply)` or `respond(closure)`. `Reply` covers `text`, `deltas`, `tool`, `tool_call`, `tool_calls`, `status`, `hold`, `.usage`, `.delay` and `.finish_reason`. It also serves `catalog` and `fail_catalog`, and records requests through `requests`, `calls`, `wait_calls` and `held`. |
| `fakes` | Paths to `Fake::{Codex, Claude, Gateway}`, `install` (hard-link a peer into a test folder, so a test can delete it; remove it before writing a replacement), and `native_log`, `gateway_log`, `turns`. |
| `issuer` | `SessionIssuer` records MCP session mints and revocations and issues the fixed token `SESSION_TOKEN`. |
| `providers` | `create_instance`, `fake_instance`, and `AgentSpec` (agent bound to an instance) through `/api/provider-instances` and `/api/agents`. |
| `push` | `FakePush`: fake APNs (HTTP/2), OAuth2 token and FCM v1 endpoints that record requests and answer per device token (`answer`); `configure` writes test-only credentials to `data/push` and points the server at the fake. `apns_claims` and `fcm_assertion_claims` verify the signed tokens. |
| `proxy` | `LossyProxy` forwards, records, loses replies (`drop_next`), goes offline (`set_offline`) and retargets after a restart. |
| `cli` | `Script` runs `minarbot-server script ...` and checks that the JSON `exitCode` equals the process status. It has `run`, `run_input`, `run_chunks`, `wait` and `use_url`. |
| `canonical` | `Canonical` sets up the canonical schema, accounts and Clerk RS256 tokens (test-only key) for hosted-mode requests. |
| `bridge` | Closure-backed bridges for computer, canonical, PDF and Composio test options. |
| `protocol`, `image` | `digest_command`, `canonical_json`, `sha256_hex` and `tool_object` (the object a `tools/call` result carries; an engine session gets it once, as text); PNG builder and dimensions. |
| `parked` | `ParkedModel`: an OpenAI-compatible model whose routing closure answers a request at once or parks it under a key until `finish(key, Answer)`. Use it when a step must stay open while the test changes state. |
| `webhook`, `upload` | `hmac_sha256_hex` and `HeldPost` (last body byte held back); `chunked_post`. |
| `backup` | `download`/`download_with` (`POST /api/backup`, then its single-use link), `restore_workspace`, `restore_with` and `restore_attempt` (`minarbot-server restore workspace`, the passphrase on standard input or `Passphrase::Without`), `restore_into_new_root`, and `workspace_snapshot` for a database-only backup from an earlier release. The server option `testDataKeyring` keeps keyring entries in the data folder's own keyring store, so Vault keys survive a restart and a restore without touching a system keyring. |
| `images`, `mcp_server`, `pdf` | Fake image provider (raw TCP, can lose replies); external streamable-HTTP MCP server with held calls; PDF fixtures and `PdfGate` (fail once, hold a parse, see it abandoned). |
| `desktop`, `vnc` | `DesktopFixture` for `desktop.testRuntime` (launches, commands, failures, held commands); `VncClient`, a WebSocket + RFB 3.8 client; `VncServer`, a fake desktop VNC server that records input and can hang up. |
| `fake::stdio_mcp` | `StdioServer`: one stdio MCP request per process, for `minarbot-server --mcp-stdio` or extra harness servers. |
| `reap` | Dropping the last `TestRoot` kills every process whose executable or working directory is inside it (peers left behind by a killed server). |
| `gated` | `GatedModel`: an OpenAI-compatible model whose `Answer` can wait for a `Gate`, park the request for the test (`Answer::Park`, `parked`), hang, or stream chunks with gates between them. Extra JSON routes (`route`) serve, for example, image generation. |
| `socket` | `JsonSocket`: a WebSocket client for JSON text protocols with an `Origin` header; `send` and `until` (the first message a predicate accepts). |
| `stub` | `Stub`: a raw HTTP/1.1 fake for third-party APIs (sync or async handlers, `StubReply::Hang` and `Drop` for lost results). |
| `http_stub` | `HttpStub`: a request-recording HTTP fake with `StubResponse` (JSON, status, text) for third-party APIs in project-integration and MCP-context tests. Overlaps `stub`; to be merged into it. |
| `control` | `ControlModel`: an OpenAI-compatible model with deferred answers the test releases. Overlaps `gated` and `parked`; to be merged. |
| `gate`, `restore`, `hmac` | `ModelGate` holds a scripted reply between "the model chose a tool" and "the server runs it"; `restore` runs `minarbot-server restore ...` operator commands with a Clerk `Identity` and Ed25519 `FenceKey`; `hmac::sha256_hex`. Overlaps `gated`/`parked`/`control`, `backup`, and `signing`/`webhook`; to be merged. |
| `task_bridge` | The canonical task protocol for task-recovery tests, with request signing (`ring`). `TaskFixture::with` adjusts the server configuration. |
| `read_gate` | `ReadGate` (Linux): `ServerConfig::read_gate` starts the server under a seccomp filter, and while the gate is armed (`arm`) each new process whose arguments include the gate's marker, such as `--shared-data-worker`, waits at its first read of standard input until `release`; `started` waits for that many. |
| `peer` | `PeerBridge`: a computer bridge with a recording peer token issuer and loopback `peer-http`; pair two servers with `server::start_pair` on a multi-thread test runtime. |
| `signing`, `noise` | `hmac_sha256_hex` for signed event deliveries; `noise_png` for large generated images. |

Engines reach a test server as they reach an installed one. The kit links
each configured engine into a folder first on the server's `PATH` under its
command name (`codex`, `claude`, `agy`), and after each start it opens the
Providers list as the app does, which adds every installed engine as an
instance named after its kind (`providers_unopened` skips this, for the state
before the app first shows its providers). Configuring a model
(`ServerConfig::model` or `gateway`) makes `fake-gateway` the `codex` command
and saves the provider instance `codex-test-gateway` (`GATEWAY_INSTANCE`):
`fake-gateway` with a Codex home whose `config.toml` names the scripted model
as its OpenAI-compatible provider. A new agent binds the default instance,
the first installed and signed-in one with Codex ahead, which is the gateway
when a model is configured; bind another with `providerInstance` or
`AgentSpec::instance`. Agents run in the production permission mode, Bypass,
unless a test sets `modelOptions.permissionMode` (`"ask"` for approval
cards). `hostShell` ("Shell uses this machine") is off, so a command outside
the sandbox and a `dev_server` start raise a card in Bypass too, and only
`hostShell: true` offers "Always allow".

## Worked example

This is `kit::worked_example_reply_survives_restart` in
`crates/minarbot-e2e/tests/e2e/kit.rs`:

```rust
use minarbot_testkit::{
    model::{Reply, ScriptedModel},
    prelude::*,
};

#[tokio::test]
async fn worked_example_reply_survives_restart() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|request| Reply::text(format!("reply:{}", request.last_text())));
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new().model(&model)).await?;
    let agent = app
        .post_expect(
            "/api/agents",
            json!({"id": new_id(), "name": "A",
            "model": "fixture", "instructions": "Help."}),
            201,
        )
        .await?;
    let turns = format!(
        "/api/agents/{}/turns",
        agent["id"].as_str().unwrap_or_default()
    );
    let turn = new_id();
    app.post_expect(&turns, json!({"id": turn, "text": "hello"}), 202)
        .await?;
    let done = app.wait_status(&turns, &turn, "done").await?;
    ensure!(done["reply"] == "reply:hello", "reply: {done}");
    app.restart().await?;
    ensure!(
        app.row(&turns, &turn).await?.ok_or("lost")?["reply"] == "reply:hello",
        "restart"
    );
    ensure!(model.calls() == 1, "restart replayed the turn");
    Ok(())
}
```

For native harness turns, install `Fake::Codex` or `Fake::Claude`, pass them
with `ServerConfig::executable`, script the turn with a prompt keyword
(table below), and read `fake-log.jsonl` with `fakes::native_log`. See
`crates/minarbot-e2e/tests/e2e/harness.rs`.

## Browser smokes

`crates/minarbot-e2e/tests/e2e/browser_smokes.rs` drives the main journeys
in headless Chrome against the built Leptos client: fresh data, adding a
provider, creating an agent and chatting, and opening every main route.
Assert on visible text, roles and accessible names, never on pixels or
timings; the one exception is a loose bound on typing time with a long
conversation on screen, where slowness is the defect. Add a smoke only for
a journey that lower layers cannot prove.

The smokes run with the e2e suite and need the client built first:

```sh
~/.cache/minarbot-cargo-slot.sh cargo xtask leptos
~/.cache/minarbot-cargo-slot.sh cargo test -p minarbot-e2e browser_smokes
```

The browser is `MINARBOT_CHROME`, else `google-chrome`, `google-chrome-stable`,
`chromium` or `chromium-browser` on `PATH`. A missing browser fails the
smokes; `MINARBOT_SKIP_BROWSER=1` skips them. A failure names the step, the
URL, the page problems and the visible text, and saves a screenshot to
`target/<profile>/smoke-artifacts/<smoke>.png` (`MINARBOT_SMOKE_ARTIFACTS`
overrides the directory).

## Fake peers

The fake peers stand in for Codex, Claude Code and the model
gateway. Tests script them with the prompt keywords below. Each one fails
(exit 1, message on stderr) when the server breaks a contract it checks. The kit sets
`MINARBOT_HARNESS_CANARY` in every server environment: the native peers fail
when it reaches them. Every item below is implemented
and proven by `crates/minarbot-testkit/tests/fakes.rs` (the ID is in the test
name) and, where listed, end to end by an e2e module.

| ID | `fake-codex` / `fake-claude` | E2E |
| --- | --- | --- |
| N1 | `--version` prints `fake-harness 1.0.0`. | `harness::runtime_changes...` |
| N2 | `login status` / `auth status` exit 0 only with `auth.json` / `.credentials.json` in `CODEX_HOME` / `CLAUDE_CONFIG_DIR`. | - |
| N3 | Fails if `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` (except `minarbot-no-key`), `COMPOSIO_API_KEY`, `MINARBOT_SCRIPT_TOKEN`, `NODE_OPTIONS` or the canary is set. | every harness test |
| N4 | Codex `initialize` -> `userAgent: fake`. | harness |
| N5 | `thread/start` and `thread/resume` check cwd, a loopback `/mcp` URL, `bearer_token_env_var`, a token present, `on-request`, `approvals_reviewer: user`, `project_doc_max_bytes: 0`, `inherit: none`, and that neither the token nor the provider key is in `shell_environment_policy.set`. | harness |
| N6 | `turn/start` checks thread ID, no network and `workspaceWrite` roots, then logs `additionalContext`. | `native_check...` |
| N7 | Default turn: `Harness ` delta, shell item, `finished` after 100 ms, usage 11/7, `turn/completed`. | `stream_tool_activity...` |
| N8 | `NATIVE_CHECK`: file change plus a check command with output and exit code. | `native_check...` |
| N9 | `FINAL_SECRET` / `FINAL_PROVIDER_SECRET`: the secret is split across deltas. | `authoritative_snapshot...` |
| N10 | `APPROVE` / `APPROVE_SECRET`: command approval; accept -> `finished`, otherwise `denied`. | `durable_approval...` |
| N11 | `NETWORK`, `OUTSIDE_FILE`, `READ_ONLY_WRITE`: permission or file approval; a network grant counts as allowed. | `workspace_write_policy...` |
| N12 | `STREAM_GATE`: text, tool and a 100-character draft, then wait for `stream-release` and give the final answer. `STREAM_CRASH`: buffered tail, then exit 19. | `gated_segments...`, `error_flush...` |
| N13 | `FIRST_PARTIAL_GATE` holds after `Harness ` until `stream-release` exists. | `stream_tool_activity...` |
| N14 | `CRASH` exits 19. | `crash_fails_once...` |
| N15 | `OVERSIZE` writes 8 MiB + 1 byte with no newline. | `bounded_output...` |
| N16 | `HOLD` (without `RESTART_FINISH`) spawns a logged descendant and waits. | `cancel_kills_descendants...` |
| N17 | `turn/interrupt` and Claude `interrupt` log `interrupted` and answer. | `abort_flush...` |
| N18 | `fake-log.jsonl` records each Codex message with `home`/`codexHome` and `excludeTurns`, plus turn, context, decision, gate and descendant entries. | harness |
| N19 | Claude `initialize` stores the hook callbacks and logs `{type: init, resume, callback, context}`. The `--mcp-config` server must be stdio and must not contain the token. A launch without tools (`--tools ""`) must use `--system-prompt`, not `--append-system-prompt`. | `stream_tool_activity...` |
| N20 | Claude user input produces `system`, `stream_event` deltas, `assistant`/`user` tool messages and a `result` with usage 11/7. | harness |
| N21 | Claude `PreToolUse` hooks for Bash, WebFetch and Write; `allow` -> `finished`, otherwise `denied`. | `durable_approval...` |
| N22 | `Create a deliverable.`: a `Stop` hook; its reason runs a reminder turn in the same session. | `done_check_nudges...` |
| N23 | `WORKSPACE_SHELL_FIXTURE`: native `ls` and loop denied, then `run_shell` allowed and run through the stdio MCP server. | `claude_workspace_shell...` |
| N24 | Claude `interrupt` control request. | - |
| N25 | `--resume <id>` and `--session-id <id>` set the session. | `stream_tool_activity...` |
| N26 | `NATIVE_SETUP_FIXTURE` with `Initial needs:` calls MCP `create_text_file` (expects 403), then `edit_profile` (expects revision 2). | - |
| N27 | Codex `LARGE_ITEM`: an `imageGeneration` item with a 3.2 MB base64 `result`, then the default turn; a later `thread/resume` without `excludeTurns: true` returns that item in `thread.turns`. | `large_codex_image...` |
| N28 | Codex `turn/steer` naming `fake-turn` while a turn runs answers `{turnId}` and logs `{steer, taken: true}`; after `turn/completed`, or in a `STEER_LATE` turn, it answers `-32600` "no active turn to steer". Proven end to end only. | `harness::steer::*::codex` |
| N29 | Claude `user` input with a `uuid` while a reply runs: `command_lifecycle` `started` for it and a logged steer. Otherwise, or in a `STEER_LATE` turn, it starts the next reply once the current one sent its `result`. Proven end to end only. | `harness::steer::*::claude` |
| N30 | `EXIT_DURING_APPROVAL`: a shell approval request (Codex `requestApproval`, Claude `PreToolUse` hook), then exit 0 after 500 ms. Proven end to end only. | `harness::lifecycle::engine_exit_during_approval...` |
| N31 | `CHATTER`: Codex `thread/status/changed` or Claude `system` status every 50 ms, never finishing. Proven end to end only. | `harness::lifecycle::stuck_turns...` |
| N32 | `HOLD_DETACHED`: logs two descendants, one in its own process group whose parent has exited and which ignores SIGTERM, then waits. Proven end to end only. | `harness::lifecycle::a_killed_server...` |
| N33 | Codex records each thread it starts, per home, in `fake-threads` of its working directory (the home stays untouched) and answers `thread/resume` of a thread unrecorded for its home with `-32600` "no rollout found for thread id <id>", and of a record holding `archived` with `-32600` "session <id> is archived". Proven end to end only. | `harness::lifecycle::codex_thread_lost...`, `codex_thread_archived...` |
| N34 | `LONG_TASK <n>`: Codex sends `n` finished shell items, Claude `n` assistant messages of a text block and a `Bash` call with its result; then the default answer. Proven end to end only. | `harness::lifecycle::a_long_task...` |
| N35 | Codex `model/list` answers one page with the one model `fixture`, marked default. | - |
| N36 | Claude stores a conversation under `CLAUDE_CONFIG_DIR` (else `~/.claude`) by working folder once it takes a message while signed in; `--resume` of one it never stored writes an `error_during_execution` result, "No conversation found with session ID: <id>", before answering `initialize`, and exits 1. | `harness::claude_error_result_shows_its_reason` |
| N37 | Every message fake Codex and fake Claude write has a kind and fields the real engine writes, and each field the server reads that the engine always writes; N33 and N36 fail as the recorded engines do. Checked against `recordings/` (below). | - |
| N38 | `BACKGROUND_TASK`: a reply that leaves a command running. After `stream-release` it ends (exit code 2 with `FAILS`): Codex completes the item it left open, Claude reports the task and starts one more reply by itself. With `ENDLESS` it is a logged descendant that never ends. | `harness::lifecycle::background::*` |

| ID | `fake-gateway` | E2E |
| --- | --- | --- |
| G1 | `--version`. | - |
| G2 | `thread/start` and `thread/resume` take the MCP URL, token variable, cwd, thread ID and model. | threads, cli |
| G3 | `tools/list` becomes OpenAI tools; text answers -> deltas, `item/completed`, usage and `turn/completed`. | threads |
| G4 | With `MINARBOT_GATEWAY_STREAM=true`, SSE content and tool-call deltas are folded; each content delta is forwarded as it arrives, and streamed text before tool calls becomes its own `agentMessage` item. | `fx_stream`, `fx_dispatch::restart_cancels...` |
| G5 | Tool calls -> `mcpToolCall` items and MCP `tools/call`, with a stable `requestId` filled in when the schema requires one. | questions, agent_create |
| G6 | MCP HTTP 4xx -> tool error to the model; 5xx -> turn error. | agent_create (`escape`) |
| G7 | An "uncertain" MCP error fails the turn. | - |
| G8 | `MINARBOT_TOOL_BUDGET`: then "Tools are now disabled"; tools after that fail the turn. | agent_create (`escape`) |
| G9 | `role: ` blocks rebuild the transcript, with each `Called <tool> with <arguments>` line of an assistant block read back as a tool call; `.fake-gateway-<thread>.json` restores the session on resume. `additionalContext` leads the system prompt, and a resumed thread keeps its earlier turns as a plain transcript (no tool steps or image bytes) ahead of the new messages, as Codex does. | agent_create (`hold`), `harness::context` |
| G10 | Provider HTTP errors -> `error` notification. | - |
| G11 | `turn/interrupt` aborts the turn with no further output. | threads |
| G12 | `Initial name:` turns offer only `ask_user` and `edit_profile`. | agent_create |
| G13 | `wait_task` timeouts are clamped to 1-30 s; `delegate_task {wait: true}` waits with `wait_task` unless Minarbot answered `status: waiting` (it then resumes the turn itself); `send_message` fans out to recipients. | - |
| G14 | Image tool results are forwarded as an `image_url` user message. | - |
| G15 | Without an MCP session (goal judges, routing, compaction), no tools are offered. | goals |
| G16 | `model/list` returns the provider's `GET /models` as one page. | cli |
| G17 | The provider is the `model_provider` of `$CODEX_HOME/config.toml` with `-c` overrides, as Codex reads it; requests carry the key from its `env_key` variable as a bearer token and the thread's model. | goals |
| G18 | `fake-gateway-log.jsonl`: method, ID, thread and run stage (`tools`, `provider`, `error`). | - |
| G19 | Every extra `mcp_servers.<name>` entry with a `command` (CodeGraph) is mounted as a stdio MCP server: its tools are offered and called next to Minarbot's. Proven end to end only. | `pd_local_projects::built_in_codegraph...` |
| G20 | `turn/steer` input joins the conversation as a user message before the next provider request; a final answer with input still unread asks the provider once more before `turn/completed`. `STEER_LATE` refuses steers as N28. Proven end to end only. | `fx_dispatch::steer_joins...`, `fx_dispatch::steer_during...` |

When stdin closes, a peer finishes its pending work (timers, gates,
requests) before it exits.

### Recorded engines

`crates/minarbot-testkit/recordings/<engine>/<scenario>.jsonl` holds real
Codex, Claude Code and Antigravity sessions: the launch arguments, then each
message Minarbot sent (`in`) and the engine wrote (`out`). The server's unit
tests (`harness::store::recorded_tests`) replay them through its engine
parsers: a turn, a resumed turn, an image, a command that outlives the
reply, an approved tool call and a missing session. Each replay asks for the recorded model, resumes the
recorded session, and fails when Minarbot answers one of the engine's
requests otherwise than it did. The fakes' N37 test compares the fakes with
them. Record them again after an engine changes its protocol, with the
engines signed in (`--engine <kind>` records one), then read every file
before committing; the recorder takes out paths, accounts, keys and the
owner's own engine set-up, and refuses a file that still holds any:

```sh
~/.cache/minarbot-cargo-slot.sh cargo build -p minarbot-server -p xtask
target/debug/xtask engine-smoke --server target/debug/minarbot-server --record crates/minarbot-testkit/recordings
```

## Seams

Agent replies always come from fake peers through the server's options.
Stored features call their API directly, without an agent turn. Time comes
from the fixed clock (`FIXED_CLOCK`, or `fixed_clock` per start). Tests use
only temporary directories and loopback ports. Servers get a hermetic `PATH`:
the test's engines, then `/usr/bin:/bin`, where a system folder holding an
installed engine is replaced by links to its other entries in the server
home's `.local/bin` (which a sandboxed engine also sees), so host engine
installations are never found.

A test proves the shipped server only when it runs the code the owner runs.
The server, the launcher and the web client take no branch only tests take:
no test mode flag, no option or environment variable only the kit sets, and
no difference between debug and release builds. Where a test must control
something (time, a port, a peer address), it goes through a seam production
uses too: configuration the owner could set, or an injected dependency.
`cargo xtask test-seams` finds such branches outside `#[cfg(test)]` code and
fails when a file gains one; `crates/xtask/test-seam-baseline.txt` lists the
ones not yet removed, and `--update` lowers it, `--list` shows each site.

## Honest tests

A failing test means a product bug or a named removed behaviour. Skipped,
ignored or loosened tests count as failures. When a test hits a product bug,
fix the bug. If the fix cannot land with the test, open an issue that quotes
the exact assertion, leave that assertion out, and name the issue in a comment
where the assertion was.

Never use `#[ignore]` to hide a failure. The only ignored tests are opt-in
checks that need a download or host programs beyond the build and test tools.
Each says why in `#[ignore = "..."]` and runs with the command below:

| Test | Needs | Run it with |
| --- | --- | --- |
| `minarbot-memory` `model_benchmark` | Downloads the pinned models and measures release-build inference | The command in [crates/minarbot-memory/README.md](../crates/minarbot-memory/README.md#checks) |
| `minarbot-server` `container_desktop_proxy_profile_and_idle` | A container runtime and the Computer image | `scripts/test-computer-image.sh` |
| `minarbot-server` `dev_computer_develops_and_stays_isolated` | A container runtime, the Computer image with development tools, `git` and `openssl` | `scripts/test-computer-image.sh` |
| `minarbot-server` `chrome_fills_only_the_original_focused_field` | Installed Google Chrome | `cargo test -p minarbot-server chrome_fills_only_the_original_focused_field -- --ignored` |
| `minarbot-server` `browser_computer` | Chrome, XFCE, Xvnc, unprivileged `bwrap` and the testkit gateway | `cargo build -p minarbot-testkit && cargo test -p minarbot-server --test browser_computer -- --ignored` |
| `minarbot-e2e` `private_inputs::site` | Linux, Chrome, XFCE, Xvnc, unprivileged `bwrap`, `certutil`, OpenSSL 3, `stdbuf` and the UI smoke prerequisites | `cargo test -p minarbot-e2e --test e2e private_inputs::site:: -- --ignored --test-threads=1` |

Add a test here only when the CI runner cannot provide what it needs, and
keep this table in step with the `#[ignore]` attributes in the code.

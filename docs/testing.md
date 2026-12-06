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
binaries and, for the GitHub update cases, `minarbot-launcher`, so build them
first, and the [browser smokes](#browser-smokes) serve the Leptos client, so build it
too. On shared hosts, run everything through the slot script:

```sh
~/.cache/minarbot-cargo-slot.sh cargo xtask leptos
~/.cache/minarbot-cargo-slot.sh cargo build -p minarbot-server -p minarbot-testkit -p minarbot-launcher
~/.cache/minarbot-cargo-slot.sh cargo test -p minarbot-testkit -p minarbot-e2e
```

CI runs the tests with [cargo-nextest](https://nexte.st) (`.config/nextest.toml`,
profile `ci`), one process per test. The e2e binary, most of the test time,
runs in four parallel jobs with two tests at a time each; the main job runs
everything else and the browser smokes. `cargo test` works the same locally.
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

## Kit overview

| Module | Use it for |
| --- | --- |
| `server` | `TestRoot` (one temp dir and database). `ServerConfig` accepts only the server test options the kit knows (others fail with `not ported: option X`). Builders: `fixed_clock` (on by default), `real_clock`, `model`, `gateway`, `executable`, `issuer`, `workspace`, `script_directory`, `concurrency`, `path_prefix`, `sync_key`, `computer_bridge`, `canonical_bridge`, `pdf_bridge` and `composio`. `Server` has `get`, `post`, `post_expect`, `get_expect`, `call`, `wait_get`, `wait_row`, `wait_status`, `restart`, `restart_with`, `shutdown`, `crash`, `start_stopped`, `edit_database`, `refresh_machines` and `output`. `TestRoot::start_error_beside` runs a failing start on the caller's slot; `server::start_pair` starts two servers on both slots at once. |
| `http` | `Reply` (status and JSON), `SseReader`, and `SplitRequest` for a request whose last body bytes are held back. |
| `wait` | `until`, `until_within`, `until_value` (the timeout shows the last value; each pauses at least as long as its last check took, so polling never starves the server) and `never`. |
| `db` | `Inspector` (read-only, works while the server runs) and `Fixture` (writable, only for seeding the API cannot do and for fault triggers). |
| `workspace` | `TempWorkspace`. |
| `browser` | `smoke` runs a UI journey in headless Chrome over CDP and fails it on console errors, exceptions and failed or 4xx/5xx requests, saving a screenshot. `Browser` has `phone` (a mobile viewport with touch), `goto`, `reload`, `find`/`find_in` (role and exact accessible name), `query`, `gone`, `click`, `double_click`, `drag` (a left-button drag sideways), `fill`, `select`, `key` (named keys, `Shift+` for Shift), `wait_text`, `wait_no_text`, `text`, `evaluate`, `problems`/`take_problems` and `screenshot`. `client_dist` is the built Leptos client for the `dist` option. |
| `model` | `ScriptedModel`: an OpenAI-compatible model that tests script with `push(Reply)` or `respond(closure)`. `Reply` covers `text`, `deltas`, `tool`, `tool_call`, `tool_calls`, `status`, `hold`, `.usage`, `.delay` and `.finish_reason`. It also serves `catalog` and `fail_catalog`, and records requests through `requests`, `calls`, `wait_calls` and `held`. |
| `fakes` | Paths to `Fake::{Codex, Claude, Acp, Gateway}`, `install` (hard-link a peer into a test folder, so a test can delete it; remove it before writing a replacement), and `native_log`, `acp_log`, `gateway_log`, `turns`. |
| `issuer` | `SessionIssuer` records MCP session mints and revocations and issues the fixed token `SESSION_TOKEN`. |
| `providers` | `create_instance`, `fake_instance`, and `AgentSpec` (agent bound to an instance) through `/api/provider-instances` and `/api/agents`. |
| `push` | `FakePush`: fake APNs (HTTP/2), OAuth2 token and FCM v1 endpoints that record requests and answer per device token (`answer`); `configure` writes test-only credentials to `data/push` and points the server at the fake. `apns_claims` and `fcm_assertion_claims` verify the signed tokens. |
| `proxy` | `LossyProxy` forwards, records, loses replies (`drop_next`), goes offline (`set_offline`) and retargets after a restart. |
| `cli` | `Script` runs `minarbot-server script ...` and checks that the JSON `exitCode` equals the process status. It has `run`, `run_input`, `run_chunks`, `wait` and `use_url`. |
| `canonical` | `Canonical` sets up the canonical schema, accounts and Clerk RS256 tokens (test-only key) for hosted-mode requests. |
| `bridge` | Closure-backed bridges for computer, canonical, PDF and Composio test options. |
| `protocol`, `image` | `digest_command`, `canonical_json` and `sha256_hex`; PNG builder and dimensions. |
| `parked` | `ParkedModel`: an OpenAI-compatible model whose routing closure answers a request at once or parks it under a key until `finish(key, Answer)`. Use it when a step must stay open while the test changes state. |
| `webhook`, `upload` | `hmac_sha256_hex` and `HeldPost` (last body byte held back); `chunked_post`. |
| `backup` | `download` (`POST /api/backup`), `restore_workspace` (`minarbot-server restore workspace`), `restore_into_new_root` and `workspace_snapshot`. |
| `images`, `mcp_server`, `pdf` | Fake image provider (raw TCP, can lose replies); external streamable-HTTP MCP server with held calls; PDF fixtures and `PdfGate` (fail once, hold a parse, see it abandoned). |
| `desktop`, `vnc` | `DesktopFixture` for `desktop.testRuntime` (launches, commands, failures, held commands); `VncClient`, a WebSocket + RFB 3.8 client; `VncServer`, a fake desktop VNC server that records input and can hang up. |
| `fake::stdio_mcp` | `StdioServer`: one stdio MCP request per process, for `minarbot-server --mcp-stdio` or extra harness servers. |
| `reap` | Dropping the last `TestRoot` kills every process whose executable or working directory is inside it (peers left behind by a killed server). |
| `gated` | `GatedModel`: an OpenAI-compatible model whose `Answer` can wait for a `Gate`, park the request for the test (`Answer::Park`, `parked`), hang, or stream chunks with gates between them. Extra JSON routes (`route`) serve, for example, image generation. |
| `stub` | `Stub`: a raw HTTP/1.1 fake for third-party APIs (sync or async handlers, `StubReply::Hang` and `Drop` for lost results, WebSocket upgrades through `with_socket`). |
| `http_stub` | `HttpStub`: a request-recording HTTP fake with `StubResponse` (JSON, status, text) for third-party APIs in project-integration and MCP-context tests. Overlaps `stub`; to be merged into it. |
| `control` | `ControlModel`: an OpenAI-compatible model with deferred answers the test releases. Overlaps `gated` and `parked`; to be merged. |
| `connector_fixture` | A fake Slack for connector output tests. Overlaps `platform`; to be merged. |
| `chat_connector` | Telegram/Slack connector runs for the stale-a ports: fake platform APIs, script proxy with `Fault`s, `run` and `journal`. Overlaps `platform` and `connector`; to be merged. |
| `gate`, `restore`, `hmac` | `ModelGate` holds a scripted reply between "the model chose a tool" and "the server runs it"; `restore` runs `minarbot-server restore ...` operator commands with a Clerk `Identity` and Ed25519 `FenceKey`; `hmac::sha256_hex`. Overlaps `gated`/`parked`/`control`, `backup`, and `signing`/`webhook`; to be merged. |
| `task_bridge` | The canonical task protocol for task-recovery tests, with request signing (`ring`). |
| `platform`, `connector` | `ConnectorFixture` (fake Slack and Telegram with Socket Mode, a fault-injecting script proxy and the connector process); `Connector` runs `--connector-config`, `journal` runs `--connector-journal-config`. |
| `peer` | `PeerBridge`: a computer bridge with a recording peer token issuer and loopback `peer-http`; pair two servers with `server::start_pair` on a multi-thread test runtime. |
| `signing`, `noise` | `hmac_sha256_hex` for signed event deliveries; `noise_png` for large generated images. |

Configuring a model (`ServerConfig::model` or `gateway`) makes `fake-gateway`
the Codex executable, so native Codex tests configure no model. Agents
created with `"runtime": "api"` then use the gateway peer. Otherwise `runtime`
on create is ignored, so bind an agent to an instance with
`AgentSpec::instance` (or edit with `runtime`/`confirmRuntime` in test mode).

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
            json!({"id": new_id(), "runtime": "api", "name": "A",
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
timings. Add a smoke only for a journey that lower layers cannot prove.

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

The fake peers stand in for Codex, Claude Code, ACP engines and the model
gateway. Tests script them with the prompt keywords below. Each one fails
(exit 1, message on stderr) when the server breaks a contract it checks. The kit sets
`MINARBOT_HARNESS_CANARY` in every server environment: the native peers fail
when it reaches them, and `fake-acp` logs it. Every item below is implemented
and proven by `crates/minarbot-testkit/tests/fakes.rs` (the ID is in the test
name) and, where listed, end to end by an e2e module.

| ID | `fake-codex` / `fake-claude` | E2E |
| --- | --- | --- |
| N1 | `--version` prints `fake-harness 1.0.0`. | `harness::runtime_changes...` |
| N2 | `login status` / `auth status` exit 0 only with `auth.json` / `.credentials.json` in `CODEX_HOME` / `CLAUDE_CONFIG_DIR`. | - |
| N3 | Fails if `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` (except `minarbot-no-key`), `COMPOSIO_API_KEY`, `MINARBOT_SCRIPT_TOKEN`, `NODE_OPTIONS` or the canary is set. | every harness test |
| N4 | Codex `initialize` -> `userAgent: fake`. | harness |
| N5 | `thread/start` and `thread/resume` check cwd, a loopback `/mcp` URL, `bearer_token_env_var`, a token present, `on-request`, `approvals_reviewer: user`, `inherit: none`, and that neither the token nor the provider key is in `shell_environment_policy.set`. | harness |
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
| N19 | Claude `initialize` stores the hook callbacks and logs `{type: init, resume, callback, context}`. The `--mcp-config` server must be stdio and must not contain the token. | `stream_tool_activity...` |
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

| ID | `fake-acp` | E2E |
| --- | --- | --- |
| A1 | `--help`, `--version`. | - |
| A2 | `initialize` with auth methods, `loadSession`, HTTP MCP and models. | goals |
| A3 | `session/new`; `session/load` first replays a historic chunk that must not reach the transcript. | - |
| A4 | A prompt without `session/set_mode default` exits 2. | - |
| A5 | Default prompt: text, a pending tool, `session/request_permission` (once, persistent, deny), tool status by choice, `Final answer.`. | - |
| A6 | `FILES`: writing outside and reading through a link must fail; writing and reading inside must succeed, otherwise exit 4. | - |
| A7 | `READONLY`: the write must fail, otherwise exit 5. | - |
| A8 | `CRASH`: partial text, then exit 3. `INVALID`: prints `bad json`. | - |
| A9 | `TREE`: detached child that survives TERM, pid in `child-pid`. `WAIT`: waits. | - |
| A10 | `session/cancel`: token on stderr, `cancel-received` file, prompt ends `cancelled`. | - |
| A11 | Unknown method -> `-32601`. | - |
| A12 | `fake-acp-log.jsonl` with the leaked canary, if any. | goals |
| A13 | Pi RPC: `prompt` and `extension_ui_response` flow, `get_state` and models; `--append-system-prompt` without `--extension` fails. | - |
| A14 | Judge mode (`fs.readTextFile: false`): session `judge`, no MCP servers allowed, `met` verdict. Work prompts with `ACP_READY` answer `ACP_READY`. | `goals::acp_work_and_judge...` |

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
| G9 | `<minarbot-message>` tags or `role: ` blocks rebuild the transcript; `.fake-gateway-<thread>.json` restores the session on resume. `additionalContext` leads the system prompt, and a resumed thread keeps its earlier turns as a plain transcript (no tool steps or image bytes) ahead of the new messages, as Codex does. | agent_create (`hold`), `harness::context` |
| G10 | Provider HTTP errors -> `error` notification. | - |
| G11 | `turn/interrupt` aborts the turn with no further output. | threads |
| G12 | `Initial name:` turns offer only `ask_user` and `edit_profile`. | agent_create |
| G13 | `wait_task` timeouts are clamped to 1-30 s; `delegate_task {wait: true}` waits with `wait_task` unless Minarbot answered `status: waiting` (it then resumes the turn itself); `send_message` fans out to recipients. | - |
| G14 | Image tool results are forwarded as an `image_url` user message. | - |
| G15 | Without an MCP session (goal judges, routing, compaction), no tools are offered. | goals |
| G16 | `model/list` returns the provider's `GET /models` as one page. | cli |
| G17 | Provider requests carry `MINARBOT_PROVIDER_KEY` as a bearer token and the thread's model. | goals |
| G18 | `fake-gateway-log.jsonl`: method, ID, thread and run stage (`tools`, `provider`, `error`). | - |
| G19 | Every extra `mcp_servers.<name>` entry with a `command` (CodeGraph) is mounted as a stdio MCP server: its tools are offered and called next to Minarbot's. Proven end to end only. | `pd_local_projects::built_in_codegraph...` |
| G20 | `turn/steer` input joins the conversation as a user message before the next provider request; a final answer with input still unread asks the provider once more before `turn/completed`. `STEER_LATE` refuses steers as N28. Proven end to end only. | `fx_dispatch::steer_joins...`, `fx_dispatch::steer_during...` |

When stdin closes, a peer finishes its pending work (timers, gates,
requests) before it exits.

## Seams

Agent replies always come from fake peers through the server's options.
Stored features call their API directly, without an agent turn. Time comes
from the fixed clock (`FIXED_CLOCK`, or `fixed_clock` per start). Tests use
only temporary directories and loopback ports. Servers get a hermetic `PATH`
(`/usr/bin:/bin`), so host Codex or Claude installations are never found.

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
| `minarbot-server` `chrome_fills_only_the_original_focused_field` | Installed Google Chrome | `cargo test -p minarbot-server chrome_fills_only_the_original_focused_field -- --ignored` |
| `minarbot-server` `browser_computer` | Chrome, XFCE, Xvnc and unprivileged `bwrap` | `cargo test -p minarbot-server --test browser_computer -- --ignored` |

Add a test here only when the CI runner cannot provide what it needs, and
keep this table in step with the `#[ignore]` attributes in the code.

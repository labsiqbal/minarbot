# How Minarbot uses AI engines and model endpoints

Minarbot contains no AI model of its own. Every agent reply, tool call and file edit comes either from an agent CLI engine—a command-line program from OpenAI, Anthropic or Google that you install and sign in to yourself—or from an OpenAI-compatible HTTP endpoint (`vLLM`, `Ollama`, `OpenRouter`, or your own GPU server) that you explicitly configure in **Settings > Providers**.

This page says how each provider is started, what Minarbot does with your sign-in and API keys, and what it does not do. If the code and this page disagree, that is a bug; please open an issue.

Minarbot is an independent open source project. It is not affiliated with, endorsed by or supported by OpenAI, Anthropic or Google. Your use of an engine stays under that engine's terms and plan limits, and keeping to them is your responsibility.

## Providers

| Provider kind | What Minarbot runs | Protocol |
| --- | --- | --- |
| **Codex** | `codex app-server` | Codex app-server protocol over `stdio` |
| **Claude Code** | `claude --print` with `stream-json` | Claude Code streaming JSON over `stdio` |
| **Antigravity** | `agy acp` | Agent Client Protocol (ACP JSON-RPC 2.0) over `stdio` |
| **Pi** | `pi --mode rpc` | Pi JSON-lines RPC over `stdio` with scoped MCP & approval extension |
| **OpenCode** | `opencode acp` | Agent Client Protocol (ACP JSON-RPC 2.0) over `stdio` + `opencode models` catalog scan |
| **Qwen Code** | `qwen --acp` (`--experimental-acp`) | Agent Client Protocol (ACP JSON-RPC 2.0) over `stdio` + `~/.qwen/settings.json` catalog scan |
| **OpenAI-Compatible** | In-process HTTPS / private-network HTTP client | OpenAI `/v1/models` and `/v1/chat/completions` (SSE & JSON + `tool_calls`) |

- For CLI engines, Minarbot auto-detects binaries on your `PATH` and standard user CLI folders (`~/.local/bin`, `~/.opencode/bin`, `~/.bun/bin`, `~/.npm-global/bin`, `/usr/local/bin`, `/opt/homebrew/bin`) or at the binary path configured on the provider, and dynamically scans each engine's available models. It does not patch, repackage or bundle an engine, and updates come from the engine's own updater.
- Minarbot identifies itself to engines as `minarbot`. It never impersonates another editor or client.
- CLI engines run their own tool loop and permission checks; Minarbot answers permission prompts according to your approval policy and streams progress.
- OpenAI-compatible providers call your configured Base URL directly from `minarbot-server` and execute tool calls against Minarbot's built-in MCP server (and any external MCP connections granted to the agent).

## Sign-in, API keys, and isolation modes

- **CLI sign-in:** Sign in from **Settings > Providers**. Minarbot launches `codex login --device-auth`, `claude auth login`, or `agy acp --login`. Antigravity can also authenticate via `GEMINI_API_KEY` in the provider's environment variables.
- **OpenAI-compatible keys:** Base URL (`OPENAI_BASE_URL`), optional API key (`OPENAI_API_KEY`), and optional fallback model (`OPENAI_DEFAULT_MODEL`) are stored on the provider instance. Secret values are encrypted at rest with AES-256-GCM (`provider_store`) and automatically redacted from browser responses and transcripts.
- **Personal vs. Sandboxed agent isolation:**
  - **Personal mode (default):** Zero-setup reuse of your engine's home and local developer toolchain (`git`, `gh`, `cargo`, `mise`). Minarbot never uploads or forwards your engine tokens.
  - **Sandboxed mode (per-agent toggle in Advanced settings):** Runs the engine inside a private per-agent home copying only minimal auth credentials (`auth.json` / `.credentials.json` / Antigravity's `antigravity-oauth-token`—never personal skills, MCP configs, or custom instructions; on macOS, if Claude Code or Codex keeps its login in the macOS Keychain, Minarbot reads it outside the sandbox and writes it with mode `0600` into the private home without granting the sandbox Keychain access). On Linux this uses a `bubblewrap` (`bwrap`) mount, PID, IPC, and network namespace that blanks `$HOME` with `--tmpfs` so `~/.ssh`, `~/.kube`, `~/.docker`, `~/.claude`, `~/.codex`, and ungranted host folders are unreachable. On macOS it is enforced with Seatbelt (`/usr/bin/sandbox-exec`): file names and sizes outside the sandbox stay visible (contents do not), CodeGraph is unavailable in Sandboxed turns, and local dev servers are not supported in Sandboxed mode. On both systems, the engine and every command it runs reach the public internet (ports 80 and 443) only through Minarbot's filtering proxy, which refuses this machine, its private networks and the tailnet, and reach only Minarbot's tools for their own turn and nothing else of Minarbot. Programs that ignore the `HTTPS_PROXY` environment variable, and direct DNS, SSH or other raw connections, have no network there; Minarbot's `dev_server` tool is for Personal agents. Linux requires `/usr/bin/bwrap` (for example `sudo apt install bubblewrap`) and unprivileged user, network and process namespaces; macOS requires `/usr/bin/sandbox-exec`. Where any of these is missing, the agent form shows the switch off with the reason, and a Sandboxed agent's turn is refused with a message saying what is missing; it never runs without the sandbox.
- Minarbot never calls a provider's private account, quota, or billing endpoints. Token usage comes strictly from what the engine or `/chat/completions` response reports.

## Background work

Minarbot summarizes long conversations, extracts and consolidates memory notes, routes room requests, and evaluates goals in isolated tool-free calls:

1. **Dedicated Background model (`Settings > Providers > Background model`):** When enabled, all background work across agents routes to your chosen provider instance and model (including Claude, Codex, Antigravity, Pi, OpenCode, Qwen Code, or an OpenAI-compatible server), keeping primary coding sessions on their own quota.
2. **Default behavior:** Without a dedicated background model, Codex, Claude Code, and OpenAI-compatible agents run background work on their own provider, while Antigravity agents automatically route background work to an enabled signed-in Codex/Claude provider (or an enabled OpenAI-compatible provider with a default model), skipping background calls cleanly if none is configured.

## Unattended schedules, invitations, and hub spend ceilings

- **Routines, workflows, and webhooks:** Scheduled and event-driven turns start ordinary provider sessions. Check your engine's terms for unattended automation, or bind unattended worker agents to an API-key / OpenAI-compatible provider.
- **Invitations:** Minarbot has no public signup. Invited collaborators using your agents run on the provider bound to those agents.
- **Hub spend limits:** When a hosted hub sets a per-turn spend ceiling, Minarbot routes Codex or Claude Code through a loopback-only meter on the same machine and halts requests once the ceiling is reached.
- **Voice:** Settings > Voice supports offline Whisper dictation and optional OpenAI transcription. Live conversations require a separate opt-in and an OpenAI API key. Minarbot creates the WebRTC session on the server, then the browser exchanges audio with OpenAI. Delegated requests run as normal turns in the open agent conversation. The server encrypts the key with the provider store. Neither the agent nor the browser receives the saved key.
- **Images and transcription:** Optional `MINARBOT_IMAGE_*` and `MINARBOT_TRANSCRIPTION_*` features call only the OpenAI-compatible endpoint and API key you configure, and never touch CLI engine sign-ins.

## What Minarbot does not do

- Use a CLI engine's sign-in tokens to call model APIs outside that engine's own binary.
- Modify an engine binary, or tell an engine that it is talking to a different client.
- Read your quota or billing state from undocumented provider endpoints.
- Resell or pool engine access.

# Minarbot Strategy

## Vision

<!-- vision: author-approved 2026-12-08 -->

`Minarbot` exists so that one person can hand real work to a team of AI agents and get it done, on their own machines, without depending on any single agent product.
It serves its owner first, and the people the owner invites.
It owns exactly one thing: the workspace where agents live and work - agents, projects, context, computers, schedules and machines - while the thinking comes from the harnesses and model endpoints it plugs in.

### Agents that finish the job

An agent takes a short request and carries it through to a checked result, without the owner stepping in.
Each agent has its own always-on computer, so it can use a browser, files and programs the way a person would.
Work also starts without the owner: on a schedule, or from events in the tools the owner already uses.
An agent checks its own work before it calls a task done.
Minarbot is judged by how many real tasks its agents finish, not by how many features it has.

### Personal by default, sandboxed on demand

On the owner's own machine, a default **Personal** agent works immediately with the owner's signed-in CLI and local developer toolchain (`git`, `gh`, `cargo`, `mise`), with no duplicate login or copied setup, while Minarbot wires in its own memory, skills and MCP tools cleanly.
When an agent handles untrusted external inputs or invited guests, the owner switches that agent to **Sandboxed** mode: it runs in a private agent home and filesystem boundary (`bwrap` on Linux, isolated home elsewhere) where personal CLI configs, personal skills/MCPs and protected `$HOME` folders are unreachable.
In both modes, an agent gets better from its own work: what it learns becomes memory and skills the owner approves.

### One workspace across the owner's machines

Agents, projects and context follow the owner across every machine they control, and agents work together across them.
The desktop and mobile apps are the way in; Minarbot does not connect to chat apps.
Owners can run **Stable** and **Nightly** channels side-by-side on the same host with isolated data and secrets, so Minarbot can be used every day to develop and maintain Minarbot itself.
Setup happens in place and the interface explains itself through familiar patterns, not hint text.

### The owner chooses the brains

Codex, Claude Code, Antigravity and other agent engines plug in as they are, so their updates arrive without a fork.
Each engine runs unmodified, through its own interface and the owner's own sign-in, within that engine's terms; how is written down in [docs/engines.md](docs/engines.md).
Alongside CLI engines, the owner can connect **OpenAI-compatible** HTTP endpoints (`vLLM`, `Ollama`, `OpenRouter`, or custom GPU servers) for fast open-weight worker agents and to offload background memory, summaries and routing without consuming primary CLI subscription quotas.
The owner chooses which engines and models run, and when Minarbot updates.
Code search, memory and the computer are Minarbot's own and always on, with nothing to configure.

### Shared by invitation & optional relay

Others join only when the owner invites them.
An invited person can read the context the owner shares, and works with their own agents from their own device or with the owner's agents.
The self-hosted Minarbot core is 100% free and open source under Apache-2.0, with zero paywalled workspace features, and it runs on the owner's machines over LAN or Tailscale without any account.
Agents reach their AI engine over the internet unless the owner connects a local model.
For owners who prefer not to manage Tailscale, tunnels, or TLS certificates, an optional low-cost `minarbot.com` relay can forward mobile pairing, push notifications, and signed webhooks while all agents, data, and secrets remain on the owner's machines.

### Scope

Minarbot is not an AI model or a coding IDE.
It is not a messaging bot and has no chat app connections.
It is not a public multi-tenant SaaS where user workspaces live in someone else's cloud.

A change aligns when it lets agents finish more real work on their own, makes the workspace easier to use every day from the desktop or mobile app, or lets the owner choose an engine, a model or an update channel without giving up anything.
A change should be resisted when it ties Minarbot to one agent product, works around an engine's terms, exposes the owner's personal setup inside a sandboxed agent, gates self-hosted features behind a cloud account, adds configuration for something that should just work, or opens a workspace to the public.

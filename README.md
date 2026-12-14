<div align="center">

<img src="docs/assets/logo.svg" alt="Minarbot Logo" width="76" height="76" />

# Minarbot

**A self-hosted workspace where a team of AI agents finishes real work across your machines.**

Organize agents with scoped permissions into multi-agent projects, split big tasks across a **Swarm Studio** of up to 20 helpers, follow live interleaved streaming timelines with step summaries, browse and control multi-tab Chromium sessions beside a Computer popup, preview the dev servers your agents start, render interactive [A2UI v1.0](https://a2ui.org) cards, author visual DAG workflows, and pair multiple machines into one workspace—powered by your own **Codex**, **Claude Code**, **Antigravity**, **Pi**, **OpenCode**, **Qwen Code**, or **OpenAI-compatible** (`vLLM`, `llama.cpp`, `Ollama`, `OpenRouter`) models. Every agent gets a deterministic 64-bit `FNV-1a` animal crest & mineral pigment derived from its name (visual identity only—no hidden prompt templates).

<p>
  <a href="https://github.com/labsiqbal/minarbot/releases"><img src="docs/assets/badge-release.svg" alt="Stable and Nightly releases" height="22" /></a>
  <a href="LICENSE"><img src="docs/assets/badge-license.svg" alt="Apache 2.0 License" height="22" /></a>
  <img src="docs/assets/badge-backend.svg" alt="Rust Axum SQLite" height="22" />
  <img src="docs/assets/badge-client.svg" alt="Leptos WASM and Tauri v2" height="22" />
  <img src="docs/assets/badge-privacy.svg" alt="100% Self-Hosted" height="22" />
</p>

<p>
  <a href="https://minarbot.pages.dev"><strong>Website</strong></a> ·
  <a href="#quickstart"><strong>Quickstart</strong></a> ·
  <a href="#product-tour"><strong>Product Tour</strong></a> ·
  <a href="#why-minarbot"><strong>Why Minarbot</strong></a> ·
  <a href="#platform-availability"><strong>Platforms</strong></a> ·
  <a href="#architecture-at-a-glance"><strong>Architecture</strong></a> ·
  <a href="#documentation--repository-map"><strong>Docs</strong></a>
</p>

<br />

<img src="docs/assets/minarbot-promo.gif" alt="Minarbot 0.28 Product Demo" width="100%" />

</div>

---

## Workspace Overview

<p align="center">
  <img src="docs/assets/workspace-hero.png" alt="Minarbot Multi-Agent Workspace, A2UI v1.0 Card, and Live File Tree" width="100%" />
</p>

> **Above:** Collapsible **Projects**, **Agents**, and **Automation** sidebar on the left; **Orion** completing a verification turn with an inline **A2UI v1.0** readiness card in the center; live Git source control, **Workspace** file tree, and dedicated **Browser** preview tab on the right.

---

## Product Tour

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/assets/welcome-onboarding.png" alt="Zero-Friction Onboarding" width="100%" />
      <br /><br />
      <strong>1 · Zero-Friction Onboarding</strong><br />
      Minarbot auto-detects <code>Claude Code</code>, <code>Codex</code>, <code>Antigravity</code>, <code>Pi</code>, <code>OpenCode</code>, and <code>Qwen Code</code> CLIs already installed and signed in on your machine, scans their models, guiding you from provider setup to your first agent and project in under a minute.
    </td>
    <td width="50%" valign="top">
      <img src="docs/assets/providers-brains.png" alt="Pluggable Brains and Local OpenAI-Compatible Models" width="100%" />
      <br /><br />
      <strong>2 · Bring Your Own Brains &amp; Quota Offload</strong><br />
      Run <strong>Codex</strong>, <strong>Claude Code</strong>, <strong>Antigravity</strong>, <strong>Pi</strong>, <strong>OpenCode</strong>, and <strong>Qwen Code</strong> unmodified alongside <strong>OpenAI-Compatible</strong> servers (<code>vLLM</code>, <code>llama.cpp</code>, <code>Ollama</code>, <code>OpenRouter</code>) with auto-detected thinking/reasoning effort and background quota offloading.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/assets/workflow-editor.png" alt="Visual and Agent-Authored DAG Workflows" width="100%" />
      <br /><br />
      <strong>3 · Visual &amp; Agent-Authored DAG Workflows</strong><br />
      Compose multi-step pipelines with parallel branches, conditions, human approvals, and version history in the visual graph editor—or ask any agent in chat to create and update workflows via MCP.
    </td>
    <td width="50%" valign="top">
      <img src="docs/assets/agent-isolation.png" alt="Sandboxed Linux Environment and Per-Agent Computer" width="100%" />
      <br /><br />
      <strong>4 · Personal by Default, Sandboxed on Demand</strong><br />
      Reuse your signed-in CLI and local toolchain in <strong>Personal</strong> mode, or switch untrusted tasks into a Linux <code>bwrap</code> <strong>Sandboxed</strong> environment with an optional isolated Xfce + Google Chrome VNC <strong>Computer</strong>.
    </td>
  </tr>
</table>

<details>
  <summary><strong>View Multi-Agent Project Overview (Member Access Roles, Folders &amp; Topic Sections)</strong></summary>
  <br />
  <img src="docs/assets/project-overview.png" alt="Minarbot Multi-Agent Project Overview" width="100%" />
</details>

---

## Quickstart

> [!TIP]
> **Prerequisites:** Have at least one AI provider ready (you can add or switch providers anytime in **Settings -> Providers**):
> - **Codex CLI** (`codex`), **Claude Code** (`claude`), **Antigravity CLI** (`agy`), **Pi** (`pi`), **OpenCode** (`opencode`), or **Qwen Code** (`qwen`), **or**
> - Any **OpenAI-compatible** HTTP endpoint (`Ollama`, `vLLM`, `llama.cpp`, `OpenRouter`, etc.).

### Install on Linux or macOS (`curl`, `python3`, `openssl` 3.x)

**Stable channel** *(default — `http://127.0.0.1:4317`, `~/.local/share/minarbot`)*:

```sh
curl -fsSL https://raw.githubusercontent.com/labsiqbal/minarbot/main/scripts/install.sh | sh
```

**Nightly channel** *(runs side-by-side with Stable — `http://127.0.0.1:4318`, `~/.local/share/minarbot-nightly`)*:

```sh
curl -fsSL https://raw.githubusercontent.com/labsiqbal/minarbot/main/scripts/install.sh | sh -s -- --channel nightly
```

### Install on Windows 11 (`PowerShell` via WSL 2 Ubuntu)

```powershell
irm https://raw.githubusercontent.com/labsiqbal/minarbot/main/scripts/install.ps1 | iex
```

### Go back to the previous version

If an update stops within ten minutes of installing, Minarbot goes back to the version it replaced by itself. To go back at any other time, use **Settings -> Updates -> Go back**, or run this on Linux or macOS when the web app does not open:

```sh
~/.local/share/minarbot/releases/current/bin/minarbot-launcher --config ~/.config/minarbot/launcher.json --return
```

For Nightly, use `~/.local/share/minarbot-nightly/releases/current/bin/minarbot-launcher --config ~/.config/minarbot-nightly/launcher.json --return`. The command asks the running service to go back, or goes back itself when the service is stopped; start the service again afterwards. Minarbot keeps your data as it is. If the older version cannot open data written by the newer one, the data from before the update is restored and the newer data is kept beside it, and the command says which of the two happened.

The update that first installs a version able to go back is carried out by the version before it, so that update can be undone once Minarbot has restarted on the new version, for example after a reboot. Later updates can be undone right away.

---

## Why Minarbot

| Capability | What It Gives You |
| --- | --- |
| **Multi-Agent Projects & Streaming Timeline** | Group agents (`Can edit` builders vs `Read only` reviewers/auditors) into **Projects** and topic **Sections**, follow live interleaved timelines with step summaries & file chips, steer live turns, and answer structured [A2UI v1.0](https://a2ui.org) cards directly in chat. |
| **Pluggable Brains & Thinking Effort** | Mix **Codex**, **Claude Code**, **Antigravity (`agy`)**, **Pi**, **OpenCode**, **Qwen Code**, and **OpenAI-Compatible** endpoints (`vLLM`, `llama.cpp`, `Ollama`, `SGLang`, `OpenRouter`) with auto-detected thinking/reasoning effort—and route background memory/compaction & sub-second classification to local models so primary quotas stay untouched. |
| **Swarm Studio** | Hand one big task to an agent that splits it across up to 20 helper subagents—or, with **Subagent swarm** off, across your own specialist agents—then follow every worker live in the Overview, Feed, and Hive graph and get one merged answer. |
| **Personal or `bwrap` Sandboxed** | **Personal** mode reuses your signed-in CLI and `git`/`gh`/`cargo`/`mise` setup immediately. Flip any agent to **Sandboxed** mode for an isolated home and Linux `bubblewrap` boundary hiding `$HOME`, SSH keys, and personal configs. |
| **Multi-Tab Browser, Dev Servers, Computer & Vault** | Stream multi-tab headless Chromium CDP sessions right beside chat, watch agents' own tabs there as they check pages that need no sign-in, open `localhost` links from agents' persistent `dev_server` processes in that same Browser panel, open any isolated Xfce + Google Chrome VNC **Computer** in a resizable popup with live takeover, and protect logins via domain-scoped Vault autofill. |
| **Routines & DAG Workflows** | Run single-agent cron **Routines** or multi-agent **Workflows** (`agent`, `model`, `parallel`, `condition`, `approval`, `wait`, `output`)—authored visually or created directly by agents in chat (`create_workflow` / `update_workflow`). |
| **Side-by-Side Channels & Desktop Apps** | Run **Stable (`Minarbot`, `:4317`, Warm Ember icon)** alongside **Nightly (`Minarbot Nightly`, `:4318`, Midnight Moonlight icon)** with Ed25519-verified updates, pre-migration SQLite snapshots, and automatic health-checked rollback via `minarbot-launcher`. |

---

## Platform Availability

| Platform | Prebuilt Signed Release | Build from Source | Notes |
| --- | --- | --- | --- |
| **Linux `x86_64`** | Server via `install.sh`; desktop `.deb` and `.AppImage` | Supported | Built on Ubuntu 22.04 (`GLIBC 2.35`): runs on Ubuntu 22.04+, Debian 12+, Linux Mint 21+, Arch/Omarchy, Fedora |
| **Windows 11 `x64`** | WSL 2 installer (`install.ps1`); desktop `.exe` installer | Supported | Runs the Linux `x86_64` server inside WSL 2 Ubuntu |
| **Linux `aarch64`** | Server via `install.sh`; desktop `.AppImage` | Supported | Same Linux support as `x86_64` |
| **macOS `arm64`** | Server via `install.sh`; desktop `.dmg` | Supported | Ad-hoc signed desktop build; Computer desktop requires Linux |
| **macOS `x86_64`** | Server via `install.sh`; desktop `.dmg`; Stable only, Nightly skips Intel Macs | Supported | Ad-hoc signed desktop build; Computer desktop requires Linux |

Stable releases after 0.34.0 are built by the release workflow for every platform above. Desktop apps are on [Releases](https://github.com/labsiqbal/minarbot/releases/latest) when the release carries desktop builds. Minarbot 0.34.0 ships Linux `x86_64` only and needs `GLIBC 2.39` (Ubuntu 24.04 or newer); on an older system or another platform, install Nightly until the next Stable.

On Debian, Ubuntu or Linux Mint, download the `Minarbot-Tauri-*-linux-x86_64.deb` for your channel and install it with `sudo apt install ./<filename>.deb`. On other Linux distributions, download the `.AppImage`, run `chmod +x ./<filename>.AppImage`, and open it. Prefix the launch with `APPIMAGE_EXTRACT_AND_RUN=1` on hosts without FUSE.

Stable (Warm Ember icon) and Nightly (Midnight Moonlight icon) can run side by side. Nightly filenames contain `-nightly.`. Download either channel from [Releases](https://github.com/labsiqbal/minarbot/releases).

---

## Architecture at a Glance

```mermaid
flowchart LR
  subgraph Clients["Your Devices"]
    Desktop["Desktop & Browser (Leptos WASM / Tauri v2)"]
    Mobile["Mobile App & PWA (QR Pairing + Push)"]
  end

  subgraph Reach["Connectivity"]
    Direct["Local / Tailscale HTTPS (100% Free, Zero Account)"]
    Relay["Optional minarbot.com Relay (Mobile & Signed Webhooks)"]
  end

  subgraph Host["Your Machines (Stable :4317 & Nightly :4318)"]
    Launcher["minarbot-launcher (Ed25519 Signed Updates + Rollback)"]
    Server["minarbot-server (Rust · Axum · SQLite · Vault)"]
    Tools["CodeGraph · Memory · A2UI v1.0 · Per-Agent Computer (bwrap + VNC)"]
    Peers["Paired Machines (Home Lab · Laptop · VPS)"]
  end

  subgraph Brains["Pluggable Brains"]
    CLI["Codex · Claude Code · Antigravity · Pi · OpenCode · Qwen Code (Personal or Sandboxed)"]
    OpenAI["OpenAI-Compatible HTTP (vLLM · llama.cpp · Ollama · OpenRouter)"]
  end

  Clients --> Direct --> Server
  Clients -.-> Relay -.-> Server
  Launcher --> Server
  Server --> Tools
  Server <--> Peers
  Server --> CLI
  Server --> OpenAI
```

---

## Remote Access, Mobile Pairing & Optional Relay

Minarbot is local-first with zero account required. The workspace runs on your own machine; agents need an internet connection to reach their AI engine unless they use a local model:

1. **Direct LAN or Tailscale (100% Free, Zero Account):** Turn on Tailscale HTTPS Serve (or ask **Minarbot Guide** in-app to configure it), then open **Settings -> Devices -> Pair a device** and scan the QR code from your phone or remote browser.
2. **Optional `minarbot.com` Relay:** If you prefer not to manage Tailscale, tunnels, or TLS certificates, an optional low-cost hosted relay lets you pair your mobile app, receive push notifications, and accept signed GitHub/Linear/Sentry webhooks without opening inbound ports—while all agents, files, Vault secrets, and CLI sign-ins stay on your machine.

---

## Run from Source

Requires Rust (pinned via `rust-toolchain.toml`), `curl`, `tar`, and `gzip`. The server also needs CMake and a C++ compiler to build offline dictation. `cargo xtask leptos` automatically fetches its pinned `wasm-bindgen` and Binaryen tools.

```sh
git clone https://github.com/labsiqbal/minarbot.git
cd minarbot
cargo xtask leptos
cargo run --release -p minarbot-server
```

Open <http://127.0.0.1:4317> (or pass `--channel=nightly` to run on `127.0.0.1:4318` with isolated Nightly data). To test a local branch beside your installed Minarbot as a systemd user service on `:4327`, run `cargo xtask preview` (`--stop` to tear down).

---

## Documentation & Repository Map

| Path | Purpose |
| --- | --- |
| `crates/minarbot-server` | Rust server (`Tokio`, `Axum`, `SQLite`): agents, turns, harnesses, MCP, Computer, workflows, pairing |
| `crates/minarbot-launcher` | Supervisor, Ed25519-verified atomic updates, channel isolation, and automatic rollback |
| `crates/minarbot-codegraph` | Incremental Tree-sitter symbol graph and search engine |
| `crates/minarbot-memory` | Conversation fact extraction, consolidation, and standing-question memory |
| `crates/web` | Leptos WASM workspace and Hub UI (`~455 KB` gzipped core + 31 lazy routes) |
| `desktop/tauri` & `mobile` | Tauri v2 desktop and mobile clients |
| `crates/minarbot-testkit` & `crates/minarbot-e2e` | Hermetic fake peers (`Codex`, `Claude`, `Antigravity`, `Pi`, `OpenAI`) and end-to-end test suite |
| `crates/xtask` & `scripts` | Build, Wasm/file-size/resource gates, installers, and release packaging |

**Deep Reference:**
- [How Minarbot runs AI engines & isolation modes](docs/engines.md)
- [Integrations: Context7 docs, Background & Decision models, Vault keys, and Webhooks](docs/integrations.md)
- [Hosted Hub & Relay boundary](docs/hub-boundary.md)
- [Release channels (`Stable` & `Nightly`) and maintainer release tooling](docs/releasing.md)
- [Testing guide & E2E suites](docs/testing.md)

---

## Contributing & License

Contributions are welcome—new PRs land on `main` and ship first to the **Nightly** channel before graduating to tagged **Stable** releases. Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup and verification gates, and report security issues privately per [SECURITY.md](SECURITY.md).

Licensed under the [Apache License 2.0](LICENSE). Third-party notices and `provenance.json` records ship alongside their adapted modules and in every release archive under `notices/`.

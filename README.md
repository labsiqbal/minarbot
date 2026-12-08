<div align="center">

<img src="docs/assets/logo.svg" alt="Minarbot Logo" width="76" height="76" />

# Minarbot

**A self-hosted workspace where a team of AI agents finishes real work across your machines.**

Organize specialized agents into multi-agent projects, render interactive [A2UI v1.0](https://a2ui.org) cards in chat, author visual DAG workflows, give any agent its own sandboxed Linux desktop, and pair multiple machines into one workspace—powered by your own **Codex**, **Claude Code**, **Antigravity**, or **OpenAI-compatible** (`vLLM`, `llama.cpp`, `Ollama`, `OpenRouter`) models.

<p>
  <a href="https://github.com/labsiqbal/minarbot/releases"><img src="https://img.shields.io/badge/release-v0.27.0-b0b9ed?style=flat-square&labelColor=181c24" alt="Release v0.27.0" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache_2.0-34d399?style=flat-square&labelColor=181c24" alt="Apache 2.0 License" /></a>
  <img src="https://img.shields.io/badge/backend-Rust_·_Axum_·_SQLite-f59e0b?style=flat-square&labelColor=181c24" alt="Rust Axum SQLite" />
  <img src="https://img.shields.io/badge/client-Leptos_WASM_·_Tauri_v2-60a5fa?style=flat-square&labelColor=181c24" alt="Leptos WASM & Tauri v2" />
  <img src="https://img.shields.io/badge/privacy-100%25_Self--Hosted-a78bfa?style=flat-square&labelColor=181c24" alt="100% Self-Hosted" />
</p>

<p>
  <a href="#quickstart"><strong>Quickstart</strong></a> ·
  <a href="#product-tour"><strong>Product Tour</strong></a> ·
  <a href="#why-minarbot"><strong>Why Minarbot</strong></a> ·
  <a href="#platform-availability"><strong>Platforms</strong></a> ·
  <a href="#architecture-at-a-glance"><strong>Architecture</strong></a> ·
  <a href="#documentation--repository-map"><strong>Docs</strong></a>
</p>

<br />

<img src="docs/assets/minarbot-promo.gif" alt="Minarbot 0.27 Product Demo" width="100%" />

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
      Minarbot auto-detects <code>Claude Code</code>, <code>Codex</code>, and <code>Antigravity</code> CLIs already installed and signed in on your machine, guiding you from provider setup to your first agent and project in under a minute.
    </td>
    <td width="50%" valign="top">
      <img src="docs/assets/providers-brains.png" alt="Pluggable Brains and Local OpenAI-Compatible Models" width="100%" />
      <br /><br />
      <strong>2 · Bring Your Own Brains &amp; Quota Offload</strong><br />
      Run <strong>Codex</strong>, <strong>Claude Code</strong>, and <strong>Antigravity</strong> unmodified alongside <strong>OpenAI-Compatible</strong> servers (<code>vLLM</code>, <code>llama.cpp</code>, <code>Ollama</code>, <code>OpenRouter</code>) with auto-detected thinking/reasoning effort and background quota offloading.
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
      Reuse your signed-in CLI and local toolchain in <strong>Personal</strong> mode, or switch untrusted tasks into a Linux <code>bwrap</code> <strong>Sandboxed</strong> environment with an optional isolated Xfce + Chromium VNC <strong>Computer</strong>.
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
> - **Codex CLI** (`codex`), **Claude Code** (`claude`), or **Antigravity CLI** (`agy`), **or**
> - Any **OpenAI-compatible** HTTP endpoint (`Ollama`, `vLLM`, `llama.cpp`, `OpenRouter`, etc.).

### Install on Linux (`curl`, `python3`, `openssl` 3.x)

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

---

## Why Minarbot

| Capability | What It Gives You |
| --- | --- |
| **Multi-Agent Projects & A2UI v1.0** | Group specialized agents (`Can edit` builders vs `Read only` reviewers/auditors) into **Projects** and topic **Sections**, steer live turns, and answer structured [A2UI v1.0](https://a2ui.org) cards, forms, and tables directly in chat. |
| **Pluggable Brains & Thinking Effort** | Mix **Codex**, **Claude Code**, **Antigravity (`agy`)**, and **OpenAI-Compatible** endpoints (`vLLM`, `llama.cpp`, `Ollama`, `SGLang`, `OpenRouter`) with auto-detected thinking/reasoning effort—and route background memory/compaction to local models so primary quotas stay untouched. |
| **Personal or `bwrap` Sandboxed** | **Personal** mode reuses your signed-in CLI and `git`/`gh`/`cargo`/`mise` setup immediately. Flip any agent to **Sandboxed** mode for an isolated home and Linux `bubblewrap` boundary hiding `$HOME`, SSH keys, and personal configs. |
| **Per-Agent Linux Computer & Vault** | Give any agent an isolated Xfce + Chromium desktop (`TigerVNC`) with live viewing, one-click takeover, and domain-scoped CDP Vault autofill where agents never see raw passwords (and screenshots lock automatically after secret injection). |
| **Routines & DAG Workflows** | Run single-agent cron **Routines** or multi-agent **Workflows** (`agent`, `model`, `parallel`, `condition`, `approval`, `wait`, `output`)—authored visually or created directly by agents in chat (`create_workflow` / `update_workflow`). |
| **Signed Channels & Atomic Rollback** | Run **Stable** (`:4317`) alongside **Nightly** (`:4318`) with Ed25519-verified updates, pre-migration SQLite snapshots, and automatic health-checked rollback via `minarbot-launcher`. |

---

## Platform Availability

| Platform | Prebuilt Signed Release | Build from Source | Notes |
| --- | --- | --- | --- |
| **Linux `x86_64`** | Server tarball + Tauri `.AppImage` on [Releases](https://github.com/labsiqbal/minarbot/releases/latest) | Supported | Targets Ubuntu 22.04+ (`GLIBC 2.35+`), Debian 12+, Arch/Omarchy, Fedora |
| **Windows 11 `x64`** | Automated WSL 2 installer (`install.ps1`) | Supported | Runs the Linux server inside WSL 2 Ubuntu |
| **Linux `aarch64`** | Nightly / CI pipeline (use [Run from Source](#run-from-source) until attached to `latest`) | Supported | Full server & launcher support |
| **macOS (`arm64` / `x86_64`)** | Nightly / CI pipeline (use [Run from Source](#run-from-source) until attached to `latest`) | Supported | Ad-hoc signed desktop build; Computer desktop requires Linux |

> **Linux Desktop AppImage tip:** Download `Minarbot-Tauri-*-linux-x86_64.AppImage` from [Releases](https://github.com/labsiqbal/minarbot/releases/latest), run `chmod +x`, and launch it (or prefix with `APPIMAGE_EXTRACT_AND_RUN=1` on hosts without FUSE).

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
    CLI["Codex · Claude Code · Antigravity (Personal or Sandboxed)"]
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

Minarbot is local-first and works offline with zero account required:

1. **Direct LAN or Tailscale (100% Free, Zero Account):** Turn on Tailscale HTTPS Serve (or ask **Minarbot Guide** in-app to configure it), then open **Settings -> Devices -> Pair a device** and scan the QR code from your phone or remote browser.
2. **Optional `minarbot.com` Relay:** If you prefer not to manage Tailscale, tunnels, or TLS certificates, an optional low-cost hosted relay lets you pair your mobile app, receive push notifications, and accept signed GitHub/Linear/Sentry webhooks without opening inbound ports—while all agents, files, Vault secrets, and CLI sign-ins stay on your machine.

---

## Run from Source

Requires Rust (pinned via `rust-toolchain.toml`), `curl`, `tar`, and `gzip`. `cargo xtask leptos` automatically fetches its pinned `wasm-bindgen` and Binaryen tools.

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
| `crates/web` | Leptos WASM workspace and Hub UI (`~428 KB` gzipped core + 28 lazy chunks) |
| `desktop/tauri` & `mobile` | Tauri v2 desktop and mobile clients |
| `crates/minarbot-testkit` & `crates/minarbot-e2e` | Hermetic fake peers (`Codex`, `Claude`, `Antigravity`, `OpenAI`) and end-to-end test suite |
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

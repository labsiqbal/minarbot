# Minarbot

**A self-hosted workspace where a team of AI agents finishes real work across your machines.**

Chat with specialized agents, organize them into multi-agent projects, give each agent its own Linux desktop and browser, automate scheduled routines and DAG workflows, and pair multiple machines into one workspace—powered by your own **Codex**, **Claude Code**, **Antigravity**, or **OpenAI-compatible** (`vLLM`, `Ollama`, `OpenRouter`) models.

Free and open source under the [Apache License 2.0](LICENSE).

![Minarbot Workspace Showcase](docs/assets/workspace-showcase.svg)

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
    OpenAI["OpenAI-Compatible HTTP (vLLM · Ollama · OpenRouter · Background Offload)"]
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

## Why Minarbot

- **Multi-agent projects & interactive surfaces** — Group agents into **Projects** and topic **Sections**, steer or queue live turns, inspect every tool step, and answer structured [A2UI v1.0](https://a2ui.org) cards, charts, tables, and approval forms right inside the conversation.
- **Bring your own brains without quota burn** — Run **Codex**, **Claude Code**, and **Antigravity (`agy`)** unmodified on your existing sign-in, add **OpenAI-Compatible** endpoints (`vLLM`, `Ollama`, `llama.cpp`, `SGLang`, `OpenRouter`) for fast open-weight workers, and offload background memory/compaction/routing to a local or cheap endpoint so primary CLI quotas stay untouched.
- **Personal by default, sandboxed on demand** — Agents default to **Personal** mode (instant reuse of your signed-in CLI and local `git`/`gh`/`cargo`/`mise` toolchain). Flip any agent handling external inputs to **Sandboxed** mode for a private home and Linux `bwrap` filesystem boundary hiding `$HOME`, SSH keys, and personal configs.
- **Per-agent Linux Computer** — Optional isolated Xfce + Chromium desktop per agent with live VNC view, one-click human takeover, and domain-scoped Vault autofill where agents never see raw passwords.
- **Routines, DAG workflows & multi-machine pairing** — Schedule cron routines, build visual workflows (`agent`, `model`, `condition`, `approval`, `wait`, `parallel`, `webhook`), and pair multiple machines so agents collaborate across your laptop, home server, and VPS.
- **Side-by-side Stable & Nightly channels** — Run **Stable** (`:4317`) for daily work alongside an isolated **Nightly** (`:4318`) channel to dogfood trunk builds without touching Stable data or Vault secrets.

---

## Quickstart

### 1. Prerequisites

Have at least one AI provider ready (you can add or switch providers anytime in **Settings -> Providers**):
- **Codex CLI** (`codex`), **Claude Code** (`claude`), or **Antigravity CLI** (`agy`), **or**
- Any **OpenAI-compatible** HTTP endpoint (`Ollama`, `vLLM`, `OpenRouter`, etc.).

### 2. Install (Linux & Windows 11 WSL 2)

Requires `curl`, `python3`, and `openssl` (3.x).

**Stable channel** (default — `http://127.0.0.1:4317`, `~/.local/share/minarbot`):

```sh
curl -fsSL https://raw.githubusercontent.com/labsiqbal/minarbot/main/scripts/install.sh | sh
```

**Nightly channel** (runs side-by-side with Stable — `http://127.0.0.1:4318`, `~/.local/share/minarbot-nightly`):

```sh
curl -fsSL https://raw.githubusercontent.com/labsiqbal/minarbot/main/scripts/install.sh | sh -s -- --channel nightly
```

**Windows 11 (PowerShell via WSL 2 Ubuntu):**

```powershell
irm https://raw.githubusercontent.com/labsiqbal/minarbot/main/scripts/install.ps1 | iex
```

### Platform Availability

| Platform | Prebuilt Signed Release | Build from Source | Notes |
| --- | --- | --- | --- |
| **Linux `x86_64`** | Server tarball + Tauri `.AppImage` on [Releases](https://github.com/labsiqbal/minarbot/releases/latest) | Supported | Targets Ubuntu 22.04+ (`GLIBC 2.35+`), Debian 12+, Arch/Omarchy, Fedora |
| **Windows 11 `x64`** | Automated WSL 2 installer (`install.ps1`) | Supported | Runs the Linux server inside WSL 2 Ubuntu |
| **Linux `aarch64`** | Nightly / CI pipeline (use [Run from source](#run-from-source) until attached to `latest`) | Supported | Full server & launcher support |
| **macOS (`arm64` / `x86_64`)** | Nightly / CI pipeline (use [Run from source](#run-from-source) until attached to `latest`) | Supported | Ad-hoc signed desktop build; Computer desktop requires Linux |

> **Linux Desktop AppImage tip:** Download `Minarbot-Tauri-*-linux-x86_64.AppImage` from [Releases](https://github.com/labsiqbal/minarbot/releases/latest), run `chmod +x`, and launch it (or prefix with `APPIMAGE_EXTRACT_AND_RUN=1` on hosts without FUSE).

---

## Remote Access, Mobile Pairing & Optional Relay

Minarbot works 100% locally and offline-first with no account required:

1. **Direct LAN or Tailscale (100% Free, Zero Account):** Turn on Tailscale HTTPS Serve (or ask **Minarbot Guide** in-app to configure it), then open **Settings -> Devices -> Pair a device** and scan the QR code from your phone or remote browser.
2. **Optional `minarbot.com` Relay:** If you prefer not to manage Tailscale, tunnels, or TLS certificates, an optional low-cost hosted relay lets you pair your mobile app, receive push notifications, and accept signed GitHub/Linear/Sentry webhooks without opening inbound ports—while all agents, files, Vault secrets, and CLI sign-ins stay on your machine.

---

## Optional Per-Agent Computer (Linux)

Give any agent its own sandboxed Linux desktop (`bubblewrap`, `TigerVNC`, `Xfce`, `xdotool`, `scrot`, and Chrome/Chromium). Open **Settings -> Computer** (or ask **Minarbot Guide**) to check host packages, then toggle **Computer** in an agent's **Advanced** profile tab.

---

## Run from Source

Requires Rust (pinned via `rust-toolchain.toml`), `curl`, `tar`, and `gzip`. `cargo xtask leptos` automatically fetches its pinned `wasm-bindgen` and Binaryen tools.

```sh
git clone https://github.com/labsiqbal/minarbot.git
cd minarbot
cargo xtask leptos
cargo run --release -p minarbot-server
```

Open <http://127.0.0.1:4317> (or pass `--channel nightly` to run on `127.0.0.1:4318` with isolated Nightly data). To test a local branch beside your installed Minarbot as a systemd user service on `:4327`, run `cargo xtask preview` (`--stop` to tear down).

---

## Repository Map & Deep Reference

| Path | Purpose |
| --- | --- |
| `crates/minarbot-server` | Rust server (`Tokio`, `Axum`, `SQLite`): agents, turns, harnesses, MCP, Computer, workflows, pairing |
| `crates/minarbot-launcher` | Supervisor, Ed25519-verified atomic updates, channel isolation, and automatic rollback |
| `crates/minarbot-codegraph` | Incremental Tree-sitter symbol graph and search engine |
| `crates/minarbot-memory` | Conversation fact extraction, consolidation, and standing-question memory |
| `crates/web` | Leptos WASM workspace and Hub UI |
| `desktop/tauri` & `mobile` | Tauri v2 desktop and mobile clients |
| `crates/minarbot-testkit` & `crates/minarbot-e2e` | Hermetic fake peers (`Codex`, `Claude`, `Antigravity`, `OpenAI`) and end-to-end test suite |
| `crates/xtask` & `scripts` | Build, Wasm/file-size/resource gates, installers, and release packaging |

**Documentation:**
- [How Minarbot runs AI engines & isolation modes](docs/engines.md)
- [Integrations: Context7 docs, Background & Decision models, Vault keys, and Webhooks](docs/integrations.md)
- [Hosted Hub & Relay boundary](docs/hub-boundary.md)
- [Release channels (`Stable` & `Nightly`) and maintainer release tooling](docs/releasing.md)
- [Testing guide & E2E suites](docs/testing.md)

---

## Contributing & License

Contributions are welcome—new PRs land on `main` and ship first to the **Nightly** channel before graduating to tagged **Stable** releases. Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup and verification gates, and report security issues privately per [SECURITY.md](SECURITY.md).

Licensed under the [Apache License 2.0](LICENSE). Third-party notices and `provenance.json` records ship alongside their adapted modules and in every release archive under `notices/`.

# Minarbot

Minarbot is one workspace for work done by AI agents. Each agent has a profile, a model from a provider such as Codex or Claude Code, its own conversations, memory and files. Agents work alone, in projects with shared folders and group sections, on routines and workflows, and on paired machines. Minarbot runs on the owner's computer or server and opens in a browser, the desktop app or the Android app.

## Workspace

- The **Create new** (+) menu holds New conversation, New agent, Import template, New project and Add a machine.
- The sidebar has **Agents** and **Projects** tabs, each with search. **Filter** shows **Only online** or **Needs you** agents. Agents are grouped by machine: "This device", then each paired machine. A row shows Needs you, Working, Queued or Idle. Right-click a row for its menu.
- The **Automation** section links Routines, Workflows and the Automation calendar.
- **Minarbot** at the top of the sidebar opens **Switch Minarbot**: the Stable and Preview installs on this machine and on the other machines of the tailnet, found automatically. Choosing one opens it; in the Android app, **Other server…** enters an address.
- Use **Quick switcher** in the top bar to search across the workspace. The footer holds **Help** (keyboard shortcuts) and Settings. Settings has a search box (`/`).
- On a phone, use the bottom tabs **Projects**, **Agents**, **Automations** and **Settings**. Tap **Agents**, then **Filter** to narrow the list. Tap **Projects** to return to your projects and sections.
- Shortcuts: Ctrl/Cmd+K quick switcher, Ctrl/Cmd+Shift+O new conversation, Ctrl/Cmd+F find in conversation, Ctrl/Cmd+, Settings, Ctrl/Cmd+B sidebar, Ctrl/Cmd+Shift+B conversation panel, Ctrl/Cmd+1 or 2 Agents or Projects, F6 composer. Enter sends, Shift+Enter adds a line, Esc closes.
- On first run, choose a **Provider** and set up your **Chief of Staff** in **Set up Minarbot**. If you are finishing the older setup flow, choose an **Agent** and optionally create a **Project**.

## Apps

- The desktop app's **Servers** menu connects to a server, starts a local server (a WSL server on Windows) and lists saved servers. **Check for Updates…** is in the Minarbot menu.
- The Android app opens a Minarbot server by its HTTPS address on the tailnet. It sends a notification when an agent needs the user or work ends.

## What Vulp changes

Vulp tools read agents, routines, projects, workspace settings (decision model, background model, providers, device pairing), connected apps, machines, remote access, Computer setup and updates. Vulp proposes changes as review cards (single cards or `propose_batch_changes` for multi-step setups): agents (including fallback and Swarm models), routines (create, update, pause, resume), workspace settings, connected app sign-in and access, projects, members and sections, machines, VPS installs, remote access, Computer setup and updates. Each card applies only after the user selects **Apply**. Everything else on these pages is done by the user on the screen named there. Open it with `open_guide_screen` and give the exact labels to select.

Unless the owner turns on **Shell uses this machine** for Vulp, its commands run without access to this host's services or the network, and leaving that sandbox asks the owner. Answer questions about Minarbot itself from Vulp tools and these pages.

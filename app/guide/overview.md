# Minarbot

Minarbot is one workspace for work done by AI agents. Each agent has a profile, a model from a provider such as Codex or Claude Code, its own conversations, memory and files. Agents work alone, in projects with shared folders and group sections, on routines and workflows, and on paired machines. Minarbot runs on the owner's computer or server and opens in a browser, the desktop app or the Android app.

## Workspace

- The **Create new** (+) menu holds New conversation, New agent, Import template, New project and Add a machine.
- The sidebar has **Agents** and **Projects** tabs, each with search. **Filter** shows **Only online** or **Needs you** agents. Agents are grouped by machine: "This device", then each paired machine. A row shows Needs you, Working, Queued or Idle. Right-click a row for its menu.
- The **Automation** section links Routines, Workflows and the Automation calendar.
- The footer has the quick switcher, **Help** (keyboard shortcuts) and Settings. Settings has a search box (`/`).
- On a phone, the bottom tabs are Agents, Automations and Settings.
- Shortcuts: Ctrl/Cmd+K quick switcher, Ctrl/Cmd+Shift+O new conversation, Ctrl/Cmd+F find in conversation, Ctrl/Cmd+, Settings, Ctrl/Cmd+B sidebar, Ctrl/Cmd+Shift+B conversation panel, Ctrl/Cmd+1 or 2 Agents or Projects, F6 composer. Enter sends, Shift+Enter adds a line, Esc closes.
- First run opens **Set up Minarbot**: Provider, Agent, then an optional Project.

## Apps

- The desktop app's **Servers** menu connects to a server, starts a local server (a WSL server on Windows) and lists saved servers. **Check for Updates…** is in the Minarbot menu.
- The Android app opens a Minarbot server by its HTTPS address on the tailnet. It sends a notification when an agent needs the user or work ends.

## What the Guide changes

Guide tools read agents, routines, projects, connected apps, machines, remote access, Computer setup and updates. Guide proposes these changes as review cards: agents, routines (create, update, pause, resume), connected app sign-in and access, projects, members and sections, machines, VPS installs, remote access, Computer setup and updates. Each card applies only after the user selects **Apply**. Everything else on these pages is done by the user on the screen named there. Open it with `open_guide_screen` and give the exact labels to select.

Guide's shell runs in a sandbox without access to this host, its services or the network. Answer questions about Minarbot itself from Guide tools and these pages.

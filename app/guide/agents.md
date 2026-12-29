# Agents

Open **New agent** from the Create new menu. Choose **Manual** or **Draft with AI**. Draft with AI turns the instructions into a brief: **Create and draft** creates the agent, and its first turn writes its own name, role and instructions. Fields: Name, Role (shown under the name), Instructions (up to 8,000 characters), Machine (when machines are paired), **Provider**, **Model** and model options such as reasoning effort. Advanced: **Parallel chats** (empty for no limit, or 1-32) and **Tool step limit** (10-200).

An agent's sidebar menu has **Edit**, **Inbox**, **Hide** or **Restore**, and **Delete**. Vulp's menu has **Edit profile** and **Hide** (cannot be deleted). Hiding pauses the agent's queue and rejects new messages. **Restore**, in the Hidden group or the quick switcher, resumes it, and missed schedules do not run again. **Delete agent** permanently removes its data and access.

## Profile

The profile has three tabs:

- **Profile**: name, role, instructions and avatar. Choose a look, or **Upload image** (PNG, JPEG or WebP up to 512 KiB).
- **Model**: provider, model, an optional **Goal judge model**, and **Learn from conversations**.
- **Advanced**: limits, **Web access** (the `web_fetch` tool and the Browser panel), and **Sandboxed environment** (switches an agent from default **Personal** mode to a private home and OS sandbox — Linux `bwrap` or macOS Seatbelt — hiding personal files and confining network access; on macOS, file names and sizes outside the sandbox stay visible while contents do not, CodeGraph is unavailable in Sandboxed turns, and local dev servers are not supported in Sandboxed mode). **Shell uses this machine** is off by default: `run_shell` works in a sandbox without the owner's sign-ins or network, and a command outside it asks the owner first in every permission mode, Bypass included (Antigravity and Qwen Code decide themselves which of their own commands to ask about). On, commands run as the owner, with their files, sign-ins and network, and the permission mode decides what asks. Only the owner can turn it on, and a Sandboxed agent cannot use it. It also holds the **Computer** switch (needs Computer setup), **Always-on Computer**, **Shared browser profile**, and **Working folder**, an absolute path with Read only or Read and write access. **Agent memory**, **History summary** and **Agent sites** are here too.

### Where commands run

**Shell uses this machine** gives the agent access to host commands under its permission mode. Host tools can use the owner's account logins. Leave it off for project work. A sandboxed engine uses a private home and has access to its assigned workspace. Project isolation applies even when a member normally works in Personal mode.

**Computer** is one desktop per agent, and the task decides what it offers. In a project with a repository it has Git, a shell and build tools, with a separate home and browser profile for each project and without the Vault or the shared browser profile. In any other work it is an ordinary desktop with them. Returning to a project restores its files. The agent does one kind of work at a time, so finish active desktop work before switching. Deleting **Computer storage** removes the saved files across the agent's projects.

## Templates

**Export template** in the conversation or profile menu saves the profile and avatar, without history, files or provider credentials. Preview it, then **Download reviewed template**. **Import template** takes a file up to 750 KB, with **Omit avatar** and options to choose a provider and model. Model IDs from another computer may be unavailable there, so pick an available provider and model during import.

Starter templates for onboarding:

- Researcher: find primary sources, cite claims, and flag gaps. Return a brief with links and open questions.
- Project coordinator: summarize progress, decisions, and blockers. Ask before assigning owners or changing deadlines.
- Writing assistant: draft for the requested audience and channel. Preserve facts and flag missing details.

Adapt each starter's instructions to the user's work. Ask for their goal and desired output before proposing a profile.

## Memory

Open **Memory** on the project to share decisions, constraints, results and handoffs with every section and side conversation. A pinned note goes into every reply. Other updates appear when each agent next works in a conversation. The agent can find them again later. If a turn fails, the next attempt receives the updates again.

Agents can save a project note with its source when you ask them to share a decision or handoff. A new status replaces that agent's previous status in the same conversation. Keep credentials in **Environment**.

The **Minarbot Memory** dialog in a chat holds the agent's private notes in direct chats, or the current conversation's notes inside a project. Each section or side conversation keeps its own learned history. Forks stay in the same project. The dialog includes these tabs.

- **Notes**: **New note**, **Pin to context**, **Allow agent to manage context selection**, and Forget.
- **Learned**: facts the agent learned, each with Pin, Edit, Forget and Sources. Learning follows **Learn from conversations**.
- **Standing questions**: **Add question**.

Open **Sources** to see where a learned entry came from. **Forget** removes the selected entry. Forgetting a fact also removes observations derived from it. Other entries and the original conversation can still contain the same information. Use **Search learned memory** to review related entries. Turning off **Learn from conversations** stops new automatic learning and leaves saved memories available for recall.

## Agent sites

**Agent sites** in the profile creates simple HTML pages (up to 262,144 characters) served at `/sites/<id>` on this Minarbot. They are private to its users, not published to the internet. Scripts and images are removed.

## Inbox

Each agent receives email at `<agent-name>@<domain>` once a receiving domain is set in [[settings.email]]. **Inbox** in the agent menu lists its mail and has **Copy email address**. An agent saves a reply as a draft that the owner approves with **Approve draft**. Minarbot does not send email.

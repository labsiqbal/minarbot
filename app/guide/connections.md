# AI connections

Open [[settings.providers]] and choose **Add provider**: Codex, Claude, Hermes, Antigravity, Grok, Pi, OpenCode, Gemini or Kiro. Codex signs in with **Continue with ChatGPT** and Claude with **Sign in with Claude**. Every provider also has **Configure manually**. The "On this machine" group lists installed providers to **Add**. A provider's detail has Status (**Re-check**, **Sign in**), Runtime (config directory and launch arguments), Environment variables (each can be secret), an **Enable** switch and **Delete instance**. In an agent, choose the **Provider**, then a **Model** and its options.

# Connected apps

Open [[settings.connected-apps]] to set up Composio, choose an app, and sign in to it. Finish sign-in in the browser. An app's detail has **Accounts** (**Disconnect**), **Agent access** (a switch per agent) and **Allowed actions**, the saved "Always allow" approvals, each with **Ask next time**. **Replace key** in Integration setup resets accounts, access and saved approvals. Projects have their own **Connected apps** tab.

# Discord and WhatsApp

Both live in [[settings.connected-apps]] and in a project's menu under **Discord and WhatsApp**.

- Discord: enter a **Bot token** and **Connect Discord**. The bot needs Message Content Intent. **Add route** sends a channel, thread or DM, from allowed user IDs, to an agent or a project section. Workflows can start from and post to Discord.
- WhatsApp: **Link WhatsApp** shows a QR code to scan in WhatsApp → Linked devices. It is an unofficial WhatsApp Web link, and WhatsApp can ban the number. **Chat mappings** send each chat to an agent or section, with optional **Transcribe voice notes**.

# MCP connections

Open [[settings.mcp]] and choose **Add connection** to add a remote MCP server. It needs an HTTPS URL (or loopback HTTP) and an optional bearer token, entered separately from the URL. Test and save it, then grant each agent the specific tools, resources and prompts it may use. A project's **MCP** tab adds connections that only that project's conversations use. Local stdio servers need an HTTP bridge first. Agents reach granted MCP tools through `list_mcp_tools` and `call_mcp_tool`. MCP servers added to a provider's own config (`.mcp.json`, `~/.claude`, Codex `config.toml`) are not managed by Minarbot.

# External access

[[settings.external]] lets outside MCP clients use this Minarbot at `<origin>/mcp`. **Create token** with a name and permissions grouped as Read, Write and Run. Run covers sending messages, running workflows, opening computers, delegating and updating paired machines. The token shows once. Revoke it from its menu.

# Email

[[settings.email]] sets a **Receiving domain** and generates the relay secret. An external relay, such as a Cloudflare Email Worker, posts mail to `/api/email/inbound`. Each agent then has an inbox (see Agents).

# Decision model

[[settings.decisions]] adds a small, cheap model for yes/no and pick-one choices, so Minarbot can skip a full model call. It needs a TypeSafe or OpenRouter API key, stored in Vault. Switches: **Use the decision model**, **Skip memory learning on small talk**, **Route room requests** (sends a section message to the best-fitting member) and **Choose how to reply**. Use **Check connection** after saving.

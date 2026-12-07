# AI connections

Open [[settings.providers]] and choose **Add provider** to add Codex, Claude or Antigravity. Choose **Continue with ChatGPT** for Codex, **Sign in with Claude** for Claude, or **Sign in with Google** for Antigravity. For Antigravity you can also choose **Configure manually**, then add `GEMINI_API_KEY` under **Environment variables** in the provider's detail. The "On this machine" group lists installed providers to **Add**. A provider's detail has Status (**Re-check** and a sign-in action), Runtime (config directory and launch arguments), Environment variables (each can be secret), an **Enable** switch and **Delete instance**. In an agent, choose the **Provider**, then a **Model** and its options.

# Connected apps

Open [[settings.connected-apps]] to set up Composio, choose an app, and sign in to it. Finish sign-in in the browser. An app's detail has **Accounts** (**Disconnect**), **Agent access** (a switch per agent) and **Allowed actions**, the saved "Always allow" approvals, each with **Ask next time**. **Replace key** in Integration setup resets accounts, access and saved approvals. Projects have their own **Connected apps** tab.

# MCP connections

Open [[settings.mcp]] and choose **Add connection** to add a remote MCP server. It needs an HTTPS URL (or loopback HTTP) and an optional bearer token, entered separately from the URL. Test and save it, then grant each agent the specific tools, resources and prompts it may use. A project's **MCP** tab adds connections that only that project's conversations use. Local stdio servers need an HTTP bridge first. Agents reach granted MCP tools through `list_mcp_tools` and `call_mcp_tool`. MCP servers added to a provider's own config (`.mcp.json`, `~/.claude`, Codex `config.toml`) are not managed by Minarbot.

# External access

[[settings.external]] lets outside MCP clients use this Minarbot at `<origin>/mcp`. **Create token** with a name and permissions grouped as Read, Write and Run. Run covers sending messages, running workflows, opening computers, delegating and updating paired machines. The token shows once. Revoke it from its menu.

# Email

[[settings.email]] sets a **Receiving domain** and generates the relay secret. An external relay, such as a Cloudflare Email Worker, posts mail to `/api/email/inbound`. Each agent then has an inbox (see Agents).

# Decision model

[[settings.decisions]] adds a small, cheap model for yes/no and pick-one choices, so Minarbot can skip a full model call. It needs a TypeSafe or OpenRouter API key, stored in Vault. Switches: **Use the decision model**, **Skip memory learning on small talk**, **Route room requests** (sends a section message to the best-fitting member) and **Choose how to reply**. Use **Check connection** after saving.

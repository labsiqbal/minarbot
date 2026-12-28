# AI connections

Open [[settings.providers]] and choose **Add provider**. Agents can chat through any of these seven providers.

- **Codex, Claude, and Antigravity:** Choose **Continue with ChatGPT**, **Sign in with Claude**, or **Sign in with Google**. For Antigravity you can also choose **Configure manually** and add `GEMINI_API_KEY` under **Environment**. The **On this machine** group lists installed CLIs ready to **Add** in one click.
- **Pi**, **OpenCode** and **Qwen Code** use their respective command-line tools. Configure the tool on the machine where the agent runs, then choose it in the wizard.
- **OpenAI-Compatible (`vLLM`, `Ollama`, `OpenRouter`, or custom `/v1` APIs):** Enter a **Display name**, **Base URL** (`HTTPS`, or `HTTP` on localhost, LAN, or Tailscale), an optional encrypted **API key**, and an optional **Default model ID**. Use **Test connection** in the provider's detail view to verify `/models` discovery and latency.

To dedicate a provider to tasks such as memory extraction and conversation summaries, turn on **Background model** in [[settings.providers]]. Choose **Codex**, **Claude** or **OpenAI-Compatible**. For OpenAI-Compatible, enter a model ID.

In any agent's profile, pick its **Provider**, then choose or type a **Model** and model options.

# Connected apps

Open [[settings.connected-apps]] to set up Composio, choose an app, and sign in to it. Finish sign-in in the browser. An app's detail has **Accounts** (**Disconnect**), **Agent access** (a switch per agent) and **Allowed actions**, the saved "Always allow" approvals, each with **Ask next time**. **Replace key** in Integration setup resets accounts, access and saved approvals. Projects have their own **Connected apps** tab.

# MCP connections

Open [[settings.mcp]] and choose **Add connection** to add a remote MCP server. It needs an HTTPS URL (or loopback HTTP) and an optional bearer token, entered separately from the URL. Test and save it, then grant each agent the specific tools, resources and prompts it may use. A project's **MCP** tab adds connections that only that project's conversations use. For a trusted local program, choose **Local command (stdio)** and enter the full executable path. Minarbot starts it under the server account, so review the program before you connect it. Agents reach granted MCP tools through `list_mcp_tools` and `call_mcp_tool`. MCP servers added to a provider's own config (`.mcp.json`, `~/.claude`, Codex `config.toml`) are not managed by Minarbot.

# External access

[[settings.external]] lets outside MCP clients use this Minarbot at `<origin>/mcp`. **Create token** with a name and permissions grouped as Read, Write and Run. Run covers sending messages, running workflows, opening computers, delegating and updating paired machines. The token shows once. Revoke it from its menu.

# Email

[[settings.email]] sets a **Receiving domain** and generates the relay secret. An external relay, such as a Cloudflare Email Worker, posts mail to `/api/email/inbound`. Each agent then has an inbox (see Agents).

# Decision model

[[settings.decisions]] adds a small, fast classifier (`jev-latest`) for yes/no and pick-one choices, so Minarbot can skip unnecessary model calls. It needs a TypeSafe or OpenRouter API key, stored privately in Vault. Switches: **Use the decision model**, **Skip memory learning on small talk**, **Route room requests** and **Choose how to reply**. Use **Check connection** after saving.

# AI connections

Open [[settings.providers]] and choose **Add provider** to add Codex, Claude Code or an ACP engine. Each provider keeps its own sign-in, executable, launch arguments and encrypted environment variables. Codex and Claude Code sign in with a ChatGPT or Claude account. In an agent, choose the **Provider**, then a **Model** and its options.

# Connected apps

Open [[settings.connected-apps]] to set up Composio, choose an app, and sign in to it. Grant access per agent after connecting. Finish sign-in in the browser. Enter keys in Settings. Projects have their own **Connected apps** tab.

# MCP connections

Open [[settings.mcp]] and choose **New connection** to add a remote MCP server. It needs an HTTPS URL (or loopback HTTP) and an optional bearer token, entered separately from the URL. Test and save it, then grant each agent the specific tools, resources and prompts it may use. A project's **MCP** tab adds connections that only that project's conversations use. Local stdio servers need an HTTP bridge first. Agents reach granted MCP tools through `list_mcp_tools` and `call_mcp_tool`. MCP servers added to a provider's own config (`.mcp.json`, `~/.claude`, Codex `config.toml`) are not managed by Minarbot.

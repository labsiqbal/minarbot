# Built-in Integrations, Decision Model, and Webhooks

## Library documentation (Context7)

Agents automatically look up current library and framework documentation through [Context7](https://context7.com) (`https://context7.com/api/v2`) and official upstream docs when a prompt names a package or versioned API. Turn this off per agent in **Edit profile -> Advanced -> Library docs**.

- Queries carry only the library name, topic, and detected manifest stack (such as `Cargo.toml` or `package.json`)—never source code or secrets.
- Lookups respect `Retry-After` and cache Context7 excerpts locally for 24 hours (official fallback excerpts for 1 hour).
- Anonymous lookups work out of the box. For higher rate limits, add a Vault **Secret** named `context7-api-key` for `https://context7.com` with no agents selected.

## Background model and Decision model

Minarbot separates interactive coding sessions from background housekeeping so high-frequency background work never drains your primary CLI subscription:

1. **Background model (`Settings -> Providers -> Background model`):** Routes memory extraction and consolidation, long-conversation compaction, room routing, and goal judging to a dedicated provider—such as a local `vLLM` or `Ollama` server, a Colab GPU endpoint, or `OpenRouter`—using the **OpenAI-Compatible** provider kind.
2. **Decision model (`Settings -> Decision model`):** Optional sub-second classifier (`jev-latest` via TypeSafe or OpenRouter, stored as a private Vault secret) for yes/no and pick-one checks:
   - **Skip memory learning on small talk** before invoking memory extraction.
   - **Route room requests** directly to the best-fitting section member when confident.
   - **Choose how to reply** (prose, table/chart/cards, or an interactive A2UI form).

When either setting is disabled or unreachable, Minarbot automatically falls back to its standard path.

## Private sign-in requests in chat

Ask your agent to sign in. If details are missing, it can use `request_secret` in a direct conversation. Check the agent, machine, site and reason on the card before entering anything. Keep passwords and one-time codes out of regular messages and forms.

- **Use once** gives this task a reference. Each field allows one attempt on the exact site shown. If the site or field doesn’t match, Minarbot refuses to fill it. Unused fields expire after 15 minutes or when the task stops. One-time codes always use this option.
- **Save to Vault** creates an encrypted entry on the machine running the agent and grants that agent access. Choose a public name and confirm **Save and use**. Your agent can suggest saving, but the box starts unchecked. Manage the grant in **Settings > Vault** on that machine.
- **Decline** closes the request without giving the agent any details.

You can answer from the agent's own machine or from another device paired under **My machines** with Agent access. A shared machine with Agent access alone cannot answer. The model receives the result and a reference. Chat history records your choice without the input values.

For an offline workspace command, the card shows the exact command before you approve. The command receives temporary files in its sandbox and Minarbot withholds its output. Only approve commands you trust. A command can copy the files or their contents into the workspace.

## Optional Vault keys

- **`context7-api-key`** (`https://context7.com`, no agents granted): raises Context7 documentation lookup limits.
- **`craft-anything-fal`** (`https://fal.ai`, granted to chosen agents): enables asset generation in Craft Anything.

## Routine webhook templates

Open **Routines -> New from template**, copy the assigned webhook URL from **Webhook settings**, and save the source's signing secret in Minarbot:

| Template | Source setup |
| --- | --- |
| **GitHub issue** | Repository webhook with `application/json`, the **Issues** event, and a shared HMAC secret. |
| **Linear issue** | Issue webhook pointing to the routine URL with Linear's signing secret. |
| **Sentry alert** | Internal integration issue alert action using the integration's client secret. |

External senders require a reachable HTTPS webhook URL—either through your own reverse proxy / Tailscale Funnel forwarding only the `/api/webhooks/...` path, or via the optional **minarbot.com** relay, which forwards signed webhook deliveries without exposing your Minarbot UI or private API routes.

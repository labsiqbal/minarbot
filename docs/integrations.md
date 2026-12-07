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

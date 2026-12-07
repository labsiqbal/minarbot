# How Minarbot uses AI engines

Minarbot contains no AI model. Every agent reply, tool call and file edit comes from an agent engine: a command-line program from OpenAI, Anthropic or Google that you install and sign in to yourself. Minarbot starts that program on your machine, shows its work, and provides the workspace around it.

This page says how each engine is started, what Minarbot does with your sign-in, and what it does not do. If the code and this page disagree, that is a bug; please open an issue.

Minarbot is an independent open source project. It is not affiliated with, endorsed by or supported by OpenAI, Anthropic or Google. Your use of an engine stays under that engine's terms and plan limits, and keeping to them is your responsibility.

## The engines

| Engine | Program Minarbot starts | How they talk |
| --- | --- | --- |
| Codex | `codex app-server` | Codex's app-server protocol, over standard input and output |
| Claude Code | `claude --print` with stream-json input and output | Claude Code's streaming format, over standard input and output |
| Antigravity | `agy acp` | The Agent Client Protocol, over standard input and output |

- Minarbot runs the program found on your `PATH`, or at the binary path you set on the provider. It does not patch, repackage or bundle an engine, and engine updates come from the engine's own updater.
- Minarbot names itself to the engine as `minarbot`. It does not present itself as another editor or client.
- The engine runs its own loop: it calls its model, runs its tools and asks for permission in its own way. Minarbot answers those permission requests from your approval settings and shows the stream.

## Sign-in and credentials

- Sign in through **Settings > Providers**. Minarbot starts `codex login --device-auth` for Codex, `claude auth login` for Claude Code, or `agy acp --login` for Antigravity. Follow the link the program prints. For Claude Code, paste the authorization code into Minarbot. For Antigravity, paste either the code or the full URL you land on. You can also use Antigravity with a Gemini API key by adding `GEMINI_API_KEY` to the provider's environment variables.
- Tokens stay where the engine stores them. To show whether you are signed in, Minarbot checks that the credential file exists for Codex and Claude Code, and asks `agy acp` for its session list for Antigravity. Minarbot does not read, copy, refresh, forward or upload tokens.
- A provider can carry environment variables you add, such as an API key or a base URL. Secret values are encrypted at rest and passed only to that engine's process.
- Minarbot does not call a provider's account, quota or billing endpoints. The token counts it shows are the ones the engine reports in its own output.

## What Minarbot adds to a session

- Instructions: who the agent is in your workspace, with its memory and skills.
- Tools: an MCP server that Minarbot runs on your machine (tasks, files, memory, teammates, connected apps) and code search for project folders. The engine's own tools stay available under your approval settings.

## Background work

Minarbot asks an engine to summarize conversations, write memory notes, choose which agent handles a request, and check goals. It runs these requests in separate sessions with tools turned off.

For an Antigravity agent, this work goes to an enabled and installed Codex or Claude Code provider: the first one in Settings that is signed in, or the first one when none shows a sign-in. It uses that provider's default model. If neither is available, Minarbot skips the background request and the agent can still answer.

## Work that starts without you

Routines, workflows and webhooks start agent turns on a schedule or from an event, and agents hand tasks to each other. Each of those turns is an ordinary engine session, started the same way as one you type. Whether your plan covers unattended use is set by the engine's terms; for heavy unattended work, a provider that uses an API key is the safer choice.

## When you invite people

Minarbot has no public signup. If you invite someone and let them work with your agents, their requests run on your engine sign-in. Subscription plans are usually for one person, so check your plan first, or have invited people use agents on their own sign-in.

## Spend limits from a hub

When a hosted hub sets a spend ceiling for a turn, Minarbot points Codex or Claude Code at a meter on the same machine, through the engine's own base URL setting. The meter accepts connections from that machine only, forwards each request to the engine's normal endpoint, and refuses further requests once the ceiling is reached. It is off unless a hub sets a ceiling. Antigravity turns are refused under a ceiling instead of being metered.

## Images and transcription

Two optional features call a model API directly: image generation and audio transcription. They use an OpenAI-compatible endpoint and API key that you configure, send only the image prompt or the audio file, and do nothing until you configure them. They never use an engine's sign-in.

## What Minarbot does not do

- Use an engine's sign-in tokens outside that engine's program.
- Send agent work to a provider's model API in place of the engine.
- Modify an engine, or tell it that it is talking to a different client.
- Read your quota or usage from a provider's private endpoints.
- Resell or pool engine access.

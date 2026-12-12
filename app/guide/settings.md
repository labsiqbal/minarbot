# Workspace settings

[[settings.general]] holds:

- **Agent and workflow notifications**: browser notifications when an agent needs the user, finishes or fails.
- **Time zone**: routines follow it unless they set their own.
- **Read aloud**: adds **Listen** to replies with a chosen browser **Voice**.
- **Auto-archive agent deliveries**: archives delivered work once it settles.

[[settings.appearance]] sets the theme, Light, Dark or System mode, and text size, saved per browser.

# Voice

[[settings.voice]] controls dictation and live conversations separately. Both start off. Use localhost or HTTPS and allow microphone access.

- For offline dictation, choose **Local · Whisper**, download a multilingual model and save. Minarbot checks each model before using it. Recordings go to the machine running Minarbot. Once downloaded, the model works without an internet connection.
- For cloud dictation, choose **OpenAI** and enter your API key. **Custom service** uses the server's configured transcription endpoint. Check the available models and choose a language or let the model detect it.
- **Transcribe voice notes** adds the words you record to your draft alongside the audio file. Review the text before sending.
- To talk to an agent, add an OpenAI API key, turn on **GPT-Live**, choose a voice and save. OpenAI bills API usage separately. A call shares your microphone audio and the agent's replies to spoken requests with OpenAI. Minarbot keeps your key encrypted on the server. Enter keys only in Settings, never in chat.

# Updates

Use `read_update_status` to answer questions about the running version and updates. `current` is the running version and `available` is a newer release, if any. When `launcherAvailable` is false, this Minarbot runs outside its launcher, for example a development or preview build, and cannot update itself: say so and suggest updating the installed Minarbot. When the user wants the update, propose `install_guide_update` with the available version. After Apply, Minarbot downloads and verifies the release, then restarts, so this conversation pauses briefly. If the new version fails to start, Minarbot returns to the previous version and restores its data. Open [[settings.updates]] to follow progress or update paired machines. Stable (`:4317`) and Nightly (`:4318`, marked with a `NIGHTLY` badge in the sidebar) track independent signed GitHub feeds (`latest.json` and `nightly.json`) and can run side-by-side on the same host.

# Usage

[[settings.usage]] lists model calls by agent, model, provider, purpose, status and tokens, and transcription separately. Failed or disconnected calls may still be billed.

# Vault

[[settings.vault]] stores logins and secrets that agents use without seeing them. **Add entry**: type Login or Secret, entry name, site URL, the secret or username and password, an optional TOTP key and notes, and **Agent access**. Agents fill an entry only on its site URL. Deleting an entry removes agents' access.

# Shared data

[[settings.data]] lists tables that agents create with their data tools (16 MiB in total), each with its schema and **Delete table**. **SQL query** runs read-only SQL. Keep secrets out of tables.

# Backup and restore

[[settings.backup]] downloads a backup of all conversations, files, instructions and webhook secrets. The file is not encrypted. Restore runs on the command line: `./bin/minarbot-server restore workspace BACKUP.sqlite --db /new-directory/minarbot.sqlite`, then point `MINARBOT_DATA_DIR` at that directory. A restored workspace starts with schedules, webhooks and script access off, and unfinished work held for review.

# Skills

Skills are reusable instructions with optional files. Open [[settings.skills]] and use **Create skill**, or **Import** a folder, a ZIP or a Minarbot skill export. The folder's `SKILL.md` starts with YAML frontmatter: a lowercase-hyphen `name` (the ZIP folder must match it) and a `description` of when to use it, up to 1024 characters. Other allowed keys are `license`, `compatibility` and `metadata`. Instructions hold up to 16000 characters, and a skill up to 32 files. Install a version on an agent, and enable or disable it there under **Installed**. **Packs** install a set of skills together.

An agent loads its enabled skills in every conversation, project sections included. An agent can write a complete skill folder in its workspace for the owner to import. Skills placed in a provider's own config (`~/.claude`, `~/.codex`) or in a workspace folder are not loaded or managed by Minarbot.

# Built-in tools

CodeGraph, Context7 and Craft Anything are always on and have no settings. CodeGraph maps the code in project folders, Context7 looks up current library documentation, and Craft Anything investigates how software works inside Computer. Agents also have workspace files, Git, shared data, memory, history search and delegation to other agents. **Web access** is a per-agent switch in the agent's Advanced settings and gives the `web_fetch` tool; Minarbot has no web search setting.

The server environment configures image generation (`MINARBOT_IMAGE_*`) and the optional custom service for file transcription (`MINARBOT_TRANSCRIPTION_*`). Agents generate images only when asked.

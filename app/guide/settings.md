# Workspace settings

Use [[settings.general]] for notifications and web search. Use [[settings.appearance]] for theme and text size. Open [[settings.machines]] to pair a machine and check its connection. Open [[settings.backup]] to create a backup or review restore options.

Use [[settings.devices]] for remote browser pairing and [[settings.computer]] for Computer setup.

# Updates

Use `read_update_status` to answer questions about the running version and updates. `current` is the running version and `available` is a newer release, if any. When `launcherAvailable` is false, this Minarbot runs outside its launcher, for example a development or preview build, and cannot update itself: say so and suggest updating the installed Minarbot. When the user wants the update, propose `install_guide_update` with the available version. After Apply, Minarbot downloads and verifies the release, then restarts, so this conversation pauses briefly. If the new version fails to start, Minarbot returns to the previous version and restores its data. Open [[settings.updates]] to follow progress or update paired machines.

# Skills

Skills are reusable instructions with optional files. Open [[settings.skills]] and use **Create skill**, or **Import** a folder, a ZIP or a Minarbot skill export. The folder's `SKILL.md` starts with YAML frontmatter: a lowercase-hyphen `name` (the ZIP folder must match it) and a `description` of when to use it, up to 1024 characters. Other allowed keys are `license`, `compatibility` and `metadata`. Instructions hold up to 16000 characters, and a skill up to 32 files. Install a version on an agent, and enable or disable it there under **Installed**. **Packs** install a set of skills together.

An agent loads its enabled skills in every conversation, project sections included. An agent can write a complete skill folder in its workspace for the owner to import. Skills placed in a provider's own config (`~/.claude`, `~/.codex`) or in a workspace folder are not loaded or managed by Minarbot.

# Built-in tools

CodeGraph, Context7 and Craft Anything are always on and have no settings. CodeGraph maps the code in project folders, Context7 looks up current library documentation, and Craft Anything investigates how software works inside Computer. Web access is a per-agent switch in the agent's **Advanced** settings. Set up Computer in [[settings.computer]].

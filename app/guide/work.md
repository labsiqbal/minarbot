# Routines

Open [[routines]] and choose **New routine**, or **New from template** (Linear issue, Sentry alert, GitHub issue or Schedule). Select the owner agent, which cannot change later, enter the task, and choose a trigger:

- **Schedule**: once, every day, weekdays, weekly, every N hours or minutes, or custom cron. It uses the General time zone unless the routine sets its own.
- **Manual**: on demand with **Run now**.
- **Webhook**: signed requests. Templates need the source's signing secret. A generic webhook uses **Create URL and secret**, with an event name and payload filters. **Received events** shows what ran or was ignored.
- **Local script**: scripts with a server token run it when **Allow script access** is on.

An optional **Project** gives runs its folders and access. **Report to** picks the owner's direct chat, the run's own conversation, or a project section. A routine's **Flow** tab chains one agent's result to another agent. **Download agent calendar** exports an `.ics` file. `/loop` in a conversation also creates a routine.

# Workflows

Open [[workflows]] and create a workflow from a **Starting agent**. Add steps (up to 64) and connect them:

- Agent and Model steps do the work. A Parallel step runs 2-8 branches.
- A Condition step matches text or asks a model.
- Approval steps wait for the user, and Wait for event steps wait for a signed event.
- Output sends the result to the workflow inbox or a project section.

**Step limit** stops loops. The draft autosaves. Use **Import graph** or **Export graph** for JSON.

A saved workflow runs with **Workflow input**. The run graph has **Retry failed step**, **Approve step** or **Reject step**, and **Cancel workflow**. A workflow can also have a schedule, a webhook (events during an active run are skipped) and saved versions to restore. **Results inbox** collects outputs.

# Automation calendar

[[calendar]] shows routines and scheduled workflows by month, week or day, with filters. **Add automation** creates a routine or a workflow schedule. Drag an occurrence to move it or its series. An event opens to pause, run now, edit or inspect the run. **Download routines** exports `.ics`.

# Projects

Open the **Projects** sidebar tab and choose **New project**. Add folders: **Create a new folder** makes one under the projects root, named after the project; **Use an existing folder** takes an absolute path. The first folder is the default for sections. Add agents as members with **Read and write** access to edit files in the project folders, or **Read only**.

A project starts with a **general** section. A section is a group chat with every member; add more with **New section**. Section settings hold its name, purpose, members and a **Lead** who replies when everyone stays quiet. The composer's member picker addresses one member or **Everyone**. **New conversation** starts a side conversation with one member, optionally in one folder. An agent works in several sections and conversations side by side, one reply at a time in each; **Parallel chats** in its profile sets a limit. Replies side by side in one folder share its files, so the last save of a file wins; give them separate worktrees when they change the same files. Agents in a project save files in its folders, and the Overview shows each folder's source control.

Open **Memory** to share a decision, constraint, finding, result or status with the project. Pin a note when everyone needs it on each turn. Other sections receive updates when an agent next works there. Conversation history stays in the section or side conversation where it was written.

**Calendar** lists the project's automations. **Connected apps** manages the accounts available to the project. **MCP** lists its tool connections. Use **Environment** for secrets and review the separate Computer setting before sharing variables with desktop apps.

## Development

Open **Development** in the project. Turn on **Project sandbox** to give each member a private engine home and limit file access to its workspace and installed tools. Host shell stays off for these tasks. A member keeps its usual profile in other projects and private chats.

### GitHub

1. Create a fine-grained token for this repository alone. For a reviewer, grant read access to Contents and Pull requests. Allow writes to both for a contributor. Reading checks also needs access to check runs.
2. Save the token as `GITHUB_TOKEN` in **Environment**. Leave **Expose environment to the agent computer** off for GitHub. The server handles the credential. Removing or replacing it turns access off.
3. In **Development**, enter the repository as `owner/repository`, the base branch and the branch prefixes members may push to. Separate prefixes with commas and end each one with a slash. For example, `feature/, fix/` allows `fix/login`. The base branch must be outside those prefixes.
4. Turn on **GitHub access** and save. This also turns on the project sandbox. Access follows each member's role: **Can edit** pushes work branches and opens draft pull requests, **Read only** reads. Lower it for one member under **Member access**.

Members of a project with a repository develop in their Computer, which then has Git, a shell and build tools. It needs Computer set up with a container runtime, and turns on by itself unless the owner turned Computer off for that agent. The GitHub connection rejects pushes to branches without an allowed prefix, tags and deletions.

Ask the contributor to push a branch, open a draft with the exact commit SHA, and share the number and SHA in project memory. Ask the reviewer to check that SHA and record findings there. The project tools leave merge and publication to the owner.

The project menu has Edit project and Archive project. Archiving makes sections and conversations read-only, and **Restore project** reverses it.

Vulp can propose a project, a member or a section with `create_project`, `add_project_member`, `add_project_section`, or group them into one Apply card with `propose_batch_changes`. Pick members with `list_guide_agents`; find project IDs and revisions with `list_projects` and `read_project`. The card lists each member's access, and Apply confirms it.

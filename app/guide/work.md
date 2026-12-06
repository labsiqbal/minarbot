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

Workflows that used a removed chat app still open in the editor. Remove the old trigger or choose a new output destination to run the workflow again. Minarbot turns off affected schedules and keeps the results of unfinished runs, which it marks as failed. Save the workflow before turning its schedule back on. Routines that used a removed chat app webhook are disabled until you configure a trigger and enable them.

A saved workflow runs with **Workflow input**. The run graph has **Retry failed step**, **Approve step** or **Reject step**, and **Cancel workflow**. A workflow can also have a schedule, a webhook (events during an active run are skipped) and saved versions to restore. **Results inbox** collects outputs.

# Automation calendar

[[calendar]] shows routines and scheduled workflows by month, week or day, with filters. **Add automation** creates a routine or a workflow schedule. Drag an occurrence to move it or its series. An event opens to pause, run now, edit or inspect the run. **Download routines** exports `.ics`.

# Projects

Open the **Projects** sidebar tab and choose **New project**. Add folders: **Create a new folder** makes one under the projects root, named after the project; **Use an existing folder** takes an absolute path. The first folder is the default for sections. Add agents as members with **Read and write** access to edit files in the project folders, or **Read only**.

A project starts with a **general** section. A section is a group chat with every member; add more with **New section**. Section settings hold its name, purpose, members and a **Lead** who replies when everyone stays quiet. The composer's member picker addresses one member or **Everyone**. **New conversation** starts a side conversation with one member, optionally in one folder. Agents in a project save files in its folders, and the Overview shows each folder's source control.

Project tabs:

- **Calendar**: the project's automations.
- **Connected apps**: app accounts the project uses, with **Allow global apps** and **Allow all members**.
- **Environment**: secret variables used in project runs, optionally exposed to the agent computer.
- **MCP**: MCP connections only this project uses.

The project menu has Edit project and Archive project. Archiving makes sections and conversations read-only, and **Restore project** reverses it.

Guide can propose a project, a member or a section with `create_project`, `add_project_member` and `add_project_section`. Pick members with `list_guide_agents`; find project IDs and revisions with `list_projects` and `read_project`. The card lists each member's access, and Apply confirms it.

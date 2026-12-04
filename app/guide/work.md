# Routines

Open [[routines]] and choose **New routine**. Select an owner agent, enter the task, and choose a trigger. Use a schedule for time-based runs, Manual for on-demand runs, or Webhook for signed requests. Choose where the report should appear. Open a saved routine to edit it or see its runs.

# Workflows

Open [[workflows]] to create a workflow. Pick an owner agent, add and connect steps, and save. Open a saved workflow to run it and inspect the result.

# Projects

Open the **Projects** sidebar tab and choose **New project**. Add folders: **Create a new folder** makes one under the projects root, named after the project; **Use an existing folder** takes an absolute path. Add agents as members with **Read and write** access to edit files in the project folders, or **Read only**.

A project starts with a **general** section. A section is a group chat with every member; add more with **New section**. **New conversation** starts a side conversation with one member, optionally in one folder. Agents in a project save files in its folders. Project tabs: **Calendar** for the project's automations, **Connected apps** for app accounts the project uses, **Environment** for secret variables used in project runs, and **MCP** for MCP connections only this project uses.

Guide can propose a project, a member or a section with `create_project`, `add_project_member` and `add_project_section`. Pick members with `list_guide_agents`; find project IDs and revisions with `list_projects` and `read_project`. The card lists each member's access, and Apply confirms it.

# Dev Computer

A Dev Computer is an agent's Computer with a shell, development tools and
storage that stays. The agent clones repositories into it, builds and tests
there, and pushes work branches, without access to the machine Minarbot runs
on. It is off by default; the ordinary Computer does not change.

## Set up

1. Turn on **Computer**, then **Dev Computer**, in the agent's profile. It
   needs rootless Podman or Docker. Minarbot builds the image on this machine
   the first time and after an update, which takes several minutes and several
   GB of disk.
2. Give contributors **Can edit** in the project. Choose **Read only** for
   reviewers. A Dev Computer has its own files. Clone the repository there
   before asking the agent to work on a branch.
3. Set up the Git host below. Keep branch protection on the host as well.

### GitHub

1. Create one fine-grained token for the intended repository. Give it the
   minimum access needed for Contents, Pull requests and any check runs the
   team needs to read. Store it in the project's **Environment** as
   `GITHUB_TOKEN` or `GH_TOKEN`. Use only one name. Leave **Expose environment
   to the agent computer** off for GitHub.
2. Open **Development** on the project's machine. Enter `owner/repository`,
   the base branch and the branch prefixes for work. For example, with base
   `main` and prefixes `feature/, fix/`, a contributor can push `fix/login`.
3. Turn on **GitHub access** and choose **Read** or **Push and open drafts**
   for each agent that needs access. Leave other members off. Save to enable
   the project sandbox. Removing or replacing the token turns access off.

Only editors with a push grant can push a work branch or open a draft for
its exact commit. The broker refuses pushes to other repositories or branches,
tags and deletions. Public repositories can still be read anonymously.

### GitLab

For GitLab.com, add a project-scoped `GITLAB_TOKEN` and turn on **Expose
environment to the agent computer**. Review other environment variables before
sharing them with desktop apps. Only project editors can push. Set branch
permissions on GitLab. The GitHub settings apply only to GitHub.

## What keeps it separate

Everything that runs in the Computer counts as hostile, a repository's
dependencies included.

- **No root.** Programs run under the owner's user ID without capabilities,
  `no-new-privileges` and on a read-only system. This holds on rootful Docker
  too, where root in a container would be root on the host. Tools install into
  the agent's home: `rustup`, `cargo`, `npm -g`, `pipx`, `micromamba`.
- **No host folders.** Only the agent's own storage is mounted: no project
  folder, home, Minarbot data, Docker socket or other agent's storage.
- **No direct network.** Traffic goes through the filtering proxy, which allows
  public addresses on ports 80 and 443 and refuses private and loopback ones.
- **Git tokens stay outside.** Git inside the Computer talks to Minarbot, which
  adds the token on the way to the Git host. Each request is checked: the
  agent needs a running task in the project whose token it is. Minarbot
  reserves these Git variables for the broker and keeps them out of the
  agent's engine and desktop environment, including for Read only members.
- **One project at a time.** The Computer restarts when the agent moves to
  another project. Each project keeps a separate home, display socket and
  browser profile for this agent. Switching back restores the repositories
  and installed tools. While a task still uses the Computer, another project
  needs to wait or use a different agent.
- **No secrets.** Environment values, the Vault and the shared browser profile
  are not available in it.

## Limits

One Dev Computer gets a share of the host: 4 to 8 GiB of memory and at least
two processors, by `MINARBOT_AGENT_DESKTOP_MAX`. Set
`MINARBOT_DEV_COMPUTER_MEMORY_MB` and `MINARBOT_DEV_COMPUTER_CPUS` to choose
them. Commands do not start when less than 5 GiB of disk is free. The profile
shows the total storage size. Deleting storage clears this agent's Dev
Computer files across all projects, including work that hasn't been pushed.

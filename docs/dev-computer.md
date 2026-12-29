# Developing in Computer

An agent has one Computer, and its task decides the mode. In a project with a
repository it is a place to develop: a shell, build tools and storage that
stays. The agent clones the repository there, builds and tests, and pushes work
branches, without access to the machine Minarbot runs on. In any other work it
is the ordinary desktop, with the Vault and the shared browser profile.

## Set up

1. Set up **Computer** on the device with rootless Podman or Docker. Minarbot
   builds the image with development tools on this machine the first time a
   project needs it and after an update, which takes several minutes and
   several GB of disk. Without a container runtime agents keep the ordinary
   mode.
2. Enter the repository in the project's **Development**. Members then have a
   Computer that develops in this project. Turning **Computer** off in an
   agent's profile keeps it off everywhere.
3. Give contributors **Can edit** in the project. Choose **Read only** for
   reviewers.
4. Set up the Git host below. Keep branch protection on the host as well.

### GitHub

1. Create one fine-grained token for the intended repository. Give it the
   minimum access needed for Contents, Pull requests and any check runs the
   team needs to read. Store it in the project's **Environment** as
   `GITHUB_TOKEN` or `GH_TOKEN`. Use only one name. Leave **Expose environment
   to the agent computer** off for GitHub.
2. In **Development**, set the base branch and the branch prefixes for work.
   For example, with base `main` and prefixes `feature/, fix/`, a contributor
   can push `fix/login`.
3. Turn on **GitHub access** and save, which also enables the project sandbox.
   Access follows the role: **Can edit** pushes work branches and opens
   drafts, **Read only** reads. Under **Member access** you can allow one
   member less. That limit stays if the member leaves and joins again.
   Removing or replacing the token turns access off for the project.

The broker refuses pushes to other repositories or branches, tags and
deletions, and a draft must match the exact commit. Public repositories can
still be read anonymously.

An update from a version that granted access member by member keeps those
grants: a member without access stays without it until you change it.

### GitLab

For GitLab.com, add a project-scoped `GITLAB_TOKEN` and turn on **Expose
environment to the agent computer**. Members then develop in their Computer. Review other environment variables before
sharing them with desktop apps. Only project editors can push. Set branch
permissions on GitLab. The GitHub settings apply only to GitHub.

## What keeps it separate

Everything that runs in the Computer while developing counts as hostile, a
repository's dependencies included.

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
- **One kind of work at a time.** The Computer restarts when the agent moves
  to another project, or between a project and other work. Each project keeps a
  separate home, display socket and browser profile for this agent. Switching
  back restores the repositories and installed tools. While a task still uses
  the Computer, or it waits for the owner, other work needs to wait or use a
  different agent.
- **No secrets.** Environment values, the Vault and the shared browser profile
  are not available while developing.

## Limits

A Computer gets a share of the host while developing: 4 to 8 GiB of memory
and at least two processors, by `MINARBOT_AGENT_DESKTOP_MAX`. Set
`MINARBOT_DEV_COMPUTER_MEMORY_MB` and `MINARBOT_DEV_COMPUTER_CPUS` to choose
them. Commands do not start when less than 5 GiB of disk is free. The profile
shows the size of **Computer storage**. Deleting it clears what this agent
kept from all projects, including work that hasn't been pushed.

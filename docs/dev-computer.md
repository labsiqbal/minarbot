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
2. In the project's **Environment**, add `GITHUB_TOKEN` (or `GH_TOKEN`,
   `GITLAB_TOKEN`) and turn on **Expose environment to the agent computer**.
   Use a fine-grained token that covers only the project's repositories.
3. Give the agent **Can edit** in the project. Read only members can fetch and
   cannot push.
4. Protect `main` on the Git host, for example with a
   [GitHub ruleset](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/about-rulesets).
   Minarbot does not limit which branches a push may change.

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

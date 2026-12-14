# Backups

A backup is one file that restores to a working Minarbot on another computer:
its conversations, settings and agent folders, and the keys that open the
secrets it keeps, sealed under a passphrase the owner chooses when taking it.
Settings > Backup & restore takes one; `minarbot-server restore workspace`
restores it into an empty folder.

## What a backup holds

- The database: conversations, files, instructions, routines, workflows,
  results, settings and every stored secret in its encrypted form.
- The agent folders Minarbot manages (`agent-workspaces/` in the data folder),
  with their checkpoints, which live in each folder's own Git data.
- The keys that open the stored secrets, sealed under the passphrase.

It leaves out, and the backup screen lists:

- the engines' own folders (`<database>.harness-homes`) with their sign-ins:
  sign the engines in again after a restore;
- folders outside the data folder that agents were given;
- swarm working copies;
- push notification credentials and settings from the server's environment;
- downloaded memory and voice models, which download again.

The screen shows the size of the database and the agent folders before a backup
starts. Items in the agent folders that are not files, folders or links
(sockets, pipes, devices) and names that are not UTF-8 are skipped, and the
screen counts them.

## The keys

| Key | Where it lives | What it opens |
| --- | --- | --- |
| `.provider-key` | file beside the database | provider keys, the voice service key |
| `.composio-key` | file beside the database | the connected apps key |
| `.peer-key` | file beside the database | paired machines' tokens |
| `.mcp-key` | file beside the database | MCP connection tokens |
| `.routine-webhook-key` | file beside the database | routine webhook signing secrets |
| `.agent-mail-key` | file beside the database | agent email: receiving secret, messages, drafts |
| `.project-env-key` | file beside the database | project environment secrets |
| Vault key (`vault-aead/<id>`) | system keyring, or the data folder's keyring store | Vault entries, the decision model key among them |
| hub link keys | system keyring, or the data folder's keyring store | the hub link's identity |

The data folder's keyring store (`.local-keyring.key` and `local-keyring.json`)
holds keyring entries on computers without a system keyring. Every computer
reads it when its system keyring has no such entry.

A backup reads every key that is present, wherever it lives, and seals them
together. A restore writes the file keys beside the restored database and the
keyring keys into the restored folder's keyring store, so they work on a
computer with or without a system keyring.

No store makes a new key while secrets sealed with the old one exist. A missing
key file is reported with its name, and the backup screen offers to clear the
secrets it opened so they can be entered again.

## Layout

A backup is a tar archive (GNU headers) written and read as a stream. Its
entries come in this order:

1. `minarbot-backup.json`, the manifest:
   `{"format": "minarbot-workspace", "version": 2, "created": "<UTC time>",
   "dataFolder": "<path>", "keys": "sealed", "leavesOut": [...]}`.
2. `keys.json`, the sealed keys (below).
3. `database.sqlite`, the database snapshot. Its `minarbot_backup` table
   records the format, version 2 and the time.
4. `agent-workspaces/...`: folders, files and symbolic links. A link is
   stored as a link and never followed, so nothing outside the data folder is
   read. Modes and modification times are stored, owners and groups are
   not. A restore keeps the owner's permission bits (files at least `0600`,
   folders `0700`) and gives files the time of the restore.
5. `minarbot-backup-end.json`, the trailer: `{"entries": N, "sha256": "<hex>"}`.
   The SHA-256 runs over every earlier entry in order: its name, a zero byte,
   its kind (`f`, `d` or `l`), its size and link-target length as big-endian
   64-bit numbers, its link target, then its content.

A reader ignores manifest fields it does not know. A later format adds
entries after the agent folders and raises `version` when an older Minarbot
could not restore it correctly.

## Cryptography

`keys.json` holds:

```json
{"kdf": "argon2id", "version": 19, "memoryKib": 65536, "passes": 3, "lanes": 1,
 "salt": "<16 bytes, base64>", "cipher": "aes-256-gcm",
 "nonce": "<12 bytes, base64>", "sealed": "<ciphertext and tag, base64>"}
```

Argon2id (RFC 9106, version 0x13) derives a 32-byte key from the passphrase
and a random salt with 64 MiB of memory, 3 passes and 1 lane. AES-256-GCM seals
the key bundle under a random nonce, with the manifest's bytes as associated
data, so a key section only opens inside the backup it was made for. A restore
refuses parameters above 1 GiB of memory or 16 passes or lanes. A passphrase
has 8 to 1024 characters.

The sealed bundle is JSON:
`{"files": {"<suffix>": "<32 bytes, base64>"}, "vault": {"name", "value"} | null,
"hub": {"installation", "entries": {...}} | null}`.

When the keys do not open, the restore reads the rest of the file and checks
the trailer: a whole, unchanged file means a wrong passphrase; otherwise the
file is reported as damaged.

Keys and the passphrase never reach a log, an error message, process
arguments or a temporary file outside the backup's own staging folder. The
command line reads the passphrase from its standard input, with echo off at a
terminal.

## Taking a backup

`POST /api/backup` with `{"id", "confirmed": true, "passphrase"}` copies the
database with `VACUUM INTO` on a read connection of its own, so the server
keeps reading and writing during the copy, into a staging folder inside the
data folder (`.minarbot-backup-<id>`), and seals the keys. It answers with a
single-use link, `GET /api/backup/file/<token>`, which streams the backup; the
browser saves it straight to disk. A link not fetched within ten minutes is
dropped with its staging folder. One backup runs at a time.

The database copy is one committed moment. The agent folders are read after
it, each file as it is when read: a file that shrinks while it is read fails
the backup ("changed while the backup was taken"), and one that grows is
stored at the size it had when its read began. A backup taken while agents
are working can hold folder changes a little newer than the database.

## Restoring

```sh
minarbot-server restore workspace minarbot-backup.tar --db /new-folder/minarbot.sqlite
minarbot-server restore workspace minarbot-backup.tar --db /new-folder/minarbot.sqlite --without-passphrase
```

The target folder must exist and hold no Minarbot database, keys or agent
folders. The restore stages everything in `.minarbot-restore-<id>` inside it,
checks the trailer, installs the keys, then moves the keys, the agent folders
and last the database into place. Paths stored under the backup's data folder
(checkpoints, provider homes) move to the new folder. Engine sessions are
forgotten, because the engines' folders are not in the backup. Schedules,
webhooks, scripts and MCP connections are turned off, and unfinished work is
held for review, as before.

Without the passphrase, every secret whose key did not come along is cleared
and listed for re-entry, both in the command's output (`reenter`) and on the
backup screen until the owner dismisses the list:

- provider keys: empty and shown as not set; using the provider asks for the
  key again;
- the voice service key: removed;
- the connected apps key: removed;
- paired machines: removed, to pair again;
- MCP connections: the token is marked cleared and the connection turned off;
  using it asks for the token again;
- routine webhook signing secrets: removed, so deliveries are refused until a
  new secret is set;
- agent email: the receiving secret is removed, and stored messages and
  drafts, which cannot be read, are deleted;
- project environment secrets: removed;
- Vault: its entries, the decision model key among them, are removed and Vault
  makes a new key on its next save;
- the hub link: removed, to link again.

## Versions

- Version 1 is the bare SQLite file earlier releases downloaded. It still
  restores and then behaves as a restore without the passphrase.
- Version 2 is the archive above.
- A backup from a newer Minarbot is refused: "This backup was made by a newer
  Minarbot (backup format N). Update Minarbot, then restore it."
- An earlier Minarbot given a version 2 backup refuses it, because it opens
  the file as a database: "file is not a database".
- The launcher's update snapshot is a different file and keeps format
  version 1.

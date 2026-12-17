# Infrastructure setup

Vulp can help set up machines, a VPS, remote access, and Computer. Every setting change creates a review card. Select **Apply** only after checking its target and settings.

## Machines

A paired machine is another Minarbot whose agents appear in this sidebar. Both machines need HTTPS addresses they can reach, listed in their `MINARBOT_ALLOWED_ORIGINS`.

Ask for the new machine's name and exact HTTPS origin. Use `add_guide_machine` to propose setup. After Apply, the card gives the user a private install command to run on the new machine and checks for pairing and health. Use `list_guide_machines` to check the same origin later.

In [[settings.machines]], **Add machine** offers:

- **Add over SSH**: enter `user@host` or an SSH alias, verify the host fingerprint, then **Trust and install**.
- **Install Minarbot**: a single-use install command. It needs curl, Python 3 and OpenSSL 3.
- **Pair machine**: the other machine's address and its 12-character pairing code, made with **Show pairing code** there.

A machine shows Online, Stale, Offline, Unauthorized, Version mismatch or Pairing incomplete. Its detail shows address, version, agents and provider accounts, with **New agent** on that machine and **Unpair machine**. Per-machine switches: **Incoming messages**, **Remote updates**, **Agent setup** and **Agent access**. "This device" shows its name and system resources.

When a pairing fails, the error names the reason. A wrong, expired or used code needs a new code. An older Minarbot on the other machine needs an update there first.

## VPS over SSH

Use a fresh Linux user with user systemd and an HTTPS proxy to the Minarbot port. Prefer SSH key login: use `install_guide_vps` with `destination` (an SSH alias or `user@host`). If the result asks to confirm a host fingerprint, show it to the user, then propose again with `fingerprint`.

Without key login, use the Vault fallback. In [[settings.vault]], add a **Secret** with the SSH password and `https://<ssh-host>` as the site URL, and grant Vulp access. Ask for the Vault entry name, SSH host and user, VPS HTTPS origin, and the host's Ed25519 public key (type and base64 value) from the VPS console.

Apply runs the signed installer, pairs the VPS, and checks health. If setup fails, follow the card's recovery steps. Check the VPS and [[settings.machines]] before retrying.

## Remote access and devices

Use `inspect_guide_remote_access` to check Tailscale sign-in, MagicDNS, and HTTPS Serve. Use `configure_guide_remote_access` with the detected tailnet-only HTTPS origin. After Apply, restart Minarbot and check reachability again.

[[settings.devices]] pairs a phone or another browser. **Pair a device** shows a QR code and a code valid for 2 minutes. The other device joins the same tailnet, opens the QR link (`/pair`), and enters the code and a device name. In the Android app, **Scan QR code** on the connect screen reads the same QR code. **Remote sign-in required** makes every remote browser pair first. **Paired devices** lists them with **Revoke**. Other Minarbot machines pair separately and keep working while sign-in is required.

For users without Tailscale or a custom HTTPS reverse proxy, an optional **minarbot.com** relay can bridge mobile pairing, push notifications, and signed webhook deliveries without opening inbound ports, while keeping direct LAN and Tailscale access completely free without an account.

## Host prerequisites

Use `read_host_prerequisites` to check whether this host has a supported browser (Chrome or Chromium), `bubblewrap` for Linux sandboxing, `pdftotext` (Poppler) for PDF text extraction, and Computer desktop programs. On macOS, HTML preview, PDF text extraction, CodeGraph, and workspace shell commands run inside macOS Seatbelt (`sandbox-exec`), while Sandboxed agents and Computer require Linux with `bubblewrap`. Before dispatching work that relies on browser verification, HTML preview, PDF extraction, or a sandboxed agent, check prerequisites first and offer `repair_host_prerequisite` when a needed piece is missing or limited (such as snap-only Chromium on Ubuntu/WSL or missing Poppler on macOS).

`repair_host_prerequisite` creates one Apply card showing the exact package and server-chosen install command. When the install needs a sudo password (`sudoNeedsPassword: true`), ask the owner privately through `request_secret` (never in chat and never saved to Vault) and pass the returned `secretRef`. After Apply, the prerequisite check runs again and reports the real result.

## Browser panel

The Browser panel beside a chat shows web pages from a headless Chrome on the Minarbot host. Agents with **Web access** use it for pages that need no sign-in, such as checking a design, testing a web app from their `dev_server` or a quick look. Each agent gets its own tab with a fresh profile, which the user can watch and click in. It reaches public sites and the agent's own `dev_server` ports, not other local services, and closes after 10 minutes without use. Pages that need a sign-in, the Vault or private details belong in Computer; an agent with Computer chooses the browser for each action.

## Computer

Computer gives an agent a Linux desktop with a browser, which the user can watch and take over. It runs on Linux only. Setup reports missing programs, such as bubblewrap, TigerVNC, the Xfce desktop, xdotool, scrot and Chrome or Chromium. Turn it on per agent with the **Computer** switch in the agent's Advanced settings.

Use `read_guide_computer_setup` to check readiness and `setup_guide_computer` to propose setup. After Apply, open [[settings.computer]] to follow progress. If setup stops, explain the missing programs or permissions reported there.

Agents fill passwords only from Vault entries they are granted, and only on the entry's site. An agent can ask the user for a new secret through a secure form.

## Command line

`minarbot-server script` sends messages, runs routines and workflows, answers questions and approves steps with a script token. Routines with a **Local script** trigger use it. `minarbot-server restore` restores a backup, and `minarbot-server skills` lists or exports skills.

# Minarbot Desktop

Minarbot Desktop keeps its saved servers, active server and window bounds in `settings.json` under `com.minarbot.desktop.tauri` on **Stable** (and isolated under `com.minarbot.desktop.nightly` with Midnight Moonlight icon, `Minarbot Nightly` window title, and Linux `StartupWMClass=minarbot-nightly` when built with `MINARBOT_CHANNEL=nightly`). When the Stable settings file does not exist yet, it copies them once from an earlier Minarbot Desktop profile, `minarbot-desktop/settings.json` in the config directory on Linux and the data directory elsewhere, and never writes to that profile. Bounds under 640 x 480 are dropped.

Tauri keeps the connect form and server content in distinct webviews. The bundled form can submit a server address. The server webview uses browser permissions and native menu actions, and has zero Tauri capabilities. There is no registered OS handler for `minarbot-connect:`.

On Linux and macOS, the desktop verifies the embedded runtime and starts the normal Minarbot launcher on loopback. **Stable** uses port `4317`, `~/.local/share/minarbot`, and `~/.config/minarbot/launcher.json` like `install.sh`; **Nightly** (`MINARBOT_CHANNEL=nightly`) uses port `4318`, `~/.local/share/minarbot-nightly`, and `~/.config/minarbot-nightly/launcher.json` alongside `MINARBOT_CHANNEL=nightly` server branding. An existing healthy install remains owned by its original launcher. A launcher the desktop starts stops when the desktop quits. Windows uses `install.ps1 -NoOpen` with the bundled Linux archive. Each Tauri executable pins the SHA-256 of its bundled runtime.

## Install on Linux

On Debian, Ubuntu or Linux Mint on x86_64, download the `.deb` for Stable or Nightly and run `sudo apt install ./<filename>.deb`. Apt installs the system WebKitGTK and media dependencies. The packages are named `minarbot` and `minarbot-nightly`, so you can install both. On other distributions, download the AppImage and make it executable with `chmod +x ./<filename>.AppImage`.

Live conversation and read aloud depend on the browser APIs available in your system WebKitGTK.

**Check for Updates** uses `tauri-latest-linux-x86_64-deb.json` for Debian packages. Minarbot verifies the package signature and signed version before offering **Install and Restart**. Tauri runs `dpkg -i` through system authentication and may ask for an administrator password. If installation fails, download the new package from Releases and install it with `sudo apt install ./<filename>.deb`. Apt can fetch any new dependencies. Each channel checks its own Releases feed.

## Build and release

1. Build the server, launcher and web app. Package the runtime with `cargo xtask release --pack-ci target/release --output artifacts --notes '<notes>'`.
2. Install the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform, including WebKitGTK 4.1 on Linux. Set `MINARBOT_TAURI_UPDATER_PUBKEY` to the Tauri signer's public key. To sign as well, set `TAURI_SIGNING_PRIVATE_KEY` and, for a password-protected key, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
3. From the repository root, run `cargo xtask desktop --runtime <platform-runtime.tar.gz> --output desktop-output`. Cargo installs `tauri-cli` 2.12.6 in `target/tauri-cli` on first use. Windows uses the Linux x86_64 archive. `--unsigned` builds the bundles with only the public key and leaves out each signature and feed. `cargo xtask release --desktop --dry-run` stages and verifies the AppImage and `.deb` with disposable signing credentials. Releases are built by the release workflow with `--unsigned` on Ubuntu 22.04, macOS and Windows runners; `cargo xtask release --sign-ci <version>` signs each bundle and writes its `tauri-latest-*.json` feed before publishing (see [Releasing](../../docs/releasing.md#publish-a-stable-release)).
4. Verify `latest.json.sig` against the existing Minarbot release key and check the Tauri installer SHA-256 against its `assets` entry before the one-time install. Keep the previous installer for rollback. Back up the dedicated Tauri updater key and password separately from the server key. For key rotation, deliver a verified installer with the replacement public key and rehearse migration from a build pinned to the prior key before changing the main feed.

### Fixture builds

Generate a disposable key in a private directory. Build version N and N+1 with the same key.

```sh
cargo install --locked tauri-cli --version 2.12.6 --root target/tauri-cli
target/tauri-cli/bin/cargo-tauri signer generate --ci --write-keys <fixture.key>
```

```sh
cargo xtask desktop --runtime <runtime.tar.gz> --output <output> \
  --version <fixture-version> --fixture-key <fixture.key> \
  --fixture-feed http://127.0.0.1:<feed-port>/ --fixture-port <server-port>
```

Use separate output directories. Serve the generated feed and artifact from the feed port. The configured fixture port overrides fresh Unix installs. On Windows WSL uses port 4317 inside the disposable VM. Set `HOME` to the disposable Windows profile before launch. Set `MINARBOT_DESKTOP_FIXTURE_HOME` equal to the disposable `HOME` when launching the fixture.

### Linux AppImage media

[`appimage-gstreamer.txt`](appimage-gstreamer.txt) lists the plugins Minarbot
ships for tutorial playback, dictation, live conversations and media previews.
Each entry names the package that supplies the files and explains what uses
them. The Linux release workflow installs the packages from this list. On a
local build, install the same packages before running `cargo xtask desktop`.
For a custom GStreamer installation, set `GSTREAMER_PLUGINS_DIR` to its
GStreamer 1.0 plugin directory.

When changing the list, build baseline and candidate fixture AppImages from
the same desktop source and runtime archive. Run the probe for each image
from the repository root. It needs Xvfb, D-Bus, Openbox, xdotool, bubblewrap,
FFmpeg, PipeWire, pipewire-pulse, WirePlumber and the PulseAudio client tools
(`pactl`, `paplay` and `parec`).

```sh
xvfb-run -a -s '-screen 0 1280x1024x24 -noreset' \
  cargo run -p xtask --example appimage_media -- <fixture.AppImage> <new-log-directory>
```

The probe extracts the fixture and launches its `AppRun` with a disposable
profile and GStreamer registry. It masks the host plugin directories with
empty tmpfs mounts and records the WebKit and plugin libraries loaded in the
server webview. A private D-Bus session and audio server let the probe use
the native microphone prompt and measure sound from the webview.
Compare the five results and their format details in
`results.json`, and check `webview-maps.txt` and `gstreamer.log` for the
libraries and plugins used.

For the installed package, use a clean Ubuntu 22.04 or 24.04 container or VM. Install the fixture with apt, then run the probe as a regular user with `--installed <fixture-executable> <new-log-directory>` in place of the AppImage arguments. This mode uses a private PulseAudio session and records system WebKitGTK and GStreamer from the webview. Record all five rows in `results.json` and check them against the installed WebKitGTK version.

Before release, record dictation with a real microphone and check that the
transcript reaches the composer. Make a GPT-Live call with a configured
OpenAI key, then speak and confirm Minarbot hears you and plays the reply.

### Packaged acceptance matrix

Run in clean users or snapshots with disposable data and keys. For each OS, record the OS and webview versions and save the version N installer for rollback.

- **Linux / WebKitGTK**. Copy N into a clean `Applications` directory and set executable permission. Launch under an isolated D-Bus session and Xvfb. Confirm onboarding opens, `/api/environment` answers on the fixture port, and the launcher selection and database appear in the expected paths. Relaunch and confirm the same server identity. Choose a different server via the connect form, test a redirect and a non-HTTP URL, then switch back through Servers. Use native clipboard, menu and notification checks below.
- **Linux / Debian package**. Install N with apt in a clean Ubuntu container or VM. Repeat the Linux runtime and media checks, then serve N+1 from the Debian fixture feed. Check that a wrong signature leaves N installed. With the correct signature, choose **Install and Restart**, authorize the installation and check `dpkg-query -W minarbot` reports N+1 after relaunch.
- **macOS / WKWebView**. On Intel and Apple silicon, run `codesign --verify --deep --strict` on the mounted `Minarbot Tauri.app`. Drag the app into Applications and open through Finder. Exercise the system's ad-hoc Gatekeeper flow as needed. Confirm first launch connects locally, and quit/reopen uses the same server identity. Repeat with a preinstalled healthy `install.sh` service and confirm it remains running when Tauri quits. For an update, choose **Open Disk Image**, quit, replace the app in Applications, and reopen. Try a bad signature and substituted DMG and confirm neither opens. Restore the N app and confirm saved servers and local data still open.
- **Windows / WebView2 and WSL 2**. On Windows 11 x64, install N through NSIS as a standard user. Confirm WebView2 boots, and verify the clean profile reports WSL missing before Ubuntu is installed. Run `wsl --install -d Ubuntu`, complete Ubuntu user setup, and test the missing dependencies message before installing `curl python3 openssl`. Retry **Servers > Start WSL Server** and verify localhost forwarding and the launcher. Repeat with an already running WSL install, its server stopped, and with a different program holding the forwarded port. Verify an altered archive fails the digest check. Use **Restart to Update**, then reinstall N on a disposable snapshot and verify settings and WSL data persist.

On each target, write an earlier-profile `minarbot-desktop/settings.json` with two server origins and normal window bounds before the first launch. Confirm both servers and the bounds appear, change the saved servers, relaunch, and confirm the earlier file is unchanged. Launch a second process and confirm it focuses the running window. Test keyboard submit and a stale probe completing after a newer connection. Verify same-origin links, external HTTP(S) links, blocked cross-origin redirects and server content with zero Tauri permissions. In the app, copy text, paste plain text and an image into the composer, and use Computer clipboard. Test right-click edit/link/image actions. Request notification permission from the foreground app and verify clicking a notification focuses the original window and conversation. Confirm framed or unrelated origins cannot request shell privileges. Start a voice note and check both Allow and Deny in the native microphone prompt; camera and screen-capture requests must be denied. A permission prompt left open while switching servers or leaving the app must not grant the previous page access.

For the two-release rehearsal, update Tauri N to N+1 using its fixture feed. Test **Later**, interrupted download, missing artifact, wrong signature, modified artifact, a signed N payload advertised as N+1, and a lower version. Confirm N stays installed on rejection. On Linux, simulate an unwritable installation directory and verify the old AppImage still launches. After a successful update, quit and restore the sibling `<original-name>.previous.AppImage`. Confirm the previous build opens the same data.

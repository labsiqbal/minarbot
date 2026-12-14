# Release Tooling and Channels

Minarbot ships two side-by-side release channels from a trunk-based `main` branch:

| Channel | Source | Default Port | Data Directory | Systemd Unit | Desktop App / Manifest |
| --- | --- | --- | --- | --- | --- |
| **Stable** | Tagged releases (`v*`) | `127.0.0.1:4317` | `~/.local/share/minarbot` | `minarbot.service` | `Minarbot` (Warm Ember) · `releases/latest/download/latest.json` & `tauri-latest-*.json` |
| **Nightly** | Merged commits on `main` | `127.0.0.1:4318` | `~/.local/share/minarbot-nightly` | `minarbot-nightly.service` | `Minarbot Nightly` (Moonlight) · `releases/download/nightly/nightly.json` & `tauri-latest-*.json` |

Stable builds the runtime for Linux x86_64, Linux aarch64, Apple silicon and Intel Macs. Nightly builds the same set without the Intel Mac, whose build never finds a compiled cache. The Intel Mac release is compiled on the Apple Silicon runner for `x86_64-apple-darwin` and installed and exercised there through Rosetta (`.github/intel-mac-target.sh`). On an Intel Mac, `install.sh --channel nightly` stops and points to Stable, a Nightly server's update check reports that the release is unavailable on this platform, and a Minarbot Nightly desktop app stays on its last Intel build. Use Stable there.

A Stable release is optimized as one whole program (`lto = "fat"` in one codegen unit, set by the release workflow), which makes the server a third smaller to download and its build about three times as long. Nightly and local `--release` builds keep Cargo's quick settings.

The same run builds the desktop apps (AppImage and `.deb` for Linux x86_64, AppImage for Linux aarch64, a disk image for each Mac, the Windows installer) once the repository has the Actions variable `MINARBOT_TAURI_UPDATER_PUBKEY`, the Tauri updater's public key. CI builds them unsigned; the signing step on the maintainer's machine signs each bundle and writes its update feed, so no signing key is stored in GitHub. Without the variable a release carries the runtimes only, and installed desktop apps keep their version while the server inside them still updates.

## Who builds and signs each file

| File | Compiled by | Signed by |
| --- | --- | --- |
| Runtime archives `minarbot-<version>-<platform>.tar.gz` | The release workflow, on each platform's runner; Linux on Ubuntu 22.04 | Listed with its size and SHA-256 in `latest.json` or `nightly.json`, which the maintainer's machine signs with the release Ed25519 key |
| Desktop bundles `Minarbot-Tauri-*` | The release workflow; Windows from the Linux x86_64 runtime | The maintainer's machine, with the Tauri updater key: one `.sig` and one `tauri-latest-<platform>.json` feed per bundle |
| Computer image `ghcr.io/labsiqbal/minarbot-computer` | The Stable draft job, from the Linux x86_64 server | Its digest is in `computer-image.json`, signed with the release key |
| `ci-checksums.json` | The Stable draft job | Not signed; `--sign-ci` checks every downloaded file against it |

`cargo xtask release` never publishes a build made on another machine. `--dry-run` rehearses a release from prebuilt local binaries, and `--no-github` installs a local-only release feed for testing. Without either, it stops and names the CI path.

## Linux compatibility

Linux runtime and desktop builds run on **Ubuntu 22.04 (`GLIBC 2.35`)**, so they start on Ubuntu 22.04+, Debian 12+, Linux Mint 21+, Fedora, and rolling distributions such as Arch and Omarchy. `cargo xtask glibc <path>...` enforces it: it reads the GLIBC symbol versions each ELF file needs and fails when one is newer than 2.35. The limit is `NEWEST` in `crates/xtask/src/glibc.rs`. The gate runs when CI packs each Linux runtime and on each Linux desktop bundle (AppImages unpacked) before upload, and again in `--draft-ci`, `--sign-ci` and `--sign-nightly` on the runtimes and Debian packages they publish.

## Publish a Stable release

1. Merge the commit that sets the release version in `app/package.json`.
2. On a machine where Codex, Claude Code and Antigravity are installed and signed in, build that commit's server and run one short real turn per engine:
   ```sh
   cargo build --release -p minarbot-server
   cargo xtask engine-smoke
   ```
   The smoke starts the built server with its own temporary data folder and a free port, finds the engines as an owner's server does, and has each signed-in one call a shell command and answer, then do the same in a Sandboxed agent, where it also calls one of Minarbot's tools and reaches its model and Minarbot only through the sandbox's own network. A failed turn stops the release; an engine that is not installed or not signed in is skipped and named in the output. With all three engines signed in it takes about a minute and a half (83 seconds measured), after the build. The fakes cover each engine's protocol in CI; this step is the only one that runs the real engines, which CI cannot sign in to.
3. Tag that commit `v<version>` and push the tag:
   ```sh
   git tag v<version> <commit>
   git push origin v<version>
   ```
   A tag that differs from `app/package.json` stops the run before anything is built.
4. Wait for the **Release channels** run of the tag. Its publish job checks the build, pushes the Computer image and uploads everything to the draft `v<version>`, titled `Minarbot <version>` with the notes `Minarbot v<version>`.
5. From a clean checkout that contains the release commit, sign and publish the draft:
   ```sh
   cargo xtask release --sign-ci <version> --issues <numbers>
   ```
   `--issues` names every shipped issue; the ancestry gate checks that the release commit holds each claimed branch. Signing reads `--signing-key`, `MINARBOT_RELEASE_SIGNING_KEY`, or `~/.config/minarbot-release/signing-ed25519.pem`. When the draft has desktop bundles, also set `MINARBOT_TAURI_UPDATER_PUBKEY`, `TAURI_SIGNING_PRIVATE_KEY` and, for a password-protected key, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`; `tauri-cli` is installed in `target/tauri-cli` on first use.

`--sign-ci` downloads the draft, checks that it holds exactly the runtimes and desktop bundles its run built, verifies each file's digest, commit and platform and the GLIBC gate, signs, and publishes the release as the latest. If it stops partway, rerun the same command: the CI files must still match, and the signed files are replaced. Edit the published notes on GitHub afterwards.

A pull request that changes the release path, and a manual run with the `stable` channel from a branch, build the same Stable release and run every draft check with `cargo xtask release --draft-ci <artifacts> --runtimes <platforms> --desktops <platforms|none> --dry-run`, which stops before the first upload. Only a tag run drafts a release.

### Minarbot 0.34.0

0.34.0 was built outside the release workflow. Its Linux binaries need GLIBC 2.39, so they do not start on Ubuntu 22.04 or Debian 12, and it has no Linux aarch64 or macOS archives. It stays as published; the next Stable release replaces it as the latest.

## CI packaging and Nightly stamping

- **Package a built runtime archive:**
  ```sh
  cargo xtask release --pack-ci target/release --output artifacts --notes "$RELEASE_NOTES"
  ```
  It packages the web client already in `app/dist`, so run `cargo xtask leptos` first. The release workflow builds the client once on Linux and unpacks that build on every platform runner: the client is WebAssembly and the same for all of them.
  When `MINARBOT_RELEASE_VERSION` is set (for example `0.28.0-nightly.20261209.1`), `xtask` stamps the staged `package.json` and `release.json` without dirtying the tracked Git checkout. Pass the same version to `cargo xtask desktop --unsigned --version "$MINARBOT_RELEASE_VERSION"` and set `MINARBOT_CHANNEL=nightly` for the Midnight Moonlight icon, `com.minarbot.desktop.nightly` identifier, `:4318` isolation, and Nightly updater feeds.
- **Dry-run and smoke checks:**
  ```sh
  cargo xtask release --dry-run --releases "$(mktemp -d)" --notes "Dry run"
  cargo xtask install-smoke target/debug
  cargo xtask check-served <origin> --present <text> --expect-version <version>
  ```
  `cargo xtask release --desktop --dry-run` also builds this machine's desktop bundles and signs them with a disposable key.

## Sign a Nightly build

Nightly publishes a signed update from `main`. When the release key stays on the maintainer’s machine, the workflow leaves the public release in place and records the run ID in its summary. A manual Nightly build from a branch also packages `main` and waits for local signing.

Use a clean checkout containing the latest `main` commit. Choose a successful **Release channels** run you trust. When `read` waits for input, paste the number after `/actions/runs/` in the run URL and press Enter.

```sh
read -r run_id
artifacts=$(mktemp -d)
gh run download "$run_id" --pattern 'runtime-*' --pattern 'desktop-*' --dir "$artifacts"
cargo xtask release --sign-nightly "$artifacts" --dry-run
cargo xtask release --sign-nightly "$artifacts"
```

Both commands use the same Ed25519 key as `--sign-ci`, and the same Tauri updater key settings when the run built desktop bundles. The dry run checks the three Nightly runtimes (Linux x86_64, Linux aarch64 and Apple silicon), their platform binaries, file hashes, version, commit and GLIBC needs, plus any desktop build. It signs in a temporary directory and checks the current release without uploading anything. Review the version, commit and notes before publishing.

Publication verifies the uploaded archives before replacing `nightly.json` and `nightly.json.sig`. The previous archives stay available for clients that have already read the old feed. If interrupted, rerun the command with the same artifacts. An older build cannot replace a newer Nightly.

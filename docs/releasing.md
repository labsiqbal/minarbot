# Release Tooling and Channels

Minarbot ships two side-by-side release channels from a trunk-based `main` branch:

| Channel | Source | Default Port | Data Directory | Systemd Unit | Desktop App / Manifest |
| --- | --- | --- | --- | --- | --- |
| **Stable** | Tagged releases (`v*`) | `127.0.0.1:4317` | `~/.local/share/minarbot` | `minarbot.service` | `Minarbot` (Warm Ember) · `releases/latest/download/latest.json` & `tauri-latest-*.json` |
| **Nightly** | Merged commits on `main` | `127.0.0.1:4318` | `~/.local/share/minarbot-nightly` | `minarbot-nightly.service` | `Minarbot Nightly` (Moonlight) · `releases/download/nightly/nightly.json` & `tauri-latest-*.json` |

Stable builds the runtime for Linux x86_64, Linux aarch64, Apple silicon and Intel Macs, plus the desktop apps for those platforms and Windows. Nightly builds the same set without the Intel Mac, the slowest build. On an Intel Mac, `install.sh --channel nightly` stops and points to Stable, a Nightly server's update check reports that the release is unavailable on this platform, and a Minarbot Nightly desktop app stays on its last Intel build. Use Stable there.

Linux runtime and desktop builds target **Ubuntu 22.04 (`GLIBC 2.35`)** so binaries run cleanly across Ubuntu 22.04+, Debian 12+, Linux Mint 21+, Fedora, and rolling distributions such as Arch and Omarchy.

Build the Linux runtime and desktop in an Ubuntu 22.04 environment when releasing from a newer Linux host. Both the desktop executable and its embedded runtime use the build environment's system libraries.

## Local and signed release builds

Run from a clean checkout at the release commit, whose `app/package.json` holds the base release version. For `--desktop`, install the [Tauri build prerequisites](../desktop/tauri/README.md#build-and-release). Keep any branch named in a shipped issue's claim comment until after the release, unless a pull request merged it.

```sh
cargo xtask release --releases ~/.local/share/minarbot-build/releases \
  --issues 100 --desktop --no-image --notes "User-facing release notes"
```

`cargo xtask release` verifies the GitHub CI checks of the release commit. When the CI `linux` job passed, it reuses those checks and runs the production Leptos WASM build, locked release build, resource budgets, and production environment gates. Pass `--local-gates` to run every gate locally (for example during a GitHub Actions outage). Use `--no-github` for a local-only release feed. Omit `--no-image` and set `MINARBOT_GHCR_USER` and `MINARBOT_GHCR_TOKEN` to publish the Computer container image alongside the release.

Linux x86_64 desktop releases include a signed `.deb` and AppImage built from the same runtime archive. Each has a `.sig` and its own updater feed. Debian, Ubuntu and Linux Mint users can download the `.deb` for their channel and run `sudo apt install ./<filename>.deb`. Use `cargo xtask release --desktop --dry-run` to rehearse staging and signing with a disposable key.

## CI packaging, drafts, and Nightly stamping

- **Package a built runtime archive:**
  ```sh
  cargo xtask release --pack-ci target/release --output artifacts --notes "$RELEASE_NOTES"
  ```
  It packages the web client already in `app/dist`, so run `cargo xtask leptos` first. The release workflow builds the client once on Linux and unpacks that build on every platform runner: the client is WebAssembly and the same for all of them.
  When `MINARBOT_RELEASE_VERSION` is set (for example `0.28.0-nightly.20261209.1`), `xtask` stamps the staged `package.json` and `release.json` without dirtying the tracked Git checkout. Pass the same version to `cargo xtask desktop --version "$MINARBOT_RELEASE_VERSION"` and set `MINARBOT_CHANNEL=nightly` for the Midnight Moonlight icon, `com.minarbot.desktop.nightly` identifier, `:4318` isolation, and Nightly updater feeds.
- **Upload and sign a Stable CI draft:**
  CI uploads unsigned draft archives and `ci-checksums.json` via `cargo xtask release --draft-ci artifacts --notes "$RELEASE_NOTES"`. Finalize and publish the draft locally with your offline Ed25519 signing key:
  ```sh
  cargo xtask release --sign-ci <version>
  ```
  Signing reads `--signing-key`, `MINARBOT_RELEASE_SIGNING_KEY`, or `~/.config/minarbot-release/signing-ed25519.pem`.
- **Dry-run and smoke checks:**
  ```sh
  cargo xtask release --dry-run --releases "$(mktemp -d)" --notes "Dry run"
  cargo xtask install-smoke target/debug
  cargo xtask check-served <origin> --present <text> --expect-version <version>
  ```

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

Both commands use the same Ed25519 key as `--sign-ci`. The dry run checks the three Nightly runtimes (Linux x86_64, Linux aarch64 and Apple silicon), their platform binaries, file hashes, version and commit, plus any desktop build. It signs in a temporary directory and checks the current release without uploading anything. Review the version, commit and notes before publishing.

Publication verifies the uploaded archives before replacing `nightly.json` and `nightly.json.sig`. The previous archives stay available for clients that have already read the old feed. If interrupted, rerun the command with the same artifacts. An older build cannot replace a newer Nightly.

# Release Tooling

Minarbot ships signed tagged releases (`v*`) from `main`:

- **Default address:** `127.0.0.1:4317`
- **Data directory:** `~/.local/share/minarbot`
- **Config directory:** `~/.config/minarbot`
- **Systemd unit:** `minarbot.service`
- **Feeds:** `releases/latest/download/latest.json` (plus `latest.json.sig`) and `tauri-latest-*.json`

Each release builds the runtime for Linux x86_64, Linux aarch64, Apple silicon and Intel Macs. The Intel Mac release is compiled on the Apple Silicon runner for `x86_64-apple-darwin` and installed and exercised there through Rosetta (`.github/intel-mac-target.sh`).

A release is optimized as one whole program (`lto = "fat"` in one codegen unit, set by the release workflow), which makes the server a third smaller to download and its build about three times as long. Local `--release` builds keep Cargo's quick settings.

The same run builds the desktop apps (AppImage and `.deb` for Linux x86_64, AppImage for Linux aarch64, a disk image for each Mac, the Windows installer) once the repository has the Actions variable `MINARBOT_TAURI_UPDATER_PUBKEY`, the Tauri updater's public key. CI builds them unsigned; the signing step on the maintainer's machine signs each bundle and writes its update feed, so no signing key is stored in GitHub. Without the variable a release carries the runtimes only, and installed desktop apps keep their version while the server inside them still updates.

## Who builds and signs each file

| File | Compiled by | Signed by |
| --- | --- | --- |
| Runtime archives `minarbot-<version>-<platform>.tar.gz` | The release workflow, on each platform's runner; Linux on Ubuntu 22.04 | Listed with its size and SHA-256 in `latest.json`, which the maintainer's machine signs with the release Ed25519 key |
| Desktop bundles `Minarbot-Tauri-*` | The release workflow; Windows from the Linux x86_64 runtime | The maintainer's machine, with the Tauri updater key: one `.sig` and one `tauri-latest-<platform>.json` feed per bundle |
| Computer image `ghcr.io/labsiqbal/minarbot-computer` | The release draft job, from the Linux x86_64 server | Its digest is in `computer-image.json`, signed with the release key |
| Android APK `Minarbot-<version>-android-arm64.apk` (and `.sha256`) | The maintainer's machine during `--sign-ci` (with local `google-services.json` when push is enabled) | The maintainer's machine, with the Android PKCS12 keystore; verified against the pinned certificate fingerprint and not listed in `latest.json` |
| `ci-checksums.json` | The release draft job | Not signed; `--sign-ci` checks every downloaded file against it |

`cargo xtask release` never publishes a build made on another machine. `--dry-run` rehearses a release from prebuilt local binaries, and `--no-github` installs a local-only release feed for testing. Without either, it stops and names the CI path.

## Linux compatibility

Linux runtime and desktop builds run on **Ubuntu 22.04 (`GLIBC 2.35`)**, so they start on Ubuntu 22.04+, Debian 12+, Linux Mint 21+, Fedora, and rolling distributions such as Arch and Omarchy. `cargo xtask glibc <path>...` enforces it: it reads the GLIBC symbol versions each ELF file needs and fails when one is newer than 2.35. The limit is `NEWEST` in `crates/xtask/src/glibc.rs`. The gate runs when CI packs each Linux runtime and on each Linux desktop bundle (AppImages unpacked) before upload, and again in `--draft-ci` and `--sign-ci` on the runtimes and Debian packages they publish.

## Publish a release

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
4. Wait for the **Release** run of the tag. Its publish job checks the build, pushes the Computer image and uploads everything to the draft `v<version>`, titled `Minarbot <version>` with the notes `Minarbot v<version>`.
5. From a clean checkout at the release tag `v<version>` (finishing a release with Android requires `HEAD` at the release commit; with `--skip-android`, any clean checkout containing the release commit is enough), sign and publish the draft:
   ```sh
   git checkout v<version>
   cargo xtask release --sign-ci <version> --issues <numbers>
   ```
   `--issues` names every shipped issue; the ancestry gate checks that the release commit holds each claimed branch. Signing reads `--signing-key`, `MINARBOT_RELEASE_SIGNING_KEY`, or `~/.config/minarbot-release/signing-ed25519.pem`. When the draft has desktop bundles, also set `MINARBOT_TAURI_UPDATER_PUBKEY`, `TAURI_SIGNING_PRIVATE_KEY` and, for a password-protected key, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`; `tauri-cli` is installed in `target/tauri-cli` on first use.

   The same command builds, aligns, signs and verifies the ARM64 Android APK (`Minarbot-<version>-android-arm64.apk` and its `.sha256`), uploads both alongside the release, and appends the `## Android` download section to the release notes once. The APK stays on the maintainer's machine because the Android keystore and optional Firebase `mobile/tauri/gen/android/app/google-services.json` never leave it; the APK is not added to `latest.json`. Building the APK needs JDK 17, the Android SDK (`ANDROID_HOME`, default `~/Android/Sdk`) with platform `android-36`, build-tools (`zipalign`, `apksigner`, `aapt2`) and an NDK (`NDK_HOME` or the newest under `ANDROID_HOME/ndk`), plus `rustup target add aarch64-linux-android`. The signing files are read from `--android-keystore` / `MINARBOT_ANDROID_KEYSTORE` / `~/.config/minarbot-release/android/minarbot.p12` and `--android-keystore-pass` / `MINARBOT_ANDROID_KEYSTORE_PASS` / `~/.config/minarbot-release/android/keystore.pass` (regular files, mode `0600`). Before uploading, `--sign-ci` checks that `apksigner verify` passes with the pinned signer certificate SHA-256 (`f0b6df399f665b7d0e2d8f84982fa21cc9aeaacce171d44dacb26d8de26342af`), that `versionName` matches the release version, that the package is `com.minarbot.mobile`, and that the ABI is `arm64-v8a`. Pass `--skip-android` to publish without an APK (the skip is logged and leaves the `## Android` section out), or `--dry-run` to check everything and print the planned uploads without uploading or publishing.

`--sign-ci` downloads the draft, checks that it holds exactly the runtimes and desktop bundles its run built, verifies each file's digest, commit and platform and the GLIBC gate, signs, builds and verifies the Android APK unless `--skip-android` is set, and publishes the release as the latest. If it stops partway, rerun the same command: the CI files must still match, and the signed files (including the APK) are replaced (to switch to `--skip-android` after an interrupted run already uploaded the APK, delete the Android assets from the draft first). Edit the published notes on GitHub afterwards.

A pull request that changes the release path, and a manual workflow run from a branch, build the same release and run every draft check with `cargo xtask release --draft-ci <artifacts> --runtimes <platforms> --desktops <platforms|none> --dry-run`, which stops before the first upload. Only a tag run drafts a release.

## CI packaging and dry runs

- **Package a built runtime archive:**
  ```sh
  cargo xtask release --pack-ci target/release --output artifacts --notes "$RELEASE_NOTES"
  ```
  It packages the web client already in `app/dist`, so run `cargo xtask leptos` first. The release workflow builds the client once on Linux and unpacks that build on every platform runner: the client is WebAssembly and the same for all of them.
  When `MINARBOT_RELEASE_VERSION` is set, `xtask` stamps the staged `package.json` and `release.json` without dirtying the tracked Git checkout. Pass the same version to `cargo xtask desktop --unsigned --version "$MINARBOT_RELEASE_VERSION"`.
- **Dry-run and smoke checks:**
  ```sh
  cargo xtask android --release --version <version> --out "$(mktemp -d)"
  cargo xtask release --sign-ci <version> --dry-run
  cargo xtask release --dry-run --releases "$(mktemp -d)" --notes "Dry run"
  cargo xtask install-smoke target/debug
  cargo xtask check-served <origin> --present <text> --expect-version <version>
  ```
  `cargo xtask android --release` builds, signs and verifies the release APK locally without publishing. `cargo xtask release --desktop --dry-run` also builds this machine's desktop bundles and signs them with a disposable key.

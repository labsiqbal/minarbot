# Minarbot

Weigh every feature, surface or dependency against the Vision in [STRATEGY.md](STRATEGY.md) before building it.

## Public text

Write docs, code comments, commits, issues and pull requests in Minarbot's own terms: what Minarbot does and why the owner wants it.
Product research stays in the gitignored `notes/`.
Adapted third-party code keeps its license notice in its `NOTICE`, `*.LICENSE` and `provenance.json` files; edit those only to keep them accurate.

## Working on a change

Work on one change per branch, branched from `main` in its own worktree.
Try it on a running install with `cargo xtask preview` (`--port` runs a second preview beside it); `cargo xtask leptos --dev` rebuilds only the web client, in about a minute.
Merge through a pull request once the owner accepts the preview, then remove the worktree.

## App

From the repository root, build the web client. It needs Rust, `curl`, `tar` and `gzip`; `cargo xtask leptos` downloads its pinned wasm-bindgen and Binaryen tools.

```sh
cargo xtask leptos
```

`app/package.json` holds only Minarbot's version, which releases and the update check read. Bump the version by editing it.

Write integration tests with `minarbot-testkit` as described in `docs/testing.md`. Build the server, the launcher, the kit's fake peers and, for the UI smokes, the Leptos client (`cargo xtask leptos`) before running them:

```sh
cargo build -p minarbot-server -p minarbot-testkit -p minarbot-launcher
cargo test -p minarbot-testkit -p minarbot-e2e
```

All tests are Rust; add new ones only to the Rust suites.
Add a JavaScript library only as a pinned, prebuilt, vendored file with recorded provenance, as noVNC is.
Background model work (titles, summaries, memory extraction) defaults to a non-Antigravity provider instance and runs through Antigravity (`agy`) only when explicitly selected as the dedicated Background model; optional direct HTTP calls are used only for configured Decision model, image generation, and transcription services.

## Rust

CI runs `cargo build --workspace` and the workspace tests with cargo-nextest from the repository root, splitting the e2e binary across four parallel jobs (see `docs/testing.md`).
Check formatting with `cargo fmt --check`.
Run `cargo clippy --workspace --all-targets -- -D warnings`.
The web client is its own workspace: CI's `web-native` job runs Clippy on it natively with `--all-targets` and for `wasm32-unknown-unknown` with each of the `workspace` and `hub` features (`cargo clippy --manifest-path crates/web/Cargo.toml ... -- -D warnings`).
Slice web client text with the char-boundary-safe helpers in `crates/web/src/text.rs`, never `&text[a..b]` at a computed byte: `cargo xtask string-slices` fails when a file's `clippy::string_slice` count grows, and `--update` lowers `crates/xtask/string-slice-baseline.txt`.
Production code takes no branch only tests take (test mode flags, options or environment variables only the test kit sets, debug-only behaviour): `cargo xtask test-seams` fails when a shipped file gains one, and `--update` lowers `crates/xtask/test-seam-baseline.txt`.
Keep each Rust file at or under 800 lines: when a change would pass it, split the file by responsibility into a module folder first. `cargo xtask file-size` checks this in CI; files listed in `crates/xtask/file-size-baseline.txt` may only shrink, and `cargo xtask file-size --update` lowers their counts.
Rust tests return `Result` and propagate errors with `?`. Avoid `unwrap` and `expect`.
On shared hosts, run Cargo and heavy test commands through `~/.cache/minarbot-cargo-slot.sh`.

## Tests

Before writing or changing a test, pick its layer, seam and commands from [docs/testing.md](docs/testing.md).
Run the tests for the area you changed; the full workspace suite belongs to CI and the release gate.
Before adding a test, a crate, a top-level folder, a CI job or a release step, apply "Keeping CI and releases quick" in that guide.

## Release tooling

Before tagging a Stable release, run `cargo xtask engine-smoke` on the release commit with the engines signed in.
The release workflow compiles every shipped file from a `v*` tag and drafts the release; publish the draft from the repository root with `cargo xtask release --sign-ci <version> --issues <numbers>`, as [docs/releasing.md](docs/releasing.md) describes. The ancestry gate checks that the release commit holds each claimed branch, or the commit its pull request merged as.

For artifact verification, run `cargo xtask leptos` and build the release binaries first. Run `cargo xtask release --dry-run --releases <temporary-directory> --notes <notes>`. Pass `--desktop`, after the [Tauri build prerequisites](desktop/tauri/README.md#build-and-release), to include the fixture-signed Tauri AppImage and updater metadata. See [docs/releasing.md](docs/releasing.md) for retry, CI and smoke commands.

## Issues

Open an issue for each feature and claim it before editing with `Claimed by <agent>, branch mb-<task>/<slug>` (for example `mb-feat/<slug>`, `mb-fix/<slug>`, `mb-chore/<slug>`); a small fix needs no issue.

Product context, history, and decisions live in local notes under `notes/` in the primary checkout listed in `~/workspace/INDEX.md`.

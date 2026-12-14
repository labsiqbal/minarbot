#!/usr/bin/env bash
# Builds the Intel Mac release on an Apple Silicon runner: the native compiler
# targets x86_64 and Rosetta runs what it built, xtask included, so every
# later step sees an Intel Mac. Run it before the first cargo command.
set -euo pipefail

target=x86_64-apple-darwin
if ! arch -x86_64 /usr/bin/true 2>/dev/null; then
  sudo softwareupdate --install-rosetta --agree-to-license
fi
# The first rustc call installs the pinned toolchain the target is added to.
rustc --version
rustup target add "${target}"
echo "CARGO_BUILD_TARGET=${target}" >> "${GITHUB_ENV}"

#!/usr/bin/env bash
# Prints the cache key of the web client that `cargo xtask leptos` builds from
# this checkout: a run whose key matches an earlier build may reuse that
# build's app/dist.
#
# The key hashes every tracked file the build reads:
# - crates/web: the crate, its Cargo.lock and rust-toolchain.toml, styles,
#   HTML, start.js, assets, public/ and vendor/;
# - crates/shared: sources the web crate includes by path;
# - crates/xtask: the build driver, its pinned wasm-bindgen and Binaryen
#   versions and checksums, the CSS, theme and bundle steps, and the size
#   budgets;
# - the root Cargo.toml, Cargo.lock and rust-toolchain.toml, which build
#   xtask, and .cargo/config.toml, which Cargo also reads inside crates/web;
# - .gitattributes, which shapes the checked-out files.
# The key also names the runner, its image and the wasm-release profile:
# change it if a caller ever builds with --dev. The build reads neither
# app/package.json nor a channel or version variable.
set -euo pipefail
inputs=(crates/web crates/shared crates/xtask Cargo.toml Cargo.lock rust-toolchain.toml .cargo/config.toml .gitattributes)
# Stop rather than cache under a key that lost an input.
git ls-files --error-unmatch -- "${inputs[@]}" > /dev/null
hash=$(git ls-files --stage -- "${inputs[@]}" | sha256sum | cut -d' ' -f1)
echo "leptos-client-v2-${RUNNER_OS}-${RUNNER_ARCH}-${ImageOS:-image}-wasm-release-${hash}"

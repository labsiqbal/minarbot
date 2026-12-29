#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
if command -v podman >/dev/null && [ "$(podman --remote=false info --format '{{.Host.Security.Rootless}}')" = true ]; then
  runtime() { podman --remote=false "$@"; }
elif command -v docker >/dev/null; then
  for socket in "${XDG_RUNTIME_DIR:-}/docker.sock" /var/run/docker.sock; do
    if [ -S "$socket" ] && env -u DOCKER_CONTEXT docker --host "unix://$socket" info >/dev/null 2>&1; then
      break
    fi
  done
  runtime() { env -u DOCKER_CONTEXT docker --host "unix://$socket" "$@"; }
fi
if ! command -v runtime >/dev/null || ! runtime info >/dev/null 2>&1; then
  echo 'SKIP: rootless Podman or local Docker is required for the Computer image integration test.'
  exit 77
fi
slot="$HOME/.cache/minarbot-cargo-slot.sh"
if [ ! -x "$slot" ]; then
  slot="env"
fi
stage=$(mktemp -d)
tag=localhost/minarbot-computer-test:$(basename "$stage" | tr '[:upper:]' '[:lower:]')
dev=localhost/minarbot-computer-dev-test:$(basename "$stage" | tr '[:upper:]' '[:lower:]')
trap 'runtime image rm "$dev" "$tag" >/dev/null 2>&1 || true; rm -r -- "$stage"' EXIT
"$slot" cargo build -p minarbot-server --bin minarbot-server
cp "${CARGO_TARGET_DIR:-target}/debug/minarbot-server" "$stage/"
cp computer/image/Containerfile "$stage/"
cp app/LICENSE "$stage/"
"$slot" cargo xtask notices "$stage/notices"
runtime build --platform linux/amd64 -f "$stage/Containerfile" -t "$tag" "$stage"
mkdir "$stage/dev"
cp computer/image/dev/* "$stage/minarbot-server" "$stage/dev/"
runtime build --build-arg "BASE=$tag" -f "$stage/dev/Containerfile" -t "$dev" "$stage/dev"
MINARBOT_TEST_DEV_COMPUTER_IMAGE="$dev" "$slot" cargo test -p minarbot-server dev_computer_develops_and_stays_isolated -- --ignored
MINARBOT_TEST_COMPUTER_IMAGE="$tag" "$slot" cargo test -p minarbot-server container_desktop_proxy_profile_and_idle -- --ignored

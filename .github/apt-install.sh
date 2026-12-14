#!/bin/sh
# Installs Ubuntu packages on a CI runner: apt-install.sh <package>...
#
# The runner image also lists package sources of other vendors. When one of them is
# down, a plain `apt-get update` fails although nothing here comes from it, so only
# Ubuntu's own sources are refreshed.
set -eu
list=/etc/apt/sources.list.d/ubuntu.sources
[ -f "$list" ] || list=/etc/apt/sources.list
none=$(mktemp -d)
sudo apt-get update -o Dir::Etc::sourcelist="$list" -o Dir::Etc::sourceparts="$none"
rmdir -- "$none"
sudo apt-get install -y -- "$@"

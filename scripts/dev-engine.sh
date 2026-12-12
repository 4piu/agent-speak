#!/usr/bin/env bash
# Install a local build of an UtterPipe engine into an Agent Speak data
# directory, as the version it reports, to try it before it is released.
#
#   scripts/dev-engine.sh <engine checkout> <data dir>...
#
# e.g. scripts/dev-engine.sh ../utterpipe-pocket-tts ~/.local/share/agent-speak/server
#
# The engine's files (license, notices) come from the version installed now;
# only the executable is replaced. The previous version's folder is kept.
# Restart the servers afterwards. A later Install or Update from Settings
# replaces the dev build with a release.
set -euo pipefail

if [[ $# -lt 2 ]]; then
  sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
  exit 2
fi
checkout=$(cd "$1" && pwd)
shift
name=$(basename "$checkout")
slug=${name#utterpipe-}
[[ $slug != "$name" ]] || { echo "not an utterpipe-<engine> checkout: $checkout" >&2; exit 1; }

cargo build --release --quiet --manifest-path "$checkout/Cargo.toml"
binary="$checkout/target/release/$name"
version=$("$binary" --version | awk '{print $2}')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "unexpected version: $version" >&2; exit 1; }

for data in "$@"; do
  root="$data/engines/$slug"
  current=$(cat "$root/current" 2>/dev/null || true)
  [[ -n $current && -d $root/$current ]] || { echo "$slug isn't installed in $data; install it from Settings first" >&2; exit 1; }
  if [[ ! -d $root/$version ]]; then
    cp -a "$root/$current" "$root/$version"
  fi
  install -m 700 "$binary" "$root/$version/$name.tmp"
  mv -f "$root/$version/$name.tmp" "$root/$version/$name"
  printf '%s\n' "$version" > "$root/current.tmp"
  mv -f "$root/current.tmp" "$root/current"
  echo "$slug $version (dev build) in $data"
done

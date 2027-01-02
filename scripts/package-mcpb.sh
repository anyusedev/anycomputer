#!/usr/bin/env bash
# Put the CLI for macOS and Windows into one extension for Claude Desktop, a
# .mcpb file: a zip with mcpb/manifest.json in it. There, the CLI only starts
# the one in the installed app.
#
#   scripts/package-mcpb.sh <CLI for macOS> <CLI for Windows> <file to write>
#
# It uses no tool from npm, as scripts/sign-mac.sh runs it on a machine that has
# the keys.
set -euo pipefail
mac=$1 windows=$2 out=$3
repo=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$(dirname "$out")"
out=$(cd "$(dirname "$out")" && pwd)/$(basename "$out")
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$repo/Cargo.toml" | head -1)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/server"
jq --arg version "$version" '.version = $version' "$repo/mcpb/manifest.json" > "$work/manifest.json"
cp "$repo/app/src-tauri/icons/icon.png" "$repo/LICENSE" "$work"
install -m 755 "$mac" "$work/server/anycomputer"
install -m 755 "$windows" "$work/server/anycomputer.exe"
rm -f "$out"
# -D: Claude Desktop's own unpacking fails on entries for folders.
(cd "$work" && zip -q -X -D -r "$out" manifest.json icon.png LICENSE server)

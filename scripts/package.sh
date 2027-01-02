#!/usr/bin/env bash
# Copy what was built for this system into a folder, under the names that the
# packages of a release have.
#
#   scripts/package.sh <folder with "bundle" in it> <CLI executable> <folder for the packages>
set -euo pipefail
shopt -s nullglob
bundle=$1/bundle cli=$2 out=$3
mkdir -p "$out"

put() { # <name> [<file>]
  if [ $# -gt 1 ]; then cp "$2" "$out/$1"; fi
}

case $(uname -s) in
  Darwin)
    put anycomputer-macos.dmg "$bundle"/dmg/*.dmg
    # Without the extra files that macOS adds for its own attributes.
    export COPYFILE_DISABLE=1
    tar -czf "$out/anycomputer-macos.app.tar.gz" -C "$bundle/macos" anycomputer.app
    tar -czf "$out/anycomputer-cli-macos.tar.gz" -C "$(dirname "$cli")" anycomputer ;;
  Linux)
    put anycomputer-linux-x86_64.AppImage "$bundle"/appimage/*.AppImage
    put anycomputer-linux-x86_64.deb "$bundle"/deb/*.deb
    tar -czf "$out/anycomputer-cli-linux-x86_64.tar.gz" -C "$(dirname "$cli")" anycomputer ;;
  *)
    put anycomputer-windows-x86_64-setup.exe "$bundle"/nsis/*-setup.exe
    put anycomputer-cli-windows-x86_64.exe "$cli" ;;
esac

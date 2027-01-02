#!/usr/bin/env bash
# PROTOTYPE. Build the unlock plug-in and the guard on a Mac, and sign them.
#
#   scripts/away/build-plugin.sh <signing identity> <output folder> [<argument for cargo>...]
#
# For a throwaway Mac without our certificate, sign with one made there and name
# it in ANYCOMPUTER_AWAY_GUARD_REQUIREMENT, ANYCOMPUTER_AWAY_APP_REQUIREMENT
# (both are built in) and ANYCOMPUTER_AWAY_PLUGIN_REQUIREMENT (for plugin.sh).
# `--features anycomputer-away-plugin/untested-macos` makes the plug-in answer
# there; without it, it says no on every macOS that has not passed the tests.
set -euo pipefail
cd "$(dirname "$0")/../.."
identity=$1 out=$2
shift 2
mkdir -p "$out/AnycomputerAway.bundle/Contents/MacOS"
targets=(aarch64-apple-darwin x86_64-apple-darwin)
for target in "${targets[@]}"; do
  cargo build --release --target "$target" -p anycomputer-away -p anycomputer-away-plugin "$@"
done
join() { # <file in the target folder> <output>
  lipo -create -output "$2" "target/${targets[0]}/release/$1" "target/${targets[1]}/release/$1"
}
join libanycomputer_away_plugin.dylib "$out/AnycomputerAway.bundle/Contents/MacOS/AnycomputerAway"
join anycomputer-guard "$out/anycomputer-guard"
cat > "$out/AnycomputerAway.bundle/Contents/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>AnycomputerAway</string>
  <key>CFBundleIdentifier</key><string>dev.anyuse.anycomputer.away</string>
  <key>CFBundleName</key><string>AnycomputerAway</string>
  <key>CFBundlePackageType</key><string>BNDL</string>
  <key>CFBundleVersion</key><string>1</string>
</dict>
</plist>
P
codesign --force --options runtime -s "$identity" --identifier dev.anyuse.anycomputer.away "$out/AnycomputerAway.bundle"
codesign --force --options runtime -s "$identity" --identifier dev.anyuse.anycomputer.guard "$out/anycomputer-guard"

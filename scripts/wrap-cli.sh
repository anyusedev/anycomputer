#!/usr/bin/env bash
# Put the Mac CLI into an app that does nothing. Xcode only signs and notarizes
# whole apps, so scripts/release.sh sends this one and takes the CLI out again.
#
#   scripts/wrap-cli.sh <CLI executable> <version> <app to create>
set -euo pipefail
cli=$1 version=$2 app=$3
id=dev.anyuse.anycomputer.cli

mkdir -p "$app/Contents/MacOS" "$app/Contents/Helpers"
# From a file, as clang reads it once for each processor.
source=$(mktemp -d)/main.c
echo 'int main(void) { return 0; }' > "$source"
clang -arch arm64 -arch x86_64 -mmacosx-version-min=15.0 -o "$app/Contents/MacOS/anycomputer-cli" "$source"
install -m 755 "$cli" "$app/Contents/Helpers/anycomputer"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>anycomputer-cli</string>
  <key>CFBundleIdentifier</key><string>$id</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>anycomputer-cli</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>15.0</string>
</dict></plist>
PLIST
# Apple only notarizes code with the hardened runtime, which Xcode keeps from
# these signatures.
codesign --force --sign - --options runtime --identifier $id "$app/Contents/Helpers/anycomputer"
codesign --force --sign - --options runtime "$app"

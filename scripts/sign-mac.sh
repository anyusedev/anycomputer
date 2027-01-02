#!/usr/bin/env bash
# Sign and notarize the Mac app and the CLI inside it, and pack them for a
# release. The CLI is also packed on its own, and goes into the extension for
# Claude Desktop, with the one for Windows.
#
#   scripts/sign-mac.sh <folder with anycomputer.app> <version> <folder for the packages>
#
# The last folder has to have anycomputer-cli-windows-x86_64.exe already.
#
# Needs a Developer ID Application certificate with its private key, as base64 of
# a .p12 file, in APPLE_CERTIFICATE, and its APPLE_CERTIFICATE_PASSWORD. For the
# notarization, it needs an App Store Connect API key: its ID in APPLE_API_KEY,
# the APPLE_API_ISSUER, and the .p8 file's content in APPLE_API_KEY_P8.
set -euo pipefail
unsigned=$(cd "$1" && pwd -P) version=$2
mkdir -p "$3"
packages=$(cd "$3" && pwd -P)
cd "$(dirname "$0")/.."
# The Mac permissions that people granted only last for as long as this team
# signs the app, with this identifier.
team=EV27867DV2 app_id=dev.anyuse.anycomputer cli_id=dev.anyuse.anycomputer.cli
fail() { echo "$*" >&2; exit 1; }

for file in anycomputer.app anycomputer.app/Contents/MacOS/anycomputer; do
  if [ ! -e "$unsigned/$file" ] || [ -L "$unsigned/$file" ]; then fail "$unsigned/$file is missing, or a link."; fi
done
[ -f "$packages/anycomputer-cli-windows-x86_64.exe" ] || fail "The CLI for Windows is missing."

# The keychains that are searched now, to put them back in the end.
list=$(security list-keychains -d user | sed 's/^ *"//; s/"$//')
[ -n "$list" ] || fail "There is no list of keychains."
keychains=()
while IFS= read -r line; do keychains+=("$line"); done <<< "$list"

work=$(cd "$(mktemp -d)" && pwd -P)
keychain=$work/release.keychain-db
cleanup() {
  hdiutil detach -quiet "$work/mounted" 2>/dev/null || true
  security list-keychains -d user -s "${keychains[@]}" || true
  security delete-keychain "$keychain" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

# --- The certificate, in a keychain of its own

umask 077
password=$(uuidgen)
base64 -d <<< "$APPLE_CERTIFICATE" > "$work/certificate.p12"
printf '%s\n' "$APPLE_API_KEY_P8" > "$work/notarization.p8"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -t 7200 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$work/certificate.p12" -k "$keychain" -P "$APPLE_CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null
rm "$work/certificate.p12"
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" "${keychains[@]}"
# By its hash, as another keychain may have a certificate of the same name.
identity=$(security find-identity -v -p codesigning "$keychain" \
  | sed -n "s/^ *1) \([0-9A-F]*\) \"Developer ID Application: .*($team)\"\$/\1/p")
[ -n "$identity" ] || fail "There is no Developer ID Application certificate of team $team."
umask 022

sign() { codesign --force --options runtime --timestamp --keychain "$keychain" -s "$identity" "$@"; }
notarize() { # <file>
  local result status
  result=$(xcrun notarytool submit "$1" --wait --timeout 30m --output-format json \
    --key "$work/notarization.p8" --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER") || fail "$result"
  status=$(jq -r .status <<< "$result")
  if [ "$status" != Accepted ]; then
    xcrun notarytool log "$(jq -r .id <<< "$result")" \
      --key "$work/notarization.p8" --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER" >&2 || true
    fail "Apple did not notarize $(basename "$1"): $status"
  fi
}

# --- The app and the CLI

mkdir -p "$work/both" "$work/bundle/macos" "$work/bundle/dmg" "$work/disk" "$work/check" "$work/check-mcpb" "$work/mounted"
ditto "$unsigned/anycomputer.app" "$work/both/anycomputer.app"
app=$work/both/anycomputer.app
install -m 755 "$app/Contents/MacOS/anycomputer" "$work/both/anycomputer"
# The CLI first, as the app's signature covers it. The app keeps this signature.
sign --identifier $cli_id "$work/both/anycomputer"
install -m 755 "$work/both/anycomputer" "$app/Contents/MacOS/anycomputer"
sign "$app"
echo "Notarizing the app and the CLI"
ditto -c -k "$work/both" "$work/both.zip"
notarize "$work/both.zip"
xcrun stapler staple -q "$app"

# The names that package.sh looks for.
ditto "$app" "$work/bundle/macos/anycomputer.app"
ditto "$app" "$work/disk/anycomputer.app"
ln -s /Applications "$work/disk/Applications"
dmg=$work/bundle/dmg/anycomputer.dmg
hdiutil create -quiet -volname anycomputer -srcfolder "$work/disk" -format UDZO "$dmg"
sign --identifier $app_id.dmg "$dmg"
echo "Notarizing the disk image"
notarize "$dmg"
rm "$work/notarization.p8"
xcrun stapler staple -q "$dmg"
scripts/package.sh "$work" "$work/both/anycomputer" "$packages"
scripts/package-mcpb.sh "$work/both/anycomputer" "$packages/anycomputer-cli-windows-x86_64.exe" "$packages/anycomputer.mcpb"

# --- What Macs check before they open it, on the copies that people download

check() { # <file> <identifier>
  codesign --verify --strict \
    -R="anchor apple generic and certificate leaf[subject.OU] = $team and identifier \"$2\"" "$1"
  codesign --verify -R=notarized --check-notarization "$1"
}
check_app() { # <app>
  check "$1" $app_id
  check "$1/Contents/MacOS/anycomputer" $cli_id
  xcrun stapler validate -q "$1"
  spctl --assess --type execute "$1"
  [ "$(plutil -extract CFBundleShortVersionString raw "$1/Contents/Info.plist")" = "$version" ] \
    || fail "$1 is not version $version."
}
tar -xzf "$packages/anycomputer-macos.app.tar.gz" -C "$work/check"
tar -xzf "$packages/anycomputer-cli-macos.tar.gz" -C "$work/check"
check_app "$work/check/anycomputer.app"
check "$work/check/anycomputer" $cli_id
unzip -q "$packages/anycomputer.mcpb" -d "$work/check-mcpb"
check "$work/check-mcpb/server/anycomputer" $cli_id
check "$packages/anycomputer-macos.dmg" $app_id.dmg
spctl --assess --type open --context context:primary-signature "$packages/anycomputer-macos.dmg"
xcrun stapler validate -q "$packages/anycomputer-macos.dmg"
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$work/mounted" "$packages/anycomputer-macos.dmg"
check_app "$work/mounted/anycomputer.app"
echo "The Mac packages are signed and notarized."

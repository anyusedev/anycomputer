#!/usr/bin/env bash
# Sign the packages in a folder with both update keys, and write the file next to
# them that tells the app and `anycomputer update` about them.
#
#   scripts/sign-packages.sh <version> <folder> <address the packages will have>
#
# Needs minisign 2 and UPDATE_KEYS, the line that scripts/update-keys.sh makes.
set -euo pipefail
version=$1 folder=$(cd "$2" && pwd) address=$3
cd "$(dirname "$0")/.."
. scripts/update-keys-lib.sh
secret=$(mktemp -d)
trap 'rm -rf "$secret"' EXIT
unpack_secret "$UPDATE_KEYS" "$secret"

package() { # <file> <platform>...; skipped if there is no such file
  local file=$1 platform
  shift
  [ -f "$folder/$file" ] || return 0
  sign "$secret" "$folder/$file" "$version" || return 1
  for platform in "$@"; do
    # Tauri wants its signature in base64 once more.
    jq -n --arg platform "$platform" --arg url "$address/$file" \
      --rawfile ed25519 "$folder/$file.minisig" --rawfile post_quantum "$folder/$file.minisig2" \
      '{($platform): {url: $url, signature: ($ed25519 | @base64), post_quantum_signature: $post_quantum}}'
  done
}

platforms=$(
  # Or a package that can't be signed would only be left out.
  set -e
  package anycomputer-macos.app.tar.gz darwin-aarch64 darwin-x86_64
  package anycomputer-linux-x86_64.AppImage linux-x86_64-appimage
  package anycomputer-linux-x86_64.deb linux-x86_64-deb
  package anycomputer-windows-x86_64-setup.exe windows-x86_64-nsis
  package anycomputer-cli-macos.tar.gz cli-macos-aarch64 cli-macos-x86_64
  package anycomputer-cli-linux-x86_64.tar.gz cli-linux-x86_64
  package anycomputer-cli-windows-x86_64.exe cli-windows-x86_64
)
[ -n "$platforms" ] || { echo "There are no packages in $folder." >&2; exit 1; }
signature() { sed -n 2p "$1" | tr -d '\r'; }
for file in "$folder"/*.minisig; do break; done
latest=$folder/$(latest_name "$(signature "$file")" "$(signature "${file}2")")
jq -s --arg version "$version" '{version: $version, platforms: add}' <<< "$platforms" > "$latest"

# The release that changes the keys: copies of it have the next ones already.
export_build_keys
next=$folder/$(latest_name $ANYCOMPUTER_PUBLIC_KEYS)
[ "$next" = "$latest" ] || cp "$latest" "$next"
# Copies with older keys stay on the release that gives them the next ones.
for older in "${KEY_CHANGES:-scripts/key-changes}"/latest-*.json; do
  [ -f "$older" ] || continue
  if [ -e "$folder/$(basename "$older")" ]; then echo "$older is for the keys in use." >&2; exit 1; fi
  cp "$older" "$folder"
done

#!/usr/bin/env bash
# Sign the packages in a folder with the update key, and write the latest.json
# next to them that tells the app and `anycomputer update` about them.
#
#   scripts/sign-packages.sh <version> <folder> <address the packages will have>
#
# Needs TAURI_SIGNING_PRIVATE_KEY and TAURI_SIGNING_PRIVATE_KEY_PASSWORD.
set -euo pipefail
version=$1 folder=$(cd "$2" && pwd) address=$3
# npx would rather run a copy of the package from around the current folder, or
# from a folder above it that looks like a project. So this is a project itself.
cd "$(mktemp -d)"
echo '{}' > package.json

package() { # <file> <platform>...; skipped if there is no such file
  local file=$1 platform
  shift
  [ -f "$folder/$file" ] || return 0
  # The same version as in release.yml. It gets to see the key.
  npx -y @tauri-apps/cli@2.13.1 signer sign --app-version "$version" "$folder/$file" >&2
  for platform in "$@"; do
    jq -n --arg platform "$platform" --arg url "$address/$file" --rawfile signature "$folder/$file.sig" \
      '{($platform): {url: $url, signature: ($signature | rtrimstr("\n"))}}'
  done
}

platforms=$(
  package anycomputer-macos.app.tar.gz darwin-aarch64 darwin-x86_64
  package anycomputer-linux-x86_64.AppImage linux-x86_64-appimage
  package anycomputer-linux-x86_64.deb linux-x86_64-deb
  package anycomputer-windows-x86_64-setup.exe windows-x86_64-nsis
  package anycomputer-cli-macos.tar.gz cli-macos-aarch64 cli-macos-x86_64
  package anycomputer-cli-linux-x86_64.tar.gz cli-linux-x86_64
  package anycomputer-cli-windows-x86_64.exe cli-windows-x86_64
)
jq -s --arg version "$version" '{version: $version, platforms: add}' <<< "$platforms" > "$folder/latest.json"

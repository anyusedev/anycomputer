#!/usr/bin/env bash
# Check the packages in a folder the way installed copies do: both signatures of
# each have to fit its file, the version, and the public keys. With a wrong key,
# copies could never update again.
#
#   scripts/verify-packages.sh <version> <folder> [<file with the public keys>]
#
# Needs minisign 2.
set -euo pipefail
version=$1 folder=$(cd "$2" && pwd) keys=${3:-}
cd "$(dirname "$0")/.."
. scripts/update-keys-lib.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -z "$keys" ]; then
  keys=scripts/update-keys.pub
  for file in $keys scripts/next-update-keys.pub; do
    [ ! -f $file ] || verify_public_keys $file "$work"
  done
fi
keys=$(read_public_keys "$keys")
latest=$folder/$(latest_name $keys)
[ "$(jq -r .version "$latest")" = "$version" ] || { echo "$latest is missing, or not for $version." >&2; exit 1; }
jq -e '.platforms | length > 0' "$latest" >/dev/null || { echo "$latest lists no packages." >&2; exit 1; }

jq -r '.platforms | to_entries[] |
  [.key, (.value.url | split("/") | last), .value.signature, (.value.post_quantum_signature | @base64)] | @tsv' \
  "$latest" | tr -d '\r' | while IFS=$'\t' read -r platform file ed25519 post_quantum; do
  base64 -d <<< "$ed25519" > "$work/ed25519"
  base64 -d <<< "$post_quantum" > "$work/post-quantum"
  verify "$keys" "$folder/$file" "$version" "$work/ed25519" "$work/post-quantum" || exit 1
  echo "$platform: $file"
done

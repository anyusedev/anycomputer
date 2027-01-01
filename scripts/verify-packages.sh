#!/usr/bin/env bash
# Check the packages in a folder the way installed copies do: every signature in
# latest.json has to fit its file, the version, and the public key that the
# release was built with. With the wrong key, they could never update again.
#
#   scripts/verify-packages.sh <version> <folder>
#
# Needs minisign, and ANYCOMPUTER_UPDATE_KEY.
set -euo pipefail
version=$1 folder=$2
key=$(base64 -d <<< "$ANYCOMPUTER_UPDATE_KEY" | tail -n 1)
[ "$(jq -r .version "$folder/latest.json")" = "$version" ]

jq -r '.platforms | to_entries[] | [.key, (.value.url | split("/") | last), .value.signature] | @tsv' \
  "$folder/latest.json" | while IFS=$'\t' read -r platform file signature; do
  comment=$(minisign -V -Q -P "$key" -m "$folder/$file" -x <(base64 -d <<< "$signature"))
  grep -q $'\t'"file:$file"$'\t'"version:$version\$" <<< "$comment" || {
    echo "$platform: signed for something else: $comment" >&2
    exit 1
  }
  echo "$platform: $file"
done

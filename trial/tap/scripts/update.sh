#!/usr/bin/env bash
# Point the cask at the latest published release of anycomputer, if it is newer
# than its version. Before that, check that both update keys of anycomputer signed
# the app, as the app does before it updates itself. So a file that someone swapped
# on the release can't get in here.
#
#   scripts/update.sh          change the cask
#   scripts/update.sh --check  only print the new version, if there is one
#
# Needs minisign 2, except with --check.
set -euo pipefail
cd "$(dirname "$0")/.."
cask=Casks/anycomputer.rb
file=anycomputer-macos.app.tar.gz
releases=https://github.com/anyusedev/anycomputer/releases
fail() { echo "$*" >&2; exit 1; }

# This address leads to the latest release, or to the list if there is none.
latest=$(curl -sSf --retry 3 -o /dev/null -w '%{redirect_url}' "$releases/latest")
[ "$latest" != "$releases" ] || { echo "There is no release yet." >&2; exit 0; }
# It goes into the cask, which is code, so nothing but digits and dots.
[[ $latest =~ ^"$releases"/tag/v([0-9]+\.[0-9]+\.[0-9]+)$ ]] || fail "Unexpected address of the latest release: $latest"
version=${BASH_REMATCH[1]}
current=$(sed -n 's/^  version "\(.*\)"$/\1/p' $cask)
[ "$version" != "$current" ] || exit 0
[ "$(printf '%s\n' "$version" "$current" | sort -V | tail -1)" = "$version" ] \
  || fail "The latest release, $version, is older than $current."
if [ "${1:-}" = --check ]; then echo "$version"; exit; fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
{ read -r ed25519; read -r post_quantum; } < scripts/update-keys.pub
# How keys of each kind start: one can't stand in for the other.
[[ $ed25519 == RW* && $post_quantum == U0* ]] || fail "scripts/update-keys.pub has to have an Ed25519 key, then an SLH-DSA key."
for name in "$file" "$file.minisig" "$file.minisig2"; do
  curl -sSfL --retry 3 -o "$work/$name" "$releases/download/v$version/$name"
done
verify() { # <public key> <signature>
  local comment
  comment=$(minisign -V -Q -P "$1" -m "$work/$file" -x "$work/$2") || fail "$file isn't signed by anycomputer."
  # An old file of ours has a good signature too.
  [[ $comment == *$'\t'"file:$file"$'\t'"version:$version" ]] || fail "$file is signed for something else: $comment"
}
verify "$ed25519" "$file.minisig"
verify "$post_quantum" "$file.minisig2"
sha256=$(openssl dgst -sha256 -r "$work/$file" | cut -d ' ' -f 1)

sed "s/^  version \".*\"$/  version \"$version\"/; s/^  sha256 \".*\"$/  sha256 \"$sha256\"/" $cask > "$work/cask"
for line in "  version \"$version\"" "  sha256 \"$sha256\""; do
  grep -qxF "$line" "$work/cask" || fail "Can't change $cask."
done
cat "$work/cask" > $cask
echo "The cask is at $version."

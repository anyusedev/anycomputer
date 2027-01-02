#!/usr/bin/env bash
# Keep the secret update keys in Apple's Passwords app, which syncs, and give
# them to GitHub, which signs releases with them but never shows them again. See
# "Release a version" in README.md. Runs on a Mac.
#
#   scripts/update-keys.sh new      make new keys, and save them in Passwords
#   scripts/update-keys.sh check    whether Passwords has the right keys
#   scripts/update-keys.sh upload   the same, and give it to GitHub
#   scripts/update-keys.sh switch <version>
#                                   to the next keys, after the release that gave them to copies
#
# The keys are one line in the password field of an entry. Scripts can't read what
# Passwords syncs, so it goes through the clipboard. It is never printed.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/update-keys-lib.sh
fail() { echo "$*" >&2; exit 1; }
[[ $(minisign -v) == "minisign 2."* ]] || fail "Install minisign 2 with Homebrew."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

copy() { # puts its input on the clipboard, but not on other devices or in clipboard histories
  osascript -l JavaScript -e '
    ObjC.import("AppKit");
    const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
    const text = $.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding);
    const board = $.NSPasteboard.generalPasteboard;
    board.prepareForNewContentsWithOptions(1 /* NSPasteboardContentsCurrentHostOnly */);
    board.setStringForType(text, "public.utf8-plain-text");
    board.setStringForType("", "org.nspasteboard.ConcealedType");' >/dev/null
}
clear_clipboard() { pbcopy < /dev/null; }
# Whatever happens from then on, the line doesn't stay there.
clear_clipboard_at_exit() { trap 'rm -rf "$work"; clear_clipboard' EXIT; }
ask() { # <text> [<another button>]: wait for the person; fails if they click the other button
  local buttons='{"Cancel", "Done"}' answer
  [ $# = 1 ] || buttons="{\"Cancel\", \"$2\", \"Done\"}"
  answer=$(osascript -e 'on run {message}' -e 'activate' \
    -e "display dialog message with title \"anycomputer update keys\" buttons $buttons default button \"Done\" cancel button \"Cancel\"" \
    -e 'end run' "$1") || fail "Cancelled."
  [[ $answer == *:Done ]]
}
check() { # <files with public keys>...; sets $secret to the line on the clipboard, and $found to the file it fits
  local text
  why="The clipboard doesn't have the whole line."
  text=$(pbpaste)
  # Also if it is only a part of the line, which still has secrets.
  if [[ ${#text} -ge 50 && $text != *[[:space:]]* ]]; then clear_clipboard_at_exit; fi
  secret=$text
  unpack_secret "$secret" "$work" 2>/dev/null || return 1
  for found in "$@"; do
    [ -f "$found" ] || continue
    cp "$found" "$work/public-keys"
    sign "$work" "$work/public-keys" 0.0.0 2>/dev/null || break
    why="These aren't the keys in $*."
    if verify "$(read_public_keys "$found")" "$work/public-keys" 0.0.0 "$work"/public-keys.minisig{,2} 2>/dev/null; then
      rm "$work"/*.key
      return 0
    fi
  done
  rm "$work"/*.key
  return 1
}
check_saved() { # <message> <files with public keys>...: has the person copy the saved line, until it is right
  local message=$1
  shift
  while ask "$message"; ! check "$@"; do
    message="$why

Copy the password of the entry in Passwords again, then click Done. If it wasn't saved completely, click Cancel."
  done
}
copy_entry="Copy the password of the entry \"anycomputer update keys\" in Passwords, then click Done."
current=scripts/update-keys.pub
next=scripts/next-update-keys.pub

case ${1:-} in
  new)
    public=$current
    # Installed copies trust those, so the next release still needs them.
    [ ! -f $public ] || public=$next
    [ ! -f $public ] || fail "There already are new keys: $public"
    new_keys "$work"
    clear_clipboard_at_exit
    # Not in a file while a dialog waits.
    secret=$(cat "$work/secret.txt")
    rm "$work"/*.key "$work/secret.txt"
    open -a Passwords
    label="anycomputer update keys $(date '+%Y-%m-%d %H:%M')"
    while
      printf %s "$secret" | copy
      ! ask "In Passwords, add a new password, and paste into its password field first. The line is already copied. Then type the rest by hand:

Website or label: $label
User name: release

Save it, and only then click Done. If you copied something else in between, click Copy again." "Copy again"
    do :; done
    # Only what was saved counts from here on.
    secret=
    clear_clipboard
    check_saved "Now copy the password of that entry in Passwords, then click Done. This checks that it was saved completely." \
      "$work/public.txt"
    cp "$work/public.txt" $public
    for signature in minisig minisig2; do cp "$work/public-keys.$signature" $public.$signature; done
    echo "Passwords has the new update keys, and they sign correctly. Their public halves are in $public" ;;
  check)
    check_saved "$copy_entry" $current $next
    echo "The line has the keys in $found, and they sign correctly." ;;
  upload)
    check_saved "$copy_entry" $current
    printf %s "$secret" | gh secret set UPDATE_KEYS --repo anyusedev/anycomputer --env release
    echo "GitHub has the update keys, and they sign correctly." ;;
  switch)
    version=${2:?"usage: scripts/update-keys.sh switch <version>"}
    [ -f $next ] || fail "There are no next keys."
    [ "$(gh release view "v$version" --repo anyusedev/anycomputer --json isDraft --jq .isDraft)" = false ] \
      || fail "Publish version $version first."
    gh release download "v$version" --repo anyusedev/anycomputer --dir "$work/release"
    # Copies with the current keys have to accept it, and it has to give them the next ones.
    scripts/verify-packages.sh "$version" "$work/release"
    latest=$(latest_name $(read_public_keys $current))
    cmp "$work/release/$latest" "$work/release/$(latest_name $(read_public_keys $next))" \
      || fail "Version $version was built without the next keys."
    mkdir -p scripts/key-changes
    cp "$work/release/$latest" scripts/key-changes
    for file in $next{,.minisig,.minisig2}; do mv $file ${file/next-/}; done
    echo "Merge this, and run \`scripts/update-keys.sh upload\` with the line of the new keys, before the next release." ;;
  *) fail "usage: scripts/update-keys.sh new | check | upload | switch <version>" ;;
esac

#!/usr/bin/env bash
# Keep the secret update keys in Apple's Passwords app, which syncs, and give
# them to GitHub, which signs releases with them but never shows them again. See
# "Release a version" in README.md. Runs on a Mac.
#
#   scripts/update-keys.sh new      make new keys, and save them in Passwords
#   scripts/update-keys.sh check    whether the line copied from Passwords has the right keys
#   scripts/update-keys.sh upload   the same, and give it to GitHub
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
    board.prepareForNewContentsWithOptions($.NSPasteboardContentsCurrentHostOnly);
    board.setStringForType(text, "public.utf8-plain-text");
    board.setStringForType("", "org.nspasteboard.ConcealedType");' >/dev/null
}
clear_clipboard() { pbcopy < /dev/null; }
# Whatever happens from then on, the line doesn't stay there.
clear_clipboard_at_exit() { trap 'rm -rf "$work"; clear_clipboard' EXIT; }
ask() { # <text>: wait for the person
  osascript -e 'on run {message}' \
    -e 'display dialog message with title "anycomputer update keys" buttons {"Cancel", "Done"} default button "Done"' \
    -e 'end run' "$1" >/dev/null || fail "Cancelled."
}
check() { # <file with public keys>: signs something with the line on the clipboard, and leaves the line in $secret
  secret=$(pbpaste | tr -d '[:space:]')
  [[ $secret != *$secret_prefix* ]] || clear_clipboard_at_exit
  unpack_secret "$secret" "$work" 2>/dev/null || fail "Copy the password of the entry in Passwords, and try again."
  echo test > "$work/test"
  sign "$work" "$work/test" 0.0.0 2>/dev/null || fail "The line on the clipboard is damaged."
  verify "$(read_public_keys "$1")" "$work/test" 0.0.0 "$work/test.minisig" "$work/test.minisig2" \
    || fail "These aren't the keys in $1."
}

case ${1:-} in
  new)
    public=scripts/update-keys.pub
    # Installed copies trust those, so the next release still needs them.
    [ ! -f $public ] || public=scripts/next-update-keys.pub
    [ ! -f $public ] || fail "There already are new keys: $public"
    new_keys "$work"
    clear_clipboard_at_exit
    copy < "$work/secret.txt"
    open -a Passwords
    ask "In Passwords, add a new password:

Website or label: anycomputer update keys $(date +%Y-%m-%d)
User name: release
Password: paste it

Save it, then click Done."
    # What was saved counts, not what was pasted.
    clear_clipboard
    ask "Now copy the password of that entry in Passwords, then click Done. This checks that it was saved completely."
    check "$work/public.txt"
    cp "$work/public.txt" $public
    echo "Passwords has the new update keys, and they sign correctly. Their public halves are in $public" ;;
  check)
    check scripts/update-keys.pub
    echo "These are the right update keys, and they sign correctly." ;;
  upload)
    check scripts/update-keys.pub
    printf %s "$secret" | gh secret set UPDATE_KEYS --repo anyusedev/anycomputer --env release
    echo "GitHub has the update keys, and they sign correctly." ;;
  *) fail "usage: scripts/update-keys.sh new | check | upload" ;;
esac

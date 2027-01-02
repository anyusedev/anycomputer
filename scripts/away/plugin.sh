#!/usr/bin/env bash
# PROTOTYPE. Install the plug-in that lets an allowed job unlock this Mac, or
# remove it. Never install it on a Mac that somebody uses: a mistake could lock
# them out, let somebody in, or damage their saved passwords. It has known holes:
# see crates/away/README.md.
#
#   sudo scripts/away/plugin.sh install <AnycomputerAway.bundle> <anycomputer-guard> <uid> --this-mac-is-throwaway
#   sudo "/Library/Application Support/anycomputer/away/plugin.sh" remove
#
# If the password doesn't unlock the Mac any more, restart it: the plug-in has no
# part in logging in. Then run `remove`.
set -euo pipefail
# Only for the test, which also brings its own `security` and `codesign`.
root=${AWAY_TEST_ROOT:-}
right=system.login.screensaver
ours=dev.anyuse.anycomputer.away
plugin=$root/Library/Security/SecurityAgentPlugins/AnycomputerAway.bundle
home="$root/Library/Application Support/anycomputer/away"
requirement=${ANYCOMPUTER_AWAY_PLUGIN_REQUIREMENT:-"anchor apple generic and identifier \"dev.anyuse.anycomputer.away\" and certificate leaf[subject.OU] = \"EV27867DV2\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"}

fail() { echo "$*" >&2; exit 1; }
[ "$(id -u)" = 0 ] || fail "Run this with sudo."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

read_rule() { security authorizationdb read "$right" > "$1" 2>/dev/null && [ -s "$1" ]; }

# Our entry goes first, then what it stands for, then the files. So there is
# never an entry without them.
remove() { # <guard>
  read_rule "$work/now.plist" || { echo "Can't read the unlock rule. Nothing was removed." >&2; return 1; }
  if "$1" rule has "$work/now.plist" 2>/dev/null; then
    "$1" rule remove "$work/now.plist" > "$work/without.plist" || return 1
    security authorizationdb write "$right" < "$work/without.plist" 2>/dev/null || true
    if ! read_rule "$work/after.plist" || ! "$1" rule same "$work/after.plist" "$work/without.plist"; then
      echo "THE UNLOCK RULE STILL HAS OUR ENTRY. The plug-in was left in place, as the entry needs it." >&2
      echo "To get macOS's own rule back: sudo security authorizationdb write $right use-login-window-ui" >&2
      return 1
    fi
  fi
  if security authorizationdb read "$ours" >/dev/null 2>&1; then
    security authorizationdb remove "$ours" >/dev/null 2>&1 || true
    if security authorizationdb read "$ours" >/dev/null 2>&1; then
      echo "Our entry is out of the unlock rule, but $ours can't be removed. Run this again." >&2
      return 1
    fi
  fi
  rm -rf "$plugin" || return 1
}

case ${1:-} in
  install)
    [ $# = 5 ] && [ "$5" = --this-mac-is-throwaway ] || fail "Only for a throwaway Mac. See the top of this file."
    bundle=$2 guard=$3 uid=$4
    [[ $uid =~ ^[1-9][0-9]*$ ]] || fail "$uid is not a user's ID."
    [ -d "$bundle" ] && [ -x "$guard" ] || fail "The bundle or the guard is missing."
    [ ! -e "$plugin" ] && ! security authorizationdb read "$ours" >/dev/null 2>&1 \
      || fail "It is installed already, at least in part. Remove it first."
    read_rule "$work/before.plist" || fail "Can't read the unlock rule."
    "$guard" rule add "$work/before.plist" > "$work/with.plist" || fail "This Mac's unlock rule isn't one that we know."
    "$guard" rule right "$work/before.plist" > "$work/right.plist"

    # Copied first and then checked, so that nobody can change it in between.
    mkdir -p "$home" "$(dirname "$plugin")"
    rm -rf "$home/new"
    mkdir -m 700 "$home/new"
    cp -R "$bundle" "$home/new/AnycomputerAway.bundle"
    cp "$guard" "$home/new/anycomputer-guard"
    cp "$0" "$home/new/plugin.sh"
    chown -R 0:0 "$home/new"
    chmod -R u=rwX,go=rX "$home/new"
    codesign --verify --strict "-R=$requirement" "$home/new/AnycomputerAway.bundle" \
      || { rm -rf "$home/new"; fail "The plug-in isn't signed by anycomputer."; }
    cp "$work/before.plist" "$home/rule-before-install.plist"
    # `remove` has to work after the app is gone.
    mv "$home/new/anycomputer-guard" "$home/new/plugin.sh" "$home/"
    # Only this user can put the guard's socket here.
    mkdir -p "$home/$uid"
    chown "$uid" "$home/$uid"
    chmod 700 "$home/$uid"

    undo() {
      trap - ERR
      set +e
      echo "The installation failed. Undoing it." >&2
      remove "$home/anycomputer-guard" && rm -rf "$home" && rmdir "$(dirname "$home")" 2>/dev/null
      exit 1
    }
    trap undo ERR
    mv "$home/new/AnycomputerAway.bundle" "$plugin"
    rmdir "$home/new"
    security authorizationdb write "$ours" < "$work/right.plist" 2>/dev/null
    security authorizationdb read "$ours" > "$work/right-after.plist" 2>/dev/null
    security authorizationdb write "$right" < "$work/with.plist" 2>/dev/null
    read_rule "$work/after.plist"
    "$home/anycomputer-guard" rule same "$work/after.plist" "$work/with.plist"
    trap - ERR
    echo "Installed. Now lock this Mac, and check that the password still unlocks it."
    ;;
  remove)
    [ -x "$home/anycomputer-guard" ] || fail "It isn't installed."
    remove "$home/anycomputer-guard"
    rm -rf "$home"
    rmdir "$(dirname "$home")" 2>/dev/null || true
    echo "Removed."
    ;;
  *) fail "install or remove? See the top of this file." ;;
esac

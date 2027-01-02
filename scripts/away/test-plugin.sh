#!/usr/bin/env bash
# Tests plugin.sh against a folder and a made-up `security` and `codesign`. It
# changes nothing on this computer, and runs on Linux too. Run it as root.
#
#   scripts/away/test-plugin.sh <anycomputer-guard>
set -euo pipefail
guard=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/in/AnycomputerAway.bundle/Contents/MacOS"
touch "$work/in/AnycomputerAway.bundle/Contents/MacOS/AnycomputerAway"

# Keeps each rule in a file. BREAK is the number of the call that fails; with
# BREAK_ON=forever so do all later ones.
cat > "$work/bin/security" <<'S'
#!/usr/bin/env bash
n=$(($(cat "$DB/calls") + 1)); echo $n > "$DB/calls"
if [ "$n" = "${BREAK:-0}" ] || { [ "${BREAK_ON:-}" = forever ] && [ "${BREAK:-0}" != 0 ] && [ "$n" -gt "$BREAK" ]; }; then exit 1; fi
file=$DB/$3.plist
case $2 in
  read) [ -f "$file" ] && cat "$file" ;;
  write) cat > "$file.new" && mv "$file.new" "$file" ;;
  remove) rm "$file" ;;
esac
S
printf '#!/bin/sh\nexit ${BAD_SIGNATURE:-0}\n' > "$work/bin/codesign"
chmod +x "$work/bin/"*

entries() { for e in "$@"; do printf '<string>%s</string>' "$e"; done; }
rule() { # <any> <entry>...
  printf '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>class</key><string>rule</string>'
  [ -z "$1" ] || printf '<key>k-of-n</key><integer>%s</integer>' "$1"
  printf '<key>rule</key><array>%s</array></dict></plist>' "$(entries "${@:2}")"
}
fresh() {
  rm -rf "$work/mac" "$work/db"
  mkdir -p "$work/mac" "$work/db"
  echo 0 > "$work/db/calls"
  cp "$1" "$work/db/system.login.screensaver.plist"
}
run() { env PATH="$work/bin:$PATH" DB="$work/db" AWAY_TEST_ROOT="$work/mac" "${vars[@]}" "$@" > "$work/log" 2>&1; }
install() { run ./plugin.sh install "$work/in/AnycomputerAway.bundle" "$guard" 501 --this-mac-is-throwaway; }
remove() { run "$work/mac/Library/Application Support/anycomputer/away/plugin.sh" remove; }
now=$work/db/system.login.screensaver.plist
die() { echo "FAILED: $*"; cat "$work/log"; exit 1; }
same() { "$guard" rule same "$now" "$1" 2>/dev/null; }
has() { "$guard" rule has "$now" 2>/dev/null; }
clean() { same "$1" && [ ! -e "$work/db/dev.anyuse.anycomputer.away.plist" ] && [ -z "$(find "$work/mac" -name '*nycomputer*')" ]; }

ui=use-login-window-ui codex=com.openai.sky.CUAService.AuthorizationPlugin.remote
rule "" $ui > "$work/stock.plist"
rule 1 $codex $ui > "$work/codex.plist"
rule "" authenticate-session-owner > "$work/other.plist"
vars=(A=1)
for before in stock codex; do
  fresh "$work/$before.plist"
  install && has || die "install on $before"
  install && die "installed twice"
  has || die "a second install broke the first"
  remove && clean "$work/$before.plist" || die "remove on $before"
done

fresh "$work/stock.plist"
run ./plugin.sh install "$work/in/AnycomputerAway.bundle" "$guard" 501 && die "installed without the flag"
clean "$work/stock.plist" || die "changed something without the flag"
fresh "$work/other.plist"
install && die "accepted an unknown rule"
clean "$work/other.plist" || die "changed an unknown rule"
fresh "$work/stock.plist"
vars=(BAD_SIGNATURE=1); install && die "accepted a wrong signature"
same "$work/stock.plist" || die "changed the rule for a wrong signature"

# Whichever call fails, the rule never has our entry without its parts, and one
# more `remove` cleans up.
whole() { ! has || { [ -e "$work/db/dev.anyuse.anycomputer.away.plist" ] && [ -e "$work/mac/Library/Security/SecurityAgentPlugins/AnycomputerAway.bundle" ]; }; }
undone=0
for how in once forever; do
  for n in $(seq 1 12); do
    fresh "$work/codex.plist"
    vars=(BREAK=$n BREAK_ON=$how)
    if ! install; then
      undone=$((undone + 1))
      whole || die "install, call $n fails $how: a broken rule"
      if [ $how = once ]; then same "$work/codex.plist" || die "install, call $n fails once: not undone"; fi
    fi
    vars=(A=1); remove || true
    same "$work/codex.plist" || die "install, call $n fails $how: not clean afterwards"

    fresh "$work/codex.plist"
    install || die "install"
    echo 0 > "$work/db/calls"
    vars=(BREAK=$n BREAK_ON=$how); remove || true
    whole || die "remove, call $n fails $how: a broken rule"
    vars=(A=1); [ ! -e "$work/mac/Library/Application Support/anycomputer" ] || remove || true
    clean "$work/codex.plist" || [ -z "$(find "$work/mac" -name 'AnycomputerAway*')" ] && same "$work/codex.plist" \
      || die "remove, call $n fails $how: not clean after a second try"
  done
done
[ $undone -ge 8 ] || die "only $undone broken installations were tried"
echo "plugin.sh passed, with $undone broken installations"

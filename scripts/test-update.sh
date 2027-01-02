#!/usr/bin/env bash
# Test updating end to end on this system: build the app in an old and a new
# version, serve the new one from this machine, and check that the old one turns
# into it, and so does the CLI inside it. The update keys have changed since the
# old version, so it has to install the version in between first. It uses throwaway
# keys, and needs minisign 2 and a desktop (on Linux, an X server). Don't run it
# while anycomputer is running: it uses the same port and, except on Linux, the
# same data folder.
set -euo pipefail
cd "$(dirname "$0")/.."
old=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
# The last version signed with the old keys, and the first that knows the new ones.
change=98.0.0
new=99.0.0
port=8799
# Without symbolic links: a Mac app in such a path doesn't restart itself.
work=$(cd "$(mktemp -d)" && pwd -P)
release=$work/release
. scripts/update-keys-lib.sh
cp Cargo.toml Cargo.lock "$work"

case $(uname -s) in
  Darwin) os=macos ;;
  Linux) os=linux ;;
  *) os=windows ;;
esac

cleanup() {
  status=$?
  # Whatever version of the app is running by now.
  case $os in
    windows) taskkill //F //IM anycomputer-app.exe >/dev/null 2>&1 || true ;;
    *) pkill -x anycomputer-app || true ;;
  esac
  kill "${web:-}" $(cat "$work/input" "$work/new-input" "$work/other-input" 2>/dev/null) 2>/dev/null || true
  # `build` changes the version in these.
  cp "$work/Cargo.toml" "$work/Cargo.lock" .
  [ $status = 0 ] || { echo "--- app log"; cat "$work/app.log" 2>/dev/null; }
  rm -rf "$work" || true
}
trap cleanup EXIT

for name in old new other; do
  mkdir "$work/keys-$name"
  new_keys "$work/keys-$name"
done
old_latest=$(latest_name $(read_public_keys "$work/keys-old/public.txt"))
new_latest=$(latest_name $(read_public_keys "$work/keys-new/public.txt"))
export KEY_CHANGES=$work/key-changes
mkdir "$KEY_CHANGES"
export ANYCOMPUTER_UPDATE_URL=http://127.0.0.1:$port ANYCOMPUTER_UPDATE_TEST=1
# In a file, as npx on Windows cuts arguments off at a line break.
config=$work/config.json
echo '{"plugins": {"updater": {"dangerousInsecureTransportProtocol": true}}}' > "$config"

build() { # <version> <name of the keys that it accepts> <folder for the packages>
  ANYCOMPUTER_PUBLIC_KEYS=$(read_public_keys "$work/keys-$2/public.txt")
  export ANYCOMPUTER_PUBLIC_KEYS
  sed "s/^version = \".*\"$/version = \"$1\"/" "$work/Cargo.toml" > Cargo.toml
  rm -rf target/release/bundle
  case $os in macos) bundles=app ;; linux) bundles=appimage ;; windows) bundles=nsis ;; esac
  scripts/build-app.sh --bundles "$bundles" --config "$config"
  scripts/package.sh target/release "$3"
}

sign_packages() { # <version> <name of the keys to sign with> <folder> <address>
  UPDATE_KEYS=$(cat "$work/keys-$2/secret.txt") scripts/sign-packages.sh "$1" "$3" "$4" 2> "$work/sign.log" \
    || { cat "$work/sign.log"; return 1; }
}

build "$old" old "$work/old"
build "$change" new "$release/change"
# Also with the wrong keys, to mix the two: releases with only one signature of ours.
latest=$release/change/$old_latest
sign_packages "$change" other "$release/change" "$ANYCOMPUTER_UPDATE_URL/change"
mv "$release/change/$(latest_name $(read_public_keys "$work/keys-other/public.txt"))" "$work/other.json"
rm "$release/change/$new_latest"
sign_packages "$change" old "$release/change" "$ANYCOMPUTER_UPDATE_URL/change"
cp "$latest" "$work/good.json"
mix() { # <field that isn't ours>
  jq --arg field "$1" --slurpfile other "$work/other.json" \
    '.platforms |= with_entries(.value[$field] = $other[0].platforms[.key][$field])' "$work/good.json" > "$work/$1.json"
}
mix signature
mix post_quantum_signature
jq 'del(.platforms[].post_quantum_signature)' "$work/good.json" > "$work/missing.json"

scripts/verify-packages.sh "$change" "$release/change" "$work/keys-old/public.txt"
for bad in signature post_quantum_signature missing; do
  cp "$work/$bad.json" "$latest"
  if scripts/verify-packages.sh "$change" "$release/change" "$work/keys-old/public.txt"; then
    echo "accepted a bad release: $bad" >&2
    exit 1
  fi
done
cp "$work/good.json" "$latest"

# The change goes into every later release.
cp "$latest" "$KEY_CHANGES"
build "$new" new "$release"
sign_packages "$new" new "$release" "$ANYCOMPUTER_UPDATE_URL"
scripts/verify-packages.sh "$new" "$release" "$work/keys-new/public.txt"
ls "$release"
latest=$release/$old_latest
cmp "$latest" "$work/good.json"
jq '.platforms[] |= map_values(.[:60])' "$latest" "$release/$new_latest"
python3 -m http.server $port --bind 127.0.0.1 --directory "$release" 2>"$work/web.log" &
web=$!
for _ in $(seq 60); do
  if curl -sf -o /dev/null "$ANYCOMPUTER_UPDATE_URL/$old_latest"; then break; fi
  sleep 0.5
done

user_path() { # Windows only
  { reg query 'HKCU\Environment' //v Path 2>/dev/null || true; } | tr -d '\r' | sed -n 's/^ *Path  *REG_[A-Z_]*  *//p' | sed 's/;$//'
}
mkdir "$work/app"
# `binary` is the CLI inside the app.
case $os in
  macos)
    tar -xzf "$work/old/anycomputer-macos.app.tar.gz" -C "$work/app"
    app=$work/app/anycomputer.app/Contents/MacOS/anycomputer-app
    binary=$work/app/anycomputer.app/Contents/MacOS/anycomputer
    package=anycomputer-macos.app.tar.gz
    data="$HOME/Library/Application Support/dev.anyuse.anycomputer" ;;
  linux)
    app=$work/app/anycomputer.AppImage
    binary=$app
    package=anycomputer-linux-x86_64.AppImage
    cp "$work/old/anycomputer-linux-x86_64.AppImage" "$app"
    export XDG_DATA_HOME=$work/data
    data=$work/data/dev.anyuse.anycomputer ;;
  windows)
    path_before=$(user_path)
    "$work/old/anycomputer-windows-x86_64-setup.exe" //S
    app=$LOCALAPPDATA/anycomputer/anycomputer-app.exe
    binary=$LOCALAPPDATA/anycomputer/anycomputer.exe
    package=anycomputer-windows-x86_64-setup.exe
    data=$APPDATA/dev.anyuse.anycomputer
    user_path | grep -F '\anycomputer'
    [ "$(user_path)" = "${path_before:+$path_before;}$(cygpath -w "$LOCALAPPDATA/anycomputer")" ] ;;
esac
"$binary" --version | grep -F "$old"

mcp() { # <method> <params>; prints the reply, if the app answers
  curl -s --max-time 10 http://127.0.0.1:8765/mcp -H "Authorization: Bearer $(cat "$data/token")" \
    -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
    ${session:+-H "Mcp-Session-Id: $session"} -D "$work/headers" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}"
}
connect() { # <version>: wait up to four minutes for that version of the app to answer
  for _ in $(seq 120); do
    session=
    if [ -s "$data/token" ] && mcp initialize \
      '{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}' > "$work/reply" \
      && grep -q "\"version\":\"$1\"" "$work/reply"
    then
      session=$(tr -d '\r' < "$work/headers" | sed -n 's/^[Mm]cp-[Ss]ession-[Ii]d: //p')
      return
    fi
    sleep 2
  done
  echo "version $1 of the app doesn't answer" >&2
  return 1
}
act() { mcp tools/call '{"name":"computer_cursor_position","arguments":{}}'; }
stop_app() {
  case $os in
    windows) taskkill //F //IM anycomputer-app.exe >/dev/null ;;
    *) pkill -x anycomputer-app ;;
  esac
  for _ in $(seq 20); do
    curl -s -o /dev/null http://127.0.0.1:8765/mcp || return 0
    sleep 0.5
  done
}

refuses() { # <version>: it stays what it is when it is offered something bad
  "$app" > "$work/app.log" 2>&1 &
  connect "$1"
  for _ in $(seq 60); do
    if grep -q "Failed" "$work/app.log"; then break; fi
    sleep 1
  done
  grep "Installing" "$work/app.log"
  grep "Failed.*sign" "$work/app.log"
  connect "$1"
  stop_app
}

# While an agent is active, the app finds the update but leaves it alone.
"$app" > "$work/app.log" 2>&1 &
connect "$old"
for _ in $(seq 8); do
  act > "$work/reply"
  grep -q '"result"' "$work/reply"
  sleep 2
done
grep "Available.*automatic: true" "$work/app.log"
if grep "Installing" "$work/app.log"; then echo "updated while an agent was active" >&2; exit 1; fi
stop_app

# One signature of ours is not enough.
for bad in signature post_quantum_signature missing; do
  cp "$work/$bad.json" "$latest"
  refuses "$old"
done
cp "$work/good.json" "$latest"
# Neither is a package that was changed after signing.
cp "$release/change/$package" "$work/good"
echo >> "$release/change/$package"
refuses "$old"
cp "$work/good" "$release/change/$package"

# Once no agent is active, it becomes the new version, by way of the one that
# changed the keys. Control was paused before, so it still is.
# An AI tool has the CLI open all the while, which neither stops the update nor gets
# stopped by it. Afterwards, it still reaches the app.
requests() { # <process to stop with>
  echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}'
  echo '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  until [ -e "$work/updated" ]; do kill -0 "$1" 2>/dev/null || return 0; sleep 1; done
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"computer_cursor_position","arguments":{}}}'
}
expect_paused() { # <output of the CLI>: wait for the app's answer to the tool call
  for _ in $(seq 40); do
    if grep '"id":2.*paused' "$1"; then return; fi
    sleep 1
  done
  cat "$1"
  return 1
}
(sleep 900 & echo $! > "$work/input"; requests $!; wait) | "$binary" stdio > "$work/server.log" 2>&1 &
server=$!
if [ $os = windows ]; then
  # The person took the folder off the PATH, which updates have to respect.
  "$binary" windows-path remove
  [ "$(user_path)" = "$path_before" ]
fi
echo '{"paused": true}' > "$data/settings.json"
"$app" > "$work/app.log" 2>&1 &
connect "$new"
grep "Installing.*$change" "$work/app.log"
act > "$work/reply"
grep -i "paused" "$work/reply"
"$binary" --version | grep -F "$new"
touch "$work/updated"
expect_paused "$work/server.log"
kill -0 $server
if [ $os = macos ]; then codesign --verify --strict --deep "$work/app/anycomputer.app"; fi
echo "Updated from $old to $new by way of $change, and still paused."

# If the app isn't running, the CLI inside it starts it.
stop_app
(sleep 900 & echo $! > "$work/new-input"; requests $!; wait) | "$binary" stdio > "$work/new-server.log" 2>&1 &
expect_paused "$work/new-server.log"
connect "$new"
echo "Started by the CLI."

# It doesn't go back to an older version, whether that is announced as one or not.
stop_app
cp "$release/$new_latest" "$work/new.json"
cp "$release/change/$new_latest" "$release/$new_latest"
"$app" > "$work/app.log" 2>&1 &
connect "$new"
for _ in $(seq 60); do
  if grep -q "UpToDate" "$work/app.log"; then break; fi
  sleep 1
done
grep "UpToDate" "$work/app.log"
stop_app
jq '.version = "100.0.0"' "$work/new.json" > "$release/$new_latest"
refuses "$new"
grep "signed for version $new but .* 100.0.0" "$work/app.log"
cp "$work/new.json" "$release/$new_latest"

if [ $os = windows ]; then
  [ "$(user_path)" = "$path_before" ]
  "$binary" windows-path add
  user_path | grep -F '\anycomputer'
  # Somebody else's copy, such as the one in the extension for Claude Desktop.
  mkdir "$work/cli"
  cp "$binary" "$work/cli/anycomputer.exe"
  (sleep 900 & echo $! > "$work/other-input"; wait) | "$work/cli/anycomputer.exe" stdio > /dev/null 2>&1 &
  other=$!
  "$app" > "$work/app.log" 2>&1 &
  connect "$new"
  # It also has to stop the app and the CLI that are running.
  "$LOCALAPPDATA/anycomputer/uninstall.exe" //S
  # It goes on in the background.
  for _ in $(seq 60); do
    [ -d "$LOCALAPPDATA/anycomputer" ] || break
    sleep 1
  done
  if ls "$LOCALAPPDATA/anycomputer"; then echo "the uninstaller left files behind" >&2; exit 1; fi
  [ "$(user_path)" = "$path_before" ]
  if kill -0 $server 2>/dev/null; then echo "the CLI still runs after uninstalling" >&2; exit 1; fi
  kill -0 $other
  kill $other
  echo "Uninstalled."
fi

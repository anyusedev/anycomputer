#!/usr/bin/env bash
# Test updating end to end on this system: build the app and the CLI in an old
# and a new version, serve the new one from this machine, and check that the old
# ones turn into it. It uses a throwaway key, and needs a desktop (on Linux, an
# X server). Don't run it while anycomputer is running: it uses the same port
# and, except on Linux, the same data folder.
set -euo pipefail
cd "$(dirname "$0")/.."
old=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
new=99.0.0
port=8799
# Without symbolic links: a Mac app in such a path doesn't restart itself.
work=$(cd "$(mktemp -d)" && pwd -P)
release=$work/release
cp Cargo.toml Cargo.lock "$work"
tauri() { npx -y @tauri-apps/cli@2 "$@"; }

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
  kill "${web:-}" 2>/dev/null || true
  # `build` changes the version in these.
  cp "$work/Cargo.toml" "$work/Cargo.lock" .
  [ $status = 0 ] || { echo "--- app log"; cat "$work/app.log" 2>/dev/null; }
  rm -rf "$work" || true
}
trap cleanup EXIT

tauri signer generate --ci -p test -w "$work/key" >/dev/null 2>&1
ANYCOMPUTER_UPDATE_KEY=$(cat "$work/key.pub")
ANYCOMPUTER_UPDATE_URL=http://127.0.0.1:$port/latest.json
export ANYCOMPUTER_UPDATE_KEY ANYCOMPUTER_UPDATE_URL ANYCOMPUTER_UPDATE_TEST=1
# In a file, as npx on Windows cuts arguments off at a line break.
config=$work/config.json
jq -n --arg url "$ANYCOMPUTER_UPDATE_URL" --arg key "$ANYCOMPUTER_UPDATE_KEY" \
  '{plugins: {updater: {pubkey: $key, endpoints: [$url], dangerousInsecureTransportProtocol: true}}}' > "$config"

build() { # <version> <folder for the packages>
  sed "s/^version = \".*\"$/version = \"$1\"/" "$work/Cargo.toml" > Cargo.toml
  rm -rf target/release/bundle
  case $os in macos) bundles=app ;; linux) bundles=appimage ;; windows) bundles=nsis ;; esac
  (cd app && tauri build --bundles "$bundles" --config "$config")
  cargo build --release -p anycomputer-cli
  scripts/package.sh target/release "target/release/anycomputer$([ $os != windows ] || echo .exe)" "$2"
}

build "$old" "$work/old"
build "$new" "$release"
TAURI_SIGNING_PRIVATE_KEY=$(cat "$work/key") TAURI_SIGNING_PRIVATE_KEY_PASSWORD=test \
  scripts/sign-packages.sh "$new" "$release" "http://127.0.0.1:$port"
cat "$release/latest.json"
if command -v minisign >/dev/null; then
  scripts/verify-packages.sh "$new" "$release"
  # Another key must not pass.
  tauri signer generate --ci -p test -w "$work/other" >/dev/null 2>&1
  if ANYCOMPUTER_UPDATE_KEY=$(cat "$work/other.pub") scripts/verify-packages.sh "$new" "$release"; then
    echo "accepted the wrong key" >&2
    exit 1
  fi
fi
python3 -m http.server $port --bind 127.0.0.1 --directory "$release" 2>"$work/web.log" &
web=$!
for _ in $(seq 60); do
  if curl -sf -o /dev/null "$ANYCOMPUTER_UPDATE_URL"; then break; fi
  sleep 0.5
done

echo "--- CLI"
mkdir "$work/cli"
if [ $os = windows ]; then
  cli=$work/cli/anycomputer.exe
  cp "$work/old/anycomputer-cli-windows-x86_64.exe" "$cli"
else
  cli=$work/cli/anycomputer
  tar -xzf "$work"/old/anycomputer-cli-*.tar.gz -C "$work/cli"
fi
"$cli" --version | grep -F "$old"
# A package that was changed after signing must be refused.
for cli_package in "$release"/anycomputer-cli-*; do
  case $cli_package in *.sig) ;; *) break ;; esac
done
cp "$cli_package" "$work/good"
echo >> "$cli_package"
if "$cli" update 2> "$work/error"; then echo "installed a changed package" >&2; exit 1; fi
cat "$work/error"
grep -q "isn't signed by anycomputer" "$work/error"
"$cli" --version | grep -F "$old"
cp "$work/good" "$cli_package"
if [ $os = windows ]; then
  "$cli" update
else
  # Through a link, from another folder.
  mkdir "$work/bin"
  ln -s ../cli/anycomputer "$work/bin/anycomputer"
  (cd / && "$work/bin/anycomputer" update)
  [ -L "$work/bin/anycomputer" ]
fi
"$cli" --version | grep -F "$new"
"$cli" update | grep "latest version"

echo "--- App"
mkdir "$work/app"
case $os in
  macos)
    tar -xzf "$work/old/anycomputer-macos.app.tar.gz" -C "$work/app"
    app=$work/app/anycomputer.app/Contents/MacOS/anycomputer-app
    data="$HOME/Library/Application Support/dev.anyuse.anycomputer" ;;
  linux)
    app=$work/app/anycomputer.AppImage
    cp "$work/old/anycomputer-linux-x86_64.AppImage" "$app"
    export XDG_DATA_HOME=$work/data
    data=$work/data/dev.anyuse.anycomputer ;;
  windows)
    "$work/old/anycomputer-windows-x86_64-setup.exe" //S
    app=$LOCALAPPDATA/anycomputer/anycomputer-app.exe
    data=$APPDATA/dev.anyuse.anycomputer ;;
esac

mcp() { # <method> <params>; prints the reply, if the app answers
  curl -s --max-time 10 http://127.0.0.1:8765/mcp -H "Authorization: Bearer $(cat "$data/token")" \
    -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
    ${session:+-H "Mcp-Session-Id: $session"} -D "$work/headers" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}"
}
connect() { # <version>: wait up to two minutes for that version of the app to answer
  for _ in $(seq 60); do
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

# Once no agent is active, it becomes the new version. Control was paused
# before, so it still is.
echo '{"paused": true}' > "$data/settings.json"
"$app" > "$work/app.log" 2>&1 &
connect "$new"
act > "$work/reply"
grep -i "paused" "$work/reply"
echo "Updated from $old to $new, and still paused."

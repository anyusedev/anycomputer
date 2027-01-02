#!/usr/bin/env bash
# Build the app with the `anycomputer` binary inside it, so that the two are
# always installed and updated together.
#
#   scripts/build-app.sh [<argument for `tauri build`>...] [-- <argument for cargo>...]
#
# TAURI says how to run Tauri's command line, such as an exact version of it.
# The binary is left in target/app-binary too.
set -euo pipefail
cd "$(dirname "$0")/.."
tauri=${TAURI:-npx -y @tauri-apps/cli@2}

target=
cargo_args=()
args=("$@")
while [ $# -gt 0 ]; do
  case $1 in
    -t | --target) target=$2; shift 2 ;;
    --target=*) target=${1#*=}; shift ;;
    --) shift; cargo_args=("$@"); break ;;
    *) shift ;;
  esac
done

build() { # [--target <target>]...
  # The odd form is for the bash 3 of macOS, where an empty array counts as unset.
  cargo build --release -p anycomputer-cli "$@" ${cargo_args[@]+"${cargo_args[@]}"}
}
# Tauri looks for a file with the name of the target in it. It isn't in
# tauri.conf.json, as not even `cargo check` would work without the file then.
out=target/app-binary
rm -rf "$out"
mkdir -p "$out"
case $target in
  universal-apple-darwin)
    # It builds the app for each of the two, and then joins them.
    build --target aarch64-apple-darwin --target x86_64-apple-darwin
    for arch in aarch64 x86_64; do
      cp target/$arch-apple-darwin/release/anycomputer "$out/anycomputer-$arch-apple-darwin"
    done
    lipo -create -output "$out/anycomputer" "$out"/anycomputer-*
    cp "$out/anycomputer" "$out/anycomputer-$target" ;;
  *)
    build ${target:+--target "$target"}
    exe=
    [ ! -f "target/${target:+$target/}release/anycomputer.exe" ] || exe=.exe
    cp "target/${target:+$target/}release/anycomputer$exe" "$out/anycomputer$exe"
    cp "$out/anycomputer$exe" "$out/anycomputer-${target:-$(rustc -vV | sed -n 's/^host: //p')}$exe" ;;
esac

cd app
$tauri build --config src-tauri/bundle.conf.json ${args[@]+"${args[@]}"}

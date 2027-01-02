#!/usr/bin/env bash
# Sign what the release workflow built, and draft a GitHub release with it. Runs
# on the Mac that has the update key and is signed in to Xcode. See "Release a
# version" in README.md.
#
#   scripts/release.sh [--rehearse] <id of the workflow run>
#
# --rehearse does everything but the draft, also for a run on another branch.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=anyusedev/anycomputer
# The Mac permissions that people granted only last for as long as this team
# signs the app.
team=EV27867DV2
key=$HOME/.anycomputer-release/anycomputer-update.key

rehearse=
if [ "${1:-}" = --rehearse ]; then rehearse=1; shift; fi
run=${1:?"usage: scripts/release.sh [--rehearse] <id of the workflow run>"}
fail() { echo "$*" >&2; exit 1; }

for tool in gh jq minisign npx; do
  command -v $tool >/dev/null || fail "$tool is missing. Install it with Homebrew."
done
[ -f "$key" ] || fail "The update key is not at $key."
# Xcode can't get at its account then.
if grep -q '"IOConsoleLocked" = Yes' <<< "$(ioreg -n Root -d 1)"; then fail "Unlock the screen, and keep it unlocked."; fi

# --- What was built

IFS=$'\t' read -r workflow event from branch commit conclusion < <(
  gh api "repos/$repo/actions/runs/$run" \
    --jq '[.path, .event, .head_repository.full_name, .head_branch, .head_sha, .conclusion // "none"] | @tsv')
[ "$workflow" = .github/workflows/release.yml ] || fail "Run $run is not from the release workflow."
# A pull request from a fork can have a run of that workflow too, and a branch
# called main. Its code must not get near the keys.
[ "$event $from" = "workflow_dispatch $repo" ] || fail "Run $run was not started by hand in $repo."
[ "$conclusion" = success ] || fail "Run $run has not succeeded: $conclusion."
if [ -z "$rehearse" ]; then
  [ "$branch" = main ] || fail "Run $run built $branch, not main."
  case $(gh api "repos/$repo/compare/$commit...main" --jq .status) in
    ahead | identical) ;;
    *) fail "$commit is not on main." ;;
  esac
fi
# So that this script, the version and the public key are the ones of the build.
[ "$(git rev-parse HEAD)" = "$commit" ] || fail "Run $run built another commit. First: git checkout $commit"
[ -z "$(git status --porcelain)" ] || fail "There are changes in this checkout that aren't committed."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
if [ -z "$rehearse" ]; then
  # The release would be of the commit that an existing tag names, not this one.
  taken=$(gh api "repos/$repo/git/matching-refs/tags/v$version" --jq '.[].ref | sub("refs/tags/"; "")')
  # These include drafts, which have no tag yet.
  taken+=$'\n'$(gh api "repos/$repo/releases?per_page=100" --jq '.[].tag_name')
  if grep -qxF "v$version" <<< "$taken"; then fail "There already is a tag, a release or a draft of $version."; fi
fi

work=$(cd "$(mktemp -d)" && pwd -P)
echo "Signing anycomputer $version, built from $commit, in $work"
gh run download "$run" --repo $repo --dir "$work/built"
packages=$work/packages
mkdir "$packages" "$work/unsigned"
# By name, so that nothing else a build may bring along gets into the release.
for file in linux/anycomputer-linux-x86_64.{AppImage,deb} linux/anycomputer-cli-linux-x86_64.tar.gz \
  windows/anycomputer-windows-x86_64-setup.exe windows/anycomputer-cli-windows-x86_64.exe; do
  cp "$work/built/packages-$file" "$packages"
done
tar -xzf "$work/built/unsigned-macos/unsigned.tar.gz" -C "$work/unsigned"

# --- The Mac app and CLI

cat > "$work/export.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>method</key><string>developer-id</string>
  <key>destination</key><string>upload</string>
  <key>signingStyle</key><string>automatic</string>
  <key>teamID</key><string>$team</string>
</dict></plist>
PLIST

sign() { # <name of the app>: signed and notarized by Xcode, it ends up in $work/signed-<name>
  local name=$1 app=$work/unsigned/$1.app archive=$work/$1.xcarchive log=$work/$1.log
  local info=$work/$1.xcarchive/Info.plist field deadline
  # An archive like the ones that Xcode makes when it builds an app itself.
  mkdir -p "$archive/Products/Applications"
  ditto "$app" "$archive/Products/Applications/$name.app"
  plutil -create xml1 "$info"
  plutil -insert ArchiveVersion -integer 2 "$info"
  plutil -insert CreationDate -date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$info"
  plutil -insert Name -string "$name" "$info"
  plutil -insert SchemeName -string "$name" "$info"
  plutil -insert ApplicationProperties -dictionary "$info"
  plutil -insert ApplicationProperties.ApplicationPath -string "Applications/$name.app" "$info"
  plutil -insert ApplicationProperties.Architectures -json '["arm64", "x86_64"]' "$info"
  plutil -insert ApplicationProperties.SigningIdentity -string - "$info"
  plutil -insert ApplicationProperties.Team -string $team "$info"
  for field in CFBundleIdentifier CFBundleShortVersionString CFBundleVersion; do
    plutil -insert ApplicationProperties.$field \
      -string "$(plutil -extract $field raw "$app/Contents/Info.plist")" "$info"
  done

  echo "$name: signing it and sending it to Apple"
  xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist "$work/export.plist" \
    -exportPath "$work/upload-$name" -allowProvisioningUpdates > "$log" 2>&1 || { tail -20 "$log"; return 1; }
  echo "$name: waiting for Apple to notarize it"
  deadline=$((SECONDS + 1800))
  until xcodebuild -exportNotarizedApp -archivePath "$archive" -exportPath "$work/signed-$name" > "$log" 2>&1; do
    # Anything else is final, such as a refusal.
    if ! grep -q "is processing and not ready" "$log" || [ $SECONDS -ge $deadline ]; then
      tail -20 "$log"
      return 1
    fi
    sleep 10
  done
}
sign anycomputer
sign anycomputer-cli
cli=$work/signed-anycomputer-cli/anycomputer-cli.app/Contents/Helpers/anycomputer
app=$work/signed-anycomputer/anycomputer.app

# The names that package.sh looks for.
mkdir -p "$work/bundle/macos" "$work/bundle/dmg" "$work/cli" "$work/disk"
ditto "$app" "$work/bundle/macos/anycomputer.app"
ditto "$app" "$work/disk/anycomputer.app"
ditto "$cli" "$work/cli/anycomputer"
ln -s /Applications "$work/disk/Applications"
hdiutil create -quiet -volname anycomputer -srcfolder "$work/disk" -format UDZO "$work/bundle/dmg/anycomputer.dmg"
scripts/package.sh "$work" "$work/cli/anycomputer" "$packages"

scripts/package-mcpb.sh "$work/cli/anycomputer" "$packages/anycomputer-cli-windows-x86_64.exe" "$packages/anycomputer.mcpb"

# What Macs check before they open it, and keep the permissions for. On the
# copies that people download.
check() { # <app or executable> <identifier>
  codesign --verify --strict \
    -R="anchor apple generic and certificate leaf[subject.OU] = $team and identifier \"$2\"" "$1"
  codesign --verify -R=notarized --check-notarization "$1"
}
check_app() { # <app>
  check "$1" dev.anyuse.anycomputer
  xcrun stapler validate -q "$1"
  spctl --assess --type execute "$1"
  [ "$(plutil -extract CFBundleShortVersionString raw "$1/Contents/Info.plist")" = "$version" ] || fail "$1 is not version $version."
}
mkdir "$work/check" "$work/check-mcpb" "$work/mounted"
tar -xzf "$packages/anycomputer-macos.app.tar.gz" -C "$work/check"
tar -xzf "$packages/anycomputer-cli-macos.tar.gz" -C "$work/check"
check_app "$work/check/anycomputer.app"
check "$work/check/anycomputer" dev.anyuse.anycomputer.cli
unzip -q "$packages/anycomputer.mcpb" -d "$work/check-mcpb"
check "$work/check-mcpb/server/anycomputer" dev.anyuse.anycomputer.cli
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$work/mounted" "$packages/anycomputer-macos.dmg"
trap 'hdiutil detach -quiet "$work/mounted"' EXIT
check_app "$work/mounted/anycomputer.app"
echo "The Mac packages are signed and notarized."

# --- The signatures that installed copies check

password=$(security find-generic-password -s anycomputer-update-key -w)
TAURI_SIGNING_PRIVATE_KEY=$(cat "$key") TAURI_SIGNING_PRIVATE_KEY_PASSWORD=$password \
  scripts/sign-packages.sh "$version" "$packages" "https://github.com/$repo/releases/download/v$version"
# One for each system and processor, for the app and for the CLI.
jq -e '.platforms | length == 9' "$packages/latest.json" >/dev/null || fail "A package is missing."
ANYCOMPUTER_UPDATE_KEY=$(cat scripts/update-key.pub) scripts/verify-packages.sh "$version" "$packages"

if [ "$rehearse" ]; then
  echo "Rehearsed. The packages are in $packages"
  echo "Delete them after trying them: their signatures are real, so installed copies would accept them."
  exit
fi
gh release create "v$version" "$packages"/* --repo $repo --draft --target "$commit" \
  --title "anycomputer $version" --generate-notes
echo "Drafted. Try its files, then publish it on GitHub: installed copies update to it from then on."

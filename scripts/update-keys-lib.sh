# Shared by the scripts that work with the two update keys.
#
# Public keys are written as "<Ed25519 key> <SLH-DSA key>", the way minisign
# prints them. scripts/update-keys.pub has the ones that we sign with. They go
# into every build, unless there is a scripts/next-update-keys.pub: see "Change
# the update keys" in README.md.

read_public_keys() { # <file>: prints them on one line
  tr -s '[:space:]' ' ' < "$1" | sed 's/ $//'
}

# The keys that a build gets. scripts/test-update.sh sets others.
export_build_keys() {
  [ -z "${ANYCOMPUTER_PUBLIC_KEYS:-}" ] || return 0
  local file=scripts/update-keys.pub
  [ ! -f scripts/next-update-keys.pub ] || file=scripts/next-update-keys.pub
  ANYCOMPUTER_PUBLIC_KEYS=$(read_public_keys $file)
  export ANYCOMPUTER_PUBLIC_KEYS
}

# What a copy with these keys looks for in the latest release. The same as in
# crates/release. Takes two public keys, or two signatures, as both start with
# the ID of the key.
latest_name() { # <base64> <base64>
  local id
  id() { base64 -d <<< "$1" | od -An -v -tx1 -j2 -N8 | tr -d ' \n'; }
  echo "latest-$(id "$1")-$(id "$2").json"
}

# The secret keys are kept as one line, in Apple's Passwords app and on GitHub:
# <prefix>.<Ed25519 key>.<SLH-DSA key>
secret_prefix=anycomputer-update-keys

new_keys() { # <folder>: writes public.txt and secret.txt there
  (
    umask 077
    minisign -G -W -E -s "$1/ed25519.key" -p "$1/ed25519.pub" >/dev/null
    minisign -G -W -s "$1/post-quantum.key" -p "$1/post-quantum.pub" >/dev/null
    base64_line() { sed -n 2p "$1" | tr -d '\r\n'; }
    printf '%s\n' "$(base64_line "$1/ed25519.pub")" "$(base64_line "$1/post-quantum.pub")" > "$1/public.txt"
    printf '%s.%s.%s' $secret_prefix "$(base64_line "$1/ed25519.key")" "$(base64_line "$1/post-quantum.key")" > "$1/secret.txt"
  )
}

unpack_secret() { # <secret> <folder>: the keys that `sign` needs
  # Without <<<, which would put the line in a file with the bash of macOS.
  if [[ $1 != $secret_prefix.?*.?* || $1 == *.*.*.* ]]; then
    echo "This isn't the line with the update keys." >&2
    return 1
  fi
  local keys=${1#*.}
  (
    umask 077
    printf 'untrusted comment: secret key\n%s\n' "${keys%.*}" > "$2/ed25519.key"
    printf 'untrusted comment: secret key\n%s\n' "${keys#*.}" > "$2/post-quantum.key"
  )
}

sign() { # <folder from unpack_secret> <file> <version>; writes <file>.minisig and <file>.minisig2
  local comment
  # Installed copies check the name and the version in it.
  comment=$(printf 'timestamp:%s\tfile:%s\tversion:%s' "$(date +%s)" "$(basename "$2")" "$3")
  minisign -S -s "$1/ed25519.key" -m "$2" -x "$2.minisig" -t "$comment" </dev/null >&2 &&
    minisign -S -s "$1/post-quantum.key" -m "$2" -x "$2.minisig2" -t "$comment" </dev/null >&2
}

verify() { # <public keys> <file> <version> <Ed25519 signature> <SLH-DSA signature>; the signatures are files
  local ed25519=${1% *} post_quantum=${1#* }
  # Keys of each kind start with these letters.
  if [ "$(base64 -d <<< "$ed25519" | head -c 2)$(base64 -d <<< "$post_quantum" | head -c 2)" != EdSL ]; then echo "An update key is of the wrong kind." >&2; return 1; fi
  verify_one "$ed25519" "$2" "$3" "$4" && verify_one "$post_quantum" "$2" "$3" "$5"
}

verify_one() { # <public key> <file> <version> <signature>
  local comment
  comment=$(minisign -V -Q -P "$1" -m "$2" -x "$4") || return 1
  [[ $comment == *$'\t'"file:$(basename "$2")"$'\t'"version:$3" ]] || { echo "$2 is signed for something else: $comment" >&2; return 1; }
}

# A mistake in the public keys would strand every copy that gets them, and a
# release is signed with other keys when they change. So they come with
# signatures of themselves, by the secret keys that were saved in Passwords.
verify_public_keys() { # <file with public keys> <empty folder>
  cp "$1" "$2/public-keys"
  verify "$(read_public_keys "$1")" "$2/public-keys" 0.0.0 "$1.minisig" "$1.minisig2" \
    || { echo "$1 isn't signed with its own keys." >&2; return 1; }
}

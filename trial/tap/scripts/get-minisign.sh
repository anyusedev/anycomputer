#!/usr/bin/env bash
# Put minisign 2 into a folder, for GitHub's machines: Ubuntu's is too old for
# post-quantum signatures, and a package manager would run other code near the
# keys. The checksums are of files that minisign's author signed.
#
#   scripts/get-minisign.sh <new folder>
set -euo pipefail
mkdir "$1"
cd "$1"
get() { # <file> <SHA-256>
  curl -sSfLO --retry 3 "https://github.com/jedisct1/minisign/releases/download/2.0.1/$1"
  [ "$(openssl dgst -sha256 -r "$1" | cut -d ' ' -f 1)" = "$2" ] || { echo "$1 is not the expected file." >&2; exit 1; }
}
case $(uname -s) in
  Darwin)
    get minisign-2.0.1-macos.zip ee31659a00637be255009ebfe056a3cd99d7fce08bc4e48dfdabf7e89c95aea6
    unzip -q minisign-2.0.1-macos.zip minisign ;;
  Linux)
    get minisign-2.0.1-linux.tar.gz a6e6f0eb5affcd13b730fcd04acc0537c9260ef03eee0b510af2c35255c4273d
    tar -xzf minisign-2.0.1-linux.tar.gz --strip-components 2 minisign-linux/x86_64/minisign ;;
  *)
    get minisign-2.0.1-win64.zip c96dba875b7b8ad9c0e5f1341182ee1854f03f8b0315dfd7faa39a9770297bf9
    7z e minisign-2.0.1-win64.zip minisign-win64/x86_64/minisign.exe >/dev/null ;;
esac
./minisign -v

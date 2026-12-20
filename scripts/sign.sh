#!/usr/bin/env bash
# Sign embercell binaries with the hypervisor entitlement, which
# Hypervisor.framework requires (without it every VM fails with HV_DENIED,
# error E0501). Ad-hoc signing ("-") needs no Apple developer account.
#
#   scripts/sign.sh                      target/{debug,release}/embercell, if built
#   scripts/sign.sh path/to/binary ...   those binaries
#
# `cargo run` and `cargo test` sign for you (scripts/run-signed.sh); this is
# for running a built binary directly, such as target/release/embercell.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
if [ "$(uname -s)" != Darwin ]; then
  echo "nothing to sign: codesigning is only needed on macOS"
  exit 0
fi
entitlements="$root/macos/embercell.entitlements"
if [ "$#" -eq 0 ]; then
  for b in "$root/target/debug/embercell" "$root/target/release/embercell"; do
    [ -f "$b" ] && set -- "$@" "$b"
  done
  if [ "$#" -eq 0 ]; then
    echo "no embercell binary found: build one first (cargo build -p embercell)"
    exit 1
  fi
fi
for b in "$@"; do
  codesign --sign - --force --entitlements "$entitlements" "$b" 2>/dev/null
  codesign --display --entitlements - "$b" 2>/dev/null | grep -q com.apple.security.hypervisor \
    || { echo "signing $b did not add the hypervisor entitlement"; exit 1; }
  echo "signed $b"
done

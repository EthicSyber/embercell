#!/bin/sh
# Cargo's runner on Apple Silicon Macs (.cargo/config.toml): signs each
# binary with the hypervisor entitlement just before cargo runs it, so
# `cargo run` and `cargo test` can create VMs. Run cargo from the
# repository's root.
#
# Under Miri there is no binary: cargo-miri builds a stand-in under
# target/miri/ for its own runner to interpret. A target-specific runner like
# this one takes precedence over cargo-miri's, so hand those straight back to
# it (`rustup which` honours the toolchain cargo was started with).
set -e
bin="$1"
shift
case "$bin" in
  */target/miri/*)
    miri="$(rustup which cargo-miri 2>/dev/null || echo cargo-miri)"
    exec "$miri" runner "$bin" "$@"
    ;;
esac
root="$(cd "$(dirname "$0")/.." && pwd)"
if ! out=$(codesign --sign - --force --entitlements "$root/macos/embercell.entitlements" "$bin" 2>&1); then
  echo "scripts/run-signed.sh: could not sign $bin:" >&2
  echo "$out" >&2
  exit 1
fi
exec "$bin" "$@"

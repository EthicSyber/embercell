#!/usr/bin/env bash
# The bar for every piece of embercell: this script passes.
#
# On macOS it will also boot real guests once version 0.1 lands; everywhere
# else it runs the pure-logic tests, which need no hypervisor.
set -euo pipefail
cd "$(dirname "$0")/.."

step() { printf '\n== %s\n' "$*"; }

step "reference tools (test-only)"
if command -v dtc >/dev/null; then
  dtc --version
else
  echo "dtc not found: the device-tree reference checks will be skipped"
  echo "  macOS: brew install dtc    Debian/Ubuntu: sudo apt install device-tree-compiler"
fi

step "format"
cargo fmt --all -- --check

step "lints"
cargo clippy --workspace --all-targets -- -D warnings

step "tests"
cargo test --workspace

step "docs"
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

step "selftest"
cargo run --quiet -p embercell -- selftest

# Only the core may use unsafe, and only in memory.rs (plus, from 0.1, each
# backend's ffi module).
step "unsafe audit"
unexpected=$(grep -rlE --include='*.rs' 'unsafe (\{|fn|impl)' crates \
  | grep -v -e 'crates/embercell-core/src/memory.rs' -e '/ffi' || true)
if [ -n "$unexpected" ]; then
  echo "unsafe code outside the allowed places:"; echo "$unexpected"; exit 1
fi
echo "ok"

step "all passed"

#!/usr/bin/env bash
# The bar for every piece of embercell: this script passes.
#
# On an Apple Silicon Mac it also runs real guests on Hypervisor.framework
# (set EMBERCELL_NO_HYPERVISOR=1 where there is none, such as CI). Everywhere
# else it type-checks the Hypervisor.framework backend and runs the
# pure-logic tests, which need no hypervisor.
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
./scripts/rustdoc-header.sh --check
# RUSTDOCFLAGS replaces .cargo/config.toml's flags, so the theme is repeated.
RUSTDOCFLAGS="-D warnings --html-in-header docs/rustdoc/header.html" \
  cargo doc --workspace --no-deps

step "command-line errors"
cargo run --quiet -p embercell -- errors | diff -u docs/ERRORS.md - \
  || { echo "docs/ERRORS.md is stale: cargo run -p embercell -- errors > docs/ERRORS.md"; exit 1; }
echo "docs/ERRORS.md matches the catalogue"

step "selftest"
cargo run --quiet -p embercell -- selftest

# The real thing: eight ARM64 instructions on the Mac's hypervisor. Elsewhere,
# the backend is type-checked and linted with the framework left unlinked.
hvf_host=false
[ "$(uname -s)-$(uname -m)" = "Darwin-arm64" ] && hvf_host=true
if $hvf_host; then
  step "hello guest (Hypervisor.framework)"
  if [ -n "${EMBERCELL_NO_HYPERVISOR:-}" ]; then
    echo "skipped: EMBERCELL_NO_HYPERVISOR is set"
  else
    cargo run --quiet -p embercell -- hello
  fi
else
  step "Hypervisor.framework backend (type-check only on this host)"
  RUSTFLAGS="--cfg embercell_check_hvf" CARGO_TARGET_DIR=target/hvf-check \
    cargo clippy --quiet -p embercell-hvf -p embercell --all-targets -- -D warnings
  echo "ok"
fi

# Unsafe code lives in exactly two kinds of place: the core's memory.rs and
# each backend's ffi module.
step "unsafe audit"
unexpected=$(grep -rlE --include='*.rs' 'unsafe (\{|fn|impl|extern)' crates \
  | grep -v -e 'crates/embercell-core/src/memory.rs' -e '/ffi' || true)
if [ -n "$unexpected" ]; then
  echo "unsafe code outside the allowed places:"; echo "$unexpected"; exit 1
fi
echo "ok"

# Miri runs the core's tests in an interpreter that catches undefined
# behaviour: data races, out-of-bounds pointers, misuse of unsafe. It needs
# nightly; without it the step is skipped, not failed.
step "miri (nightly)"
if cargo +nightly miri --version >/dev/null 2>&1; then
  MIRIFLAGS="-Zmiri-strict-provenance" cargo +nightly miri test -p embercell-core --lib
else
  echo "skipped: rustup toolchain install nightly && rustup +nightly component add miri"
fi

step "all passed"

#!/usr/bin/env bash
# Which lines and branches the tests reach, measured with LLVM's own tools on
# stable Rust (test-only, like dtc). Needs: rustup component add llvm-tools
#
#   scripts/coverage.sh
#
# Prints a per-file summary (also in target/coverage/summary.txt) and writes
# a browsable report to target/coverage/html/index.html. Lines a test never
# reaches are where bugs can hide: each one is either code to test or code
# to question.
set -euo pipefail
cd "$(dirname "$0")/.."

host=$(rustc -vV | sed -n 's/^host: //p')
tools="$(rustc --print sysroot)/lib/rustlib/$host/bin"
if [ ! -x "$tools/llvm-profdata" ] || [ ! -x "$tools/llvm-cov" ]; then
  echo "LLVM's coverage tools not found: rustup component add llvm-tools"
  exit 1
fi

out="$PWD/target/coverage"
rm -rf "$out"
mkdir -p "$out/profraw"
export RUSTFLAGS="-C instrument-coverage"
export LLVM_PROFILE_FILE="$out/profraw/%p-%m.profraw"
export CARGO_TARGET_DIR="$PWD/target/coverage-build"

echo "== running the tests with coverage"
cargo test --workspace --quiet

# Every test binary, and the embercell command the CLI tests run.
objects=$(cargo test --workspace --no-run --message-format=json 2>/dev/null \
  | grep -o '"executable":"[^"]*"' | sed 's/"executable":"//; s/"$//')
objects="$objects $CARGO_TARGET_DIR/debug/embercell"
first=""
rest=""
for o in $objects; do
  if [ -z "$first" ]; then first="$o"; else rest="$rest -object $o"; fi
done

"$tools/llvm-profdata" merge -sparse "$out"/profraw/*.profraw -o "$out/merged.profdata"

# Count production code only: not tests, test helpers or the standard library.
ignore='(/\.cargo/|/rustc/|/tests/|/tests\.rs|fuzz_targets\.rs|mock\.rs|test_driver\.rs|testutil\.rs)'

echo
echo "== coverage"
# shellcheck disable=SC2086
"$tools/llvm-cov" report "$first" $rest -instr-profile="$out/merged.profdata" \
  -ignore-filename-regex="$ignore" | tee "$out/summary.txt"
# shellcheck disable=SC2086
"$tools/llvm-cov" show "$first" $rest -instr-profile="$out/merged.profdata" \
  -ignore-filename-regex="$ignore" -format=html -output-dir="$out/html" \
  -show-line-counts-or-regions -show-instantiations=false
echo
echo "report: $out/html/index.html"

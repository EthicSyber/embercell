#!/usr/bin/env bash
# Fuzz embercell with cargo-fuzz and libFuzzer (needs nightly Rust and
# `cargo install cargo-fuzz`).
#
#   scripts/fuzz.sh                 every target, 60 seconds each
#   scripts/fuzz.sh 600             every target, 10 minutes each
#   scripts/fuzz.sh 3600 virtqueue  one target for an hour
#
# Each target starts from embercell's seeds (written into fuzz/corpus) and
# keeps what it learns there between runs. A crash stops the script and
# leaves the input in fuzz/artifacts/<target>/; replay it with
#   cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>
set -euo pipefail
cd "$(dirname "$0")/.."

seconds="${1:-60}"
shift || true
targets="$*"

if ! cargo +nightly fuzz --version >/dev/null 2>&1; then
  echo "cargo-fuzz on nightly not found:"
  echo "  rustup toolchain install nightly && cargo install cargo-fuzz"
  exit 1
fi
if [ -z "$targets" ]; then
  targets=$(cargo run --quiet -p embercell -- fuzz-targets)
fi
cargo run --quiet -p embercell -- fuzz-seeds fuzz/corpus

for target in $targets; do
  printf '\n== fuzz %s (%ss)\n' "$target" "$seconds"
  cargo +nightly fuzz run "$target" -- -max_total_time="$seconds"
done
printf '\n== no crashes in %s\n' "$(echo $targets)"

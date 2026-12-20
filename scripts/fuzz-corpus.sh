#!/usr/bin/env bash
# Fold what the fuzzer has learned into the committed corpus, fuzz/seeds/.
#
#   scripts/fuzz-corpus.sh             every target
#   scripts/fuzz-corpus.sh virtqueue   one target
#
# libFuzzer's merge keeps only the inputs from fuzz/corpus/<target> that reach
# code fuzz/seeds/<target> does not already reach, so the committed corpus
# stays small. Commit fuzz/seeds afterwards: CI, other machines and the
# stable-Rust regression test then start from everything found so far.
set -euo pipefail
cd "$(dirname "$0")/.."
if ! cargo +nightly fuzz --version >/dev/null 2>&1; then
  echo "cargo-fuzz on nightly not found:"
  echo "  rustup toolchain install nightly && cargo install cargo-fuzz"
  exit 1
fi
targets="$*"
if [ -z "$targets" ]; then
  targets=$(cargo run --quiet -p embercell -- fuzz-targets)
fi
for target in $targets; do
  mkdir -p "fuzz/seeds/$target" "fuzz/corpus/$target"
  before=$(ls "fuzz/seeds/$target" | wc -l | tr -d ' ')
  log="fuzz/merge-$target.log"
  if ! cargo +nightly fuzz run "$target" "fuzz/seeds/$target" "fuzz/corpus/$target" \
    -- -merge=1 >"$log" 2>&1; then
    tail -20 "$log"
    echo "merging $target failed; the full output is in $log"
    exit 1
  fi
  rm -f "$log"
  after=$(ls "fuzz/seeds/$target" | wc -l | tr -d ' ')
  printf '%-14s %5s -> %5s inputs (%s)\n' "$target" "$before" "$after" \
    "$(du -sh "fuzz/seeds/$target" | cut -f1)"
done

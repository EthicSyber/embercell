#!/usr/bin/env bash
# Mutation testing: cargo-mutants breaks the code in small ways (a + becomes
# a -, a condition always true, a function returning a default) and checks
# that a test fails each time. A mutant that survives is a missing test.
# Test-only tool: cargo install cargo-mutants (or brew install cargo-mutants).
#
#   scripts/mutants.sh                       every mutant (half an hour or so)
#   scripts/mutants.sh -f virtio/queue.rs    one file
#   scripts/mutants.sh --in-diff changes.patch   only what a patch touches
#
# Settings are in .cargo/mutants.toml. Results go to mutants.out/:
# missed.txt lists the survivors; caught.txt, timeout.txt and unviable.txt
# the rest.
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v cargo-mutants >/dev/null; then
  echo "cargo-mutants not found: cargo install cargo-mutants"
  exit 1
fi
jobs="${JOBS:-$(( $(getconf _NPROCESSORS_ONLN) / 2 ))}"
cargo mutants -p embercell-core --jobs "${jobs:-2}" "$@"

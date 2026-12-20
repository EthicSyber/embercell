# Committed fuzz corpus

One folder per fuzz target, holding the inputs that together reach
everything the fuzzer has found so far. `scripts/fuzz-corpus.sh` folds new
findings in from `fuzz/corpus/` (which stays local); commit this folder
afterwards. `scripts/fuzz.sh`, CI and the stable-Rust test
`crates/embercell-core/tests/fuzz_corpus.rs` all start from it.

//! Replays the committed fuzz corpus (`fuzz/seeds/<target>/`) through every
//! target on stable Rust, so whatever the fuzzer has learned is checked on
//! every test run, on every machine, without nightly.

#![allow(
    clippy::expect_used,
    reason = "test helper: an unreadable corpus fails the test"
)]

use std::path::Path;

use embercell_core::fuzz_targets::TARGETS;

#[test]
fn the_committed_corpus_replays_cleanly() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds");
    let mut replayed = 0;
    for (name, target) in TARGETS {
        let Ok(entries) = std::fs::read_dir(root.join(name)) else {
            continue;
        };
        for entry in entries {
            let path = entry.expect("read the corpus folder").path();
            if path.is_file() {
                target(&std::fs::read(&path).expect("read a corpus input"));
                replayed += 1;
            }
        }
    }
    eprintln!("replayed {replayed} committed corpus inputs");
}

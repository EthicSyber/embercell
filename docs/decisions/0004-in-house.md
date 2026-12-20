# 0004: Everything in-house, no dependencies

**Decision.** embercell's dependencies are the Rust standard library, the
host's own system frameworks and brightkiln. Test-only tools (dtc,
cargo-fuzz and its libfuzzer-sys crate) may be used in tests and are never
shipped.

**Why.** embercell is built to be understood from the ground up, and every
line that runs next to a hostile guest is code we wrote, read and fuzzed.
No supply-chain risk enters through a dependency.

**Cost.** Everything is written by hand: bindings, device trees, virtio,
diagnostics, JSON output. That is the point.

<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0004: Everything in-house, no dependencies

**Decision.** embercell's dependencies are the Rust standard library, the
host's own system frameworks and brightkiln. Test-only tools (dtc,
cargo-fuzz and its libfuzzer-sys crate) may be used in tests and are never
shipped.

**Why.** embercell is built to be understood from the ground up, and every
line that runs next to a hostile guest is code we wrote, read and fuzzed.
No supply-chain risk enters through a dependency.

**Cost.** Everything is written in-house: bindings, device trees, virtio,
diagnostics, JSON output. That is the point.

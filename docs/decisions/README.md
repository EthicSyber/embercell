<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# Decision records

Short records of choices that shape embercell, so later changes do not undo
them by accident. Each says what was decided, why, and what it costs. To
change one, add a new record that replaces it; do not edit the old one.

| Number | Decision | Status |
| --- | --- | --- |
| [0001](0001-backend-trait-and-pinned-vcpus.md) | One backend trait; vCPUs pinned to their threads | Accepted, 0.0.1 |
| [0002](0002-guest-memory-copied-atomically.md) | Guest memory is copied, never lent, one atomic byte at a time | Accepted, 0.0.1, 0.0.7 |
| [0003](0003-unmapped-accesses-read-zero.md) | Device accesses to nothing read as zero | Accepted, 0.0.1 |
| [0004](0004-in-house.md) | Everything in-house, no dependencies | Accepted, 0.0.1 |
| [0005](0005-structured-diagnostics.md) | Structured diagnostics; no panics in library code | Accepted, 0.0.7 |
| [0006](0006-fuzz-targets-as-functions.md) | Fuzz targets are plain library functions | Accepted, 0.0.6 |
| [0007](0007-guest-faults-stop-the-device.md) | A guest fault stops the device, never embercell | Accepted, 0.0.5 |
| [0008](0008-hypervisor-framework-bindings.md) | In-house Hypervisor.framework bindings behind safe wrappers | Accepted, 0.1 |
| [0009](0009-system-registers-listed-or-refused.md) | Trapped system registers are listed or refused, never guessed | Accepted, 0.2 |

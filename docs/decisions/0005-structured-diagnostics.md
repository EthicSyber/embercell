<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0005: Structured diagnostics; no panics in library code

**Decision.** Every failure is an `Error` with a typed kind carrying the
values involved, a stable code, a context chain, the source location and,
from a catalogue, why it matters and how to fix it. Each kind belongs to an
audience: the user (an error to fix), the guest (a fault embercell survives)
or embercell (a bug). Library code may not `unwrap`, `expect` or `panic!`;
clippy denies them outside tests. Release builds check for overflow.

**Why.** A hypervisor that panics on odd input is a hypervisor a guest can
crash. With no panics, every failure travels as an `Error`, so it must say
enough to act on: "kernel image is gzip-compressed; run gunzip" instead of
"bad magic". Codes make errors searchable, the catalogue keeps the text in
one place, and `docs/ERRORS.md` is generated from it and checked by a test.
The catalogue entry comes from an exhaustive `match`, so a new kind cannot
be added without its explanation and fix.

**Cost.** Adding a failure means adding a kind and a catalogue entry, not
just a string. Deliberate exceptions (fuzz targets, test helpers, the
`debug-panic` command) carry an `#[allow]` with a reason.

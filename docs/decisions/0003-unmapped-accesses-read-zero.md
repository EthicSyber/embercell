<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0003: Device accesses to nothing read as zero

**Decision.** A guest load or store to an address with no device behind it
reads as zero and is otherwise ignored. It is counted (`LoopStats::unmapped`).

**Why.** Guests probe for hardware at addresses that may be empty; real
buses often behave this way, and stopping the VM would turn an ordinary probe
into a crash. Silently succeeding is safe because no host state is touched.

**Cost.** Real ARM hardware may instead raise an external abort, which some
guest code relies on to detect missing devices. If a guest needs that, the
loop can inject an SError for chosen ranges; that would be a new record.

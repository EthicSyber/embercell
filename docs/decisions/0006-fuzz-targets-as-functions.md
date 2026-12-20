<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0006: Fuzz targets are plain library functions

**Decision.** Each fuzz target is a function in
`embercell_core::fuzz_targets` that checks its part's rules, with seeds. The
`fuzz/` crate holds one-line libFuzzer wrappers, in its own workspace.

**Why.** The same targets run two ways: under cargo-fuzz on nightly for real
campaigns, and as smoke tests on stable in `test_all.sh`, so a target that
breaks on easy input is caught before fuzzing starts, and machines without
nightly still exercise every target. Findings become regression tests in
`past_fuzzer_findings_stay_fixed`.

**Cost.** The fuzz targets are compiled into the library. They are small
and have no effect unless called.

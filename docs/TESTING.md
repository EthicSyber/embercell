<p align="center"><a href="../README.md"><img src="../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../README.md">README</a> · <a href="../ROADMAP.md">Roadmap</a> · <a href="../CHANGELOG.md">Changelog</a> · <a href="../docs/ARCHITECTURE.md">Architecture</a> · <a href="../docs/CONVENTIONS.md">Conventions</a> · <a href="../docs/TESTING.md">Testing</a> · <a href="../docs/THREAT_MODEL.md">Threat model</a> · <a href="../docs/ERRORS.md">Errors</a> · <a href="../docs/decisions/README.md">Decisions</a></sub></p>

# Testing

How embercell's tests are run, measured and kept honest.

## The layers

| Layer | Where | Runs |
| --- | --- | --- |
| Unit tests | `#[cfg(test)] mod tests` next to the code | `test_all.sh`, CI |
| Reference checks | `crates/embercell-core/tests/dtc.rs`, against the device-tree compiler | `test_all.sh` when `dtc` is installed |
| Command line | `crates/embercell/tests/cli.rs`: exit codes, reports, JSON | `test_all.sh`, CI |
| Selftest | `embercell selftest`: a scripted guest printing through the PL011 | `test_all.sh`, CI |
| Real guest | `embercell hello` and `crates/embercell-hvf/tests/hello.rs`: the hello guest on Hypervisor.framework | `test_all.sh` on an Apple Silicon Mac; skipped with `EMBERCELL_NO_HYPERVISOR=1` (CI) |
| Backend type-check | the Hypervisor.framework backend built with `--cfg embercell_check_hvf`, not linked | `test_all.sh` on other hosts |
| Miri | the core's unit tests under the Rust interpreter, strict provenance | `test_all.sh` with nightly, CI |
| Fuzzing | `embercell_core::fuzz_targets`, eight targets | briefly in the unit tests; `scripts/fuzz.sh` and CI on nightly |
| Fuzz corpus | `fuzz/seeds/`, replayed by `tests/fuzz_corpus.rs` | every test run, stable Rust |
| Coverage | `scripts/coverage.sh` | manually, after a version's code is in |
| Mutation testing | `scripts/mutants.sh` | manually, after a version's code is in |

## Mutation testing

`cargo-mutants` changes the core in small ways and runs the unit tests
against each change. Settings are in `.cargo/mutants.toml`: test helpers, the
command and the Hypervisor.framework crate are left out, and so is `|`
becoming `^`, which cannot change a value built from bit fields that never
overlap.

### 0.0.8 baseline

The first pass, before any new tests: 1,063 mutants, 832 caught, 171 missed,
3 timeouts, 57 that did not build. The misses showed real gaps: virtqueue
table sizes never tested at their exact limits, the 4 GiB chain limit never
reached, PL011 registers never read back, device-tree helpers never checked
byte for byte, virtio activation never counted. 44 tests were added. A
second pass leaves 9 survivors, all understood:

| Mutant | Why it survives |
| --- | --- |
| `error.rs`: `backtraces_wanted` returns `false` | It reads the environment once per process; `cli.rs` tests the switch, but mutation runs only the library's tests. The parsing is tested (`backtrace_setting`). |
| `memory.rs`: `Drop for Region` does nothing | Only leaks the host allocation; nothing a caller can observe. |
| `mmio.rs`: `s.base < base` becomes `<=` when inserting | Two slots can never share a base address: overlaps are refused first. |
| `pl011.rs`: `ID_BASE + 32` becomes `ID_BASE * 32` | Offsets past the ID registers read zero either way. |
| `pl011.rs`: `lcr_h & FEN` becomes `lcr_h \| FEN` for "FIFO was on" | With the FIFO off it holds at most one byte, so trimming to one changes nothing. |
| `virtio/mmio.rs`: three changes to "FEATURES_OK newly set" | The driver's features are locked once FEATURES_OK is set, so judging them again gives the same answer. |
| `esr.rs`: `bits < 64` becomes `<=` before sign extension | A shift by zero leaves the value unchanged. |

A run that shows exactly these is clean. Any other survivor is a missing
test, or a new equivalent mutant to add here with its reason.

## Coverage

`scripts/coverage.sh` uses LLVM's own tools on stable Rust (`rustup
component add llvm-tools`). It prints a per-file summary and writes
`target/coverage/html/index.html`. Test files, the mock backend and the fuzz
targets are left out of the numbers. Uncovered lines are read like surviving
mutants: each is either a missing test or code that should not exist.

## Fuzzing

`scripts/fuzz.sh [seconds] [targets]` runs libFuzzer on nightly, starting
from the built-in seeds, the committed corpus in `fuzz/seeds/`, and what
earlier local runs learned in `fuzz/corpus/`. After a campaign,
`scripts/fuzz-corpus.sh` merges `fuzz/corpus/` into `fuzz/seeds/`, keeping
only inputs that reach new code; commit the result. A crash becomes a test
that replays it (`past_fuzzer_findings_stay_fixed`) before it is fixed.

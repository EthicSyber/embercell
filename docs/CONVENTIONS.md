# Conventions

## In-house

Dependencies are the Rust standard library, the host's own system frameworks
(Hypervisor.framework and vmnet on macOS, KVM on Linux) and brightkiln. No
crates.io dependencies, no code taken from other hypervisors. Guest software
(Linux, Debian, firmware) runs inside the VM and is not embercell's code.
Test-only tools, such as `dtc` and `cargo-fuzz` with its `libfuzzer-sys`
crate (only in the separate `fuzz/` crate), are allowed in tests and never
shipped.

## Guest data is hostile

- Guest memory is reached only through `GuestMemory`'s checked, copying
  methods. Nothing holds a reference into guest RAM.
- Read each guest value once, check it, then use only the copy.
- Every size, index, address and length from the guest is checked before use;
  arithmetic on them uses `checked_*`.
- A bad guest value never panics the host. It is an error, or the access is
  ignored, as real hardware would.
- Every parser of guest-controlled data gets a fuzz target in the same
  version that adds it: a function in `embercell_core::fuzz_targets` that
  checks its rules, seeds in `fuzz_targets::seeds`, and a wrapper in
  `fuzz/fuzz_targets/`. Run `scripts/fuzz.sh` before a version is done.

## Errors

- Every failure is an `embercell_core::Error`. A new failure gets an
  `ErrorKind` with the values involved and a catalogue entry (code, title,
  audience, why, fix) in `error.rs`; then regenerate `docs/ERRORS.md` with
  `cargo run -p embercell -- errors > docs/ERRORS.md`.
- Add context where a failure crosses a layer: `.context("loading the
  kernel")`. Say what was being done, not that it failed.
- Library code never `unwrap`s, `expect`s or `panic!`s (clippy denies it).
  A deliberate exception carries `#[allow(..., reason = "...")]`.
- Guest misbehaviour is a guest fault: it stops the device, is recorded, and
  never stops embercell (decision 0007).

## Unsafe

`unsafe` is allowed only in `embercell-core/src/memory.rs` and in each
backend's `ffi` module. Every `unsafe` block carries a `// SAFETY:` comment
(enforced by clippy), and `test_all.sh` fails if `unsafe` appears anywhere
else. Miri checks the core's tests for undefined behaviour when nightly is
installed.

## Design documents

`docs/THREAT_MODEL.md` says what is trusted and which code defends each
boundary; its checklist applies to every change. `docs/decisions/` records
the choices that shape embercell; a change that reverses one adds a new
record.

## Threads

Each vCPU runs on its own host thread and is created there. The host's main
thread belongs to the UI (brightkiln's `run()` loop on macOS). Devices are
shared behind `Arc<Mutex<_>>`; a poisoned lock is recovered, not propagated.

## Privileges

embercell never runs as root. Anything that needs privileges (vmnet) is a
separate, small helper.

## Code style

- `cargo fmt`, `cargo clippy -D warnings`, and every public item documented.
- Names say what things are: `GuestAddress`, not `u64`, at interfaces.
- Errors are `embercell_core::Error`; no `unwrap` outside tests.
- Tests sit next to the code (`#[cfg(test)] mod tests`). Randomized tests use
  the in-house seeded `Rng`, so a failure can be replayed.

## Measuring tests

Passing tests show only that the tests pass. Two tools show whether they
would catch a bug:

- **Coverage** (`scripts/coverage.sh`): a line no test reaches is either
  missing a test or should not exist. Run it after a version's code is in.
- **Mutation testing** (`scripts/mutants.sh`): every surviving mutant is
  read, against the known list in [TESTING.md](TESTING.md). Each gets a test that kills it, or is noted as not worth one
  because it cannot change behaviour a caller sees (a `Drop` that only
  frees memory, say). A new module is not done while it has untriaged
  survivors; `scripts/mutants.sh -f <file>` checks one file quickly.
- **Fuzz findings** become a test that replays the input
  (`past_fuzzer_findings_stay_fixed`), and the corpus that reached them is
  merged into `fuzz/seeds/` and committed.

## Versions

Each version is about five pieces agreed at its start, with tests, docs and a
demo. It is done when `scripts/test_all.sh` passes on the Mac. CI runs the
same script on Linux and macOS, Miri and a short fuzzing pass, but no real
guest boots, because hosted macOS runners cannot use Hypervisor.framework.

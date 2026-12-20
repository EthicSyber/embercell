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

## Unsafe

`unsafe` is allowed only in `embercell-core/src/memory.rs` and in each
backend's `ffi` module. Every `unsafe` block carries a `// SAFETY:` comment
(enforced by clippy), and `test_all.sh` fails if `unsafe` appears anywhere
else.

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

## Versions

Each version is about five pieces agreed at its start, with tests, docs and a
demo. It is done when `scripts/test_all.sh` passes on the Mac. CI runs the
same script minus real guest boots, because hosted macOS runners cannot use
Hypervisor.framework.

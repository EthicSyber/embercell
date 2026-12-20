<p align="center"><a href="../../README.md"><img src="../../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../../README.md">README</a> · <a href="../../ROADMAP.md">Roadmap</a> · <a href="../../CHANGELOG.md">Changelog</a> · <a href="../../docs/ARCHITECTURE.md">Architecture</a> · <a href="../../docs/CONVENTIONS.md">Conventions</a> · <a href="../../docs/TESTING.md">Testing</a> · <a href="../../docs/THREAT_MODEL.md">Threat model</a> · <a href="../../docs/ERRORS.md">Errors</a> · <a href="../../docs/decisions/README.md">Decisions</a></sub></p>

# 0008: Hand-written Hypervisor.framework bindings behind safe wrappers

**Decision.** embercell declares the nine Hypervisor.framework functions it
calls itself (`crates/embercell-hvf/src/ffi.rs`), from Apple's headers, and
wraps them in two safe types: `HvVm`, which owns the guest memory it maps,
and `HvVcpu`, which keeps the VM alive and cannot leave its thread. Every
`unsafe` block in the backend is in that one file. Binaries are ad-hoc signed
with the `com.apple.security.hypervisor` entitlement by a cargo runner
(`scripts/run-signed.sh`), so `cargo run` and `cargo test` just work, and
`scripts/sign.sh` signs a built binary.

**Why.**

- *In-house* (decision 0004): no `applevisor` or generated bindings. Nine
  functions and two structures are small enough to check by eye against the
  headers.
- *Soundness in the types.* The framework's rules become compile-time or
  construction-time facts: a vCPU is `!Send` (it holds a raw pointer), a
  vCPU holds an `Arc` of its VM so the VM cannot be destroyed under it, and
  the VM holds an `Arc` of guest memory so `hv_vm_destroy` unmaps it before
  it is freed. Safe code cannot break them.
- *One VM per process* is the framework's rule; `HvVm::create` refuses a
  second VM with error E0602 instead of letting the framework answer a bare
  `HV_BUSY`.
- *Clear failures.* Framework return codes are named in diagnostics
  (`HV_DENIED: the binary lacks the hypervisor entitlement`), and E0501's
  fix points at `scripts/sign.sh`.
- *Checked everywhere.* The pure parts (register numbers, exit reasons) are
  ordinary functions tested on every host, and `--cfg embercell_check_hvf`
  type-checks and lints the rest on Linux, leaving the framework unlinked.

**Cost.** The declarations must be kept in step with Apple's headers by
hand; a wrong declaration is undefined behaviour that no compiler catches.
Each is commented with the header it comes from, and a real guest run on the
Mac is part of `test_all.sh`. The cargo runner means cargo should be run
from the repository's root. Hosted CI Macs cannot run guests (they are VMs
without nested virtualization), so real runs happen on a developer's Mac.

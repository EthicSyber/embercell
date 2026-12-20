<p align="center"><a href="../README.md"><img src="../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../README.md">README</a> · <a href="../ROADMAP.md">Roadmap</a> · <a href="../CHANGELOG.md">Changelog</a> · <a href="../docs/ARCHITECTURE.md">Architecture</a> · <a href="../docs/CONVENTIONS.md">Conventions</a> · <a href="../docs/TESTING.md">Testing</a> · <a href="../docs/THREAT_MODEL.md">Threat model</a> · <a href="../docs/ERRORS.md">Errors</a> · <a href="../docs/decisions/README.md">Decisions</a></sub></p>

# Threat model

embercell runs software it does not trust inside a VM, and keeps that
software from reaching anything outside it. This document says who and what
is trusted, what an attacker wants, and which code defends each boundary.
Every version is checked against it; a change that moves a boundary updates
it in the same commit.

## What is protected

- The **host**: its files, memory, processes, network and credentials.
- **Other VMs** on the same host.
- **embercell itself**: a crash or hang of the hypervisor is a denial of
  service against every VM it runs.

## Trust levels

| Source | Trust | Why |
| --- | --- | --- |
| The guest: everything it writes to RAM, device registers, rings, CPU state | **Hostile** | Running untrusted code is the purpose (CyberScan detonates malware). |
| Files given to embercell: kernels, device trees, disk images | **Untrusted input** | They may come from anywhere; a malformed file must be refused, never obeyed. |
| The VM's configuration: memory size, layout, which devices | **Trusted, validated** | Written by the person running embercell; still checked, so mistakes get a clear error, not a crash. |
| The host OS, its hypervisor (Hypervisor.framework, KVM) and the CPU | **Trusted** | embercell cannot defend against them; their isolation is the foundation. |
| The person running embercell | **Trusted** | They own the host. |

## What an attacker in the guest wants

1. **Escape**: run code or read memory in the embercell process, and from
   there the host.
2. **Crash or hang embercell**: deny service to the host and other VMs.
3. **Exhaust the host**: memory, CPU time, disk or file handles.
4. **Learn about the host or other VMs**: addresses, data, timing.

## Defences, and where they live

| Threat | Defence | Code |
| --- | --- | --- |
| Reaching host memory through a guest address | One checked accessor: every guest address and length is bounds-checked against guest RAM, with overflow-checked arithmetic | `memory.rs` |
| Changing data after a device checked it (TOCTOU) | Guest RAM is never lent as a reference; every value is copied out once, and only the copy is used | `memory.rs`, `virtio/queue.rs` (decision 0002) |
| Undefined behaviour from shared memory | Every byte of guest RAM is accessed atomically | `memory.rs` (decision 0002) |
| Malformed virtqueues: loops, wild indices, overlapping or huge buffers | Every chain copied and checked before a device sees it; a broken ring stops the device (DEVICE_NEEDS_RESET), not embercell | `virtio/queue.rs`, `virtio/mmio.rs` (decision 0007) |
| Malformed device accesses | Sizes and offsets checked; unknown addresses read as zero | `mmio.rs`, `vcpu_loop.rs` (decision 0003) |
| Crashing embercell with odd input | No `unwrap`, `expect` or `panic!` in library code (clippy-enforced); every failure is an `Error`; overflow checks on in release builds | workspace lints, `error.rs` (decision 0005) |
| Memory-safety bugs | Safe Rust everywhere except `memory.rs` and each backend's `ffi` module, audited by `test_all.sh`; every `unsafe` block justified; Miri checks the core | `test_all.sh` |
| Bugs no one thought of | A fuzz target for every parser of guest-controlled data, run with AddressSanitizer | `fuzz_targets.rs` (decision 0006) |
| Exhausting the host through one request | Per-request work is capped (64 KiB per entropy request) | `virtio/rng.rs` |
| Privilege | embercell never runs as root; privileged pieces (vmnet) are separate helpers | `docs/CONVENTIONS.md` |
| Malformed files | Device trees and kernel images are parsed as hostile input, with limits on size and depth | `fdt/reader.rs`, `boot/image.rs` |
| A guest probing trapped system registers | An explicit table gives debug and PMU registers a safe meaning (read zero, ignore writes); anything else stops the loop and is reported, never guessed | `arch/aarch64/sysreg.rs` (decision 0009) |
| Malformed PSCI calls | A total function of the registers: every call has an answer, unknown ones `NOT_SUPPORTED`; fuzzed, with `PSCI_FEATURES` checked against what calls do | `arch/aarch64/psci.rs`, `fuzz_targets.rs` |
| The guest reaching freed host memory | Guest RAM is mapped from embercell's own allocations, which the VM keeps alive until `hv_vm_destroy` has unmapped them; a vCPU keeps its VM alive | `embercell-hvf/src/ffi.rs` (decision 0008) |
| Misusing the hypervisor API | All framework calls in one audited file behind safe types; vCPUs cannot change threads; one VM per process enforced with a clear error | `embercell-hvf/src/ffi.rs` (decision 0008) |

## Not defended against

- **A compromised host OS, hypervisor or CPU.** embercell relies on them.
- **Hardware side channels** (Spectre-class, cache timing) between the guest
  and the host or other VMs. Mitigations are the host OS's and the CPU's.
- **The person running embercell.** They can give the VM anything.

## Known gaps (to close as the versions arrive)

- Guest faults are recorded on the device (`VirtioMmio::last_fault`) but not
  yet logged with rate limiting; that comes with the VMM loop in 0.1–0.6.
- No per-VM limits yet on vCPU time, device work per notification, or open
  files beyond the entropy cap.
- Guest RAM is mapped readable, writable and executable as a whole. That is
  what a guest needs from its RAM; the host never executes it. The
  entitlement embercell is signed with grants only the hypervisor, nothing
  else (no JIT, no file access beyond the user's).
- The interrupt controller, timers and every device after 0.0.6 are not
  written yet; each arrives with its own fuzz target and an entry here.

## Checklist for new code

- Does it read anything the guest controls? Then copy it once, check it,
  and add a fuzz target in the same version.
- Can the guest make it loop, allocate or work without bound? Cap it.
- Does a bad value from the guest stop only the device, never embercell?
- Does every failure become an `Error` with a catalogue entry that says what
  to do?
- Does it add `unsafe`? Then it belongs in `memory.rs` or an `ffi` module,
  with a `SAFETY:` comment and a Miri-checked test.

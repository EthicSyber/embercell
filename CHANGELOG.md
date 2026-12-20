# Changelog

## 0.0.2, exception decoding (2026-12-20)

- `arch::aarch64::esr`: a total decoder for `ESR_EL2` (data and instruction
  aborts with every field, fault status codes, HVC, SMC, BRK, trapped
  system-register accesses, wait instructions), with encoders for tests.
  Tested on hand-decoded values, round trips over 100,000 random syndromes per
  class, and 1,000,000 random 64-bit inputs.
- The vCPU loop emulates device loads and stores from raw data aborts, the way
  Hypervisor.framework reports them: register to device and back, sign and
  zero extension, `Wn` versus `Xn`, the zero register, and the program counter
  stepped past the instruction. Aborts it cannot emulate from the syndrome
  stop the loop with nothing half-done.
- The mock backend can set registers between exits, as guest code would.
- `embercell selftest` now goes through the raw-exception path.

## 0.0.1, groundwork (2026-12-20)

- Cargo workspace: `embercell-core`, `embercell-hvf` (empty until 0.1), `embercell`.
- Guest memory: 16 KiB-aligned regions, one checked copying accessor, no
  references into guest RAM; randomized test against a model (200,000 accesses).
- The backend interface (`Backend`, `Vm`, `Vcpu`, `VcpuExit`), with vCPUs
  created on and pinned to their own threads (`!Send`, checked at compile time).
- A strict scripted mock backend for testing without a hypervisor.
- The MMIO bus, with whole-access routing, overlap checks and read-as-zero for
  unmapped addresses.
- A debug console device and the first vCPU loop.
- `embercell selftest` and `scripts/test_all.sh` (format, lints, tests, docs,
  selftest, unsafe audit).

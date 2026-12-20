# Changelog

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

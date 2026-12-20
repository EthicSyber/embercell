<p align="center"><a href="README.md"><img src="docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="README.md">README</a> · <a href="ROADMAP.md">Roadmap</a> · <a href="CHANGELOG.md">Changelog</a> · <a href="docs/ARCHITECTURE.md">Architecture</a> · <a href="docs/CONVENTIONS.md">Conventions</a> · <a href="docs/TESTING.md">Testing</a> · <a href="docs/THREAT_MODEL.md">Threat model</a> · <a href="docs/ERRORS.md">Errors</a> · <a href="docs/decisions/README.md">Decisions</a></sub></p>

# Changelog

## 0.2, CPU exceptions (2026-12-20)

- **PSCI** (`arch/aarch64/psci.rs`): PSCI 1.1 over SMCCC 1.1, called with
  `HVC #0` or `SMC #0`. Versions, `PSCI_FEATURES`, `MIGRATE_INFO_TYPE`,
  `AFFINITY_INFO` for the one CPU, `SYSTEM_OFF` and `SYSTEM_RESET`; every
  other call answers `NOT_SUPPORTED`. The loop stops with `Stop::Shutdown`
  or the new `Stop::Reset`.
- **Trapped system registers** (`arch/aarch64/sysreg.rs`): the OS lock,
  debug control, all sixteen breakpoint and watchpoint pairs, claim tags and
  the performance monitors read as zero and ignore writes; any other trapped
  register stops the loop and is reported. Decision 0009.
- **Idle instructions**: `WFI`, `WFE`, `WFIT` and `WFET` are stepped over and
  the host thread yields. Traps from 16-bit instructions are refused.
- **The virtual timer** firing stops the loop with the new
  `Stop::VtimerFired`; delivering it as an interrupt comes with the GIC in
  0.3.
- **Guests**: the hello guest now asks for the PSCI version and powers off
  (13 instructions, 24 exits); the new timer guest arms the virtual timer
  and spins until it fires. The Mac-only test runs both.
- **Counters**: the loop also counts PSCI calls, system registers and waits.
- **Fuzzing**: a ninth target, `psci`, checks that `PSCI_FEATURES` agrees
  with what each call does. The `vcpu_loop` target generates PSCI calls,
  system-register traps, waits and timer exits; its existing selectors are
  unchanged, so the committed corpus still means what it did.
- The website's replay and facts follow the new hello guest.

### Also since 0.1

- **One look across the docs**, from the logo. `cargo doc` pages get an
  ember-on-steel theme (dark and Ayu in the brand's colours, light with
  burnt-orange accents), the mark above each crate's name, the mark as the
  favicon and an ember line along the top; all embedded, so the docs work
  offline. Every Markdown page starts with the mark and a shared navigation
  line, and `docs/ERRORS.md` is generated with it. `test_all.sh` checks the
  rustdoc header is current. See "Look" in `docs/CONVENTIONS.md`.
  A theme change rebuilds the docs on the next `cargo doc` (a build script
  watches the header), and the search box keeps light text in dark themes.
- **A website**, published to GitHub Pages: a single page, with no frameworks, that
  replays the hello guest's real run instruction by instruction, shows the
  cell's layers, the path of one device access, the latest measurements, a
  real error report and the roadmap, with the themed API docs under `/api`.
  `scripts/site.sh` builds it into `target/site` to preview.

## 0.1, foundation on the Mac (2026-12-20)

- **Hypervisor.framework backend** (`embercell-hvf`). In-house bindings
  for the nine framework functions embercell calls, in one `ffi.rs`, behind
  two safe types: the VM owns the guest memory it maps, and each vCPU keeps
  its VM alive and cannot leave its thread. One VM per process, as the
  framework requires, refused with a clear error otherwise. Decision 0008.
- **The hello guest** (`embercell_core::guests::hello`): eight ARM64
  instructions, assembled with `llvm-mc` and checked by disassembly, that
  print "Hello from embercell!" through the PL011 and end with `HVC #0`.
  `embercell hello` runs it for real; a Mac-only test runs it and checks
  the output, the exit count and one-VM-per-process; the core's tests run
  the same host code on the mock with the exits it makes.
- **Codesigning.** `macos/embercell.entitlements`; `scripts/sign.sh` for a
  built binary; `scripts/run-signed.sh` as cargo's runner on Apple Silicon,
  so `cargo run` and `cargo test` sign automatically. Under Miri it hands
  cargo-miri's stand-in binaries straight back to cargo-miri.
- **Diagnostics** name Hypervisor.framework's return codes, such as
  `HV_DENIED: the binary lacks the hypervisor entitlement`.
- **Checks on every host.** Off the Mac, `test_all.sh` type-checks and lints
  the backend with `--cfg embercell_check_hvf`; on an Apple Silicon Mac it
  runs the hello guest. CI sets `EMBERCELL_NO_HYPERVISOR=1`, since hosted
  Macs cannot run guests. The unsafe audit also catches `unsafe extern`.
- **Coverage follow-ups from 0.0.8**: every virtqueue fault message, every
  device-tree reason, the guest-fault exit code, JSON `\r` escaping, a
  second root and duplicate child nodes in the writer and the reader.

## 0.0.8, measuring (2026-12-20)

- **Mutation testing.** `scripts/mutants.sh` runs `cargo-mutants` over the
  core with settings in `.cargo/mutants.toml`. The first pass caught 832 of
  1,063 mutants and missed 171. 44 new tests close the gaps it found:
  virtqueue tables at their exact size limits, the 4 GiB chain limit,
  partial reads and writes through a chain, PL011 registers read back bit
  for bit, interrupt and FIFO edge cases, device-tree helpers byte for byte,
  the 2 MiB blob limit at exactly 2 MiB, versions 16 and 17, NOP tokens,
  reservations at address 0, kernel header flags and high halves, virtio
  activation happening once and only at DRIVER_OK, and the vCPU loop's
  counters. Nine survivors remain, each explained in `docs/TESTING.md`.
- **Coverage.** `scripts/coverage.sh` measures which lines the tests reach
  with LLVM's own tools on stable Rust, as a summary and an HTML report.
- **Committed fuzz corpus.** `fuzz/seeds/<target>/` is read by every fuzz
  run; `scripts/fuzz-corpus.sh` merges a campaign's findings into it,
  minimized; a stable-Rust test replays all of it on every test run.
- **CI** runs the test script on macOS as well as x86-64 and ARM64 Linux,
  Miri over the core, and 30 seconds of fuzzing per target, keeping any
  crash as an artifact.
- `EMBERCELL_BACKTRACE` parsing is a tested function, and the switch is
  tested from the command line.
- Fixed Cargo's warning about the unused `repository` field: every crate now
  inherits it.
- `docs/TESTING.md`: the test layers, the mutation baseline, coverage and
  the fuzzing workflow.

## 0.0.7, hardening the core (2026-12-20)

- **Race-free guest memory.** Every byte of guest RAM is read and written
  through relaxed `AtomicU8` operations, so concurrent access by vCPUs and
  host threads is well defined in Rust's memory model; before this, plain
  copies were undefined behaviour under a race. `GuestMemory::fill` added.
- **Structured diagnostics.** `Error` now carries a typed `ErrorKind` with
  the values involved, a stable code (`E0101` to `E0903`), a context chain
  (`ResultExt::context`), the source location, an optional backtrace
  (`EMBERCELL_BACKTRACE=1`), and from a catalogue why it matters and how to
  fix it. Errors are for the user, the guest or embercell itself, and are
  rendered rustc-style (coloured on a terminal) or as JSON
  (`--error-format=json`). Device-tree and virtqueue failures name the byte
  offset, descriptor, address or name involved.
- **The command line** reports every failure as a diagnostic, exits 1 for
  user errors, 2 for usage errors and 70 for bugs, and reports panics as
  `E0900` through a panic hook. New commands: `help`, `errors`.
- **Virtio devices keep the guest fault that stopped them**
  (`VirtioMmio::last_fault`, `faults`), with context naming the device and
  queue.
- **No panics in library code**: clippy denies `unwrap`, `expect`,
  `panic!`, `todo!` and `unimplemented!` outside tests; release builds check
  for overflow.
- **Miri** runs the core's tests in `test_all.sh` when nightly is installed;
  randomized tests scale down under it.
- **Documents**: `docs/THREAT_MODEL.md`, seven decision records in
  `docs/decisions/`, and `docs/ERRORS.md`, generated from the catalogue and
  checked by a test.

## 0.0.6, fuzzing (2026-12-20)

- `fuzz_targets`: eight targets, one per parser of guest-controlled data:
  `esr`, `fdt`, `kernel_image`, `guest_memory`, `pl011`, `virtqueue`,
  `virtio_mmio` and `vcpu_loop`. Each checks its part's rules (round trips,
  bounds, interrupt lines matching registers), not just "no panic", and
  each has seeds that start it inside the interesting paths.
- `fuzz/`: the cargo-fuzz crate, one thin libFuzzer wrapper per target,
  in its own workspace so normal builds never touch it.
- `scripts/fuzz.sh [seconds] [targets]`: seeds the corpus and fuzzes each
  target in turn on nightly.
- `test_all.sh` runs every target over its seeds, 2,000 mutated seeds and
  2,000 random inputs on stable Rust. Its first run caught a bug in the
  `guest_memory` target itself (an empty layout), fixed before release.
- `embercell fuzz-targets` and `embercell fuzz-seeds <dir>`.
- The first campaign on the Mac (esr 14 million runs, fdt 12.9 million,
  kernel_image 3.6 million, all clean) found that the `guest_memory` target
  could build a 64 GiB layout, beyond libFuzzer's memory limit. Layouts are
  host configuration, not guest input, so the target now skips any over
  256 MiB; the input is kept as a regression test.
- Branding: logo, wordmark, banner and a 1280x640 social preview in
  `docs/assets/`; the banner heads the README.

## 0.0.5, virtio (2026-12-20)

- `virtio::queue`: split virtqueues. `pop` copies each descriptor out of
  guest memory once and checks the chain (indices, loops, length, buffer
  bounds, readable before writable, no unoffered indirect descriptors);
  `add_used` publishes answers with the right memory ordering; the
  available ring's no-interrupt flag is honoured. `ChainReader` and
  `ChainWriter` treat a chain's buffers as one stream. Tested with
  hand-broken chains, an index wrap past 65,535, and 20,000 random hostile
  rings.
- `virtio::mmio`: the virtio-mmio transport, version 2. Feature agreement
  (VERSION_1 required, nothing unoffered accepted), queue setup validated
  before a queue can be ready, the rules a driver must follow enforced, and
  DEVICE_NEEDS_RESET with a configuration interrupt when a ring breaks them.
  Tested by walking Linux's own setup sequence, and with random register
  traffic from four threads.
- `virtio::rng`: the entropy device, filling guest buffers from the host's
  `/dev/urandom`, at most 64 KiB per request.
- `GuestMemory::check`, `read_u16` and `write_u16`.

## 0.0.4, serial port and kernel images (2026-12-20)

- `devices::pl011`: the Arm PL011 UART that Linux's `amba-pl011` driver and
  `earlycon` use. Instant transmit, a 16-byte receive FIFO (1 byte with the
  FIFO off) with overrun flagging, receive/transmit/overrun interrupts with
  masking and clearing, the PrimeCell ID registers, and 8-, 16- and 32-bit
  access. 100,000 random register accesses keep the interrupt line equal to
  `RIS & IMSC` throughout.
- `irq`: interrupt lines (`IrqLine`), with `NoIrq` and a `RecordingIrq` for
  tests, ready for the GIC in 0.3.
- `boot::image`: the ARM64 kernel `Image` header (text offset, image size,
  byte order, page size, placement, EFI stub), placement on a 2 MiB boundary
  with every sum checked, loading with the bss zeroed, and clear messages
  for gzip- and EFI-zboot-compressed kernels. 200,000 random headers and RAM
  layouts never panic, and every accepted plan lies inside RAM.
- `embercell inspect-kernel <Image>` shows a kernel's header and where it
  would load.
- The selftest and a new loop test print through the PL011, the second the
  way `earlycon` does it (poll the flag register, then store).

## 0.0.3, device trees (2026-12-20)

- `fdt`: the flattened device tree that tells a guest kernel its hardware.
  `FdtWriter` builds a blob step by step, checking names (the specification's
  characters and lengths), structure (one root, properties before children,
  no duplicates, nodes closed in order) and limits (64 levels, 2 MiB).
  `DeviceTree::parse` reads one back, checking every offset, size, token and
  name; nesting is walked with an explicit stack, never recursion.
- `DeviceTree` prints as device-tree source that `dtc` compiles.
- Checked against `dtc` 1.7, test-only: dtc reads our blobs and compiles our
  source to the same tree, we read dtc's blobs (labels and phandles
  resolved), and 40 random trees survive a trip through dtc unchanged. These
  checks are skipped when dtc is not installed; CI installs it.
- In-house checks: 2,000 random trees round-trip byte for byte, and 200,000
  randomly corrupted blobs are each read or refused without a panic.
- `embercell dump-dtb <file>` prints any blob through our own reader.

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

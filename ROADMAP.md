<p align="center"><a href="README.md"><img src="docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="README.md">README</a> · <a href="ROADMAP.md">Roadmap</a> · <a href="CHANGELOG.md">Changelog</a> · <a href="docs/ARCHITECTURE.md">Architecture</a> · <a href="docs/CONVENTIONS.md">Conventions</a> · <a href="docs/TESTING.md">Testing</a> · <a href="docs/THREAT_MODEL.md">Threat model</a> · <a href="docs/ERRORS.md">Errors</a> · <a href="docs/decisions/README.md">Decisions</a></sub></p>

# Roadmap

embercell is an ember kept in a sealed cell: a hypervisor that runs guests it
does not trust, built in-house from the CPU loop to the last device, on macOS
first and Linux later. Each version is about five pieces agreed at its start,
ships with tests, docs and a demo, and counts as done when
`scripts/test_all.sh` passes on the Mac.

## Done

- **0.0.1, groundwork**: the workspace and conventions; guest memory with the
  one checked accessor; the backend interface with thread-pinned vCPUs; the
  scripted mock backend; the MMIO bus, a debug console and the first vCPU loop;
  `embercell selftest` and `test_all.sh`.
- **0.0.2, exception decoding**: the ARM64 exception-syndrome decoder (data
  and instruction aborts, fault codes, HVC, SMC, BRK, system registers, wait
  instructions); the loop emulating device loads and stores from raw data
  aborts and stepping the PC; mock register steps.
- **0.0.3, device trees**: the device-tree writer and reader, device-tree
  source output, checks against `dtc` as a test-only reference, and
  `embercell dump-dtb`.
- **0.0.4, serial port and kernel images**: the PL011 UART with its
  interrupts and ID registers, interrupt lines, the ARM64 `Image` header,
  placement and loading, and `embercell inspect-kernel`.
- **0.0.5, virtio**: split virtqueues with chain readers and writers, the
  virtio-mmio transport (version 2), and the virtio entropy device.
- **0.0.6, fuzzing**: a fuzz target per parser of guest-controlled data,
  with seeds; the cargo-fuzz crate and `scripts/fuzz.sh`; smoke runs of every
  target in `test_all.sh`.

- **0.0.7, hardening the core**: race-free guest memory with Miri;
  structured diagnostics with codes, context, fixes and JSON; no panics in
  library code; the threat model, decision records and error catalogue.
- **0.0.8, measuring**: coverage reports, a mutation-testing pass with 44
  tests for what survived, CI on macOS with Miri and short fuzzing, and a
  committed, minimized fuzz corpus.

- **0.1, foundation on the Mac**: in-house Hypervisor.framework
  bindings behind safe wrappers, the HVF backend, codesigning through a
  cargo runner, and the first real guest: eight ARM64 instructions printing
  through the PL011.

- **0.2, CPU exceptions**: PSCI 1.1 over SMCCC 1.1 (versions, features,
  power off, reset); trapped debug and performance-monitor registers read
  as zero, anything else refused (decision 0009); `WFI` and `WFE` stepped
  over; virtual timer exits; the hello guest powering itself off and a timer
  guest; a PSCI fuzz target.

## Next, in order

- **0.3, boot Linux**: PL031 clock, interrupts through the in-kernel GICv3,
  Linux to a shell in the Mac terminal.
- **0.4, storage**: virtio-blk on raw images, virtio-rng, Debian from a disk.
- **0.5, networking**: a privileged vmnet helper, virtio-net, `apt install`.
- **0.6, many CPUs and everyday use**: SMP, config files through brightkiln's
  data formats, a CLI, virtio-console, clean shutdown.
- **0.7, display and input**: simple-framebuffer in brightkiln's viewport
  widget, virtio-input, screenshots from outside the VM.
- **0.8, VM manager**: a docked brightkiln app, serial console on brightkiln's
  terminal widget, a performance panel on its charts.
- **0.9, disks and snapshots**: an in-house sparse format, snapshots, signed
  and encrypted images through brightkiln's crypto.
- **0.10, in-house network stack**: user-mode Ethernet, IPv4, TCP, UDP, NAT,
  DHCP, DNS forwarding and egress rules.
- **0.11, own GIC, display and firmware**: in-house GICv3, virtio-gpu, a boot
  loader for installer ISOs.
- **0.12, KVM backend**: ARM64 Linux hosts behind the same interface; can move
  earlier once an ARM64 Linux host with KVM is at hand.

## Then

- **CyberScan detonation VMs**: disposable VMs restored from a snapshot per
  scan, screenshots and recordings taken from outside the guest.
- **x86 series (optional)**: x86 guests for x86 Linux hosts and Intel Macs:
  instruction decoding, the x86 boot protocol, ACPI, a 16550 UART and PCI.
  Memory, the bus, the vCPU loop, virtio and the network stack carry over.

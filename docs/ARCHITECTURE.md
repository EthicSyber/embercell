<p align="center"><a href="../README.md"><img src="../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../README.md">README</a> · <a href="../ROADMAP.md">Roadmap</a> · <a href="../CHANGELOG.md">Changelog</a> · <a href="../docs/ARCHITECTURE.md">Architecture</a> · <a href="../docs/CONVENTIONS.md">Conventions</a> · <a href="../docs/TESTING.md">Testing</a> · <a href="../docs/THREAT_MODEL.md">Threat model</a> · <a href="../docs/ERRORS.md">Errors</a> · <a href="../docs/decisions/README.md">Decisions</a></sub></p>

# Architecture

## The pieces

```
           main thread                    one thread per vCPU
   ┌──────────────────────────┐   ┌──────────────────────────────────┐
   │ embercell command        │   │ Vm::create_vcpu(id)  (here!)     │
   │ (later: brightkiln UI)   │   │ loop {                           │
   │                          │   │   exit = vcpu.run()   ── backend │
   │ Vm::request_exit(id) ────┼──►│   handle exit:                   │
   └──────────────────────────┘   │     device access → MmioBus      │
                                  │     power off / cancel → stop    │
                                  │ }                                │
                                  └───────────────┬──────────────────┘
                                                  │
           ┌──────────────────────────────────────┼────────────────┐
           │ shared (Arc)                         ▼                │
           │  GuestMemory ◄── checked copies ── devices on MmioBus │
           └───────────────────────────────────────────────────────┘
```

- **Backend** (`embercell_core::backend`): creates the VM, maps guest memory,
  runs vCPUs, reports why they stopped. One per host: `embercell-hvf` on
  macOS (since 0.1; bindings in its `ffi.rs`, decision 0008),
  `embercell-kvm` on Linux (0.12), and the scripted mock for tests.
- **Built-in guests** (`embercell_core::guests`): the hello guest, thirteen
  ARM64 instructions that print through the PL011, ask for the PSCI version
  and power off; and the timer guest, which arms the virtual timer and spins
  until it fires. `embercell hello` runs the first on Hypervisor.framework,
  the Mac-only test runs both, and the core's tests run the same host-side
  code against the mock with the exits they make.
- **GuestMemory**: the guest's RAM, owned by embercell and mapped into the VM
  by the backend. Devices reach it only through checked copies.
- **MmioBus**: routes each guest device access to the device whose address
  range holds it.
- **vCPU loop**: the hypervisor's heart; enters the guest, handles exits,
  goes back in. Since 0.2 it answers PSCI calls (`arch/aarch64/psci.rs`),
  reads listed trapped system registers as zero (`arch/aarch64/sysreg.rs`,
  decision 0009), steps over `WFI` and `WFE`, and stops for the virtual
  timer so its caller can deliver the interrupt.

## Two ways device accesses arrive

| Backend | How a device access is reported | Who decodes it |
| --- | --- | --- |
| Hypervisor.framework | A raw exception: the syndrome register and fault address | embercell's core (0.0.2) |
| KVM | Already decoded: address, size, direction, value | The Linux kernel |

`VcpuExit` has a variant for each (`Exception` and `Mmio`), so the loop
serves both and every device works with both.

## Hosts

| Host | Backend | Guests | When |
| --- | --- | --- | --- |
| macOS, Apple Silicon | Hypervisor.framework | ARM64 | 0.1 |
| Linux, ARM64 (Ampere and Graviton servers, Raspberry Pi 4 and 5, a Linux VM on an M3 or later Mac with nested virtualization) | KVM | ARM64 | 0.12, or earlier when an ARM64 Linux host is at hand |
| Linux, x86-64 | KVM | x86-64 | An optional later series |
| Any host | Mock | Scripted | Now |

The Linux-VM-on-a-Mac route needs three things: an M3 or later chip with
macOS 15 or later, a VM app that turns nested virtualization on (UTM does
with Apple's Virtualization backend), and a guest kernel of Linux 6.16 or
later, the first with ARM64 nested KVM. Debian 13 ships 6.12, so a backports
kernel is needed.

On an x86 machine, KVM runs only x86 guests, so supporting it means a second
guest architecture, not just a second backend. Everything in the shared box
above (memory, the bus, the loop, virtio, the network stack) carries over.

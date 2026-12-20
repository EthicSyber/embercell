<p align="center"><a href="../README.md"><img src="../docs/assets/embercell-mark.png" alt="embercell" width="56"></a><br>
<sub><a href="../README.md">README</a> · <a href="../ROADMAP.md">Roadmap</a> · <a href="../CHANGELOG.md">Changelog</a> · <a href="../docs/ARCHITECTURE.md">Architecture</a> · <a href="../docs/CONVENTIONS.md">Conventions</a> · <a href="../docs/TESTING.md">Testing</a> · <a href="../docs/THREAT_MODEL.md">Threat model</a> · <a href="../docs/ERRORS.md">Errors</a> · <a href="../docs/decisions/README.md">Decisions</a></sub></p>

# Error codes

Every embercell error has a stable code. This file is generated from the
catalogue in `crates/embercell-core/src/error.rs` by
`cargo run -p embercell -- errors > docs/ERRORS.md`; a test keeps them equal.

Severity: **error** is a problem you can fix; **guest fault** is the guest
breaking a rule, which embercell survives; **internal error** is a bug in
embercell.

## E0101: address outside guest memory

- Severity: guest fault
- Why: every guest address is checked before use; this one lies outside guest RAM or crosses between two memory regions
- Fix: nothing for the host to do: the access was refused; if a stock guest does this, check the VM's memory layout

## E0102: ranges overlap

- Severity: error
- Why: memory regions and device ranges must not share addresses
- Fix: move one of the ranges in the VM's configuration so they no longer overlap

## E0103: value not aligned

- Severity: error
- Why: memory regions must start on a 16 KiB boundary, the page size on Apple Silicon
- Fix: round the address in the VM's configuration to a multiple of the alignment shown

## E0104: invalid size

- Severity: error
- Why: the size is zero, too large, or not a size this operation accepts
- Fix: use a non-zero size that is a multiple of 16 KiB and at most 64 GiB per region

## E0105: the host is out of memory

- Severity: error
- Why: embercell could not allocate memory for the VM
- Fix: give the VM less memory, or free memory on the host

## E0201: invalid device-tree blob

- Severity: error
- Why: embercell reads device trees as untrusted input and checks every offset, size and name
- Fix: check the file is a compiled .dtb; to compile source, run `dtc -I dts -O dtb -o out.dtb in.dts`

## E0202: embercell built an invalid device tree

- Severity: internal error
- Why: the device tree describes the VM's hardware to the guest kernel and must be valid
- Fix: this is a bug in embercell; please report it with this whole message and the command that caused it

## E0301: kernel image is gzip-compressed

- Severity: error
- Why: embercell boots uncompressed ARM64 Linux Image files; distributions often ship them gzipped as vmlinuz
- Fix: decompress it first: `gunzip -c vmlinuz > Image`, then use Image

## E0302: kernel image is EFI zboot-compressed

- Severity: error
- Why: embercell boots uncompressed ARM64 Linux Image files; this one is wrapped in an EFI zboot loader
- Fix: extract the Image inside it, for example with the kernel's `scripts/extract-vmlinux`, or build the kernel without CONFIG_EFI_ZBOOT

## E0303: not an ARM64 Linux kernel image

- Severity: error
- Why: an ARM64 Image has the magic "ARM\x64" at byte 0x38 of its header
- Fix: use arch/arm64/boot/Image from an ARM64 kernel build, not vmlinux, an x86 kernel or another file

## E0304: kernel image is truncated

- Severity: error
- Why: the file is shorter than the 64-byte ARM64 Image header
- Fix: check the file was copied or downloaded completely

## E0305: big-endian kernel

- Severity: error
- Why: embercell runs little-endian guests only
- Fix: build the kernel little-endian (CONFIG_CPU_BIG_ENDIAN off), as every distribution does

## E0306: kernel does not fit in the VM's memory

- Severity: error
- Why: the kernel needs the memory its header states, from a 2 MiB boundary, all inside RAM
- Fix: give the VM more memory than the kernel needs, as shown, plus room for the initramfs and device tree

## E0307: kernel header is inconsistent

- Severity: error
- Why: the header says the kernel needs less memory than the file's own length
- Fix: the file may be corrupt or not a kernel; rebuild or download it again

## E0401: guest broke a virtqueue rule

- Severity: guest fault
- Why: virtqueues are written by the guest; embercell checks every entry, and stops the device when one breaks the rules
- Fix: nothing for the host to do: the device is marked as needing a reset; if a stock Linux guest does this, report it, as it may be an embercell bug

## E0501: the host's hypervisor refused a call

- Severity: error
- Why: embercell runs VMs through the host's hypervisor (Hypervisor.framework or KVM)
- Fix: check the binary is signed with the hypervisor entitlement (`scripts/sign.sh`) and that no other VM app is holding the hypervisor

## E0502: invalid register

- Severity: internal error
- Why: a register outside the architecture's set was named
- Fix: this is a bug in embercell; please report it with this whole message and the command that caused it

## E0601: cannot read the host's random-number source

- Severity: error
- Why: the virtio entropy device draws from /dev/urandom
- Fix: check /dev/urandom exists and is readable by your user

## E0602: not supported

- Severity: error
- Why: this feature is not implemented yet, or not available on this host
- Fix: see ROADMAP.md for when it arrives, or use a supported alternative

## E0603: cannot use a file

- Severity: error
- Why: embercell needs to read or write this file
- Fix: check the path is right and that your user may read it (or write its folder)

## E0604: command not understood

- Severity: error
- Why: the command or its arguments are not ones embercell knows
- Fix: run `embercell help` to see the commands and their arguments

## E0900: embercell panicked

- Severity: internal error
- Why: embercell's library code is written never to panic; a panic means a check is missing
- Fix: this is a bug in embercell; please report it with this whole message and the command that caused it

## E0901: mock vCPU ran out of script

- Severity: internal error
- Why: a test's scripted guest ended without a shutdown step
- Fix: end the script with MockStep::Exit(VcpuExit::Shutdown)

## E0902: mock backend driven out of order

- Severity: internal error
- Why: the code under test broke the backend's protocol, which a real hypervisor would also reject
- Fix: this is a bug in embercell; please report it with this whole message and the command that caused it

## E0903: a self-check failed

- Severity: internal error
- Why: embercell checks its own behaviour (as `embercell selftest` does) and found it wrong
- Fix: this is a bug in embercell; please report it with this whole message and the command that caused it

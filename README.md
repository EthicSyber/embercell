# embercell

An in-house Type-2 hypervisor in Rust. It runs ARM64 Linux guests on macOS
through Apple's Hypervisor.framework, later on Linux through KVM, with every
device written by hand and fuzzed every step of the way. The sibling of
brightkiln, EthicSyber's graphics and media library.

Status: **groundwork** (0.0.2). The OS-independent core, the backend
interface, a scripted mock backend and the ARM64 exception decoder are in
place and tested. No real guest
runs yet; version 0.1 adds the Hypervisor.framework backend and the first
real guest.

## Try it

```sh
cargo run -p embercell -- selftest   # a scripted guest prints through the device path
./scripts/test_all.sh                # the bar every change must pass
```

## Layout

| Crate | What it holds | Builds on |
| --- | --- | --- |
| `embercell-core` | Guest memory, the backend interface, the mock backend, the device bus, devices, the vCPU loop | Any host |
| `embercell-hvf` | The Hypervisor.framework backend (from 0.1) | macOS on Apple Silicon |
| `embercell` | The command | Any host (real guests need a backend) |

## Rules

Dependencies are the Rust standard library, the host's system frameworks and
brightkiln, nothing else. Every parser of guest-controlled data is fuzzed in
the version that adds it. `unsafe` lives only in `embercell-core`'s
`memory.rs` and each backend's `ffi` module. The details are in
[docs/CONVENTIONS.md](docs/CONVENTIONS.md), the design in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), and the plan in
[ROADMAP.md](ROADMAP.md).

## License

Copyright (c) 2026 EthicSyber.

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option, the same dual license as brightkiln.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in embercell by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.

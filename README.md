<p align="center">
  <img src="docs/assets/embercell-banner.jpg" alt="embercell" width="720">
</p>
<p align="center"><sub><a href="ROADMAP.md">Roadmap</a> · <a href="CHANGELOG.md">Changelog</a> · <a href="docs/ARCHITECTURE.md">Architecture</a> · <a href="docs/CONVENTIONS.md">Conventions</a> · <a href="docs/TESTING.md">Testing</a> · <a href="docs/THREAT_MODEL.md">Threat model</a> · <a href="docs/ERRORS.md">Errors</a> · <a href="docs/decisions/README.md">Decisions</a></sub></p>

# embercell

**[ethicsyber.github.io/embercell](https://ethicsyber.github.io/embercell/)**

An in-house Type-2 hypervisor in Rust. It runs ARM64 Linux guests on macOS
through Apple's Hypervisor.framework, later on Linux through KVM, with every
device written in-house and fuzzed every step of the way. The sibling of
brightkiln, EthicSyber's graphics and media library.

Status: **CPU exceptions** (0.2). Real guests run on Hypervisor.framework on
Apple Silicon: the hello guest prints a line through embercell's own serial
port, asks for the PSCI version and powers itself off, and the timer guest's
virtual timer fires. The vCPU loop answers PSCI calls, gives trapped debug
and performance-monitor registers a safe meaning and steps over idle
instructions. Under it, the OS-independent core, the backend
interface, a scripted mock backend, the ARM64 exception decoder, the
device-tree writer and reader, the PL011 serial port, the kernel image
loader, virtqueues, the virtio-mmio transport and the virtio entropy device
are in place, tested and fuzzed. Every error carries a code, the values
involved, what was being done and how to fix it ([docs/ERRORS.md](docs/ERRORS.md)). Next, 0.3
boots Linux to a shell.

## How it is built

embercell is built by EthicSyber together with Claude, Anthropic's AI
model. Each version is planned together, written together, and must pass
`scripts/test_all.sh` on EthicSyber's Mac, real guest included, before it
is pushed.

## Try it

```sh
cargo run -p embercell -- hello      # a real guest on Hypervisor.framework (Apple Silicon)
cargo run -p embercell -- selftest   # a scripted guest prints through the device path
cargo run -p embercell -- dump-dtb some.dtb   # read a device tree with our own reader
cargo run -p embercell -- inspect-kernel Image   # read an ARM64 kernel's header
cargo doc --workspace --no-deps --open   # the API docs, in embercell's colours
./scripts/test_all.sh                # the bar every change must pass
```

Run cargo from the repository's root: on a Mac it signs each binary it
runs with the hypervisor entitlement (`scripts/run-signed.sh`). To run a
built binary directly, sign it first with `scripts/sign.sh`.

## Fuzzing

Every parser of guest-controlled data has a fuzz target in
`embercell_core::fuzz_targets`. `test_all.sh` runs each one briefly on
stable Rust; real campaigns use `cargo-fuzz` on nightly:

```sh
scripts/fuzz.sh             # every target, 60 seconds each
scripts/fuzz.sh 3600 vcpu_loop   # one target for an hour
```

`fuzz/seeds/` holds the committed corpus: every target starts from it, and
a stable-Rust test replays all of it on every run. `scripts/fuzz-corpus.sh`
folds what a campaign learned into it, minimized.

`brew install dtc` lets the tests check the device-tree code against the
reference compiler; without it those checks are skipped.

## Measuring the tests

```sh
scripts/coverage.sh    # which lines the tests reach (rustup component add llvm-tools)
scripts/mutants.sh     # whether the tests notice the code breaking (cargo install cargo-mutants)
```

How the tests are layered and which surviving mutants are known and
harmless: [docs/TESTING.md](docs/TESTING.md). Coverage writes
`target/coverage/html/index.html`. Mutation testing changes
the core in about a thousand small ways and runs the tests against each; a
change no test notices is listed in `mutants.out/missed.txt` and is a
missing test. CI runs the test script on Linux and macOS, Miri over the
core, and 30 seconds of fuzzing per target on every push.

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
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), what is trusted in
[docs/THREAT_MODEL.md](docs/THREAT_MODEL.md), why things are as they are in
[docs/decisions/](docs/decisions/), and the plan in [ROADMAP.md](ROADMAP.md).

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

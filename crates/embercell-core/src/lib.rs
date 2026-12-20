//! embercell's OS-independent core.
//!
//! Everything here builds and is tested on any host. Nothing in this crate
//! talks to a hypervisor directly: that is a backend's job (see [`backend`]),
//! and each host has its own backend crate (`embercell-hvf` on macOS, later
//! `embercell-kvm` on Linux).
//!
//! # Layout
//!
//! - [`memory`]: guest RAM and the one checked path to it.
//! - [`backend`]: the interface every hypervisor backend implements.
//! - [`mock`]: a scripted backend for tests, with no hypervisor at all.
//! - [`mmio`]: the bus that routes guest device accesses to devices.
//! - [`devices`]: the emulated devices.
//! - [`irq`]: interrupt lines from devices.
//! - [`boot`]: loading a kernel into guest memory.
//! - [`fdt`]: the flattened device tree, which tells a guest kernel its hardware.
//! - [`virtio`]: virtqueues, the virtio-mmio transport and virtio devices.
//! - [`vcpu_loop`]: run a vCPU and handle its exits.
//! - [`fuzz_targets`]: one fuzz target per parser of guest-controlled data.
//! - [`arch`]: architecture definitions (ARM64).
//!
//! # Safety rule
//!
//! `unsafe` code is denied crate-wide. The single exception is [`memory`],
//! which owns guest RAM and is the only code that touches it through raw
//! pointers. Every other module reaches guest memory through its checked,
//! copying API.

#![deny(unsafe_code)]

pub mod arch;
pub mod backend;
pub mod boot;
pub mod devices;
pub mod error;
pub mod fdt;
pub mod fuzz_targets;
pub mod guests;
pub mod irq;
#[allow(unsafe_code)]
pub mod memory;
pub mod mmio;
pub mod mock;
pub mod vcpu_loop;
pub mod virtio;

#[cfg(test)]
pub(crate) mod testutil;

pub use error::{Error, Result};
pub use memory::{GuestAddress, GuestMemory};

//! Booting a guest: putting a kernel in guest memory and pointing a vCPU at
//! it.
//!
//! - [`image`]: the ARM64 Linux kernel `Image` format, its header and where
//!   it may be loaded.
//!
//! Version 0.3 adds the initramfs, the device tree's placement and the
//! vCPU's entry registers.

pub mod image;

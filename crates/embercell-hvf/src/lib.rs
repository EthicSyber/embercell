//! embercell's backend for Apple's Hypervisor.framework.
//!
//! Empty in the groundwork. Version 0.1 fills it with:
//!
//! 1. Hand-written `extern "C"` bindings to the framework functions embercell
//!    calls (`hv_vm_create`, `hv_vm_map`, `hv_vcpu_create`, `hv_vcpu_run`,
//!    register access, `hv_vcpus_exit`), kept in one `ffi` module, the only
//!    place in this crate allowed to use `unsafe`.
//! 2. `HvfBackend`, `HvfVm` and `HvfVcpu`, implementing the traits in
//!    `embercell_core::backend`. Device accesses arrive as raw exceptions
//!    (`VcpuExit::Exception`), which the core decodes.
//!
//! The crate only builds its contents on macOS; on other hosts it is empty,
//! so the workspace still builds and tests everywhere.

#![cfg_attr(not(target_os = "macos"), allow(unused))]

/// Whether this backend can exist on the current host.
pub const AVAILABLE: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

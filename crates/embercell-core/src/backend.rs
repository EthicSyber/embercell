//! The interface every hypervisor backend implements.
//!
//! A backend is the thin layer between embercell and the host's hypervisor:
//! Apple's Hypervisor.framework on macOS, KVM on Linux, or the scripted
//! [`mock`](crate::mock) backend in tests. Devices, boot code and the vCPU
//! loop are written once against these traits and work with every backend.
//!
//! # Threads
//!
//! Hypervisor.framework requires a vCPU to be created, run and destroyed on
//! one host thread. The traits encode that:
//!
//! - [`Vm`] is `Send + Sync`: it is shared (in an `Arc`) by all vCPU threads.
//! - [`Vm::create_vcpu`] is called *on the thread that will run the vCPU*.
//! - [`Vcpu`] is not required to be `Send`, and backends make theirs `!Send`,
//!   so the compiler refuses to move a vCPU to another thread.
//!
//! This also keeps the host's main thread free, which brightkiln's window and
//! event loop need on macOS.

use std::sync::Arc;

use crate::arch::aarch64::Reg;
use crate::error::Result;
use crate::memory::GuestMemory;

/// A hypervisor on this host.
pub trait Backend {
    /// The VM type this backend creates.
    type Vm: Vm;

    /// A short name, such as `"hvf"`, `"kvm"` or `"mock"`.
    fn name(&self) -> &'static str;

    /// Create a VM and map all of `memory` into it at its guest addresses.
    fn create_vm(&self, memory: Arc<GuestMemory>) -> Result<Self::Vm>;
}

/// A virtual machine. Shared by every vCPU thread.
pub trait Vm: Send + Sync {
    /// The vCPU type this VM creates.
    type Vcpu: Vcpu;

    /// Create vCPU `id`. Call this on the thread that will run it.
    fn create_vcpu(&self, id: u32) -> Result<Self::Vcpu>;

    /// Ask vCPU `id` to leave guest mode as soon as possible. Safe to call
    /// from any thread; the vCPU's next (or current) [`Vcpu::run`] returns
    /// [`VcpuExit::Canceled`].
    fn request_exit(&self, id: u32) -> Result<()>;

    /// The guest's memory.
    fn memory(&self) -> &Arc<GuestMemory>;
}

/// One virtual CPU. Lives on the thread that created it.
pub trait Vcpu {
    /// This vCPU's number.
    fn id(&self) -> u32;

    /// Enter the guest and run until something needs the host.
    fn run(&mut self) -> Result<VcpuExit>;

    /// Read a register.
    fn get_reg(&self, reg: Reg) -> Result<u64>;

    /// Write a register.
    fn set_reg(&mut self, reg: Reg, value: u64) -> Result<()>;

    /// Give the guest the value for the device read it is waiting on, after
    /// a [`VcpuExit::Mmio`] read. (Backends that report raw exceptions
    /// instead get the value written to the target register by the core.)
    fn complete_mmio_read(&mut self, value: u64) -> Result<()>;
}

/// Why [`Vcpu::run`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcpuExit {
    /// The guest raised an exception the host must handle, reported raw.
    /// Hypervisor.framework reports device accesses this way; the core
    /// decodes the syndrome (version 0.2).
    Exception(ExceptionInfo),
    /// The guest accessed a device, already decoded by the host kernel.
    /// KVM reports device accesses this way.
    Mmio(MmioAccess),
    /// The guest's virtual timer fired.
    VtimerActivated,
    /// [`Vm::request_exit`] was called for this vCPU.
    Canceled,
    /// The guest asked to power off.
    Shutdown,
}

/// A raw ARM64 exception taken to the hypervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionInfo {
    /// The exception syndrome register (`ESR_EL2`): what happened.
    pub syndrome: u64,
    /// The faulting virtual address (`FAR_EL2`), when relevant.
    pub virtual_address: u64,
    /// The faulting guest physical address, when relevant.
    pub physical_address: u64,
}

/// A decoded guest access to device memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MmioAccess {
    /// Guest physical address.
    pub addr: u64,
    /// Size in bytes: 1, 2, 4 or 8.
    pub len: u8,
    /// Read, or write with its value.
    pub kind: MmioKind,
}

/// Direction of an [`MmioAccess`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MmioKind {
    /// The guest reads; answer with [`Vcpu::complete_mmio_read`].
    Read,
    /// The guest writes this value (the low `len` bytes count).
    Write(u64),
}

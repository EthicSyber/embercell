//! Hand-written bindings to Hypervisor.framework, and the safe wrappers
//! around them. The only place in this crate allowed to use `unsafe`.
//!
//! The declarations follow Apple's headers (`Hypervisor/hv_vm.h`,
//! `hv_vcpu.h`, `hv_vcpu_types.h`, `hv_error.h`) for ARM64. Two rules from
//! the framework shape the wrappers:
//!
//! - **One VM per process.** [`HvVm::create`] refuses a second one with a
//!   clear error instead of the framework's bare `HV_BUSY`.
//! - **A vCPU belongs to the thread that created it.** [`HvVcpu`] holds a raw
//!   pointer, which makes it `!Send`, so the compiler refuses to move it.
//!
//! Guest memory is mapped straight from [`GuestMemory`]'s allocations. The
//! VM keeps the memory alive (`Arc`) until `hv_vm_destroy` has unmapped it,
//! and every vCPU keeps the VM alive, so the guest can never reach freed
//! host memory.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use embercell_core::backend::VcpuExit;
use embercell_core::error::{ErrorKind, Result};
use embercell_core::memory::GuestMemory;

/// The raw C interface.
#[allow(non_camel_case_types)]
mod sys {
    use std::ffi::c_void;

    pub type hv_return_t = i32;
    pub type hv_vcpu_t = u64;
    pub type hv_ipa_t = u64;
    pub type hv_memory_flags_t = u64;
    pub type hv_reg_t = u32;
    pub type hv_exit_reason_t = u32;

    pub const HV_SUCCESS: hv_return_t = 0;

    pub const HV_MEMORY_READ: hv_memory_flags_t = 1 << 0;
    pub const HV_MEMORY_WRITE: hv_memory_flags_t = 1 << 1;
    pub const HV_MEMORY_EXEC: hv_memory_flags_t = 1 << 2;

    /// `hv_vcpu_exit_exception_t`.
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    pub struct hv_vcpu_exit_exception_t {
        pub syndrome: u64,
        pub virtual_address: u64,
        pub physical_address: u64,
    }

    /// `hv_vcpu_exit_t`: written by the framework on every `hv_vcpu_run`.
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    pub struct hv_vcpu_exit_t {
        pub reason: hv_exit_reason_t,
        pub exception: hv_vcpu_exit_exception_t,
    }

    // The framework only exists on macOS; elsewhere these declarations are
    // type-checked (with `--cfg embercell_check_hvf`) but never linked.
    #[cfg_attr(target_os = "macos", link(name = "Hypervisor", kind = "framework"))]
    unsafe extern "C" {
        pub fn hv_vm_create(config: *mut c_void) -> hv_return_t;
        pub fn hv_vm_destroy() -> hv_return_t;
        pub fn hv_vm_map(
            addr: *mut c_void,
            ipa: hv_ipa_t,
            size: usize,
            flags: hv_memory_flags_t,
        ) -> hv_return_t;
        pub fn hv_vcpu_create(
            vcpu: *mut hv_vcpu_t,
            exit: *mut *const hv_vcpu_exit_t,
            config: *mut c_void,
        ) -> hv_return_t;
        pub fn hv_vcpu_destroy(vcpu: hv_vcpu_t) -> hv_return_t;
        pub fn hv_vcpu_run(vcpu: hv_vcpu_t) -> hv_return_t;
        pub fn hv_vcpu_get_reg(vcpu: hv_vcpu_t, reg: hv_reg_t, value: *mut u64) -> hv_return_t;
        pub fn hv_vcpu_set_reg(vcpu: hv_vcpu_t, reg: hv_reg_t, value: u64) -> hv_return_t;
        pub fn hv_vcpus_exit(vcpus: *const hv_vcpu_t, vcpu_count: u32) -> hv_return_t;
    }
}

/// An error for a failed framework call.
#[track_caller]
fn check(op: &'static str, ret: sys::hv_return_t) -> Result<()> {
    if ret == sys::HV_SUCCESS {
        Ok(())
    } else {
        Err(ErrorKind::Backend {
            op,
            code: i64::from(ret as u32),
        }
        .into())
    }
}

/// Lock, recovering from a panic on another thread: the maps are plain data.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Set while this process has a VM.
static VM_EXISTS: AtomicBool = AtomicBool::new(false);

/// The process's VM, with all of guest memory mapped.
pub struct HvVm {
    memory: Arc<GuestMemory>,
    /// Live vCPUs by id, for [`HvVm::exit_vcpu`] from other threads.
    vcpus: Mutex<HashMap<u32, sys::hv_vcpu_t>>,
}

impl HvVm {
    /// Create the VM and map every region of `memory` read, write and
    /// execute at its guest address.
    pub fn create(memory: Arc<GuestMemory>) -> Result<Arc<HvVm>> {
        if VM_EXISTS.swap(true, Ordering::AcqRel) {
            return Err(ErrorKind::Unsupported(
                "a second VM in one process: Hypervisor.framework allows one",
            )
            .into());
        }
        // SAFETY: a null configuration asks for the framework's defaults.
        let created = check("hv_vm_create", unsafe {
            sys::hv_vm_create(ptr::null_mut())
        });
        if let Err(e) = created {
            VM_EXISTS.store(false, Ordering::Release);
            return Err(e);
        }
        // From here, dropping `vm` destroys the VM and clears the flag, so
        // an early return below cleans up.
        let vm = Arc::new(HvVm {
            memory,
            vcpus: Mutex::new(HashMap::new()),
        });
        let flags = sys::HV_MEMORY_READ | sys::HV_MEMORY_WRITE | sys::HV_MEMORY_EXEC;
        for m in vm.memory.mappings() {
            let len = usize::try_from(m.len).map_err(|_| ErrorKind::InvalidSize { len: m.len })?;
            // SAFETY: `m.host` starts an allocation of `m.len` bytes aligned
            // to 16 KiB (the host page size), owned by `vm.memory`. `vm`
            // keeps that memory alive until `Drop` has destroyed the VM,
            // which unmaps it. The host only touches it through atomic
            // accesses, so the guest writing at the same time is no data
            // race on the host's side.
            let ret = unsafe {
                sys::hv_vm_map(
                    m.host.as_ptr().cast::<c_void>(),
                    m.guest_start.0,
                    len,
                    flags,
                )
            };
            check("hv_vm_map", ret)?;
        }
        Ok(vm)
    }

    /// The guest's memory.
    pub fn memory(&self) -> &Arc<GuestMemory> {
        &self.memory
    }

    /// Make vCPU `id` leave the guest. Any thread may call this.
    pub fn exit_vcpu(&self, id: u32) -> Result<()> {
        // Held across the call so the vCPU cannot be destroyed meanwhile.
        let vcpus = lock(&self.vcpus);
        let handle = vcpus.get(&id).copied().ok_or(ErrorKind::Unsupported(
            "asking a vCPU that does not exist to exit",
        ))?;
        // SAFETY: `handle` names a live vCPU (it is removed from the map,
        // under this lock, before being destroyed), and the framework allows
        // `hv_vcpus_exit` from any thread. One handle is passed.
        check("hv_vcpus_exit", unsafe { sys::hv_vcpus_exit(&handle, 1) })
    }
}

impl Drop for HvVm {
    fn drop(&mut self) {
        // SAFETY: every vCPU holds an `Arc<HvVm>`, so none is left. This
        // unmaps all guest memory before `self.memory` is dropped (fields
        // drop after this function). Failure leaves nothing to recover.
        let _ = unsafe { sys::hv_vm_destroy() };
        VM_EXISTS.store(false, Ordering::Release);
    }
}

/// One vCPU, on the thread that created it.
pub struct HvVcpu {
    vm: Arc<HvVm>,
    id: u32,
    handle: sys::hv_vcpu_t,
    /// Filled in by the framework on every run. Being a raw pointer, it also
    /// makes `HvVcpu` neither `Send` nor `Sync`.
    exit: *const sys::hv_vcpu_exit_t,
}

impl HvVcpu {
    /// Create vCPU `id` on the calling thread.
    pub fn create(vm: &Arc<HvVm>, id: u32) -> Result<HvVcpu> {
        let mut vcpus = lock(&vm.vcpus);
        if vcpus.contains_key(&id) {
            return Err(ErrorKind::Unsupported("creating the same vCPU twice").into());
        }
        let mut handle: sys::hv_vcpu_t = 0;
        let mut exit: *const sys::hv_vcpu_exit_t = ptr::null();
        // SAFETY: both out-pointers point at live locals of the right type;
        // a null configuration asks for the framework's defaults.
        let ret = unsafe { sys::hv_vcpu_create(&mut handle, &mut exit, ptr::null_mut()) };
        check("hv_vcpu_create", ret)?;
        if exit.is_null() {
            // SAFETY: just created on this thread, and not used again.
            let _ = unsafe { sys::hv_vcpu_destroy(handle) };
            return Err(ErrorKind::Backend {
                op: "hv_vcpu_create gave no exit structure",
                code: 0,
            }
            .into());
        }
        vcpus.insert(id, handle);
        drop(vcpus);
        Ok(HvVcpu {
            vm: Arc::clone(vm),
            id,
            handle,
            exit,
        })
    }

    /// Run until the guest needs the host.
    pub fn run(&mut self) -> Result<VcpuExit> {
        // SAFETY: `handle` is live and was created on this thread (`HvVcpu`
        // cannot leave it).
        check("hv_vcpu_run", unsafe { sys::hv_vcpu_run(self.handle) })?;
        // SAFETY: `exit` was checked non-null at creation; the framework
        // keeps the structure valid while the vCPU exists and writes it only
        // inside `hv_vcpu_run`, on this thread, which has returned.
        let exit = unsafe { self.exit.read() };
        crate::exit_from(
            exit.reason,
            exit.exception.syndrome,
            exit.exception.virtual_address,
            exit.exception.physical_address,
        )
    }

    /// Read register `reg` (an `hv_reg_t`).
    pub fn get_reg(&self, reg: u32) -> Result<u64> {
        let mut value = 0;
        // SAFETY: `handle` is live and on this thread; `value` is a live u64.
        check("hv_vcpu_get_reg", unsafe {
            sys::hv_vcpu_get_reg(self.handle, reg, &mut value)
        })?;
        Ok(value)
    }

    /// Write register `reg` (an `hv_reg_t`).
    pub fn set_reg(&mut self, reg: u32, value: u64) -> Result<()> {
        // SAFETY: `handle` is live and on this thread.
        check("hv_vcpu_set_reg", unsafe {
            sys::hv_vcpu_set_reg(self.handle, reg, value)
        })
    }

    /// This vCPU's number.
    pub fn id(&self) -> u32 {
        self.id
    }
}

impl Drop for HvVcpu {
    fn drop(&mut self) {
        // Removed under the lock first, so `exit_vcpu` never sees a
        // destroyed handle.
        let mut vcpus = lock(&self.vm.vcpus);
        vcpus.remove(&self.id);
        // SAFETY: on the creating thread, and the handle is not used again.
        let _ = unsafe { sys::hv_vcpu_destroy(self.handle) };
    }
}

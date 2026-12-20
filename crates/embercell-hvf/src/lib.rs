//! embercell's backend for Apple's Hypervisor.framework (macOS on Apple
//! Silicon).
//!
//! - `ffi` (private): hand-written bindings and safe wrappers; the
//!   only `unsafe` in this crate.
//! - `HvfBackend`, `HvfVm` and `HvfVcpu` (Apple Silicon only): the core's backend traits.
//!   Device accesses arrive as raw exceptions ([`VcpuExit::Exception`]),
//!   which the core decodes.
//!
//! The binary must be signed with the `com.apple.security.hypervisor`
//! entitlement; `cargo run` and `cargo test` do that through
//! `scripts/run-signed.sh`, and `scripts/sign.sh` signs a built binary.
//! Without it the framework answers `HV_DENIED` (error `E0501`).
//!
//! The backend builds only on macOS on Apple Silicon. Elsewhere the crate
//! holds just the pure helpers below, so the workspace builds and tests
//! everywhere; `--cfg embercell_check_hvf` type-checks the rest on any host.

use embercell_core::arch::aarch64::Reg;
use embercell_core::backend::{ExceptionInfo, VcpuExit};
use embercell_core::error::{ErrorKind, Result};

/// Whether this backend can exist on the current host.
pub const AVAILABLE: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

/// `HV_REG_PC` in `hv_reg_t`; `X0` to `X30` are 0 to 30.
const HV_REG_PC: u32 = 31;
/// `HV_REG_CPSR` in `hv_reg_t`.
const HV_REG_CPSR: u32 = 34;

/// The framework's number for `reg`.
pub fn hv_reg(reg: Reg) -> Result<u32> {
    match reg {
        Reg::X(n) if n < Reg::GPR_COUNT => Ok(u32::from(n)),
        Reg::Pc => Ok(HV_REG_PC),
        Reg::Pstate => Ok(HV_REG_CPSR),
        Reg::X(_) => Err(ErrorKind::InvalidRegister.into()),
    }
}

/// `hv_exit_reason_t` values.
mod reason {
    pub const CANCELED: u32 = 0;
    pub const EXCEPTION: u32 = 1;
    pub const VTIMER_ACTIVATED: u32 = 2;
}

/// The core's exit for what the framework reported.
pub fn exit_from(
    reason: u32,
    syndrome: u64,
    virtual_address: u64,
    physical_address: u64,
) -> Result<VcpuExit> {
    match reason {
        reason::CANCELED => Ok(VcpuExit::Canceled),
        reason::EXCEPTION => Ok(VcpuExit::Exception(ExceptionInfo {
            syndrome,
            virtual_address,
            physical_address,
        })),
        reason::VTIMER_ACTIVATED => Ok(VcpuExit::VtimerActivated),
        other => Err(ErrorKind::Backend {
            op: "hv_vcpu_run reported an unknown exit reason",
            code: i64::from(other),
        }
        .into()),
    }
}

#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), embercell_check_hvf))]
mod ffi;

#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), embercell_check_hvf))]
mod hvf {
    use std::sync::Arc;

    use embercell_core::arch::aarch64::Reg;
    use embercell_core::backend::{Backend, Vcpu, VcpuExit, Vm};
    use embercell_core::error::{ErrorKind, Result};
    use embercell_core::memory::GuestMemory;

    use crate::ffi::{HvVcpu, HvVm};
    use crate::hv_reg;

    /// Apple's Hypervisor.framework.
    #[derive(Debug, Default, Clone, Copy)]
    pub struct HvfBackend;

    impl Backend for HvfBackend {
        type Vm = HvfVm;

        fn name(&self) -> &'static str {
            "hvf"
        }

        fn create_vm(&self, memory: Arc<GuestMemory>) -> Result<HvfVm> {
            Ok(HvfVm {
                inner: HvVm::create(memory)?,
            })
        }
    }

    /// The process's VM. Only one may exist at a time.
    pub struct HvfVm {
        inner: Arc<HvVm>,
    }

    impl Vm for HvfVm {
        type Vcpu = HvfVcpu;

        fn create_vcpu(&self, id: u32) -> Result<HvfVcpu> {
            Ok(HvfVcpu {
                inner: HvVcpu::create(&self.inner, id)?,
            })
        }

        fn request_exit(&self, id: u32) -> Result<()> {
            self.inner.exit_vcpu(id)
        }

        fn memory(&self) -> &Arc<GuestMemory> {
            self.inner.memory()
        }
    }

    /// A vCPU, bound to the thread that created it.
    pub struct HvfVcpu {
        inner: HvVcpu,
    }

    impl Vcpu for HvfVcpu {
        fn id(&self) -> u32 {
            self.inner.id()
        }

        fn run(&mut self) -> Result<VcpuExit> {
            self.inner.run()
        }

        fn get_reg(&self, reg: Reg) -> Result<u64> {
            self.inner.get_reg(hv_reg(reg)?)
        }

        fn set_reg(&mut self, reg: Reg, value: u64) -> Result<()> {
            self.inner.set_reg(hv_reg(reg)?, value)
        }

        fn complete_mmio_read(&mut self, _value: u64) -> Result<()> {
            Err(ErrorKind::Unsupported(
                "completing a decoded device read: Hypervisor.framework reports raw exceptions",
            )
            .into())
        }
    }
}

#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), embercell_check_hvf))]
pub use hvf::{HvfBackend, HvfVcpu, HvfVm};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_use_apples_numbers() {
        assert_eq!(hv_reg(Reg::X(0)).unwrap(), 0);
        assert_eq!(hv_reg(Reg::X(30)).unwrap(), 30);
        assert_eq!(hv_reg(Reg::Pc).unwrap(), 31);
        assert_eq!(hv_reg(Reg::Pstate).unwrap(), 34);
        assert_eq!(hv_reg(Reg::X(31)).unwrap_err().code(), "E0502");
    }

    #[test]
    fn exits_are_translated() {
        assert_eq!(exit_from(0, 1, 2, 3).unwrap(), VcpuExit::Canceled);
        assert_eq!(
            exit_from(1, 0x9200_0046, 0x0900_0000, 0x0900_0000).unwrap(),
            VcpuExit::Exception(ExceptionInfo {
                syndrome: 0x9200_0046,
                virtual_address: 0x0900_0000,
                physical_address: 0x0900_0000,
            })
        );
        assert_eq!(exit_from(2, 0, 0, 0).unwrap(), VcpuExit::VtimerActivated);
        let unknown = exit_from(3, 0, 0, 0).unwrap_err();
        assert_eq!(unknown.code(), "E0501");
        assert!(
            unknown.to_string().contains("unknown exit reason"),
            "{unknown}"
        );
    }
}

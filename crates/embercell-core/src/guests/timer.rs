//! The timer guest: five ARM64 instructions that arm the virtual timer and
//! spin until it fires.
//!
//! It checks the one exit a guest makes without touching a device: the
//! virtual timer's interrupt. Hypervisor.framework reports it and masks the
//! timer until the host has delivered the interrupt, which needs an
//! interrupt controller (0.3); here the run ends at [`Stop::VtimerFired`].
//!
//! ```text
//! 0x00  d2802000  mov  x0, #0x100            // fire after 256 ticks
//! 0x04  d51be300  msr  cntv_tval_el0, x0
//! 0x08  d2800020  mov  x0, #1                // enabled, interrupt not masked
//! 0x0c  d51be320  msr  cntv_ctl_el0, x0
//! 0x10  d5033fdf  isb
//! 0x14  14000000  b    0x14                  // spin until it fires
//! ```
//!
//! Assembled with `llvm-mc -triple=aarch64` and checked with `llvm-objdump`.

use std::sync::Arc;

use crate::arch::aarch64::{PSTATE_EL1H_MASKED, Reg};
use crate::backend::{Backend, Vcpu, Vm};
use crate::error::{ErrorKind, Result, ResultExt};
use crate::memory::{GRANULE, GuestAddress, GuestMemory};
use crate::mmio::MmioBus;
use crate::vcpu_loop::{LoopStats, Stop, run_vcpu};

/// Where the program is loaded and starts.
pub const LOAD_ADDRESS: u64 = 0x4000_0000;
/// Offset of the loop the guest spins in.
pub const SPIN_OFFSET: u64 = 0x14;

/// The instructions, in order (each stored little-endian).
const CODE: [u32; 6] = [
    0xd280_2000, // mov x0, #0x100
    0xd51b_e300, // msr cntv_tval_el0, x0
    0xd280_0020, // mov x0, #1
    0xd51b_e320, // msr cntv_ctl_el0, x0
    0xd503_3fdf, // isb
    0x1400_0000, // b   0x14
];

/// The bytes loaded at [`LOAD_ADDRESS`].
pub fn image() -> Vec<u8> {
    CODE.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// How a run went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The vCPU loop's counters.
    pub stats: LoopStats,
    /// The guest's program counter when the timer fired.
    pub pc: u64,
}

/// Run the timer guest on `backend` until its timer fires. Any other stop
/// is a failed self-check.
pub fn run<B: Backend>(backend: &B) -> Result<Outcome> {
    let memory = Arc::new(
        GuestMemory::new(&[(GuestAddress(LOAD_ADDRESS), GRANULE)])
            .context("allocating the timer guest's memory")?,
    );
    memory
        .write(GuestAddress(LOAD_ADDRESS), &image())
        .context("loading the timer guest")?;
    let vm = backend
        .create_vm(memory)
        .with_context(|| format!("creating a VM with the {} backend", backend.name()))?;
    let mut vcpu = vm.create_vcpu(0).context("creating vCPU 0")?;
    vcpu.set_reg(Reg::Pc, LOAD_ADDRESS)?;
    vcpu.set_reg(Reg::Pstate, PSTATE_EL1H_MASKED)?;

    let mut stats = LoopStats::default();
    let stop =
        run_vcpu(&mut vcpu, &MmioBus::new(), &mut stats).context("running the timer guest")?;
    let pc = vcpu.get_reg(Reg::Pc)?;
    if stop != Stop::VtimerFired {
        return Err(ErrorKind::SelfCheck(format!(
            "the timer guest stopped with {stop:?} at pc {pc:#x}, expected its timer to fire"
        ))
        .into());
    }
    Ok(Outcome { stats, pc })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::VcpuExit;
    use crate::mock::{MockBackend, MockStep};

    #[test]
    fn the_image_is_the_listing() {
        let image = image();
        assert_eq!(image.len(), 24);
        // msr <sysreg>, x0: op0 (bits 20-19 as 2 + o0), op1, CRn, CRm, op2.
        let sysreg = |w: u32| {
            (
                (w >> 19) & 3,
                (w >> 16) & 7,
                (w >> 12) & 15,
                (w >> 8) & 15,
                (w >> 5) & 7,
            )
        };
        assert_eq!(sysreg(CODE[1]), (3, 3, 14, 3, 0), "CNTV_TVAL_EL0");
        assert_eq!(sysreg(CODE[3]), (3, 3, 14, 3, 1), "CNTV_CTL_EL0");
        assert_eq!(CODE[2], 0xd280_0020, "mov x0, #1: enable, not masked");
        assert_eq!(CODE[(SPIN_OFFSET / 4) as usize], 0x1400_0000, "b . spins");
    }

    #[test]
    fn ends_when_the_timer_fires() {
        let backend = MockBackend::new();
        backend.script(
            0,
            vec![
                MockStep::SetReg {
                    reg: Reg::Pc,
                    value: LOAD_ADDRESS + SPIN_OFFSET,
                },
                MockStep::Exit(VcpuExit::VtimerActivated),
            ],
        );
        let outcome = run(&backend).unwrap();
        assert_eq!(outcome.pc, LOAD_ADDRESS + SPIN_OFFSET);
        assert_eq!(outcome.stats.exits, 1);
    }

    #[test]
    fn any_other_ending_is_a_failed_self_check() {
        let backend = MockBackend::new();
        backend.script(0, vec![MockStep::Exit(VcpuExit::Shutdown)]);
        let err = run(&backend).unwrap_err();
        assert_eq!(err.code(), "E0903");
        assert!(
            err.to_string().contains("expected its timer to fire"),
            "{err}"
        );
    }
}

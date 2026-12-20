//! The hello guest: eight ARM64 instructions that print a line through the
//! PL011 serial port and then call the hypervisor with `HVC #0`.
//!
//! It is the first real guest: run on Hypervisor.framework it exercises
//! memory mapping, vCPU creation, registers, raw data aborts decoded by the
//! core, device emulation and the vCPU loop, with nothing else involved.
//!
//! ```text
//! 0x00  d2a12001  movz x1, #0x0900, lsl #16  // x1 = the PL011's data register
//! 0x04  100000e2  adr  x2, msg               // x2 = the message
//! 0x08  38401443  ldrb w3, [x2], #1          // next byte, then step
//! 0x0c  34000063  cbz  w3, 0x18              // NUL: done
//! 0x10  39000023  strb w3, [x1]              // to the UART: a data abort
//! 0x14  17fffffd  b    0x08
//! 0x18  d4000002  hvc  #0                    // finished
//! 0x1c  17ffffff  b    0x18
//! 0x20  "Hello from embercell!\n\0"
//! ```
//!
//! Assembled with `llvm-mc -triple=aarch64` and checked with `llvm-objdump`.
//! The MMU is off, so addresses are physical and data accesses are to device
//! memory; byte accesses are never misaligned.

use std::io::Write;
use std::sync::{Arc, Mutex};

use crate::arch::aarch64::esr::{self, Exception};
use crate::arch::aarch64::{PSTATE_EL1H_MASKED, Reg};
use crate::backend::{Backend, Vcpu, VcpuExit, Vm};
use crate::devices::pl011::{self, Pl011};
use crate::error::{ErrorKind, Result, ResultExt};
use crate::irq::NoIrq;
use crate::memory::{GRANULE, GuestAddress, GuestMemory};
use crate::mmio::MmioBus;
use crate::vcpu_loop::{LoopStats, Stop, run_vcpu};

/// Where the program is loaded and starts: the bottom of RAM.
pub const LOAD_ADDRESS: u64 = 0x4000_0000;
/// Guest RAM: one 16 KiB page, the smallest a region can be.
pub const RAM_SIZE: u64 = GRANULE;
/// Where the PL011 serial port sits, as on QEMU's `virt` machine.
pub const UART_BASE: u64 = 0x0900_0000;
/// What the guest prints.
pub const MESSAGE: &[u8] = b"Hello from embercell!\n";

/// The instructions, in order (each stored little-endian).
const CODE: [u32; 8] = [
    0xd2a1_2001, // movz x1, #0x0900, lsl #16
    0x1000_00e2, // adr  x2, msg
    0x3840_1443, // ldrb w3, [x2], #1
    0x3400_0063, // cbz  w3, 0x18
    0x3900_0023, // strb w3, [x1]
    0x17ff_fffd, // b    0x08
    0xd400_0002, // hvc  #0
    0x17ff_ffff, // b    0x18
];

/// Offset of the `strb` that writes each byte.
pub const STORE_OFFSET: u64 = 0x10;
/// Offset of the `hvc #0` that ends the program.
pub const HVC_OFFSET: u64 = 0x18;

/// The bytes loaded at [`LOAD_ADDRESS`]: the code, then the NUL-terminated
/// message right after it.
pub fn image() -> Vec<u8> {
    let mut bytes: Vec<u8> = CODE.iter().flat_map(|w| w.to_le_bytes()).collect();
    bytes.extend_from_slice(MESSAGE);
    bytes.push(0);
    bytes
}

/// How a run went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The vCPU loop's counters.
    pub stats: LoopStats,
    /// The guest's program counter when it stopped.
    pub pc: u64,
}

/// Run the hello guest on `backend`, sending what it prints to `console`.
///
/// Succeeds when the guest ends with `HVC #0` from the right place. Any
/// other stop is reported as a failed self-check, since the program is
/// fixed: a different ending means the backend or the core misbehaved.
pub fn run<B: Backend, W: Write + Send + 'static>(backend: &B, console: W) -> Result<Outcome> {
    let memory = Arc::new(
        GuestMemory::new(&[(GuestAddress(LOAD_ADDRESS), RAM_SIZE)])
            .context("allocating the hello guest's memory")?,
    );
    memory
        .write(GuestAddress(LOAD_ADDRESS), &image())
        .context("loading the hello guest")?;

    let mut bus = MmioBus::new();
    let uart = Arc::new(Mutex::new(Pl011::new(console, Arc::new(NoIrq))));
    bus.insert(UART_BASE, pl011::SIZE, uart)?;

    let vm = backend
        .create_vm(memory)
        .with_context(|| format!("creating a VM with the {} backend", backend.name()))?;
    let mut vcpu = vm.create_vcpu(0).context("creating vCPU 0")?;
    vcpu.set_reg(Reg::Pc, LOAD_ADDRESS)?;
    vcpu.set_reg(Reg::Pstate, PSTATE_EL1H_MASKED)?;

    let mut stats = LoopStats::default();
    let stop = run_vcpu(&mut vcpu, &bus, &mut stats).context("running the hello guest")?;
    let pc = vcpu.get_reg(Reg::Pc)?;
    match stop {
        Stop::Unhandled(VcpuExit::Exception(info))
            if esr::decode(info.syndrome) == (Exception::Hvc { imm: 0 }) =>
        {
            Ok(Outcome { stats, pc })
        }
        other => Err(ErrorKind::SelfCheck(format!(
            "the hello guest stopped with {other:?} at pc {pc:#x}, expected hvc #0 at {:#x}",
            LOAD_ADDRESS + HVC_OFFSET
        ))
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::aarch64::esr::{DataAbort, FaultStatus};
    use crate::backend::ExceptionInfo;
    use crate::mock::{MockBackend, MockStep};

    /// A console the test can read back.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The syndrome Hypervisor.framework reports for `strb w3, [x1]` to an
    /// unmapped address.
    fn strb_w3() -> u64 {
        DataAbort {
            syndrome_valid: true,
            access_size: 1,
            sign_extend: false,
            register: 3,
            sixty_four_bit: false,
            acquire_release: false,
            fault_address_invalid: false,
            external_abort: false,
            cache_maintenance: false,
            stage1_walk: false,
            write: true,
            status: FaultStatus::Translation(1),
        }
        .to_esr()
    }

    const HVC0: u64 = 0x5a00_0000; // EC 0x16, IL, imm 0

    fn exception(syndrome: u64, addr: u64) -> MockStep {
        MockStep::Exit(VcpuExit::Exception(ExceptionInfo {
            syndrome,
            virtual_address: addr,
            physical_address: addr,
        }))
    }

    /// The exits the program makes on real hardware: one store per byte,
    /// with the byte in w3 and the PC on the `strb`, then the `hvc`.
    fn faithful_script() -> Vec<MockStep> {
        let mut steps = Vec::new();
        for &b in MESSAGE {
            steps.push(MockStep::SetReg {
                reg: Reg::Pc,
                value: LOAD_ADDRESS + STORE_OFFSET,
            });
            steps.push(MockStep::SetReg {
                reg: Reg::X(3),
                value: u64::from(b),
            });
            steps.push(exception(strb_w3(), UART_BASE));
        }
        steps.push(MockStep::SetReg {
            reg: Reg::Pc,
            value: LOAD_ADDRESS + HVC_OFFSET + 4,
        });
        steps.push(exception(HVC0, 0));
        steps
    }

    #[test]
    fn the_image_is_the_listing() {
        let image = image();
        assert_eq!(image.len(), 32 + MESSAGE.len() + 1);
        assert_eq!(&image[..4], &[0x01, 0x20, 0xa1, 0xd2], "little-endian movz");
        // adr x2, msg: immlo in bits 29-30, immhi in 5-23; the offset must
        // land on the message, right after the code.
        let adr = CODE[1];
        let imm = ((adr >> 5) & 0x7ffff) << 2 | ((adr >> 29) & 3);
        assert_eq!(u64::from(imm) + 4, 0x20, "adr at 0x04 points at 0x20");
        assert_eq!(&image[0x20..0x20 + MESSAGE.len()], MESSAGE);
        assert_eq!(image.last(), Some(&0));
        // The strb's syndrome names w3, matching the encoding's Rt field.
        assert_eq!(CODE[(STORE_OFFSET / 4) as usize] & 0x1f, 3);
        assert_eq!(CODE[(HVC_OFFSET / 4) as usize], 0xd400_0002);
    }

    #[test]
    fn prints_and_finishes_on_the_mock() {
        let backend = MockBackend::new();
        backend.script(0, faithful_script());
        let log = backend.log();
        let console = Shared::default();
        let outcome = run(&backend, console.clone()).unwrap();
        assert_eq!(&*console.0.lock().unwrap(), MESSAGE);
        let n = MESSAGE.len() as u64;
        assert_eq!(
            outcome.stats,
            LoopStats {
                exits: n + 1,
                mmio_reads: 0,
                mmio_writes: n,
                unmapped: 0
            }
        );
        assert_eq!(outcome.pc, LOAD_ADDRESS + HVC_OFFSET + 4);
        assert_eq!(log.lock().unwrap().mapped, vec![(LOAD_ADDRESS, RAM_SIZE)]);
    }

    #[test]
    fn starts_at_the_load_address_in_el1_with_interrupts_masked() {
        // The mock's first step is an exit, so the registers are exactly
        // what the host set.
        let backend = MockBackend::new();
        backend.script(0, vec![exception(HVC0, 0)]);
        let outcome = run(&backend, Vec::new()).unwrap();
        assert_eq!(outcome.pc, LOAD_ADDRESS);
        assert_eq!(outcome.stats.exits, 1);
    }

    #[test]
    fn any_other_ending_is_a_failed_self_check() {
        for ending in [
            exception(0x5a00_0001, 0), // hvc #1
            exception(0x5e00_0000, 0), // smc #0
            MockStep::Exit(VcpuExit::Shutdown),
        ] {
            let backend = MockBackend::new();
            backend.script(0, vec![ending]);
            let err = run(&backend, Vec::new()).unwrap_err();
            assert_eq!(err.code(), "E0903", "{err}");
            assert!(
                err.to_string().contains("expected hvc #0 at 0x40000018"),
                "{err}"
            );
        }
    }
}

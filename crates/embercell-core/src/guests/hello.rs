//! The hello guest: thirteen ARM64 instructions that print a line through
//! the PL011 serial port, ask for the PSCI version and power the VM off.
//!
//! It is the first real guest: run on Hypervisor.framework it exercises
//! memory mapping, vCPU creation, registers, raw data aborts decoded by the
//! core, device emulation, PSCI calls and the vCPU loop, with nothing else
//! involved.
//!
//! ```text
//! 0x00  d2a12001  movz x1, #0x0900, lsl #16  // x1 = the PL011's data register
//! 0x04  10000182  adr  x2, msg               // x2 = the message
//! 0x08  38401443  ldrb w3, [x2], #1          // next byte, then step
//! 0x0c  34000063  cbz  w3, 0x18              // NUL: done printing
//! 0x10  39000023  strb w3, [x1]              // to the UART: a data abort
//! 0x14  17fffffd  b    0x08
//! 0x18  52b08000  movz w0, #0x8400, lsl #16  // PSCI_VERSION
//! 0x1c  d4000002  hvc  #0
//! 0x20  aa0003e4  mov  x4, x0                // keep the answer
//! 0x24  52b08000  movz w0, #0x8400, lsl #16
//! 0x28  72800100  movk w0, #0x0008           // SYSTEM_OFF
//! 0x2c  d4000002  hvc  #0
//! 0x30  14000000  b    0x30                  // never reached
//! 0x34  "Hello from embercell!\n\0"
//! ```
//!
//! Assembled with `llvm-mc -triple=aarch64` and checked with `llvm-objdump`.
//! The MMU is off, so addresses are physical and data accesses are to device
//! memory; byte accesses are never misaligned.

use std::io::Write;
use std::sync::{Arc, Mutex};

use crate::arch::aarch64::psci;
use crate::arch::aarch64::{PSTATE_EL1H_MASKED, Reg};
use crate::backend::{Backend, Vcpu, Vm};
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
const CODE: [u32; 13] = [
    0xd2a1_2001, // movz x1, #0x0900, lsl #16
    0x1000_0182, // adr  x2, msg
    0x3840_1443, // ldrb w3, [x2], #1
    0x3400_0063, // cbz  w3, 0x18
    0x3900_0023, // strb w3, [x1]
    0x17ff_fffd, // b    0x08
    0x52b0_8000, // movz w0, #0x8400, lsl #16
    0xd400_0002, // hvc  #0
    0xaa00_03e4, // mov  x4, x0
    0x52b0_8000, // movz w0, #0x8400, lsl #16
    0x7280_0100, // movk w0, #0x0008
    0xd400_0002, // hvc  #0
    0x1400_0000, // b    0x30
];

/// Offset of the `strb` that writes each byte.
pub const STORE_OFFSET: u64 = 0x10;
/// Offset of the `hvc #0` asking for the PSCI version.
pub const VERSION_CALL_OFFSET: u64 = 0x1c;
/// Offset of the `hvc #0` powering off.
pub const OFF_CALL_OFFSET: u64 = 0x2c;
/// Offset of the message, right after the code.
pub const MESSAGE_OFFSET: u64 = 0x34;
/// Exits a run makes: one per byte printed, then the two PSCI calls.
pub const EXITS: u64 = MESSAGE.len() as u64 + 2;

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
    /// The PSCI version the guest was told, as it kept it in `x4`.
    pub psci_version: u64,
}

/// Run the hello guest on `backend`, sending what it prints to `console`.
///
/// Succeeds when the guest powers off through PSCI after being told PSCI
/// 1.1. Anything else is reported as a failed self-check, since the program
/// is fixed: a different ending means the backend or the core misbehaved.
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
    let psci_version = vcpu.get_reg(Reg::X(4))?;
    if stop != Stop::Shutdown {
        return Err(ErrorKind::SelfCheck(format!(
            "the hello guest stopped with {stop:?} at pc {pc:#x}, expected a PSCI \
             SYSTEM_OFF from {:#x}",
            LOAD_ADDRESS + OFF_CALL_OFFSET
        ))
        .into());
    }
    if psci_version != psci::PSCI_1_1 {
        return Err(ErrorKind::SelfCheck(format!(
            "the hello guest was told PSCI version {psci_version:#x}, expected {:#x}",
            psci::PSCI_1_1
        ))
        .into());
    }
    Ok(Outcome {
        stats,
        pc,
        psci_version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::aarch64::esr::{DataAbort, FaultStatus};
    use crate::backend::{ExceptionInfo, VcpuExit};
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

    fn set(reg: Reg, value: u64) -> MockStep {
        MockStep::SetReg { reg, value }
    }

    /// The exits the program makes on real hardware: one store per byte,
    /// with the byte in w3 and the PC on the `strb`; then the two `hvc`s,
    /// each reported with the PC after it, as the architecture defines.
    fn faithful_script() -> Vec<MockStep> {
        let mut steps = Vec::new();
        for &b in MESSAGE {
            steps.push(set(Reg::Pc, LOAD_ADDRESS + STORE_OFFSET));
            steps.push(set(Reg::X(3), u64::from(b)));
            steps.push(exception(strb_w3(), UART_BASE));
        }
        steps.push(set(Reg::X(0), u64::from(psci::function::PSCI_VERSION)));
        steps.push(set(Reg::Pc, LOAD_ADDRESS + VERSION_CALL_OFFSET + 4));
        steps.push(exception(HVC0, 0));
        // The guest's `mov x4, x0`: the mock cannot run it, so it is played.
        steps.push(set(Reg::X(4), psci::PSCI_1_1));
        steps.push(set(Reg::X(0), u64::from(psci::function::SYSTEM_OFF)));
        steps.push(set(Reg::Pc, LOAD_ADDRESS + OFF_CALL_OFFSET + 4));
        steps.push(exception(HVC0, 0));
        steps
    }

    #[test]
    fn the_image_is_the_listing() {
        let image = image();
        assert_eq!(image.len(), 13 * 4 + MESSAGE.len() + 1);
        assert_eq!(&image[..4], &[0x01, 0x20, 0xa1, 0xd2], "little-endian movz");
        // adr x2, msg at 0x04: immlo in bits 29-30, immhi in 5-23, relative
        // to the adr itself. It must land on the message, after the code.
        let adr = CODE[1];
        let imm = ((adr >> 5) & 0x7ffff) << 2 | ((adr >> 29) & 3);
        assert_eq!(u64::from(imm) + 4, MESSAGE_OFFSET);
        assert_eq!(MESSAGE_OFFSET, CODE.len() as u64 * 4);
        assert_eq!(&image[MESSAGE_OFFSET as usize..][..MESSAGE.len()], MESSAGE);
        assert_eq!(image.last(), Some(&0));
        let word = |offset: u64| CODE[(offset / 4) as usize];
        // The strb names w3, matching the syndrome the host decodes.
        assert_eq!(word(STORE_OFFSET) & 0x1f, 3);
        assert_eq!(word(VERSION_CALL_OFFSET), 0xd400_0002, "hvc #0");
        assert_eq!(word(OFF_CALL_OFFSET), 0xd400_0002, "hvc #0");
        // movz w0, #0x8400, lsl #16 then movk w0, #0x0008: SYSTEM_OFF.
        let movz_imm = (word(0x24) >> 5) & 0xffff;
        let movk_imm = (word(0x28) >> 5) & 0xffff;
        assert_eq!((movz_imm << 16) | movk_imm, psci::function::SYSTEM_OFF);
        assert_eq!(
            ((word(0x18) >> 5) & 0xffff) << 16,
            psci::function::PSCI_VERSION
        );
    }

    #[test]
    fn prints_and_powers_off_on_the_mock() {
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
                exits: EXITS,
                mmio_writes: n,
                psci_calls: 2,
                ..LoopStats::default()
            }
        );
        assert_eq!(EXITS, 24);
        assert_eq!(outcome.pc, LOAD_ADDRESS + OFF_CALL_OFFSET + 4);
        assert_eq!(outcome.psci_version, psci::PSCI_1_1);
        assert_eq!(log.lock().unwrap().mapped, vec![(LOAD_ADDRESS, RAM_SIZE)]);
    }

    #[test]
    fn starts_at_the_load_address() {
        // The first step powers off, so the PC is exactly what the host set.
        let backend = MockBackend::new();
        backend.script(
            0,
            vec![
                set(Reg::X(4), psci::PSCI_1_1),
                set(Reg::X(0), u64::from(psci::function::SYSTEM_OFF)),
                exception(HVC0, 0),
            ],
        );
        let outcome = run(&backend, Vec::new()).unwrap();
        assert_eq!(outcome.pc, LOAD_ADDRESS);
        assert_eq!(outcome.stats.exits, 1);
    }

    #[test]
    fn any_other_ending_is_a_failed_self_check() {
        let endings = [
            vec![exception(0x5a00_0001, 0)], // hvc #1: not PSCI
            vec![
                set(Reg::X(0), u64::from(psci::function::SYSTEM_RESET)),
                exception(HVC0, 0),
            ],
            vec![MockStep::Exit(VcpuExit::VtimerActivated)],
        ];
        for script in endings {
            let backend = MockBackend::new();
            backend.script(0, script);
            let err = run(&backend, Vec::new()).unwrap_err();
            assert_eq!(err.code(), "E0903", "{err}");
            assert!(
                err.to_string()
                    .contains("expected a PSCI SYSTEM_OFF from 0x4000002c"),
                "{err}"
            );
        }
        // Powering off without having been told PSCI 1.1.
        let backend = MockBackend::new();
        backend.script(
            0,
            vec![
                set(Reg::X(0), u64::from(psci::function::SYSTEM_OFF)),
                exception(HVC0, 0),
            ],
        );
        let err = run(&backend, Vec::new()).unwrap_err();
        assert!(
            err.to_string()
                .contains("told PSCI version 0x0, expected 0x10001"),
            "{err}"
        );
    }
}

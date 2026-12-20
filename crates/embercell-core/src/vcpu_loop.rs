//! Run a vCPU and handle its exits: the heart of the hypervisor.
//!
//! [`run_vcpu`] enters the guest, and each time the guest needs the host it
//! looks at why, handles what it can and goes back in. It returns when the
//! vCPU should stop or when an exit needs code that does not exist yet.
//!
//! Device accesses arrive two ways (see `docs/ARCHITECTURE.md`):
//!
//! - **Decoded** ([`VcpuExit::Mmio`], KVM): address, size and value given.
//! - **Raw** ([`VcpuExit::Exception`], Hypervisor.framework): a data abort
//!   whose syndrome names the size, register and direction. The loop decodes
//!   it, moves the value between the register and the device, and steps the
//!   guest's program counter past the instruction.
//!
//! Since 0.2 the loop also answers:
//!
//! - **PSCI calls** (`HVC #0`, `SMC #0`): power off, reset, versions and
//!   features ([`psci`]). The answer goes in `x0`.
//! - **Trapped system registers** that [`sysreg`] lists: read as zero,
//!   writes ignored. Any other register stops the loop, unhandled.
//! - **Wait instructions** (`WFI`, `WFE`): stepped over, giving the host's
//!   CPU back, since there are no interrupts to wait for until 0.3.
//! - **The virtual timer firing**: the loop stops with [`Stop::VtimerFired`]
//!   so its caller can deliver the interrupt (0.3, with the GIC).

use crate::arch::aarch64::esr::{self, DataAbort, Exception, SysRegAccess};
use crate::arch::aarch64::{Reg, psci, sysreg};
use crate::backend::{MmioKind, Vcpu, VcpuExit};
use crate::error::{Error, ErrorKind, Result};
use crate::mmio::{MmioBus, Routed};

/// Size of every ARM64 instruction, which the program counter steps over.
const INSTRUCTION_SIZE: u64 = 4;

/// Why [`run_vcpu`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The guest powered off (PSCI `SYSTEM_OFF`, or the backend said so).
    Shutdown,
    /// The guest asked for a reset (PSCI `SYSTEM_RESET`).
    Reset,
    /// The virtual timer fired. Hypervisor.framework masks it until the host
    /// has delivered the interrupt, which needs the interrupt controller.
    VtimerFired,
    /// Someone called [`Vm::request_exit`](crate::backend::Vm::request_exit).
    Canceled,
    /// An exit the loop cannot handle yet.
    Unhandled(VcpuExit),
}

/// Counters a vCPU loop keeps, for debugging and later the performance panel.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LoopStats {
    /// Every exit from the guest.
    pub exits: u64,
    /// Device reads handled.
    pub mmio_reads: u64,
    /// Device writes handled.
    pub mmio_writes: u64,
    /// Device accesses that hit no device.
    pub unmapped: u64,
    /// PSCI calls answered.
    pub psci_calls: u64,
    /// Trapped system registers read as zero or written and ignored.
    pub sysregs: u64,
    /// Wait instructions (`WFI`, `WFE`) stepped over.
    pub waits: u64,
}

/// Run `vcpu` until it stops, routing device accesses through `bus`.
pub fn run_vcpu<V: Vcpu + ?Sized>(
    vcpu: &mut V,
    bus: &MmioBus,
    stats: &mut LoopStats,
) -> Result<Stop> {
    loop {
        let exit = vcpu.run()?;
        stats.exits += 1;
        match exit {
            VcpuExit::Mmio(access) => {
                let len = usize::from(access.len);
                if len > 8 {
                    return Err(Error::from(ErrorKind::InvalidSize { len: len as u64 }));
                }
                let routed = match access.kind {
                    MmioKind::Read => {
                        let mut buf = [0u8; 8];
                        let routed = bus.read(access.addr, &mut buf[..len])?;
                        vcpu.complete_mmio_read(u64::from_le_bytes(buf))?;
                        stats.mmio_reads += 1;
                        routed
                    }
                    MmioKind::Write(value) => {
                        let routed = bus.write(access.addr, &value.to_le_bytes()[..len])?;
                        stats.mmio_writes += 1;
                        routed
                    }
                };
                if routed == Routed::Unmapped {
                    stats.unmapped += 1;
                }
            }
            VcpuExit::Exception(info) => match esr::decode(info.syndrome) {
                Exception::DataAbort(abort)
                    if abort.is_emulatable_access() && esr::is_32bit_instruction(info.syndrome) =>
                {
                    let routed = emulate_data_abort(vcpu, bus, &abort, info.physical_address)?;
                    if abort.write {
                        stats.mmio_writes += 1;
                    } else {
                        stats.mmio_reads += 1;
                    }
                    if routed == Routed::Unmapped {
                        stats.unmapped += 1;
                    }
                }
                // PSCI. HVC returns to the instruction after it; a trapped
                // SMC returns to the SMC itself, so step over it.
                Exception::Hvc { imm: 0 } => {
                    stats.psci_calls += 1;
                    if let Some(stop) = psci_call(vcpu)? {
                        return Ok(stop);
                    }
                }
                Exception::Smc { imm: 0 } => {
                    stats.psci_calls += 1;
                    if let Some(stop) = psci_call(vcpu)? {
                        return Ok(stop);
                    }
                    step(vcpu)?;
                }
                Exception::SysReg(access)
                    if esr::is_32bit_instruction(info.syndrome)
                        && sysreg::lookup(&access).is_some() =>
                {
                    read_as_zero(vcpu, &access)?;
                    stats.sysregs += 1;
                    step(vcpu)?;
                }
                Exception::Wait(_) if esr::is_32bit_instruction(info.syndrome) => {
                    stats.waits += 1;
                    step(vcpu)?;
                    std::thread::yield_now();
                }
                _ => return Ok(Stop::Unhandled(exit)),
            },
            VcpuExit::Shutdown => return Ok(Stop::Shutdown),
            VcpuExit::Canceled => return Ok(Stop::Canceled),
            VcpuExit::VtimerActivated => return Ok(Stop::VtimerFired),
        }
    }
}

/// Step the guest past the instruction that trapped.
fn step<V: Vcpu + ?Sized>(vcpu: &mut V) -> Result<()> {
    let pc = vcpu.get_reg(Reg::Pc)?;
    vcpu.set_reg(Reg::Pc, pc.wrapping_add(INSTRUCTION_SIZE))
}

/// Answer a PSCI call from the guest's registers. `Some` when the VM should
/// stop; otherwise the answer is in `x0`.
fn psci_call<V: Vcpu + ?Sized>(vcpu: &mut V) -> Result<Option<Stop>> {
    let x0 = vcpu.get_reg(Reg::X(0))?;
    let args = [
        vcpu.get_reg(Reg::X(1))?,
        vcpu.get_reg(Reg::X(2))?,
        vcpu.get_reg(Reg::X(3))?,
    ];
    match psci::call(x0, args) {
        psci::Outcome::Return(value) => {
            vcpu.set_reg(Reg::X(0), value)?;
            Ok(None)
        }
        psci::Outcome::SystemOff => Ok(Some(Stop::Shutdown)),
        psci::Outcome::SystemReset => Ok(Some(Stop::Reset)),
    }
}

/// A listed system register: a read puts zero in the register named (the
/// zero register discards it), a write is ignored.
fn read_as_zero<V: Vcpu + ?Sized>(vcpu: &mut V, access: &SysRegAccess) -> Result<()> {
    const ZERO_REGISTER: u8 = 31;
    if access.read && access.rt != ZERO_REGISTER {
        vcpu.set_reg(Reg::X(access.rt), 0)?;
    }
    Ok(())
}

/// Carry out a guest load or store to a device, from its data-abort
/// syndrome, then step the guest past the instruction.
///
/// A store sends the low `access_size` bytes of the register (0 for the zero
/// register). A load puts the device's answer in the register, extended as
/// the instruction asks; a load into the zero register is discarded. The
/// register number is 0 to 31 by construction (a 5-bit field), and 31 never
/// reaches [`Reg::X`].
fn emulate_data_abort<V: Vcpu + ?Sized>(
    vcpu: &mut V,
    bus: &MmioBus,
    abort: &DataAbort,
    addr: u64,
) -> Result<Routed> {
    const ZERO_REGISTER: u8 = 31;
    let len = usize::from(abort.access_size);
    let routed = if abort.write {
        let value = match abort.register {
            ZERO_REGISTER => 0,
            n => vcpu.get_reg(Reg::X(n))?,
        };
        bus.write(addr, &value.to_le_bytes()[..len])?
    } else {
        let mut buf = [0u8; 8];
        let routed = bus.read(addr, &mut buf[..len])?;
        if abort.register != ZERO_REGISTER {
            let value = abort.load_value(u64::from_le_bytes(buf));
            vcpu.set_reg(Reg::X(abort.register), value)?;
        }
        routed
    };
    step(vcpu)?;
    Ok(routed)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::arch::aarch64::esr::DataAbort;
    use crate::backend::{Backend, ExceptionInfo, MmioAccess, Vm};
    use crate::devices::debug_console::{self, DebugConsole};
    use crate::memory::{GRANULE, GuestAddress, GuestMemory};
    use crate::mock::{MockBackend, MockStep};

    const RAM: u64 = 0x4000_0000;
    const CONSOLE: u64 = 0x0900_0000;

    fn write(addr: u64, len: u8, value: u64) -> MockStep {
        MockStep::Exit(VcpuExit::Mmio(MmioAccess {
            addr,
            len,
            kind: MmioKind::Write(value),
        }))
    }

    fn read(addr: u64, len: u8) -> MockStep {
        MockStep::Exit(VcpuExit::Mmio(MmioAccess {
            addr,
            len,
            kind: MmioKind::Read,
        }))
    }

    fn memory() -> Arc<GuestMemory> {
        Arc::new(GuestMemory::new(&[(GuestAddress(RAM), GRANULE)]).unwrap())
    }

    #[test]
    fn hello_guest_prints_through_the_console() {
        let backend = MockBackend::new();
        let mut script: Vec<MockStep> = b"Hello\n"
            .iter()
            .map(|&c| write(CONSOLE, 1, u64::from(c)))
            .collect();
        script.push(MockStep::Exit(VcpuExit::Shutdown));
        backend.script(0, script);

        let console = Arc::new(Mutex::new(DebugConsole::new(Vec::new())));
        let mut bus = MmioBus::new();
        bus.insert(CONSOLE, debug_console::SIZE, console.clone())
            .unwrap();

        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let mut stats = LoopStats::default();
        assert_eq!(
            run_vcpu(&mut vcpu, &bus, &mut stats).unwrap(),
            Stop::Shutdown
        );
        assert_eq!(console.lock().unwrap().sink(), b"Hello\n");
        assert_eq!(stats.mmio_writes, 6);
        assert_eq!(stats.exits, 7);
    }

    #[test]
    fn reads_are_completed_and_unmapped_reads_return_zero() {
        let backend = MockBackend::new();
        backend.script(
            0,
            vec![
                read(CONSOLE, 4),
                read(0xdead_0000, 8),
                MockStep::Exit(VcpuExit::Shutdown),
            ],
        );
        let log = backend.log();
        let mut bus = MmioBus::new();
        bus.insert(
            CONSOLE,
            debug_console::SIZE,
            Arc::new(Mutex::new(DebugConsole::new(Vec::new()))),
        )
        .unwrap();

        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let mut stats = LoopStats::default();
        run_vcpu(&mut vcpu, &bus, &mut stats).unwrap();
        assert_eq!(log.lock().unwrap().mmio_completions, vec![(0, 0), (0, 0)]);
        assert_eq!(stats.unmapped, 1);
    }

    #[test]
    fn stats_count_every_kind_of_access() {
        let st = |size, reg, write| abort(size, reg, write);
        let backend = MockBackend::new();
        backend.script(
            0,
            vec![
                MockStep::SetReg {
                    reg: Reg::Pc,
                    value: RAM,
                },
                write(CONSOLE, 1, u64::from(b'a')), // routed write
                write(CONSOLE, 1, u64::from(b'b')),
                read(CONSOLE, 4),              // routed read
                write(0xdead_0000, 4, 1),      // unmapped write
                read(0xdead_0000, 4),          // unmapped read
                raw(st(2, 1, true), CONSOLE),  // raw routed write
                raw(st(2, 1, false), CONSOLE), // raw routed read
                raw(st(2, 2, false), CONSOLE),
                raw(st(2, 3, true), 0xdead_0000), // raw unmapped write
                MockStep::Exit(VcpuExit::Shutdown),
            ],
        );
        let mut bus = MmioBus::new();
        bus.insert(
            CONSOLE,
            debug_console::SIZE,
            Arc::new(Mutex::new(DebugConsole::new(Vec::new()))),
        )
        .unwrap();
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        // Counting carries on from earlier runs. Routed and unmapped counts
        // differ in both paths, so mixing them up shows.
        let mut stats = LoopStats {
            exits: 100,
            mmio_reads: 10,
            mmio_writes: 20,
            unmapped: 30,
            ..LoopStats::default()
        };
        assert_eq!(
            run_vcpu(&mut vcpu, &bus, &mut stats).unwrap(),
            Stop::Shutdown
        );
        assert_eq!(
            stats,
            LoopStats {
                exits: 110,
                mmio_reads: 14,
                mmio_writes: 25,
                unmapped: 33,
                ..LoopStats::default()
            }
        );
    }

    // -----------------------------------------------------------------
    // 0.2: PSCI, system registers, waits, the timer

    const HVC0: u64 = 0x5a00_0000; // EC 0x16, IL, imm 0
    const SMC0: u64 = 0x5e00_0000; // EC 0x17, IL, imm 0

    fn exception(syndrome: u64) -> MockStep {
        MockStep::Exit(VcpuExit::Exception(ExceptionInfo {
            syndrome,
            virtual_address: 0,
            physical_address: 0,
        }))
    }

    fn set(reg: Reg, value: u64) -> MockStep {
        MockStep::SetReg { reg, value }
    }

    /// Run `script` (then a final shutdown, if it gets that far) and return
    /// the stop, the counters and the vCPU for inspection.
    fn run_script(script: Vec<MockStep>) -> (Stop, LoopStats, crate::mock::MockVcpu) {
        let backend = MockBackend::new();
        let mut script = script;
        script.push(MockStep::Exit(VcpuExit::Shutdown));
        backend.script(0, script);
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let mut stats = LoopStats::default();
        let stop = run_vcpu(&mut vcpu, &MmioBus::new(), &mut stats).unwrap();
        (stop, stats, vcpu)
    }

    #[test]
    fn psci_answers_go_in_x0_and_hvc_keeps_the_pc() {
        use crate::arch::aarch64::psci::{PSCI_1_1, function};
        let (stop, stats, vcpu) = run_script(vec![
            set(Reg::Pc, RAM + 0x20),
            set(Reg::X(0), u64::from(function::PSCI_VERSION)),
            exception(HVC0),
        ]);
        assert_eq!(stop, Stop::Shutdown);
        assert_eq!(vcpu.get_reg(Reg::X(0)).unwrap(), PSCI_1_1);
        assert_eq!(
            vcpu.get_reg(Reg::Pc).unwrap(),
            RAM + 0x20,
            "HVC already returns past itself"
        );
        assert_eq!(stats.psci_calls, 1);
    }

    #[test]
    fn smc_calls_step_past_the_smc() {
        use crate::arch::aarch64::psci::{function, status};
        let (_, stats, vcpu) = run_script(vec![
            set(Reg::Pc, RAM + 0x40),
            set(Reg::X(0), u64::from(function::CPU_ON_64)),
            exception(SMC0),
        ]);
        assert_eq!(vcpu.get_reg(Reg::X(0)).unwrap(), status::NOT_SUPPORTED);
        assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM + 0x44);
        assert_eq!(stats.psci_calls, 1);
    }

    #[test]
    fn psci_powers_off_and_resets() {
        use crate::arch::aarch64::psci::function;
        for (id, expected) in [
            (function::SYSTEM_OFF, Stop::Shutdown),
            (function::SYSTEM_RESET, Stop::Reset),
        ] {
            for call in [HVC0, SMC0] {
                let backend = MockBackend::new();
                // No shutdown step: the call itself must end the run.
                backend.script(0, vec![set(Reg::X(0), u64::from(id)), exception(call)]);
                let vm = backend.create_vm(memory()).unwrap();
                let mut vcpu = vm.create_vcpu(0).unwrap();
                let stop = run_vcpu(&mut vcpu, &MmioBus::new(), &mut LoopStats::default()).unwrap();
                assert_eq!(stop, expected, "{id:#x} by {call:#x}");
            }
        }
    }

    #[test]
    fn listed_system_registers_read_as_zero_and_ignore_writes() {
        use crate::arch::aarch64::esr::SysRegAccess;
        let access = |rt, read| SysRegAccess {
            op0: 2,
            op1: 0,
            crn: 0,
            crm: 2,
            op2: 2, // MDSCR_EL1
            rt,
            read,
        };
        let (stop, stats, vcpu) = run_script(vec![
            set(Reg::Pc, RAM),
            set(Reg::X(5), 0xdead),
            exception(access(5, true).to_esr()), // mrs x5, mdscr_el1
            set(Reg::X(6), 0xbeef),
            exception(access(6, false).to_esr()), // msr mdscr_el1, x6
            exception(access(31, true).to_esr()), // mrs xzr: discarded
        ]);
        assert_eq!(stop, Stop::Shutdown);
        assert_eq!(vcpu.get_reg(Reg::X(5)).unwrap(), 0, "read as zero");
        assert_eq!(
            vcpu.get_reg(Reg::X(6)).unwrap(),
            0xbeef,
            "a write changes nothing"
        );
        assert_eq!(
            vcpu.get_reg(Reg::Pc).unwrap(),
            RAM + 12,
            "three instructions stepped"
        );
        assert_eq!(stats.sysregs, 3);
    }

    #[test]
    fn unlisted_system_registers_stop_unhandled_and_untouched() {
        use crate::arch::aarch64::esr::SysRegAccess;
        let sctlr = SysRegAccess {
            op0: 3,
            op1: 0,
            crn: 1,
            crm: 0,
            op2: 0,
            rt: 2,
            read: true,
        };
        let backend = MockBackend::new();
        backend.script(
            0,
            vec![
                set(Reg::Pc, RAM),
                set(Reg::X(2), 7),
                exception(sctlr.to_esr()),
            ],
        );
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let mut stats = LoopStats::default();
        let stop = run_vcpu(&mut vcpu, &MmioBus::new(), &mut stats).unwrap();
        assert!(
            matches!(stop, Stop::Unhandled(VcpuExit::Exception(_))),
            "{stop:?}"
        );
        assert_eq!(vcpu.get_reg(Reg::X(2)).unwrap(), 7);
        assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM);
        assert_eq!(stats.sysregs, 0);
    }

    #[test]
    fn wait_instructions_are_stepped_over() {
        let (stop, stats, vcpu) = run_script(vec![
            set(Reg::Pc, RAM),
            exception(0x0600_0000), // wfi
            exception(0x0600_0001), // wfe
        ]);
        assert_eq!(stop, Stop::Shutdown);
        assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM + 8);
        assert_eq!(stats.waits, 2);
    }

    #[test]
    fn sixteen_bit_traps_are_not_emulated() {
        // A wait or register trap reported with IL clear came from a 16-bit
        // instruction, which ARM64 guests never run: refuse, do not step 4.
        for syndrome in [0x0400_0000u64, 0x6230_0061 & !(1 << 25)] {
            let backend = MockBackend::new();
            backend.script(0, vec![set(Reg::Pc, RAM), exception(syndrome)]);
            let vm = backend.create_vm(memory()).unwrap();
            let mut vcpu = vm.create_vcpu(0).unwrap();
            let stop = run_vcpu(&mut vcpu, &MmioBus::new(), &mut LoopStats::default()).unwrap();
            assert!(
                matches!(stop, Stop::Unhandled(_)),
                "{syndrome:#x}: {stop:?}"
            );
            assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM);
        }
    }

    #[test]
    fn the_timer_firing_stops_the_loop() {
        let (stop, stats, _) = run_script(vec![MockStep::Exit(VcpuExit::VtimerActivated)]);
        assert_eq!(stop, Stop::VtimerFired);
        assert_eq!(stats.exits, 1);
    }

    #[test]
    fn unknown_exits_stop_the_loop() {
        let backend = MockBackend::new();
        // HVC #1 is not PSCI (that is HVC #0).
        let hvc = VcpuExit::Exception(ExceptionInfo {
            syndrome: 0x5a00_0001,
            virtual_address: 0,
            physical_address: 0,
        });
        backend.script(0, vec![MockStep::Exit(hvc)]);
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let stop = run_vcpu(&mut vcpu, &MmioBus::new(), &mut LoopStats::default()).unwrap();
        assert_eq!(stop, Stop::Unhandled(hvc));
    }

    #[test]
    fn bad_access_sizes_are_errors_not_panics() {
        let backend = MockBackend::new();
        backend.script(0, vec![write(CONSOLE, 16, 0)]);
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        assert!(run_vcpu(&mut vcpu, &MmioBus::new(), &mut LoopStats::default()).is_err());
    }

    /// Each vCPU runs on its own thread, created there, while the main thread
    /// stays free (as brightkiln's event loop will need). Another thread can
    /// stop a vCPU with `request_exit`.
    #[test]
    fn vcpus_run_on_their_own_threads_and_can_be_stopped() {
        let backend = MockBackend::new();
        for id in 0..2 {
            // A long run of writes; the test stops it early.
            backend.script(id, (0..10_000).map(|_| write(0x1000, 4, 0)).collect());
        }
        let log = backend.log();
        let vm = Arc::new(backend.create_vm(memory()).unwrap());
        let bus = Arc::new(MmioBus::new());
        let main = std::thread::current().id();

        for id in 0..2 {
            vm.request_exit(id).unwrap();
        }
        let threads: Vec<_> = (0..2)
            .map(|id| {
                let (vm, bus) = (vm.clone(), bus.clone());
                std::thread::spawn(move || {
                    let mut vcpu = vm.create_vcpu(id).unwrap();
                    run_vcpu(&mut vcpu, &bus, &mut LoopStats::default()).unwrap()
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), Stop::Canceled);
        }
        let created = log.lock().unwrap().created_vcpus.clone();
        assert_eq!(created.len(), 2);
        assert!(created.iter().all(|&(_, thread)| thread != main));
    }

    // ---- Device accesses reported as raw data aborts (Hypervisor.framework) ----

    /// A device that answers every read with 0x80 in each byte and records
    /// every write.
    #[derive(Default)]
    struct Probe {
        writes: Vec<(u64, Vec<u8>)>,
    }

    impl crate::mmio::MmioDevice for Probe {
        fn name(&self) -> &'static str {
            "probe"
        }
        fn read(&mut self, _offset: u64, data: &mut [u8]) {
            data.fill(0x80);
        }
        fn write(&mut self, offset: u64, data: &[u8]) {
            self.writes.push((offset, data.to_vec()));
        }
    }

    const PROBE: u64 = 0x0a00_0000;

    fn abort(size: u8, register: u8, write: bool) -> DataAbort {
        DataAbort {
            syndrome_valid: true,
            access_size: size,
            sign_extend: false,
            register,
            sixty_four_bit: false,
            acquire_release: false,
            fault_address_invalid: false,
            external_abort: false,
            cache_maintenance: false,
            stage1_walk: false,
            write,
            status: esr::FaultStatus::Translation(2),
        }
    }

    fn raw(abort: DataAbort, addr: u64) -> MockStep {
        MockStep::Exit(VcpuExit::Exception(ExceptionInfo {
            syndrome: abort.to_esr(),
            virtual_address: addr,
            physical_address: addr,
        }))
    }

    /// Runs a script against a bus holding the probe and the console, with
    /// the guest's PC starting at the bottom of RAM.
    fn run_raw(script: Vec<MockStep>) -> (crate::mock::MockVcpu, Stop, Arc<Mutex<Probe>>) {
        let backend = MockBackend::new();
        let mut steps = vec![MockStep::SetReg {
            reg: Reg::Pc,
            value: RAM,
        }];
        steps.extend(script);
        backend.script(0, steps);
        let probe = Arc::new(Mutex::new(Probe::default()));
        let mut bus = MmioBus::new();
        bus.insert(PROBE, 0x1000, probe.clone()).unwrap();
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let stop = run_vcpu(&mut vcpu, &bus, &mut LoopStats::default()).unwrap();
        (vcpu, stop, probe)
    }

    #[test]
    fn raw_stores_send_the_register_and_step_the_pc() {
        let (vcpu, stop, probe) = run_raw(vec![
            // strb w1, [x0]  with w1 = 0x1234 (only the low byte goes out)
            MockStep::SetReg {
                reg: Reg::X(1),
                value: 0x1234,
            },
            raw(abort(1, 1, true), PROBE),
            // str x5, [x0, #8]
            MockStep::SetReg {
                reg: Reg::X(5),
                value: 0x1122_3344_5566_7788,
            },
            raw(
                DataAbort {
                    sixty_four_bit: true,
                    ..abort(8, 5, true)
                },
                PROBE + 8,
            ),
            // str wzr, [x0, #16]: the zero register stores 0
            raw(abort(4, 31, true), PROBE + 16),
            MockStep::Exit(VcpuExit::Shutdown),
        ]);
        assert_eq!(stop, Stop::Shutdown);
        assert_eq!(
            probe.lock().unwrap().writes,
            vec![
                (0, vec![0x34]),
                (8, 0x1122_3344_5566_7788u64.to_le_bytes().to_vec()),
                (16, vec![0, 0, 0, 0]),
            ]
        );
        assert_eq!(
            vcpu.get_reg(Reg::Pc).unwrap(),
            RAM + 12,
            "three instructions"
        );
    }

    #[test]
    fn raw_loads_fill_the_register_as_the_instruction_asks() {
        let (vcpu, _, _) = run_raw(vec![
            // ldrb w2, [x0]: 0x80 zero-extended
            MockStep::SetReg {
                reg: Reg::X(2),
                value: u64::MAX,
            },
            raw(abort(1, 2, false), PROBE),
            // ldrsb x3, [x0]: 0x80 sign-extended to 64 bits
            raw(
                DataAbort {
                    sign_extend: true,
                    sixty_four_bit: true,
                    ..abort(1, 3, false)
                },
                PROBE,
            ),
            // ldrsh w4, [x0]: 0x8080 sign-extended to 32 bits, top half clear
            raw(
                DataAbort {
                    sign_extend: true,
                    ..abort(2, 4, false)
                },
                PROBE,
            ),
            // ldr x5, [x0]
            raw(
                DataAbort {
                    sixty_four_bit: true,
                    ..abort(8, 5, false)
                },
                PROBE,
            ),
            // ldr wzr, [x0]: discarded
            raw(abort(4, 31, false), PROBE),
            MockStep::Exit(VcpuExit::Shutdown),
        ]);
        assert_eq!(vcpu.get_reg(Reg::X(2)).unwrap(), 0x80);
        assert_eq!(vcpu.get_reg(Reg::X(3)).unwrap(), 0xffff_ffff_ffff_ff80);
        assert_eq!(vcpu.get_reg(Reg::X(4)).unwrap(), 0xffff_8080);
        assert_eq!(vcpu.get_reg(Reg::X(5)).unwrap(), 0x8080_8080_8080_8080);
        assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM + 20);
    }

    #[test]
    fn raw_accesses_to_nothing_read_zero() {
        let (vcpu, _, _) = run_raw(vec![
            MockStep::SetReg {
                reg: Reg::X(6),
                value: 7,
            },
            raw(
                DataAbort {
                    sixty_four_bit: true,
                    ..abort(8, 6, false)
                },
                0xdead_0000,
            ),
            MockStep::Exit(VcpuExit::Shutdown),
        ]);
        assert_eq!(vcpu.get_reg(Reg::X(6)).unwrap(), 0);
    }

    /// Aborts the loop cannot emulate from the syndrome stop it with the PC
    /// untouched, so nothing is half-done.
    #[test]
    fn unemulatable_aborts_stop_without_side_effects() {
        let cases = [
            DataAbort {
                syndrome_valid: false,
                ..abort(4, 1, true)
            },
            DataAbort {
                external_abort: true,
                ..abort(4, 1, true)
            },
            DataAbort {
                status: esr::FaultStatus::Permission(3),
                ..abort(4, 1, true)
            },
        ];
        for case in cases {
            let (vcpu, stop, probe) = run_raw(vec![raw(case, PROBE)]);
            assert!(
                matches!(stop, Stop::Unhandled(VcpuExit::Exception(_))),
                "{case:?}"
            );
            assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM);
            assert!(probe.lock().unwrap().writes.is_empty());
        }
        // A 16-bit instruction length cannot happen in ARM64 code.
        let backend = MockBackend::new();
        let esr = abort(4, 1, true).to_esr() & !(1 << 25);
        let exit = VcpuExit::Exception(ExceptionInfo {
            syndrome: esr,
            virtual_address: PROBE,
            physical_address: PROBE,
        });
        backend.script(0, vec![MockStep::Exit(exit)]);
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let stop = run_vcpu(&mut vcpu, &MmioBus::new(), &mut LoopStats::default()).unwrap();
        assert_eq!(stop, Stop::Unhandled(exit));
    }

    /// Every possible data-abort syndrome, randomly, at random addresses:
    /// the loop never panics and either emulates or stops cleanly.
    #[test]
    fn random_raw_aborts_never_panic() {
        let mut rng = crate::testutil::Rng::new(0x000a_b047);
        for _ in 0..crate::testutil::scaled(20_000) {
            let syndrome =
                (u64::from(esr::class::DABT_LOWER) << 26) | (rng.next_u64() & 0x03ff_ffff);
            let addr = match rng.below(3) {
                0 => PROBE + rng.below(0x1100),
                1 => rng.next_u64(),
                _ => RAM + rng.below(GRANULE),
            };
            let exit = VcpuExit::Exception(ExceptionInfo {
                syndrome,
                virtual_address: addr,
                physical_address: addr,
            });
            let (_, stop, _) = run_raw(vec![
                MockStep::SetReg {
                    reg: Reg::X((rng.below(31)) as u8),
                    value: rng.next_u64(),
                },
                MockStep::Exit(exit),
                MockStep::Exit(VcpuExit::Shutdown),
            ]);
            assert!(matches!(stop, Stop::Shutdown | Stop::Unhandled(_)));
        }
    }

    /// The way Linux's `earlycon` prints: poll the PL011's flag register
    /// until the transmit FIFO is not full, then store the byte.
    #[test]
    fn earlycon_style_output_through_a_pl011() {
        use crate::devices::pl011::{self, Pl011, flag, reg};
        const UART: u64 = 0x0900_0000;
        let backend = MockBackend::new();
        let mut script = vec![MockStep::SetReg {
            reg: Reg::Pc,
            value: RAM,
        }];
        for &c in b"hi\n" {
            // ldr w2, [x0, #FR]
            script.push(raw(abort(4, 2, false), UART + reg::FR));
            // strb w1, [x0]
            script.push(MockStep::SetReg {
                reg: Reg::X(1),
                value: u64::from(c),
            });
            script.push(raw(abort(1, 1, true), UART + reg::DR));
        }
        script.push(MockStep::Exit(VcpuExit::Shutdown));
        backend.script(0, script);
        let uart = Arc::new(Mutex::new(Pl011::new(
            Vec::new(),
            Arc::new(crate::irq::NoIrq),
        )));
        let mut bus = MmioBus::new();
        bus.insert(UART, pl011::SIZE, uart.clone()).unwrap();
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        assert_eq!(
            run_vcpu(&mut vcpu, &bus, &mut LoopStats::default()).unwrap(),
            Stop::Shutdown
        );
        assert_eq!(uart.lock().unwrap().sink(), b"hi\n");
        let fr = vcpu.get_reg(Reg::X(2)).unwrap() as u32;
        assert_eq!(fr & flag::TXFF, 0, "never full");
        assert_eq!(fr & flag::TXFE, flag::TXFE);
        assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM + 4 * 6);
    }
}

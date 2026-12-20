//! Run a vCPU and handle its exits: the heart of the hypervisor.
//!
//! [`run_vcpu`] enters the guest, and each time the guest needs the host it
//! looks at why, handles what it can (device accesses so far) and goes back
//! in. It returns when the vCPU should stop or when an exit needs code that
//! does not exist yet. Version 0.2 adds raw-exception decoding, PSCI and the
//! timer here.

use crate::backend::{MmioKind, Vcpu, VcpuExit};
use crate::error::{Error, Result};
use crate::mmio::{MmioBus, Routed};

/// Why [`run_vcpu`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The guest powered off.
    Shutdown,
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
                    return Err(Error::InvalidSize { len: len as u64 });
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
            VcpuExit::Shutdown => return Ok(Stop::Shutdown),
            VcpuExit::Canceled => return Ok(Stop::Canceled),
            other @ (VcpuExit::Exception(_) | VcpuExit::VtimerActivated) => {
                return Ok(Stop::Unhandled(other));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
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
    fn unknown_exits_stop_the_loop() {
        let backend = MockBackend::new();
        let raw = VcpuExit::Exception(ExceptionInfo {
            syndrome: 0x9300_0046,
            virtual_address: 0,
            physical_address: CONSOLE,
        });
        backend.script(0, vec![MockStep::Exit(raw)]);
        let vm = backend.create_vm(memory()).unwrap();
        let mut vcpu = vm.create_vcpu(0).unwrap();
        let stop = run_vcpu(&mut vcpu, &MmioBus::new(), &mut LoopStats::default()).unwrap();
        assert_eq!(stop, Stop::Unhandled(raw));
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
}

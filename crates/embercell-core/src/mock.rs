//! A scripted backend with no hypervisor at all.
//!
//! Each vCPU gets a script: a list of exits to report, in order, plus guest
//! memory writes to perform between them (standing in for what guest code
//! would have stored). This lets the vCPU loop, the bus and every device be
//! tested on any machine, including CI runners that cannot run real guests.
//!
//! The mock is strict, to catch bugs in the code it drives: running a vCPU
//! whose script is used up, or whose last device read was never completed,
//! is an error.

use std::collections::{HashMap, HashSet, VecDeque};
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::ThreadId;

use crate::arch::aarch64::Reg;
use crate::backend::{Backend, MmioKind, Vcpu, VcpuExit, Vm};
use crate::error::{Error, ErrorKind, Result};
use crate::memory::{GuestAddress, GuestMemory};

/// One step of a vCPU's script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockStep {
    /// Report this exit from [`Vcpu::run`].
    Exit(VcpuExit),
    /// Store these bytes in guest memory, as guest code would, before the
    /// next exit.
    GuestWrite {
        /// Where.
        addr: GuestAddress,
        /// What.
        data: Vec<u8>,
    },
    /// Set a register, as guest code would (say, loading a character into
    /// `W1` before storing it to a device), before the next exit.
    SetReg {
        /// Which register.
        reg: Reg,
        /// Its new value.
        value: u64,
    },
}

/// What the mock saw, for tests to check.
#[derive(Debug, Default, Clone)]
pub struct MockLog {
    /// Each memory region mapped: (guest start, length).
    pub mapped: Vec<(u64, u64)>,
    /// Each vCPU created, and the host thread it was created on.
    pub created_vcpus: Vec<(u32, ThreadId)>,
    /// Each completed device read: (vCPU, value).
    pub mmio_completions: Vec<(u32, u64)>,
}

type Scripts = HashMap<u32, VecDeque<MockStep>>;

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The scripted backend.
#[derive(Default)]
pub struct MockBackend {
    scripts: Mutex<Scripts>,
    log: Arc<Mutex<MockLog>>,
}

impl MockBackend {
    /// A backend with no scripts yet.
    pub fn new() -> MockBackend {
        MockBackend::default()
    }

    /// Give vCPU `id` its script (replacing any earlier one).
    pub fn script(&self, id: u32, steps: Vec<MockStep>) {
        lock(&self.scripts).insert(id, steps.into());
    }

    /// The shared log of what happened.
    pub fn log(&self) -> Arc<Mutex<MockLog>> {
        self.log.clone()
    }
}

impl Backend for MockBackend {
    type Vm = MockVm;

    fn name(&self) -> &'static str {
        "mock"
    }

    fn create_vm(&self, memory: Arc<GuestMemory>) -> Result<MockVm> {
        lock(&self.log)
            .mapped
            .extend(memory.mappings().map(|m| (m.guest_start.0, m.len)));
        Ok(MockVm {
            memory,
            scripts: Mutex::new(core::mem::take(&mut *lock(&self.scripts))),
            exit_requests: Arc::new(Mutex::new(HashSet::new())),
            log: self.log.clone(),
        })
    }
}

/// A mock VM.
pub struct MockVm {
    memory: Arc<GuestMemory>,
    scripts: Mutex<Scripts>,
    exit_requests: Arc<Mutex<HashSet<u32>>>,
    log: Arc<Mutex<MockLog>>,
}

impl Vm for MockVm {
    type Vcpu = MockVcpu;

    fn create_vcpu(&self, id: u32) -> Result<MockVcpu> {
        let steps = lock(&self.scripts).remove(&id).unwrap_or_default();
        lock(&self.log)
            .created_vcpus
            .push((id, std::thread::current().id()));
        Ok(MockVcpu {
            id,
            steps,
            regs: [0; Reg::INDEX_COUNT],
            read_pending: false,
            memory: self.memory.clone(),
            exit_requests: self.exit_requests.clone(),
            log: self.log.clone(),
            _not_send: PhantomData,
        })
    }

    fn request_exit(&self, id: u32) -> Result<()> {
        lock(&self.exit_requests).insert(id);
        Ok(())
    }

    fn memory(&self) -> &Arc<GuestMemory> {
        &self.memory
    }
}

/// A mock vCPU. Like a real Hypervisor.framework vCPU, it cannot be moved to
/// another thread; the compiler refuses:
///
/// ```compile_fail
/// fn needs_send<T: Send>() {}
/// needs_send::<embercell_core::mock::MockVcpu>();
/// ```
pub struct MockVcpu {
    id: u32,
    steps: VecDeque<MockStep>,
    regs: [u64; Reg::INDEX_COUNT],
    read_pending: bool,
    memory: Arc<GuestMemory>,
    exit_requests: Arc<Mutex<HashSet<u32>>>,
    log: Arc<Mutex<MockLog>>,
    /// Makes the type `!Send`, matching real backends.
    _not_send: PhantomData<*const ()>,
}

impl Vcpu for MockVcpu {
    fn id(&self) -> u32 {
        self.id
    }

    fn run(&mut self) -> Result<VcpuExit> {
        if self.read_pending {
            return Err(ErrorKind::MockProtocol(
                "run() called before the last device read was completed",
            )
            .into());
        }
        if lock(&self.exit_requests).remove(&self.id) {
            return Ok(VcpuExit::Canceled);
        }
        loop {
            match self.steps.pop_front() {
                Some(MockStep::GuestWrite { addr, data }) => self.memory.write(addr, &data)?,
                Some(MockStep::SetReg { reg, value }) => self.regs[reg.index()?] = value,
                Some(MockStep::Exit(exit)) => {
                    if let VcpuExit::Mmio(access) = exit {
                        self.read_pending = access.kind == MmioKind::Read;
                    }
                    return Ok(exit);
                }
                None => {
                    return Err(Error::from(ErrorKind::MockScriptExhausted {
                        vcpu: self.id,
                    }));
                }
            }
        }
    }

    fn get_reg(&self, reg: Reg) -> Result<u64> {
        Ok(self.regs[reg.index()?])
    }

    fn set_reg(&mut self, reg: Reg, value: u64) -> Result<()> {
        self.regs[reg.index()?] = value;
        Ok(())
    }

    fn complete_mmio_read(&mut self, value: u64) -> Result<()> {
        if !self.read_pending {
            return Err(ErrorKind::MockProtocol(
                "complete_mmio_read() called with no device read waiting",
            )
            .into());
        }
        self.read_pending = false;
        lock(&self.log).mmio_completions.push((self.id, value));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::GRANULE;

    const RAM: u64 = 0x4000_0000;

    fn vm(backend: &MockBackend) -> MockVm {
        let mem = GuestMemory::new(&[(GuestAddress(RAM), GRANULE)]).unwrap();
        backend.create_vm(Arc::new(mem)).unwrap()
    }

    #[test]
    fn maps_every_region() {
        let backend = MockBackend::new();
        let _vm = vm(&backend);
        assert_eq!(backend.log().lock().unwrap().mapped, vec![(RAM, GRANULE)]);
    }

    #[test]
    fn guest_writes_land_in_memory_before_the_next_exit() {
        let backend = MockBackend::new();
        backend.script(
            0,
            vec![
                MockStep::GuestWrite {
                    addr: GuestAddress(RAM + 16),
                    data: vec![7, 0, 0, 0],
                },
                MockStep::Exit(VcpuExit::Shutdown),
            ],
        );
        let vm = vm(&backend);
        let mut vcpu = vm.create_vcpu(0).unwrap();
        assert_eq!(vcpu.run().unwrap(), VcpuExit::Shutdown);
        assert_eq!(vm.memory().read_u32(GuestAddress(RAM + 16)).unwrap(), 7);
    }

    #[test]
    fn is_strict_about_scripts_and_reads() {
        let backend = MockBackend::new();
        let read = VcpuExit::Mmio(crate::backend::MmioAccess {
            addr: 0x1000,
            len: 4,
            kind: MmioKind::Read,
        });
        backend.script(
            0,
            vec![MockStep::Exit(read), MockStep::Exit(VcpuExit::Shutdown)],
        );
        let vm = vm(&backend);
        let mut vcpu = vm.create_vcpu(0).unwrap();
        assert!(
            vcpu.complete_mmio_read(1).is_err(),
            "nothing to complete yet"
        );
        assert_eq!(vcpu.run().unwrap(), read);
        assert!(vcpu.run().is_err(), "read left uncompleted");
        vcpu.complete_mmio_read(5).unwrap();
        assert_eq!(vcpu.run().unwrap(), VcpuExit::Shutdown);
        assert_eq!(
            vcpu.run(),
            Err(Error::from(ErrorKind::MockScriptExhausted { vcpu: 0 }))
        );
    }

    #[test]
    fn registers_round_trip() {
        let backend = MockBackend::new();
        let vm = vm(&backend);
        let mut vcpu = vm.create_vcpu(3).unwrap();
        vcpu.set_reg(Reg::Pc, RAM).unwrap();
        vcpu.set_reg(Reg::X(0), 0x4800_0000).unwrap();
        assert_eq!(vcpu.get_reg(Reg::Pc).unwrap(), RAM);
        assert_eq!(vcpu.get_reg(Reg::X(0)).unwrap(), 0x4800_0000);
        assert!(vcpu.set_reg(Reg::X(31), 0).is_err());
        assert_eq!(vcpu.id(), 3);
    }
}

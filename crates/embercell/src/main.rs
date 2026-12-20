//! The embercell command.
//!
//! In the groundwork it has two commands:
//!
//! - `embercell version`: print the version.
//! - `embercell selftest`: run a scripted "hello guest" through the mock
//!   backend, the bus and the debug console, on its own vCPU thread. It is
//!   the same path a real guest takes, minus the hypervisor.

use std::io::Write;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use embercell_core::backend::{Backend, MmioAccess, MmioKind, VcpuExit, Vm};
use embercell_core::devices::debug_console::{self, DebugConsole};
use embercell_core::memory::{GRANULE, GuestAddress, GuestMemory};
use embercell_core::mmio::MmioBus;
use embercell_core::mock::{MockBackend, MockStep};
use embercell_core::vcpu_loop::{LoopStats, Stop, run_vcpu};

const RAM_BASE: u64 = 0x4000_0000;
const CONSOLE_BASE: u64 = 0x0900_0000;

fn usage() -> ExitCode {
    eprintln!("usage: embercell <version | selftest>");
    ExitCode::from(2)
}

fn selftest() -> Result<(), Box<dyn std::error::Error>> {
    let message = b"Hello from embercell's first (scripted) guest\n";
    let backend = MockBackend::new();
    let mut script: Vec<MockStep> = message
        .iter()
        .map(|&c| {
            MockStep::Exit(VcpuExit::Mmio(MmioAccess {
                addr: CONSOLE_BASE,
                len: 1,
                kind: MmioKind::Write(u64::from(c)),
            }))
        })
        .collect();
    script.push(MockStep::Exit(VcpuExit::Shutdown));
    backend.script(0, script);

    let memory = Arc::new(GuestMemory::new(&[(GuestAddress(RAM_BASE), 64 * GRANULE)])?);
    let console = Arc::new(Mutex::new(DebugConsole::new(std::io::stdout())));
    let mut bus = MmioBus::new();
    bus.insert(CONSOLE_BASE, debug_console::SIZE, console)?;

    let vm = Arc::new(backend.create_vm(memory)?);
    let bus = Arc::new(bus);
    let vcpu_thread = {
        let (vm, bus) = (vm.clone(), bus.clone());
        std::thread::spawn(move || -> embercell_core::Result<(Stop, LoopStats)> {
            // Created on the thread that runs it, as Hypervisor.framework needs.
            let mut vcpu = vm.create_vcpu(0)?;
            let mut stats = LoopStats::default();
            let stop = run_vcpu(&mut vcpu, &bus, &mut stats)?;
            Ok((stop, stats))
        })
    };
    let (stop, stats) = vcpu_thread.join().map_err(|_| "vCPU thread panicked")??;
    std::io::stdout().flush()?;
    println!(
        "[{} backend] vCPU 0 stopped: {stop:?} after {} exits ({} device writes)",
        backend.name(),
        stats.exits,
        stats.mmio_writes
    );
    if stop == Stop::Shutdown {
        Ok(())
    } else {
        Err("guest did not shut down".into())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["version"] | ["--version"] => {
            println!("embercell {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["selftest"] => match selftest() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("selftest failed: {e}");
                ExitCode::FAILURE
            }
        },
        _ => usage(),
    }
}

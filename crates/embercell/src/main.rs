//! The embercell command.
//!
//! In the groundwork it has three commands:
//!
//! - `embercell version`: print the version.
//! - `embercell dump-dtb <file>`: read a device-tree blob with embercell's
//!   own reader and print it as device-tree source.
//! - `embercell selftest`: run a scripted "hello guest" through the mock
//!   backend, the bus and the debug console, on its own vCPU thread. Each
//!   character arrives the way Hypervisor.framework reports it: a raw data
//!   abort for `strb w1, [x0]`, which the core decodes, emulates and steps
//!   past. It is the same path a real guest takes, minus the hypervisor.

use std::io::Write;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use embercell_core::arch::aarch64::Reg;
use embercell_core::arch::aarch64::esr::{DataAbort, FaultStatus};
use embercell_core::backend::{Backend, ExceptionInfo, Vcpu, VcpuExit, Vm};
use embercell_core::devices::debug_console::{self, DebugConsole};
use embercell_core::memory::{GRANULE, GuestAddress, GuestMemory};
use embercell_core::mmio::MmioBus;
use embercell_core::mock::{MockBackend, MockStep};
use embercell_core::vcpu_loop::{LoopStats, Stop, run_vcpu};

const RAM_BASE: u64 = 0x4000_0000;
const CONSOLE_BASE: u64 = 0x0900_0000;

fn usage() -> ExitCode {
    eprintln!("usage: embercell <version | selftest | dump-dtb <file>>");
    ExitCode::from(2)
}

fn selftest() -> Result<(), Box<dyn std::error::Error>> {
    let message = b"Hello from embercell's first (scripted) guest\n";
    // strb w1, [x0] with x0 = CONSOLE_BASE, as the CPU reports it.
    let strb_w1 = DataAbort {
        syndrome_valid: true,
        access_size: 1,
        sign_extend: false,
        register: 1,
        sixty_four_bit: false,
        acquire_release: false,
        fault_address_invalid: false,
        external_abort: false,
        cache_maintenance: false,
        stage1_walk: false,
        write: true,
        status: FaultStatus::Translation(2),
    };
    let backend = MockBackend::new();
    let mut script = vec![MockStep::SetReg {
        reg: Reg::Pc,
        value: RAM_BASE,
    }];
    for &c in message {
        script.push(MockStep::SetReg {
            reg: Reg::X(1),
            value: u64::from(c),
        });
        script.push(MockStep::Exit(VcpuExit::Exception(ExceptionInfo {
            syndrome: strb_w1.to_esr(),
            virtual_address: CONSOLE_BASE,
            physical_address: CONSOLE_BASE,
        })));
    }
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
        std::thread::spawn(move || -> embercell_core::Result<(Stop, LoopStats, u64)> {
            // Created on the thread that runs it, as Hypervisor.framework needs.
            let mut vcpu = vm.create_vcpu(0)?;
            let mut stats = LoopStats::default();
            let stop = run_vcpu(&mut vcpu, &bus, &mut stats)?;
            Ok((stop, stats, vcpu.get_reg(Reg::Pc)?))
        })
    };
    let (stop, stats, pc) = vcpu_thread.join().map_err(|_| "vCPU thread panicked")??;
    std::io::stdout().flush()?;
    println!(
        "[{} backend] vCPU 0 stopped: {stop:?} after {} exits ({} device writes), pc {pc:#x}",
        backend.name(),
        stats.exits,
        stats.mmio_writes
    );
    // Each store is one 4-byte instruction the loop must have stepped over.
    let expected_pc = RAM_BASE + 4 * message.len() as u64;
    if stop != Stop::Shutdown {
        Err("guest did not shut down".into())
    } else if pc != expected_pc {
        Err(format!("pc is {pc:#x}, expected {expected_pc:#x}").into())
    } else {
        Ok(())
    }
}

fn dump_dtb(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let len = std::fs::metadata(path)?.len();
    if len > embercell_core::fdt::MAX_SIZE as u64 {
        return Err(format!("{path} is {len} bytes, more than a device tree may be").into());
    }
    let tree = embercell_core::fdt::DeviceTree::parse(&std::fs::read(path)?)?;
    print!("{tree}");
    Ok(())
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
        ["dump-dtb", path] => match dump_dtb(path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("dump-dtb: {e}");
                ExitCode::FAILURE
            }
        },
        _ => usage(),
    }
}

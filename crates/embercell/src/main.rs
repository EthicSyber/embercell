//! The embercell command.
//!
//! ```text
//! embercell [--error-format=human|json] <command> [arguments]
//! ```
//!
//! Commands in the groundwork:
//!
//! - `help`: list the commands.
//! - `version`: print the version.
//! - `hello`: run the hello guest, thirteen real ARM64 instructions, on
//!   Hypervisor.framework (macOS on Apple Silicon). The binary must carry the
//!   hypervisor entitlement: `cargo run` signs it; otherwise `scripts/sign.sh`.
//! - `selftest`: run a scripted "hello guest" through the mock backend, the
//!   bus and the PL011 serial port, on its own vCPU thread. Each character
//!   arrives the way Hypervisor.framework reports it: a raw data abort for
//!   `strb w1, [x0]`, which the core decodes, emulates and steps past.
//! - `dump-dtb <file>`: read a device-tree blob with embercell's own reader
//!   and print it as device-tree source.
//! - `inspect-kernel <Image>`: read an ARM64 kernel's header and show where
//!   it would be loaded in a 1 GiB VM.
//! - `errors`: print the error catalogue as Markdown (`docs/ERRORS.md`).
//! - `fuzz-targets`, `fuzz-seeds <dir>`: support for `scripts/fuzz.sh`.
//!
//! Errors are printed to standard error as diagnostics (coloured on a
//! terminal unless `NO_COLOR` is set), or as one JSON object per line with
//! `--error-format=json`. The exit code says who the error is for: 1 for a
//! problem you can fix, 70 for a bug in embercell (including a panic, which
//! is reported the same way), 2 for a command line embercell did not
//! understand.

use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use embercell_core::arch::aarch64::Reg;
use embercell_core::arch::aarch64::esr::{DataAbort, FaultStatus};
use embercell_core::backend::{Backend, ExceptionInfo, Vcpu, VcpuExit, Vm};
use embercell_core::devices::pl011::{self, Pl011};
use embercell_core::error::{Error, ErrorKind, Result, ResultExt};
use embercell_core::irq::NoIrq;
use embercell_core::memory::{GRANULE, GuestAddress, GuestMemory};
use embercell_core::mmio::MmioBus;
use embercell_core::mock::{MockBackend, MockStep};
use embercell_core::vcpu_loop::{LoopStats, Stop, run_vcpu};

const RAM_BASE: u64 = 0x4000_0000;
const CONSOLE_BASE: u64 = 0x0900_0000;

const HELP: &str = "\
usage: embercell [--error-format=human|json] <command> [arguments]

commands:
  help                     show this list
  version                  print the version
  hello                    run the hello guest on Hypervisor.framework (Apple Silicon)
  selftest                 run a scripted guest through the whole device path
  dump-dtb <file>          print a device-tree blob as source
  inspect-kernel <Image>   show an ARM64 kernel's header and where it would load
  errors                   print the error catalogue (docs/ERRORS.md)
  fuzz-targets             list the fuzz targets
  fuzz-seeds <dir>         write the fuzz seeds into <dir>/<target>/
";

/// How errors are printed.
#[derive(Clone, Copy)]
enum Format {
    Human { color: bool },
    Json,
}

fn print_error(error: &Error, format: Format) {
    let text = match format {
        Format::Human { color } => error.report(color),
        Format::Json => format!("{}\n", error.to_json()),
    };
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// Report panics as E0900 diagnostics, in the chosen format, instead of
/// Rust's default message.
fn install_panic_hook(format: Format) {
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic with no message".to_owned());
        let at = info.location().map_or_else(
            || "an unknown place".to_owned(),
            |l| format!("{}:{}:{}", l.file(), l.line(), l.column()),
        );
        print_error(&Error::new(ErrorKind::Panicked { message, at }), format);
    }));
}

fn selftest() -> Result<()> {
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

    let memory = Arc::new(
        GuestMemory::new(&[(GuestAddress(RAM_BASE), 64 * GRANULE)])
            .context("creating the selftest's guest memory")?,
    );
    let uart = Arc::new(Mutex::new(Pl011::new(std::io::stdout(), Arc::new(NoIrq))));
    let mut bus = MmioBus::new();
    bus.insert(CONSOLE_BASE, pl011::SIZE, uart)
        .context("placing the serial port")?;

    let vm = Arc::new(backend.create_vm(memory)?);
    let bus = Arc::new(bus);
    let vcpu_thread = {
        let (vm, bus) = (vm.clone(), bus.clone());
        std::thread::spawn(move || -> Result<(Stop, LoopStats, u64)> {
            // Created on the thread that runs it, as Hypervisor.framework needs.
            let mut vcpu = vm.create_vcpu(0)?;
            let mut stats = LoopStats::default();
            let stop = run_vcpu(&mut vcpu, &bus, &mut stats).context("running vCPU 0")?;
            Ok((stop, stats, vcpu.get_reg(Reg::Pc)?))
        })
    };
    let (stop, stats, pc) = vcpu_thread
        .join()
        .map_err(|_| Error::new(ErrorKind::SelfCheck("the vCPU thread panicked".into())))??;
    let _ = std::io::stdout().flush();
    println!(
        "[{} backend] vCPU 0 stopped: {stop:?} after {} exits ({} device writes), pc {pc:#x}",
        backend.name(),
        stats.exits,
        stats.mmio_writes
    );
    // Each store is one 4-byte instruction the loop must have stepped over.
    let expected_pc = RAM_BASE + 4 * message.len() as u64;
    if stop != Stop::Shutdown {
        Err(ErrorKind::SelfCheck(format!("the guest stopped with {stop:?}, not Shutdown")).into())
    } else if pc != expected_pc {
        Err(ErrorKind::SelfCheck(format!("pc is {pc:#x}, expected {expected_pc:#x}")).into())
    } else {
        Ok(())
    }
}

/// Read up to `limit` bytes of `path`.
fn read_file(path: &str, limit: u64) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path).map_err(|e| Error::file(path, &e))?;
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::file(path, &e))?;
    Ok(bytes)
}

fn dump_dtb(path: &str) -> Result<()> {
    let limit = embercell_core::fdt::MAX_SIZE as u64 + 1;
    let blob = read_file(path, limit)?;
    let tree = embercell_core::fdt::DeviceTree::parse(&blob)?;
    print!("{tree}");
    Ok(())
}

fn inspect_kernel(path: &str) -> Result<()> {
    use embercell_core::boot::image::{HEADER_SIZE, ImageHeader, PageSize, plan};
    const VM_RAM: u64 = 1 << 30;
    let len = std::fs::metadata(path)
        .map_err(|e| Error::file(path, &e))?
        .len();
    let head = read_file(path, HEADER_SIZE as u64)?;
    let header = ImageHeader::parse(&head)?;
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    println!("{path}: ARM64 Linux kernel Image, {len} bytes");
    println!("  text_offset    {:#x}", header.text_offset);
    println!(
        "  image_size     {:#x} ({} MiB)",
        header.image_size,
        header.image_size >> 20
    );
    println!(
        "  byte order     {}",
        if header.big_endian {
            "big-endian"
        } else {
            "little-endian"
        }
    );
    let page = match header.page_size {
        PageSize::Unspecified => "not stated",
        PageSize::K4 => "4 KiB",
        PageSize::K16 => "16 KiB",
        PageSize::K64 => "64 KiB",
    };
    println!("  page size      {page}");
    println!(
        "  placement      {}",
        if header.place_anywhere {
            "anywhere in RAM"
        } else {
            "as low as possible"
        }
    );
    println!("  EFI stub       {}", yes_no(header.efi_stub));
    let p = plan(&header, len, RAM_BASE, VM_RAM).context("placing it in a 1 GiB VM")?;
    println!(
        "  in a 1 GiB VM at {RAM_BASE:#x}: load at {:#x}, ends at {:#x}",
        p.load.0,
        p.end().0
    );
    Ok(())
}

/// Run the hello guest on the real hypervisor.
#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), embercell_check_hvf))]
fn hello() -> Result<()> {
    use embercell_core::guests::hello;
    let outcome = hello::run(&embercell_hvf::HvfBackend, std::io::stdout())?;
    eprintln!(
        "[hvf] the hello guest was told PSCI {}.{} and powered off after {} exits \
         ({} device writes, {} PSCI calls)",
        outcome.psci_version >> 16,
        outcome.psci_version & 0xffff,
        outcome.stats.exits,
        outcome.stats.mmio_writes,
        outcome.stats.psci_calls
    );
    Ok(())
}

/// The hello guest needs Hypervisor.framework.
#[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), embercell_check_hvf)))]
fn hello() -> Result<()> {
    Err(ErrorKind::Unsupported(
        "running a real guest on this host: version 0.1 needs macOS on Apple Silicon (KVM comes in 0.12)",
    )
    .into())
}

fn fuzz_seeds(dir: &str) -> Result<()> {
    use embercell_core::fuzz_targets::seeds;
    let mut counts = std::collections::BTreeMap::new();
    for (target, seed) in seeds() {
        let folder = Path::new(dir).join(target);
        std::fs::create_dir_all(&folder).map_err(|e| Error::file(&folder, &e))?;
        let n = counts.entry(target).or_insert(0);
        *n += 1;
        let file = folder.join(format!("embercell-seed-{n}"));
        std::fs::write(&file, seed).map_err(|e| Error::file(&file, &e))?;
    }
    Ok(())
}

fn run(args: &[&str]) -> Result<()> {
    match args {
        [] | ["help"] | ["--help"] | ["-h"] => {
            print!("{HELP}");
            Ok(())
        }
        ["version"] | ["--version"] => {
            println!("embercell {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["hello"] => hello(),
        ["selftest"] => selftest().context("running the selftest"),
        ["dump-dtb", path] => {
            dump_dtb(path).with_context(|| format!("reading the device tree {path}"))
        }
        ["inspect-kernel", path] => {
            inspect_kernel(path).with_context(|| format!("inspecting the kernel {path}"))
        }
        ["errors"] => {
            print!("{}", embercell_core::error::catalogue_markdown());
            Ok(())
        }
        ["fuzz-targets"] => {
            for (name, _) in embercell_core::fuzz_targets::TARGETS {
                println!("{name}");
            }
            Ok(())
        }
        ["fuzz-seeds", dir] => {
            fuzz_seeds(dir).with_context(|| format!("writing fuzz seeds into {dir}"))
        }
        // Not listed in help: lets the tests check how a panic is reported.
        #[allow(
            clippy::panic,
            reason = "the one deliberate panic, to test panic reports"
        )]
        ["debug-panic"] => panic!("debug-panic was asked for"),
        [command, ..] => Err(ErrorKind::Usage(format!(
            "unknown command or arguments: \"{}\"; known commands: help, version, hello, selftest, \
             dump-dtb, inspect-kernel, errors, fuzz-targets, fuzz-seeds",
            if args.len() == 1 {
                (*command).to_owned()
            } else {
                args.join(" ")
            }
        ))
        .into()),
    }
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut format = Format::Human {
        color: std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
    };
    let mut bad_format = None;
    args.retain(|a| match a.strip_prefix("--error-format=") {
        Some("json") => {
            format = Format::Json;
            false
        }
        Some("human") => false,
        Some(other) => {
            bad_format = Some(other.to_owned());
            false
        }
        None => true,
    });
    install_panic_hook(format);
    let result = match bad_format {
        Some(f) => Err(ErrorKind::Usage(format!(
            "--error-format must be human or json, not \"{f}\""
        ))
        .into()),
        None => {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match std::panic::catch_unwind(|| run(&args)) {
                Ok(result) => result,
                // The hook has already reported it as E0900.
                Err(_) => return ExitCode::from(embercell_core::error::Audience::Bug.exit_code()),
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            print_error(&e, format);
            let code = match e.kind() {
                ErrorKind::Usage(_) => 2,
                _ => e.audience().exit_code(),
            };
            ExitCode::from(code)
        }
    }
}

//! The hello guest on real hardware. One test function on purpose:
//! Hypervisor.framework allows one VM per process, and the tests in a file
//! share a process.
//!
//! Set `EMBERCELL_NO_HYPERVISOR=1` where there is no hypervisor to use (CI's
//! hosted Macs are themselves VMs without nested virtualization).

#![cfg(any(all(target_os = "macos", target_arch = "aarch64"), embercell_check_hvf))]
#![allow(
    clippy::unwrap_used,
    reason = "test helper: a poisoned console lock fails the test"
)]

use std::io::Write;
use std::sync::{Arc, Mutex};

use embercell_core::backend::{Backend, Vm};
use embercell_core::guests::hello;
use embercell_core::memory::{GRANULE, GuestAddress, GuestMemory};
use embercell_hvf::HvfBackend;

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

#[test]
fn hypervisor_framework_runs_the_hello_guest() {
    if std::env::var_os("EMBERCELL_NO_HYPERVISOR").is_some() {
        eprintln!("skipped: EMBERCELL_NO_HYPERVISOR is set");
        return;
    }
    let report = |e: embercell_core::Error| e.report(false);

    // The guest prints its line and stops at hvc #0, after one exit per byte.
    let console = Shared::default();
    let outcome =
        hello::run(&HvfBackend, console.clone()).unwrap_or_else(|e| panic!("{}", report(e)));
    assert_eq!(&*console.0.lock().unwrap(), hello::MESSAGE);
    let n = hello::MESSAGE.len() as u64;
    assert_eq!(outcome.stats.mmio_writes, n);
    assert_eq!(outcome.stats.exits, n + 1);
    assert_eq!(outcome.stats.unmapped, 0);
    let hvc = hello::LOAD_ADDRESS + hello::HVC_OFFSET;
    assert!(
        outcome.pc == hvc || outcome.pc == hvc + 4,
        "pc {:#x}, expected the hvc at {hvc:#x} or just after it",
        outcome.pc
    );

    // The VM is gone, so another can be made, and while it exists a second
    // one is refused with a clear error rather than HV_BUSY.
    let memory = || Arc::new(GuestMemory::new(&[(GuestAddress(0x4000_0000), GRANULE)]).unwrap());
    let first = HvfBackend
        .create_vm(memory())
        .unwrap_or_else(|e| panic!("{}", report(e)));
    let second = HvfBackend
        .create_vm(memory())
        .err()
        .expect("a second VM is refused");
    assert_eq!(second.code(), "E0602", "{}", report(second));
    assert!(first.request_exit(7).is_err(), "no vCPU 7 to stop");
    drop(first);
    HvfBackend
        .create_vm(memory())
        .unwrap_or_else(|e| panic!("{}", report(e)));
}

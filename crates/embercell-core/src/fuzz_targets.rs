//! Fuzz targets: one function per parser of guest-controlled data.
//!
//! Each target takes arbitrary bytes, turns them into input for one part of
//! embercell, and checks the rules that part must keep (no panics, round
//! trips, bounds, interrupt lines matching registers). A panic is a bug.
//!
//! The targets are plain functions so that they run two ways:
//!
//! - **Fuzzing**, with `cargo-fuzz` and libFuzzer on nightly Rust, which
//!   follows code coverage to reach deep paths: `scripts/fuzz.sh`. The
//!   `fuzz/` crate holds one thin wrapper per target.
//! - **Smoke tests**, on stable Rust, in `test_all.sh`: every target runs
//!   over its seeds, mutated seeds and random inputs, so a target that
//!   panics on easy input is caught before any fuzzing starts.
//!
//! [`seeds`] gives each target well-formed starting inputs, so the fuzzer
//! begins inside the interesting paths rather than at the first check.

#![allow(
    clippy::expect_used,
    reason = "a fuzz target stops loudly on a broken invariant: that is how the fuzzer finds bugs"
)]

use std::sync::{Arc, Mutex};

use crate::arch::aarch64::esr::{self, Exception, SysRegAccess};
use crate::arch::aarch64::{Reg, psci};
use crate::backend::{Backend, ExceptionInfo, MmioAccess, MmioKind, VcpuExit, Vm};
use crate::boot::image::{self, ImageHeader};
use crate::devices::pl011::{self, Pl011};
use crate::fdt::DeviceTree;
use crate::irq::{IrqLine, NoIrq, RecordingIrq};
use crate::memory::{GRANULE, GuestAddress, GuestMemory};
use crate::mmio::{MmioBus, MmioDevice};
use crate::mock::{MockBackend, MockStep};
use crate::vcpu_loop::{LoopStats, run_vcpu};
use crate::virtio::mmio::{self as vmmio, VirtioMmio};
use crate::virtio::queue::{ChainReader, ChainWriter, Queue};
use crate::virtio::rng::{Entropy, Rng};

/// A fuzz target: takes any bytes, panics only on a bug.
pub type Target = fn(&[u8]);

/// Every target, by name. The names match the `fuzz/` crate's binaries.
pub const TARGETS: &[(&str, Target)] = &[
    ("esr", esr),
    ("fdt", fdt),
    ("kernel_image", kernel_image),
    ("guest_memory", guest_memory),
    ("pl011", pl011),
    ("virtqueue", virtqueue),
    ("virtio_mmio", virtio_mmio),
    ("vcpu_loop", vcpu_loop),
    ("psci", psci_call),
];

const RAM: u64 = 0x4000_0000;
const UART: u64 = 0x0900_0000;
const VIRTIO: u64 = 0x0a00_0000;

/// Reads fuzz bytes as numbers; once the bytes run out, every read is 0.
struct Input<'a> {
    data: &'a [u8],
}

impl<'a> Input<'a> {
    fn new(data: &'a [u8]) -> Input<'a> {
        Input { data }
    }

    fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn bytes(&mut self, n: usize) -> &'a [u8] {
        let n = n.min(self.data.len());
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        head
    }

    fn u8(&mut self) -> u8 {
        self.bytes(1).first().copied().unwrap_or(0)
    }

    fn u16(&mut self) -> u16 {
        u16::from(self.u8()) | u16::from(self.u8()) << 8
    }

    fn u32(&mut self) -> u32 {
        u32::from(self.u16()) | u32::from(self.u16()) << 16
    }

    fn u64(&mut self) -> u64 {
        u64::from(self.u32()) | u64::from(self.u32()) << 32
    }

    fn rest(&mut self) -> &'a [u8] {
        self.bytes(self.data.len())
    }
}

/// Exception syndromes: decoding never panics, and the fields it models
/// survive a round trip through the encoders.
pub fn esr(data: &[u8]) {
    let mut input = Input::new(data);
    while !input.is_empty() {
        let raw = input.u64();
        let exception = esr::decode(raw);
        match exception {
            Exception::DataAbort(abort) => {
                // ISS bits 24:0 except 13:11 (not modelled).
                const MODELLED: u64 = 0x01ff_c7ff;
                assert_eq!(abort.to_esr() & MODELLED, raw & MODELLED);
                assert_eq!(esr::decode(abort.to_esr()), exception);
                let loaded = abort.load_value(input.u64());
                if !abort.sixty_four_bit {
                    assert!(loaded <= u64::from(u32::MAX));
                }
            }
            Exception::SysReg(access) => {
                assert_eq!(access.to_esr() & 0x003f_ffff, raw & 0x003f_ffff);
                assert_eq!(esr::decode(access.to_esr()), exception);
            }
            _ => {}
        }
    }
}

/// Device-tree blobs: reading never panics, printing never panics, and
/// whatever can be written back reads back the same.
pub fn fdt(data: &[u8]) {
    let Ok(tree) = DeviceTree::parse(data) else {
        return;
    };
    let _ = tree.to_string();
    if let Ok(blob) = tree.to_blob() {
        assert_eq!(DeviceTree::parse(&blob).as_ref(), Ok(&tree));
    }
}

/// Kernel image headers and placement: never a panic or overflow, every
/// accepted placement inside RAM, and loading into a small VM never panics.
pub fn kernel_image(data: &[u8]) {
    let mut input = Input::new(data);
    let ram_start = input.u64();
    let ram_size = input.u64();
    let file_len = input.u64() >> (input.u8() % 64);
    let image_bytes = input.rest();
    if let Ok(header) = ImageHeader::parse(image_bytes) {
        if let Ok(p) = image::plan(&header, file_len, ram_start, ram_size) {
            assert!(p.load.0 >= ram_start);
            assert!(p.end().0 <= ram_start.saturating_add(ram_size));
            assert_eq!(p.end().0 - p.load.0, p.size);
        }
    }
    let memory = small_ram(8);
    let _ = image::load(&memory, image_bytes, RAM, 8 * GRANULE);
}

fn small_ram(granules: u64) -> GuestMemory {
    GuestMemory::new(&[(GuestAddress(RAM), granules * GRANULE)]).expect("fixed layout is valid")
}

/// Guest memory: arbitrary layouts are refused or built; arbitrary accesses
/// succeed exactly when they lie inside one region.
pub fn guest_memory(data: &[u8]) {
    let mut input = Input::new(data);
    let mut layout = Vec::new();
    for _ in 0..input.u8() % 4 {
        let start = if input.u8() % 2 == 0 {
            RAM + u64::from(input.u8()) * GRANULE
        } else {
            input.u64()
        };
        let len = if input.u8() % 2 == 0 {
            u64::from(input.u8() % 4) * GRANULE
        } else {
            input.u64()
        };
        layout.push((GuestAddress(start), len));
    }
    // Layouts come from the host's configuration, never from the guest, so
    // huge-but-valid ones are not a bug; they only exhaust the fuzzer's
    // memory limit (as the first campaign found with a 64 GiB region).
    // Skip layouts that would allocate more than 256 MiB in total, while
    // still trying every invalid one, which is refused before allocating.
    let allocated: u64 = layout
        .iter()
        .map(|&(_, len)| len)
        .filter(|&len| len <= crate::memory::MAX_REGION && len % GRANULE == 0)
        .fold(0u64, u64::saturating_add);
    if allocated > 256 * 1024 * 1024 {
        return;
    }
    let Ok(memory) = GuestMemory::new(&layout) else {
        return;
    };
    let inside = |addr: u64, len: u64| {
        addr.checked_add(len).is_some_and(|end| {
            layout
                .iter()
                .any(|&(GuestAddress(s), n)| addr >= s && end <= s + n)
        })
    };
    // A layout with no regions is valid: every access must then fail.
    let near = layout
        .first()
        .map_or(RAM, |&(GuestAddress(start), _)| start);
    let mut buf = [0u8; 64];
    while !input.is_empty() {
        let addr = match input.u8() % 3 {
            0 => input.u64(),
            _ => near.wrapping_add(u64::from(input.u16())).wrapping_sub(32),
        };
        let len = usize::from(input.u8() % 65);
        let ok = if input.u8() % 2 == 0 {
            memory.read(GuestAddress(addr), &mut buf[..len]).is_ok()
        } else {
            memory.write(GuestAddress(addr), &buf[..len]).is_ok()
        };
        assert_eq!(ok, inside(addr, len as u64), "{addr:#x}+{len}");
    }
}

/// One register access from fuzz bytes: offset, width and maybe a value.
fn register_op(input: &mut Input, size: u64, device: &mut dyn MmioDevice) {
    let offset = match input.u8() % 2 {
        0 => u64::from(input.u8() % 0x48) & !3,
        _ => u64::from(input.u16()) % size,
    };
    let len = [1usize, 2, 4, 8][usize::from(input.u8() % 4)];
    if input.u8() % 2 == 0 {
        let value = input.u64().to_le_bytes();
        device.write(offset, &value[..len]);
    } else {
        let mut buf = [0u8; 8];
        device.read(offset, &mut buf[..len]);
    }
}

fn read32(device: &mut dyn MmioDevice, offset: u64) -> u32 {
    let mut b = [0u8; 4];
    device.read(offset, &mut b);
    u32::from_le_bytes(b)
}

/// The PL011: arbitrary register traffic and input never panic, and the
/// interrupt line always equals "some unmasked interrupt is pending".
pub fn pl011(data: &[u8]) {
    let mut input = Input::new(data);
    let irq = Arc::new(RecordingIrq::new());
    let mut uart = Pl011::new(Vec::new(), irq.clone());
    while !input.is_empty() {
        if input.u8() % 4 == 0 {
            let n = usize::from(input.u8() % 32);
            uart.push_input(input.bytes(n));
        } else {
            register_op(&mut input, pl011::SIZE, &mut uart);
        }
        let pending = read32(&mut uart, pl011::reg::MIS) != 0;
        assert_eq!(irq.is_high(), pending);
        assert_eq!(uart.interrupt_pending(), pending);
    }
}

/// Lays fuzz bytes over the start of RAM as a queue's rings and buffers,
/// sets a queue up over them, and takes every request it can: chains obey
/// the rules, and reading, writing and answering never panic.
pub fn virtqueue(data: &[u8]) {
    let mut input = Input::new(data);
    let memory = small_ram(16);
    let size = 1u16 << (input.u8() % 9);
    let n = u64::from(size);
    let mut queue = Queue::new(256);
    queue.size = size;
    if input.u8() % 8 == 0 {
        queue.desc_table = input.u64();
        queue.avail_ring = input.u64();
        queue.used_ring = input.u64();
    } else {
        // The usual compact layout, as Linux allocates it.
        queue.desc_table = RAM;
        queue.avail_ring = RAM + 16 * n;
        queue.used_ring = (queue.avail_ring + 6 + 2 * n + 3) & !3;
    }
    let ram = input.rest();
    let _ = memory.write(
        GuestAddress(RAM),
        &ram[..ram.len().min((16 * GRANULE) as usize)],
    );
    if queue.validate(&memory).is_err() {
        return;
    }
    queue.ready = true;
    for _ in 0..2 * n {
        let Ok(Some(chain)) = queue.pop(&memory) else {
            break;
        };
        assert!(chain.head < size);
        assert!(chain.readable.len() + chain.writable.len() <= usize::from(size));
        assert!(chain.readable_len() + chain.writable_len() <= u64::from(u32::MAX));
        let mut buf = vec![0u8; chain.readable_len().min(4096) as usize];
        let got = ChainReader::new(&memory, &chain)
            .read(&mut buf)
            .expect("checked buffers");
        assert_eq!(got, buf.len());
        let mut writer = ChainWriter::new(&memory, &chain);
        let wrote = writer.write(&buf).expect("checked buffers");
        assert_eq!(wrote as u64, (buf.len() as u64).min(chain.writable_len()));
        let _ = queue.add_used(&memory, chain.head, writer.written());
    }
}

/// Entropy that counts, so runs are repeatable.
struct Counting(u8);

impl Entropy for Counting {
    fn fill(&mut self, buf: &mut [u8]) -> crate::Result<()> {
        for b in buf {
            self.0 = self.0.wrapping_add(1);
            *b = self.0;
        }
        Ok(())
    }
}

/// The virtio-mmio transport with the entropy device: arbitrary register
/// traffic, notifications and scribbles on guest memory never panic, and
/// the interrupt line always matches `InterruptStatus`.
pub fn virtio_mmio(data: &[u8]) {
    let mut input = Input::new(data);
    let memory = Arc::new(small_ram(16));
    let irq = Arc::new(RecordingIrq::new());
    let mut dev = VirtioMmio::new(Rng::new(Counting(0)), memory.clone(), irq.clone());
    while !input.is_empty() {
        match input.u8() % 8 {
            0 => {
                let at = RAM + u64::from(input.u16()) * 4;
                let bytes = input.bytes(8);
                let _ = memory.write(GuestAddress(at), bytes);
            }
            1 => dev.write(vmmio::reg::QUEUE_NOTIFY, &0u32.to_le_bytes()),
            2 => {
                // Common setup values, so the fuzzer reaches a running device.
                let reg = [
                    vmmio::reg::STATUS,
                    vmmio::reg::QUEUE_READY,
                    vmmio::reg::QUEUE_NUM,
                ][usize::from(input.u8() % 3)];
                let value = [0u32, 1, 3, 0xb, 0xf, 8, 64][usize::from(input.u8() % 7)];
                dev.write(reg, &value.to_le_bytes());
            }
            _ => register_op(&mut input, vmmio::SIZE, &mut dev),
        }
        let status = read32(&mut dev, vmmio::reg::INTERRUPT_STATUS);
        assert_eq!(irq.is_high(), status != 0);
    }
}

/// The vCPU loop, driven by a scripted guest whose exits come from fuzz
/// bytes, against a bus holding a PL011 and a virtio device: it always
/// stops cleanly or with an error, never a panic.
pub fn vcpu_loop(data: &[u8]) {
    let mut input = Input::new(data);
    let mut script = vec![MockStep::SetReg {
        reg: Reg::Pc,
        value: RAM,
    }];
    while !input.is_empty() && script.len() < 4096 {
        let addr = match input.u8() % 4 {
            0 => UART + u64::from(input.u16() % 0x1000),
            1 => VIRTIO + u64::from(input.u16() % 0x1000),
            2 => RAM + u64::from(input.u16()),
            _ => input.u64(),
        };
        // Selectors 0 to 3 are as they were before 0.2, so the committed
        // corpus still means what it meant; 4 to 6 are the 0.2 exits.
        let step = match input.u8() % 7 {
            0 => {
                let iss = u64::from(input.u32()) & 0x03ff_ffff;
                let syndrome = (u64::from(esr::class::DABT_LOWER) << 26) | iss;
                VcpuExit::Exception(ExceptionInfo {
                    syndrome,
                    virtual_address: addr,
                    physical_address: addr,
                })
            }
            1 => VcpuExit::Exception(ExceptionInfo {
                syndrome: input.u64(),
                virtual_address: addr,
                physical_address: addr,
            }),
            2 => {
                let len = [1u8, 2, 4, 8, 3, 16][usize::from(input.u8() % 6)];
                let kind = if input.u8() % 2 == 0 {
                    MmioKind::Read
                } else {
                    MmioKind::Write(input.u64())
                };
                VcpuExit::Mmio(MmioAccess { addr, len, kind })
            }
            3 => {
                let reg = Reg::X(input.u8() % 31);
                script.push(MockStep::SetReg {
                    reg,
                    value: input.u64(),
                });
                continue;
            }
            4 => {
                // A PSCI call: a function ID (usually a real one), an
                // argument, then HVC or SMC with immediate 0 or another.
                let id = psci_function(&mut input);
                script.push(MockStep::SetReg {
                    reg: Reg::X(0),
                    value: id,
                });
                script.push(MockStep::SetReg {
                    reg: Reg::X(1),
                    value: input.u64(),
                });
                let class = if input.u8() % 2 == 0 { 0x16u64 } else { 0x17 };
                let imm = if input.u8() % 4 == 0 {
                    u64::from(input.u16())
                } else {
                    0
                };
                VcpuExit::Exception(ExceptionInfo {
                    syndrome: (class << 26) | (1 << 25) | imm,
                    virtual_address: 0,
                    physical_address: 0,
                })
            }
            5 => {
                // A trapped system register, often a debug or PMU one.
                let access = SysRegAccess {
                    op0: 2 + input.u8() % 2,
                    op1: input.u8() % 8,
                    crn: input.u8() % 16,
                    crm: input.u8() % 16,
                    op2: input.u8() % 8,
                    rt: input.u8() % 32,
                    read: input.u8() % 2 == 0,
                };
                VcpuExit::Exception(ExceptionInfo {
                    syndrome: access.to_esr(),
                    virtual_address: 0,
                    physical_address: 0,
                })
            }
            _ => {
                // WFI, WFE, WFIT or WFET; sometimes the timer firing.
                if input.u8() % 8 == 0 {
                    VcpuExit::VtimerActivated
                } else {
                    VcpuExit::Exception(ExceptionInfo {
                        syndrome: (0x01 << 26) | (1 << 25) | u64::from(input.u8() % 4),
                        virtual_address: 0,
                        physical_address: 0,
                    })
                }
            }
        };
        script.push(MockStep::Exit(step));
    }
    script.push(MockStep::Exit(VcpuExit::Shutdown));

    let memory = Arc::new(small_ram(16));
    let backend = MockBackend::new();
    backend.script(0, script);
    let none: Arc<dyn IrqLine> = Arc::new(NoIrq);
    let mut bus = MmioBus::new();
    let uart = Arc::new(Mutex::new(Pl011::new(Vec::new(), none.clone())));
    let rng = Arc::new(Mutex::new(VirtioMmio::new(
        Rng::new(Counting(0)),
        memory.clone(),
        none,
    )));
    bus.insert(UART, pl011::SIZE, uart).expect("fixed layout");
    bus.insert(VIRTIO, vmmio::SIZE, rng).expect("fixed layout");
    let Ok(vm) = backend.create_vm(memory) else {
        return;
    };
    let Ok(mut vcpu) = vm.create_vcpu(0) else {
        return;
    };
    let mut stats = LoopStats::default();
    // Keep going past exits the loop hands back, as a VMM would.
    for _ in 0..4096 {
        match run_vcpu(&mut vcpu, &bus, &mut stats) {
            Ok(crate::vcpu_loop::Stop::Unhandled(_) | crate::vcpu_loop::Stop::VtimerFired) => {
                continue;
            }
            _ => break,
        }
    }
}

/// A PSCI function ID: mostly real ones, sometimes anything at all, with
/// junk above bit 31 now and then (only `w0` names the function).
fn psci_function(input: &mut Input<'_>) -> u64 {
    use psci::function::*;
    const KNOWN: [u32; 14] = [
        SMCCC_VERSION,
        SMCCC_ARCH_FEATURES,
        PSCI_VERSION,
        CPU_SUSPEND_32,
        CPU_OFF,
        CPU_ON_32,
        AFFINITY_INFO_32,
        MIGRATE_INFO_TYPE,
        SYSTEM_OFF,
        SYSTEM_RESET,
        PSCI_FEATURES,
        CPU_SUSPEND_64,
        CPU_ON_64,
        AFFINITY_INFO_64,
    ];
    let pick = input.u8();
    let id = if pick < 0xc0 {
        u64::from(KNOWN[usize::from(pick) % KNOWN.len()])
    } else {
        u64::from(input.u32())
    };
    if pick % 16 == 0 {
        id | (u64::from(input.u32()) << 32)
    } else {
        id
    }
}

/// PSCI: any call from any registers has an answer, and `PSCI_FEATURES`
/// says a function is implemented exactly when calling it does something
/// other than `NOT_SUPPORTED`.
pub fn psci_call(data: &[u8]) {
    let mut input = Input::new(data);
    let x0 = psci_function(&mut input);
    let args = [input.u64(), input.u64(), input.u64()];
    let outcome = psci::call(x0, args);
    let id = x0 as u32;
    let features = psci::call(
        u64::from(psci::function::PSCI_FEATURES),
        [u64::from(id), 0, 0],
    );
    let says_implemented = features == psci::Outcome::Return(psci::status::SUCCESS);
    assert_eq!(says_implemented, psci::implemented(id));
    if !says_implemented {
        assert_eq!(
            outcome,
            psci::Outcome::Return(psci::status::NOT_SUPPORTED),
            "{id:#x}"
        );
    }
}

/// Well-formed starting inputs for each target, by target name.
pub fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    use crate::fdt::FdtWriter;
    let mut seeds = Vec::new();

    // esr: a word store, HVC #0, a system-register read.
    let mut e = Vec::new();
    for v in [0x9381_0046u64, 0x5a00_0000, 0x6230_0061, 0x9300_0046] {
        e.extend_from_slice(&v.to_le_bytes());
    }
    seeds.push(("esr", e));

    // fdt: a small machine description.
    let mut w = FdtWriter::new();
    let blob = (|| -> crate::Result<Vec<u8>> {
        w.reserve_memory(0x4800_0000, 0x1000)?;
        let root = w.begin_node("")?;
        w.property_u32("#address-cells", 2)?;
        w.property_u32("#size-cells", 2)?;
        w.property_strings("compatible", &["embercell,virt", "linux,dummy-virt"])?;
        let memory = w.begin_node("memory@40000000")?;
        w.property_string("device_type", "memory")?;
        w.property_u64_cells("reg", &[0x4000_0000, 0x0800_0000])?;
        w.end_node(memory)?;
        let uart = w.begin_node("pl011@9000000")?;
        w.property_strings("compatible", &["arm,pl011", "arm,primecell"])?;
        w.property_cells("interrupts", &[0, 1, 4])?;
        w.end_node(uart)?;
        w.end_node(root)?;
        w.finish()
    })()
    .expect("fixed tree is valid");
    seeds.push(("fdt", blob));

    // kernel_image: RAM at 0x40000000, 1 GiB, a modern header.
    let mut k = Vec::new();
    k.extend_from_slice(&RAM.to_le_bytes());
    k.extend_from_slice(&(1u64 << 30).to_le_bytes());
    k.extend_from_slice(&4096u64.to_le_bytes());
    k.push(0);
    let mut header = [0u8; image::HEADER_SIZE];
    header[0..4].copy_from_slice(&0xfa40_5a4du32.to_le_bytes());
    header[0x10..0x18].copy_from_slice(&0x2e3_0000u64.to_le_bytes());
    header[0x18..0x20].copy_from_slice(&0xau64.to_le_bytes());
    header[0x38..0x3c].copy_from_slice(&image::MAGIC.to_le_bytes());
    k.extend_from_slice(&header);
    seeds.push(("kernel_image", k));

    // guest_memory: one region, a few accesses.
    seeds.push((
        "guest_memory",
        vec![1, 0, 0, 0, 2, 0, 0x10, 0, 8, 0, 1, 0x20, 0, 4, 1],
    ));

    // pl011: enable the FIFO and interrupts, send a byte, receive input.
    let mut p = Vec::new();
    let mut op = |offset: u8, value: u32| {
        p.extend_from_slice(&[1, 0, offset, 2, 0]); // register op, write, 32-bit
        p.extend_from_slice(&u64::from(value).to_le_bytes());
    };
    op(0x2c, 0x10);
    op(0x38, 0x70);
    op(0x00, u32::from(b'x'));
    p.extend_from_slice(&[0, 3, b'l', b's', b'\r']);
    seeds.push(("pl011", p));

    // virtqueue: compact 4-entry rings with one readable and one writable
    // buffer in a single chain, published once.
    let mut q = vec![2, 1]; // size 4, compact layout
    let mut ram = vec![0u8; 0x200];
    let desc = |ram: &mut Vec<u8>, i: usize, addr: u64, len: u32, flags: u16, next: u16| {
        let at = 16 * i;
        ram[at..at + 8].copy_from_slice(&addr.to_le_bytes());
        ram[at + 8..at + 12].copy_from_slice(&len.to_le_bytes());
        ram[at + 12..at + 14].copy_from_slice(&flags.to_le_bytes());
        ram[at + 14..at + 16].copy_from_slice(&next.to_le_bytes());
    };
    desc(&mut ram, 0, RAM + 0x100, 8, 1, 1);
    desc(&mut ram, 1, RAM + 0x180, 8, 2, 0);
    let avail = 16 * 4;
    ram[avail + 2..avail + 4].copy_from_slice(&1u16.to_le_bytes()); // idx 1, ring[0] = 0
    q.extend_from_slice(&ram);
    seeds.push(("virtqueue", q));

    // virtio_mmio: the setup a driver performs, then a notification.
    let mut v = Vec::new();
    let mut set =
        |reg_choice: u8, value_choice: u8| v.extend_from_slice(&[2, reg_choice, value_choice]);
    // Status ACKNOWLEDGE | DRIVER | FEATURES_OK, queue size 8, queue ready,
    // all of DRIVER_OK, then a notification. The fuzzer finds the feature
    // and address writes that make the device accept them.
    set(0, 3);
    set(2, 5);
    set(1, 1);
    set(0, 4);
    v.push(1);
    seeds.push(("virtio_mmio", v));

    // vcpu_loop: a store to the UART and a read of its flags.
    let mut l = Vec::new();
    l.extend_from_slice(&[0, 0, 0, 0]); // UART + 0, raw data abort
    l.extend_from_slice(&0x0101_0046u32.to_le_bytes()); // strb w1: ISV, byte, SRT 1, WnR, DFSC 6
    l.extend_from_slice(&[0, 0x18, 0, 0]);
    l.extend_from_slice(&0x0182_0006u32.to_le_bytes()); // ldr w2: ISV, word, SRT 2, DFSC 6
    // ...then, since 0.2: PSCI_VERSION by HVC, an MDSCR_EL1 read, a WFI.
    l.extend_from_slice(&[0, 0, 0, 4, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]); // KNOWN[2], x1 = 0, HVC #0
    l.extend_from_slice(&[0, 0, 0, 5, 0, 0, 0, 2, 2, 5, 0]); // op0 2, op1 0, CRn 0, CRm 2, op2 2: MDSCR_EL1 into x5
    l.extend_from_slice(&[0, 0, 0, 6, 1, 0]); // WFI
    seeds.push(("vcpu_loop", l));

    // psci: PSCI_VERSION, then SYSTEM_OFF with junk above w0.
    seeds.push(("psci", vec![2]));
    // 64 picks KNOWN[64 % 14] = SYSTEM_OFF, and 64 % 16 == 0 adds junk above w0.
    seeds.push(("psci", vec![64, 0xde, 0xad, 0xbe, 0xef]));

    seeds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng as TestRng;

    /// The stable-Rust smoke run: every target over its seeds, mutated seeds
    /// and random inputs.
    #[test]
    fn every_target_survives_a_smoke_run() {
        let seeds = seeds();
        let mut rng = TestRng::new(0xf022);
        for &(name, target) in TARGETS {
            let own: Vec<&Vec<u8>> = seeds
                .iter()
                .filter(|(n, _)| *n == name)
                .map(|(_, s)| s)
                .collect();
            assert!(!own.is_empty(), "{name} has no seed");
            for seed in &own {
                target(seed);
            }
            for _ in 0..crate::testutil::scaled(2_000) {
                // Random bytes.
                let len = rng.below(600) as usize;
                let input: Vec<u8> = (0..len).map(|_| rng.next_u64() as u8).collect();
                target(&input);
                // A seed with a few bytes changed, or cut short.
                let mut mutated = own[rng.below(own.len() as u64) as usize].clone();
                for _ in 0..1 + rng.below(4) {
                    if !mutated.is_empty() {
                        let i = rng.below(mutated.len() as u64) as usize;
                        mutated[i] = rng.next_u64() as u8;
                    }
                }
                if rng.below(4) == 0 {
                    mutated.truncate(rng.below(mutated.len() as u64 + 1) as usize);
                }
                target(&mutated);
            }
        }
    }

    #[test]
    fn seeds_reach_the_interesting_paths() {
        let seeds = seeds();
        let seed = |name: &str| seeds.iter().find(|(n, _)| *n == name).unwrap().1.clone();
        // The fdt seed is a valid tree, and the kernel seed a valid header.
        assert!(DeviceTree::parse(&seed("fdt")).is_ok());
        assert!(ImageHeader::parse(&seed("kernel_image")[25..]).is_ok());
        // The vcpu_loop seed's first exit is a store the loop can emulate.
        let iss = u64::from(u32::from_le_bytes(
            seed("vcpu_loop")[4..8].try_into().unwrap(),
        ));
        let Exception::DataAbort(store) = esr::decode((0x24 << 26) | (1 << 25) | iss) else {
            panic!("not a data abort")
        };
        assert!(store.is_emulatable_access() && store.write && store.access_size == 1);
        // The psci seeds ask for the version, and power off with junk
        // above w0.
        let mut version = Input::new(&[2]);
        assert_eq!(
            psci_function(&mut version),
            u64::from(psci::function::PSCI_VERSION)
        );
        let mut off = Input::new(&[64, 0xde, 0xad, 0xbe, 0xef]);
        let x0 = psci_function(&mut off);
        assert_eq!(x0 as u32, psci::function::SYSTEM_OFF);
        assert_ne!(x0 >> 32, 0);
        // The esr seed's first value is a data abort.
        let first = u64::from_le_bytes(seed("esr")[..8].try_into().unwrap());
        assert!(matches!(esr::decode(first), Exception::DataAbort(_)));
    }

    /// Inputs that once failed a fuzzing campaign, kept so they never come
    /// back. Each note says what the fuzzer found.
    #[test]
    fn past_fuzzer_findings_stay_fixed() {
        // guest_memory, 2026-12-20: a 64 GiB region exhausted libFuzzer's
        // memory limit. Fixed by skipping layouts over 256 MiB in the target.
        guest_memory(&[9, 0, 0, 1, 0, 0, 0, 0, 16]);
    }

    #[test]
    fn names_are_unique() {
        let mut names: Vec<&str> = TARGETS.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), TARGETS.len());
    }
}

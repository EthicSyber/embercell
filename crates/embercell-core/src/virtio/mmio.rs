//! The virtio-mmio transport (VIRTIO 1.2, section 4.2.2), version 2.
//!
//! A virtio-mmio device is a 4 KiB register block. The guest's driver finds
//! it through the device tree (`compatible = "virtio,mmio"`), then:
//!
//! 1. reads the magic number, version and device type;
//! 2. sets ACKNOWLEDGE and DRIVER in `Status`;
//! 3. reads the device's features, writes the ones it accepts, and sets
//!    FEATURES_OK, which the device keeps only if it agrees;
//! 4. for each queue: selects it, reads its maximum size, writes its size
//!    and table addresses, and sets it ready;
//! 5. sets DRIVER_OK. From then on it writes a queue's index to
//!    `QueueNotify` when it has added requests, and the device raises its
//!    interrupt when it has answered some.
//!
//! The register map (offsets in bytes; registers below 0x100 are 32-bit):
//!
//! ```text
//! 0x000 MagicValue  "virt"        0x050 QueueNotify         (w)
//! 0x004 Version     2             0x060 InterruptStatus     (r)
//! 0x008 DeviceID                  0x064 InterruptACK        (w)
//! 0x00c VendorID    "EMBR"        0x070 Status              (r/w)
//! 0x010 DeviceFeatures            0x080 QueueDescLow/High   (w) 0x084
//! 0x014 DeviceFeaturesSel (w)     0x090 QueueDriverLow/High (w) 0x094
//! 0x020 DriverFeatures    (w)     0x0a0 QueueDeviceLow/High (w) 0x0a4
//! 0x024 DriverFeaturesSel (w)     0x0fc ConfigGeneration    (r)
//! 0x030 QueueSel          (w)     0x100 device configuration space
//! 0x034 QueueNumMax       (r)
//! 0x038 QueueNum          (w)
//! 0x044 QueueReady        (r/w)
//! ```
//!
//! The transport enforces the rules a driver must follow, ignoring what
//! breaks them: no queue changes while a queue is ready, no feature changes
//! after FEATURES_OK, no queue made ready unless its setup is valid, no
//! notifications before DRIVER_OK. A queue whose rings break the rules sets
//! DEVICE_NEEDS_RESET, raises a configuration-change interrupt and stops the
//! device until the driver resets it.

use std::sync::Arc;

use super::queue::Queue;
use super::{VirtioDevice, feature, status};
use crate::error::Error;
use crate::irq::IrqLine;
use crate::memory::GuestMemory;
use crate::mmio::MmioDevice;

/// Size of the register block.
pub const SIZE: u64 = 0x1000;
/// `MagicValue`: "virt" in little-endian.
pub const MAGIC: u32 = 0x7472_6976;
/// `VendorID`: "EMBR" in little-endian.
pub const VENDOR_ID: u32 = 0x5242_4d45;

/// Register offsets.
pub mod reg {
    #![allow(missing_docs)]
    pub const MAGIC_VALUE: u64 = 0x000;
    pub const VERSION: u64 = 0x004;
    pub const DEVICE_ID: u64 = 0x008;
    pub const VENDOR_ID: u64 = 0x00c;
    pub const DEVICE_FEATURES: u64 = 0x010;
    pub const DEVICE_FEATURES_SEL: u64 = 0x014;
    pub const DRIVER_FEATURES: u64 = 0x020;
    pub const DRIVER_FEATURES_SEL: u64 = 0x024;
    pub const QUEUE_SEL: u64 = 0x030;
    pub const QUEUE_NUM_MAX: u64 = 0x034;
    pub const QUEUE_NUM: u64 = 0x038;
    pub const QUEUE_READY: u64 = 0x044;
    pub const QUEUE_NOTIFY: u64 = 0x050;
    pub const INTERRUPT_STATUS: u64 = 0x060;
    pub const INTERRUPT_ACK: u64 = 0x064;
    pub const STATUS: u64 = 0x070;
    pub const QUEUE_DESC_LOW: u64 = 0x080;
    pub const QUEUE_DESC_HIGH: u64 = 0x084;
    pub const QUEUE_DRIVER_LOW: u64 = 0x090;
    pub const QUEUE_DRIVER_HIGH: u64 = 0x094;
    pub const QUEUE_DEVICE_LOW: u64 = 0x0a0;
    pub const QUEUE_DEVICE_HIGH: u64 = 0x0a4;
    pub const CONFIG_GENERATION: u64 = 0x0fc;
    pub const CONFIG: u64 = 0x100;
}

/// `InterruptStatus` bit: the device used buffers in a queue.
pub const INT_USED_BUFFER: u32 = 1;
/// `InterruptStatus` bit: the device's configuration (or status) changed.
pub const INT_CONFIG_CHANGE: u32 = 2;

/// A virtio device behind the virtio-mmio register block.
pub struct VirtioMmio<D: VirtioDevice> {
    device: D,
    memory: Arc<GuestMemory>,
    irq: Arc<dyn IrqLine>,
    queues: Vec<Queue>,
    queue_sel: u32,
    device_features_sel: u32,
    driver_features_sel: u32,
    driver_features: u64,
    status: u32,
    interrupt_status: u32,
    config_generation: u32,
    irq_high: bool,
    last_fault: Option<Error>,
    faults: u64,
}

fn set_half(value: &mut u64, high: bool, half: u32) {
    *value = if high {
        (*value & 0xffff_ffff) | u64::from(half) << 32
    } else {
        (*value & !0xffff_ffff) | u64::from(half)
    };
}

impl<D: VirtioDevice> VirtioMmio<D> {
    /// Wrap `device`, which reads and writes `memory` and signals on `irq`.
    pub fn new(device: D, memory: Arc<GuestMemory>, irq: Arc<dyn IrqLine>) -> VirtioMmio<D> {
        let queues = device
            .queue_max_sizes()
            .iter()
            .map(|&max| Queue::new(max))
            .collect();
        VirtioMmio {
            device,
            memory,
            irq,
            queues,
            queue_sel: 0,
            device_features_sel: 0,
            driver_features_sel: 0,
            driver_features: 0,
            status: 0,
            interrupt_status: 0,
            config_generation: 0,
            irq_high: false,
            last_fault: None,
            faults: 0,
        }
    }

    /// The device, for tests and the host side.
    pub fn device(&self) -> &D {
        &self.device
    }

    /// The device, mutably.
    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    /// The last guest fault that stopped this device, with context saying
    /// which device and queue, for the host to report.
    pub fn last_fault(&self) -> Option<&Error> {
        self.last_fault.as_ref()
    }

    /// How many guest faults this device has seen since it was created.
    pub fn faults(&self) -> u64 {
        self.faults
    }

    /// The driver-visible status.
    pub fn status(&self) -> u32 {
        self.status
    }

    fn offered_features(&self) -> u64 {
        self.device.features() | feature::VERSION_1
    }

    fn update_irq(&mut self) {
        let high = self.interrupt_status != 0;
        if high != self.irq_high {
            self.irq_high = high;
            self.irq.set_level(high);
        }
    }

    fn reset(&mut self) {
        self.device.reset();
        for q in &mut self.queues {
            q.reset();
        }
        self.queue_sel = 0;
        self.device_features_sel = 0;
        self.driver_features_sel = 0;
        self.driver_features = 0;
        self.status = 0;
        self.interrupt_status = 0;
        self.update_irq();
    }

    /// Stop the device after the driver broke the rules, remember why, and
    /// tell the driver.
    fn guest_fault(&mut self, error: Error, queue: u32) {
        self.faults += 1;
        let device = self.device.device_type();
        self.last_fault = Some(error.with_context(format!(
            "processing queue {queue} of virtio device type {device}"
        )));
        self.needs_reset();
    }

    fn needs_reset(&mut self) {
        self.status |= status::DEVICE_NEEDS_RESET;
        self.config_generation = self.config_generation.wrapping_add(1);
        self.interrupt_status |= INT_CONFIG_CHANGE;
    }

    fn running(&self) -> bool {
        self.status & status::DRIVER_OK != 0 && self.status & status::DEVICE_NEEDS_RESET == 0
    }

    fn write_status(&mut self, value: u32) {
        if value == 0 {
            self.reset();
            return;
        }
        let old = self.status;
        // The driver can add bits but not clear them (only a reset does), and
        // cannot set DEVICE_NEEDS_RESET, which belongs to the device.
        let mut new = old | (value & !status::DEVICE_NEEDS_RESET);
        if new & status::FEATURES_OK != 0 && old & status::FEATURES_OK == 0 {
            let accepted = self.driver_features & !self.offered_features() == 0
                && self.driver_features & feature::VERSION_1 != 0;
            if !accepted {
                new &= !status::FEATURES_OK;
            }
        }
        if new & status::DRIVER_OK != 0 && old & status::DRIVER_OK == 0 {
            if new & status::FEATURES_OK == 0 {
                new &= !status::DRIVER_OK; // set up out of order: refuse
            } else {
                self.device.activate(self.driver_features);
            }
        }
        self.status = new;
    }

    fn selected_queue(&mut self) -> Option<&mut Queue> {
        self.queues.get_mut(self.queue_sel as usize)
    }

    fn notify(&mut self, index: u32) {
        if !self.running() {
            return;
        }
        let Some(queue) = self.queues.get_mut(index as usize) else {
            return;
        };
        if !queue.ready {
            return;
        }
        match self
            .device
            .process_queue(index as usize, queue, &self.memory)
        {
            Ok(false) => {}
            Ok(true) => match queue.should_notify(&self.memory) {
                Ok(true) => self.interrupt_status |= INT_USED_BUFFER,
                Ok(false) => {}
                Err(e) => self.guest_fault(e, index),
            },
            Err(e) => self.guest_fault(e, index),
        }
    }

    fn read_register(&mut self, offset: u64) -> u32 {
        match offset {
            reg::MAGIC_VALUE => MAGIC,
            reg::VERSION => 2,
            reg::DEVICE_ID => self.device.device_type(),
            reg::VENDOR_ID => VENDOR_ID,
            reg::DEVICE_FEATURES => match self.device_features_sel {
                0 => self.offered_features() as u32,
                1 => (self.offered_features() >> 32) as u32,
                _ => 0,
            },
            reg::QUEUE_NUM_MAX => self.selected_queue().map_or(0, |q| u32::from(q.max_size())),
            reg::QUEUE_READY => self.selected_queue().map_or(0, |q| u32::from(q.ready)),
            reg::INTERRUPT_STATUS => self.interrupt_status,
            reg::STATUS => self.status,
            reg::CONFIG_GENERATION => self.config_generation,
            _ => 0,
        }
    }

    fn write_register(&mut self, offset: u64, value: u32) {
        match offset {
            reg::DEVICE_FEATURES_SEL => self.device_features_sel = value,
            reg::DRIVER_FEATURES_SEL => self.driver_features_sel = value,
            reg::DRIVER_FEATURES => {
                if self.status & status::FEATURES_OK == 0 && self.driver_features_sel < 2 {
                    set_half(
                        &mut self.driver_features,
                        self.driver_features_sel == 1,
                        value,
                    );
                }
            }
            reg::QUEUE_SEL => self.queue_sel = value,
            reg::QUEUE_NUM
            | reg::QUEUE_DESC_LOW
            | reg::QUEUE_DESC_HIGH
            | reg::QUEUE_DRIVER_LOW
            | reg::QUEUE_DRIVER_HIGH
            | reg::QUEUE_DEVICE_LOW
            | reg::QUEUE_DEVICE_HIGH => {
                let Some(q) = self.selected_queue() else {
                    return;
                };
                if q.ready {
                    return; // a ready queue cannot be changed
                }
                match offset {
                    reg::QUEUE_NUM => q.size = value.min(u32::from(u16::MAX)) as u16,
                    reg::QUEUE_DESC_LOW => set_half(&mut q.desc_table, false, value),
                    reg::QUEUE_DESC_HIGH => set_half(&mut q.desc_table, true, value),
                    reg::QUEUE_DRIVER_LOW => set_half(&mut q.avail_ring, false, value),
                    reg::QUEUE_DRIVER_HIGH => set_half(&mut q.avail_ring, true, value),
                    reg::QUEUE_DEVICE_LOW => set_half(&mut q.used_ring, false, value),
                    _ => set_half(&mut q.used_ring, true, value),
                }
            }
            reg::QUEUE_READY => {
                let memory = self.memory.clone();
                let Some(q) = self.selected_queue() else {
                    return;
                };
                if value == 0 {
                    q.ready = false;
                } else if !q.ready && q.validate(&memory).is_ok() {
                    q.ready = true;
                }
            }
            reg::QUEUE_NOTIFY => self.notify(value & 0xffff),
            reg::INTERRUPT_ACK => self.interrupt_status &= !value,
            reg::STATUS => self.write_status(value),
            _ => {} // read-only or unknown
        }
    }
}

impl<D: VirtioDevice> MmioDevice for VirtioMmio<D> {
    fn name(&self) -> &'static str {
        "virtio-mmio"
    }

    fn read(&mut self, offset: u64, data: &mut [u8]) {
        if offset >= reg::CONFIG {
            self.device.read_config(offset - reg::CONFIG, data);
            return;
        }
        data.fill(0);
        // Registers are 32-bit, read whole.
        if offset % 4 == 0 && data.len() == 4 {
            data.copy_from_slice(&self.read_register(offset).to_le_bytes());
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        if offset >= reg::CONFIG {
            self.device.write_config(offset - reg::CONFIG, data);
            self.update_irq();
            return;
        }
        if offset % 4 == 0 && data.len() == 4 {
            let value = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            self.write_register(offset, value);
        }
        self.update_irq();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::error::Result;
    use crate::irq::RecordingIrq;
    use crate::memory::{GRANULE, GuestAddress};
    use crate::testutil::Rng;
    use crate::virtio::queue::{AVAIL_F_NO_INTERRUPT, ChainReader, ChainWriter};
    use crate::virtio::test_driver::{RAM, TestDriver};

    /// A device that keeps every default the trait gives.
    struct Bare;

    impl VirtioDevice for Bare {
        fn device_type(&self) -> u32 {
            0x7e58
        }
        fn queue_max_sizes(&self) -> &[u16] {
            &[8]
        }
        fn process_queue(&mut self, _: usize, _: &mut Queue, _: &GuestMemory) -> Result<bool> {
            Ok(false)
        }
    }

    #[test]
    fn defaults_offer_only_version_1_and_an_empty_config() {
        let mem = Arc::new(GuestMemory::new(&[(GuestAddress(RAM), GRANULE)]).unwrap());
        let mut dev = VirtioMmio::new(Bare, mem, Arc::new(crate::irq::NoIrq));
        let read = |dev: &mut VirtioMmio<Bare>, offset| {
            let mut b = [0xffu8; 4];
            dev.read(offset, &mut b);
            u32::from_le_bytes(b)
        };
        dev.write(reg::DEVICE_FEATURES_SEL, &0u32.to_le_bytes());
        assert_eq!(read(&mut dev, reg::DEVICE_FEATURES), 0);
        dev.write(reg::DEVICE_FEATURES_SEL, &1u32.to_le_bytes());
        assert_eq!(
            read(&mut dev, reg::DEVICE_FEATURES),
            1,
            "VERSION_1 is bit 32"
        );
        assert_eq!(read(&mut dev, reg::CONFIG), 0);
        assert_eq!(read(&mut dev, reg::CONFIG + 0x20), 0);
    }

    /// A test device with one queue: it reads each request's bytes and
    /// writes them back upper-cased. Offers feature bit 0.
    #[derive(Default)]
    struct Shout {
        activated_with: Option<u64>,
        activations: u32,
        resets: u32,
        config: [u8; 8],
    }

    impl VirtioDevice for Shout {
        fn device_type(&self) -> u32 {
            0x7e57
        }
        fn features(&self) -> u64 {
            1
        }
        fn queue_max_sizes(&self) -> &[u16] {
            &[8]
        }
        fn read_config(&self, offset: u64, data: &mut [u8]) {
            data.fill(0);
            let start = offset as usize;
            if let Some(src) = self.config.get(start..start + data.len()) {
                data.copy_from_slice(src);
            }
        }
        fn write_config(&mut self, offset: u64, data: &[u8]) {
            let start = offset as usize;
            if let Some(dst) = self.config.get_mut(start..start + data.len()) {
                dst.copy_from_slice(data);
            }
        }
        fn activate(&mut self, features: u64) {
            self.activated_with = Some(features);
            self.activations += 1;
        }
        fn reset(&mut self) {
            self.resets += 1;
        }
        fn process_queue(
            &mut self,
            _: usize,
            queue: &mut Queue,
            mem: &GuestMemory,
        ) -> Result<bool> {
            let mut used = false;
            while let Some(chain) = queue.pop(mem)? {
                let mut text = vec![0u8; chain.readable_len() as usize];
                ChainReader::new(mem, &chain).read_exact(&mut text)?;
                text.make_ascii_uppercase();
                let mut writer = ChainWriter::new(mem, &chain);
                writer.write(&text)?;
                queue.add_used(mem, chain.head, writer.written())?;
                used = true;
            }
            Ok(used)
        }
    }

    type Dev = VirtioMmio<Shout>;

    fn setup() -> (Dev, Arc<RecordingIrq>, Arc<GuestMemory>) {
        let mem = Arc::new(GuestMemory::new(&[(GuestAddress(RAM), 64 * GRANULE)]).unwrap());
        let irq = Arc::new(RecordingIrq::new());
        (
            VirtioMmio::new(Shout::default(), mem.clone(), irq.clone()),
            irq,
            mem,
        )
    }

    fn r(d: &mut Dev, offset: u64) -> u32 {
        let mut b = [0u8; 4];
        d.read(offset, &mut b);
        u32::from_le_bytes(b)
    }

    fn w(d: &mut Dev, offset: u64, value: u32) {
        d.write(offset, &value.to_le_bytes());
    }

    /// Linux's virtio-mmio probe and virtio core setup, step by step.
    fn linux_setup(d: &mut Dev, driver: &TestDriver, features: u64) -> u32 {
        assert_eq!(r(d, reg::MAGIC_VALUE), MAGIC);
        assert_eq!(r(d, reg::VERSION), 2);
        w(d, reg::STATUS, 0);
        w(d, reg::STATUS, status::ACKNOWLEDGE);
        w(d, reg::STATUS, status::ACKNOWLEDGE | status::DRIVER);
        w(d, reg::DEVICE_FEATURES_SEL, 0);
        let low = r(d, reg::DEVICE_FEATURES);
        w(d, reg::DEVICE_FEATURES_SEL, 1);
        let high = r(d, reg::DEVICE_FEATURES);
        assert_eq!(
            u64::from(high) << 32 | u64::from(low),
            1 | feature::VERSION_1
        );
        w(d, reg::DRIVER_FEATURES_SEL, 0);
        w(d, reg::DRIVER_FEATURES, features as u32);
        w(d, reg::DRIVER_FEATURES_SEL, 1);
        w(d, reg::DRIVER_FEATURES, (features >> 32) as u32);
        w(
            d,
            reg::STATUS,
            status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK,
        );
        if r(d, reg::STATUS) & status::FEATURES_OK == 0 {
            return r(d, reg::STATUS); // refused
        }
        w(d, reg::QUEUE_SEL, 0);
        assert_eq!(r(d, reg::QUEUE_READY), 0);
        assert_eq!(r(d, reg::QUEUE_NUM_MAX), 8);
        w(d, reg::QUEUE_NUM, u32::from(driver.size));
        w(d, reg::QUEUE_DESC_LOW, driver.desc as u32);
        w(d, reg::QUEUE_DESC_HIGH, (driver.desc >> 32) as u32);
        w(d, reg::QUEUE_DRIVER_LOW, driver.avail as u32);
        w(d, reg::QUEUE_DRIVER_HIGH, (driver.avail >> 32) as u32);
        w(d, reg::QUEUE_DEVICE_LOW, driver.used as u32);
        w(d, reg::QUEUE_DEVICE_HIGH, (driver.used >> 32) as u32);
        w(d, reg::QUEUE_READY, 1);
        assert_eq!(r(d, reg::QUEUE_READY), 1);
        w(
            d,
            reg::STATUS,
            status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK,
        );
        r(d, reg::STATUS)
    }

    const DATA: u64 = RAM + 0x8000;

    #[test]
    fn identifies_itself() {
        let (mut d, _, _) = setup();
        assert_eq!(r(&mut d, reg::MAGIC_VALUE), MAGIC);
        assert_eq!(&r(&mut d, reg::MAGIC_VALUE).to_le_bytes(), b"virt");
        assert_eq!(r(&mut d, reg::VERSION), 2);
        assert_eq!(r(&mut d, reg::DEVICE_ID), 0x7e57);
        assert_eq!(&r(&mut d, reg::VENDOR_ID).to_le_bytes(), b"EMBR");
    }

    #[test]
    fn full_setup_then_a_request_and_its_interrupt() {
        let (mut d, irq, mem) = setup();
        let mut driver = TestDriver::new(mem.clone(), 8);
        let all = status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK;
        assert_eq!(linux_setup(&mut d, &driver, 1 | feature::VERSION_1), all);
        assert_eq!(d.device().activated_with, Some(1 | feature::VERSION_1));

        mem.write(GuestAddress(DATA), b"hello").unwrap();
        let head = driver.add_chain(&[(DATA, 5, false), (DATA + 0x100, 16, true)]);
        assert!(!irq.is_high());
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert!(irq.is_high());
        assert_eq!(r(&mut d, reg::INTERRUPT_STATUS), INT_USED_BUFFER);
        assert_eq!(driver.take_used(), [(u32::from(head), 5)]);
        let mut out = [0u8; 5];
        mem.read(GuestAddress(DATA + 0x100), &mut out).unwrap();
        assert_eq!(&out, b"HELLO");
        w(&mut d, reg::INTERRUPT_ACK, INT_USED_BUFFER);
        assert!(!irq.is_high());

        // With interrupts suppressed by the driver, buffers are used quietly.
        driver.set_avail_flags(AVAIL_F_NO_INTERRUPT);
        driver.add_chain(&[(DATA, 5, false), (DATA + 0x100, 16, true)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert!(!irq.is_high());
        assert_eq!(driver.take_used().len(), 1);
    }

    #[test]
    fn refuses_drivers_without_version_1_or_with_unoffered_features() {
        for features in [1u64, 1 | feature::VERSION_1 | 1 << 40] {
            let (mut d, _, mem) = setup();
            let driver = TestDriver::new(mem, 8);
            let st = linux_setup(&mut d, &driver, features);
            assert_eq!(st & status::FEATURES_OK, 0, "{features:#x}");
            // DRIVER_OK cannot be set without FEATURES_OK.
            w(&mut d, reg::STATUS, st | status::DRIVER_OK);
            assert_eq!(r(&mut d, reg::STATUS) & status::DRIVER_OK, 0);
        }
    }

    #[test]
    fn queues_may_live_above_4_gib_and_feature_words_stop_at_two() {
        let (mut d, _, _) = setup();
        assert_eq!(d.name(), "virtio-mmio");
        w(&mut d, reg::STATUS, status::ACKNOWLEDGE | status::DRIVER);
        // Only words 0 and 1 of the driver features exist.
        w(&mut d, reg::DRIVER_FEATURES_SEL, 0);
        w(&mut d, reg::DRIVER_FEATURES, 1);
        w(&mut d, reg::DRIVER_FEATURES_SEL, 2);
        w(&mut d, reg::DRIVER_FEATURES, 0xffff_ffff);
        assert_eq!(d.driver_features, 1);
        // Each table address is two halves.
        w(&mut d, reg::QUEUE_SEL, 0);
        for (low, high) in [
            (reg::QUEUE_DESC_LOW, reg::QUEUE_DESC_HIGH),
            (reg::QUEUE_DRIVER_LOW, reg::QUEUE_DRIVER_HIGH),
            (reg::QUEUE_DEVICE_LOW, reg::QUEUE_DEVICE_HIGH),
        ] {
            w(&mut d, low, 0x1000);
            w(&mut d, high, 0x2);
        }
        let q = &d.queues[0];
        assert_eq!(
            (q.desc_table, q.avail_ring, q.used_ring),
            (0x2_0000_1000, 0x2_0000_1000, 0x2_0000_1000)
        );
    }

    #[test]
    fn features_are_judged_the_moment_features_ok_is_written() {
        let negotiate = |features: u64| {
            let (mut d, _, _) = setup();
            w(&mut d, reg::STATUS, status::ACKNOWLEDGE | status::DRIVER);
            w(&mut d, reg::DRIVER_FEATURES_SEL, 0);
            w(&mut d, reg::DRIVER_FEATURES, features as u32);
            w(&mut d, reg::DRIVER_FEATURES_SEL, 1);
            w(&mut d, reg::DRIVER_FEATURES, (features >> 32) as u32);
            let asked = status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK;
            w(&mut d, reg::STATUS, asked);
            r(&mut d, reg::STATUS)
        };
        let ok = status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK;
        assert_eq!(negotiate(feature::VERSION_1), ok);
        assert_eq!(negotiate(1 | feature::VERSION_1), ok);
        assert_eq!(negotiate(1), ok & !status::FEATURES_OK, "no VERSION_1");
        assert_eq!(
            negotiate(feature::VERSION_1 | 1 << 40),
            ok & !status::FEATURES_OK,
            "a feature not offered"
        );
    }

    #[test]
    fn the_device_starts_exactly_once_at_driver_ok() {
        let (mut d, _, mem) = setup();
        let mut driver = TestDriver::new(mem, 8);
        let st = linux_setup(&mut d, &driver, 1 | feature::VERSION_1);
        assert_eq!(d.device().activations, 1);
        assert_eq!(d.device().activated_with, Some(1 | feature::VERSION_1));
        // Writing the status again (drivers do) does not restart it.
        w(&mut d, reg::STATUS, st);
        w(&mut d, reg::STATUS, st | status::ACKNOWLEDGE);
        assert_eq!(d.device().activations, 1);
        driver.add_chain(&[(DATA, 1, false), (DATA + 0x100, 1, true)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert_eq!(driver.take_used().len(), 1);
    }

    #[test]
    fn queues_wait_for_driver_ok() {
        // Everything set up, a request waiting, but DRIVER_OK not yet set:
        // a notification must not be processed, and the device not started.
        let (mut d, _, mem) = setup();
        let mut driver = TestDriver::new(mem, 8);
        let features = 1 | feature::VERSION_1;
        w(&mut d, reg::STATUS, status::ACKNOWLEDGE | status::DRIVER);
        w(&mut d, reg::DRIVER_FEATURES_SEL, 0);
        w(&mut d, reg::DRIVER_FEATURES, features as u32);
        w(&mut d, reg::DRIVER_FEATURES_SEL, 1);
        w(&mut d, reg::DRIVER_FEATURES, (features >> 32) as u32);
        let st = status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK;
        w(&mut d, reg::STATUS, st);
        w(&mut d, reg::QUEUE_SEL, 0);
        w(&mut d, reg::QUEUE_NUM, u32::from(driver.size));
        w(&mut d, reg::QUEUE_DESC_LOW, driver.desc as u32);
        w(&mut d, reg::QUEUE_DESC_HIGH, (driver.desc >> 32) as u32);
        w(&mut d, reg::QUEUE_DRIVER_LOW, driver.avail as u32);
        w(&mut d, reg::QUEUE_DRIVER_HIGH, (driver.avail >> 32) as u32);
        w(&mut d, reg::QUEUE_DEVICE_LOW, driver.used as u32);
        w(&mut d, reg::QUEUE_DEVICE_HIGH, (driver.used >> 32) as u32);
        w(&mut d, reg::QUEUE_READY, 1);
        assert_eq!(d.device().activations, 0, "not started before DRIVER_OK");
        driver.add_chain(&[(DATA, 1, false), (DATA + 0x100, 1, true)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert!(driver.take_used().is_empty());
        w(&mut d, reg::STATUS, st | status::DRIVER_OK);
        assert_eq!(d.device().activations, 1);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert_eq!(driver.take_used().len(), 1);
    }

    #[test]
    fn ignores_what_the_rules_forbid() {
        let (mut d, irq, mem) = setup();
        let mut driver = TestDriver::new(mem.clone(), 8);
        // Notifying before DRIVER_OK does nothing.
        driver.add_chain(&[(DATA, 1, false)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert!(driver.take_used().is_empty());

        let (mut d, _, mem) = setup();
        let driver = TestDriver::new(mem.clone(), 8);
        linux_setup(&mut d, &driver, 1 | feature::VERSION_1);
        // Features cannot change after FEATURES_OK.
        w(&mut d, reg::DRIVER_FEATURES_SEL, 0);
        w(&mut d, reg::DRIVER_FEATURES, 0);
        assert_eq!(d.driver_features, 1 | feature::VERSION_1);
        // A ready queue cannot be moved.
        w(&mut d, reg::QUEUE_DESC_LOW, 0);
        assert_eq!(d.queues[0].desc_table, driver.desc);
        // The driver cannot clear status bits, or set NEEDS_RESET itself.
        w(
            &mut d,
            reg::STATUS,
            status::ACKNOWLEDGE | status::DEVICE_NEEDS_RESET,
        );
        assert_eq!(r(&mut d, reg::STATUS) & status::DEVICE_NEEDS_RESET, 0);
        assert_ne!(r(&mut d, reg::STATUS) & status::DRIVER_OK, 0);
        // Queues that do not exist read as zero; partial-width register
        // accesses are ignored.
        w(&mut d, reg::QUEUE_SEL, 5);
        assert_eq!(r(&mut d, reg::QUEUE_NUM_MAX), 0);
        let mut half = [0xffu8; 2];
        d.read(reg::MAGIC_VALUE, &mut half);
        assert_eq!(half, [0, 0]);
        assert!(!irq.is_high());
    }

    #[test]
    fn invalid_queue_setups_never_become_ready() {
        let (mut d, _, _) = setup();
        w(&mut d, reg::QUEUE_SEL, 0);
        w(&mut d, reg::QUEUE_NUM, 6); // not a power of two
        w(&mut d, reg::QUEUE_DESC_LOW, RAM as u32);
        w(&mut d, reg::QUEUE_DRIVER_LOW, (RAM + 0x1000) as u32);
        w(&mut d, reg::QUEUE_DEVICE_LOW, (RAM + 0x2000) as u32);
        w(&mut d, reg::QUEUE_READY, 1);
        assert_eq!(r(&mut d, reg::QUEUE_READY), 0);
        w(&mut d, reg::QUEUE_NUM, 8);
        w(&mut d, reg::QUEUE_DESC_LOW, 0x10); // not RAM
        w(&mut d, reg::QUEUE_READY, 1);
        assert_eq!(r(&mut d, reg::QUEUE_READY), 0);
        w(&mut d, reg::QUEUE_DESC_LOW, RAM as u32);
        w(&mut d, reg::QUEUE_READY, 1);
        assert_eq!(r(&mut d, reg::QUEUE_READY), 1);
    }

    #[test]
    fn a_broken_ring_needs_a_reset() {
        let (mut d, irq, mem) = setup();
        assert_eq!(d.faults(), 0);
        assert!(d.last_fault().is_none());
        let mut driver = TestDriver::new(mem.clone(), 8);
        linux_setup(&mut d, &driver, 1 | feature::VERSION_1);
        let generation = r(&mut d, reg::CONFIG_GENERATION);
        driver.write_desc(0, DATA, 8, super::super::queue::DESC_F_NEXT, 0); // a loop
        driver.publish(0);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert_ne!(r(&mut d, reg::STATUS) & status::DEVICE_NEEDS_RESET, 0);
        assert_eq!(r(&mut d, reg::INTERRUPT_STATUS), INT_CONFIG_CHANGE);
        let fault = d.last_fault().expect("the fault is kept for the host");
        assert_eq!(fault.code(), "E0401");
        assert_eq!(fault.audience(), crate::error::Audience::Guest);
        assert_eq!(
            fault.context(),
            ["processing queue 0 of virtio device type 32343"]
        );
        assert!(fault.to_string().contains("loops"), "{fault}");
        assert_eq!(d.faults(), 1);
        assert_ne!(r(&mut d, reg::CONFIG_GENERATION), generation);
        assert!(irq.is_high());
        // Stopped: further notifications do nothing.
        driver.add_chain(&[(DATA, 1, false)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert!(driver.take_used().is_empty());
        // A reset clears everything, and the device works again.
        w(&mut d, reg::STATUS, 0);
        assert_eq!(r(&mut d, reg::STATUS), 0);
        assert!(!irq.is_high());
        assert_eq!(
            d.device().resets,
            2,
            "once in setup, as Linux does, and now"
        );
        let mut driver = TestDriver::new(mem.clone(), 8);
        linux_setup(&mut d, &driver, 1 | feature::VERSION_1);
        driver.add_chain(&[(DATA, 1, false), (DATA + 0x100, 1, true)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert_eq!(driver.take_used().len(), 1);
    }

    #[test]
    fn config_space_reaches_the_device_at_any_width() {
        let (mut d, _, _) = setup();
        d.write(reg::CONFIG + 2, &[0xab]);
        d.write(reg::CONFIG + 4, &0x1234_5678u32.to_le_bytes());
        let mut all = [0u8; 8];
        d.read(reg::CONFIG, &mut all);
        assert_eq!(all, [0, 0, 0xab, 0, 0x78, 0x56, 0x34, 0x12]);
        let mut out_of_range = [0xffu8; 4];
        d.read(reg::CONFIG + 0x10, &mut out_of_range);
        assert_eq!(out_of_range, [0; 4]);
    }

    /// Random register traffic, including notifications against random
    /// rings, from a shared transport on several threads: no panics, and the
    /// interrupt line always matches InterruptStatus.
    #[test]
    fn random_register_traffic_never_panics() {
        let (d, irq, mem) = setup();
        let d = Arc::new(Mutex::new(d));
        let threads: Vec<_> = (0..4u64)
            .map(|t| {
                let (d, irq, mem) = (d.clone(), irq.clone(), mem.clone());
                std::thread::spawn(move || {
                    let mut rng = Rng::new(0x0e00 + t);
                    for _ in 0..crate::testutil::scaled(20_000) {
                        let mut d = d.lock().unwrap();
                        let offset = match rng.below(3) {
                            0 => 4 * rng.below(0x48),
                            1 => rng.below(SIZE),
                            _ => [reg::STATUS, reg::QUEUE_NOTIFY, reg::QUEUE_READY]
                                [rng.below(3) as usize],
                        };
                        let len = [1usize, 2, 4, 8][rng.below(4) as usize];
                        if rng.below(2) == 0 {
                            d.write(offset, &rng.next_u64().to_le_bytes()[..len]);
                        } else {
                            let mut buf = [0u8; 8];
                            d.read(offset, &mut buf[..len]);
                        }
                        if rng.below(50) == 0 {
                            // Scribble on the rings too.
                            let at = RAM + rng.below(0x400);
                            let _ = mem.write(GuestAddress(at), &rng.next_u64().to_le_bytes());
                        }
                        assert_eq!(irq.is_high(), d.interrupt_status != 0);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
    }
}

//! The virtio entropy device (VIRTIO 1.2, section 5.4).
//!
//! The guest kernel needs randomness from its first moments, for address
//! layout randomisation, network stacks and keys, and a fresh VM has little
//! of its own. The entropy device fills whatever buffers the driver offers
//! with random bytes from the host. Linux uses it through `virtio-rng`,
//! feeding `/dev/hwrng` and the kernel's pool.
//!
//! It has one queue and no features or configuration. Each request is a
//! chain of device-writable buffers; the device fills as much as it will
//! (at most [`MAX_PER_REQUEST`]) and reports how many bytes it wrote.

use std::fs::File;
use std::io::Read;

use super::queue::{ChainWriter, Queue};
use super::{VirtioDevice, device_type};
use crate::error::{ErrorKind, Result};
use crate::memory::GuestMemory;

/// Most bytes handed out per request, so one guest request cannot make the
/// host spend unbounded time.
pub const MAX_PER_REQUEST: usize = 64 * 1024;
/// Queue size offered.
pub const QUEUE_SIZE: u16 = 64;

/// Where random bytes come from.
pub trait Entropy: Send {
    /// Fill `buf` with random bytes.
    fn fill(&mut self, buf: &mut [u8]) -> Result<()>;
}

/// The host operating system's generator, through `/dev/urandom` (present
/// on macOS and Linux). Opened on first use.
#[derive(Default)]
pub struct OsEntropy {
    file: Option<File>,
}

impl Entropy for OsEntropy {
    fn fill(&mut self, buf: &mut [u8]) -> Result<()> {
        if self.file.is_none() {
            self.file =
                Some(File::open("/dev/urandom").map_err(|_| ErrorKind::EntropyUnavailable)?);
        }
        let file = self.file.as_mut().ok_or(ErrorKind::EntropyUnavailable)?;
        file.read_exact(buf)
            .map_err(|_| ErrorKind::EntropyUnavailable.into())
    }
}

/// The entropy device.
pub struct Rng<E: Entropy> {
    entropy: E,
}

impl<E: Entropy> Rng<E> {
    /// A device drawing from `entropy`.
    pub fn new(entropy: E) -> Rng<E> {
        Rng { entropy }
    }
}

impl<E: Entropy> VirtioDevice for Rng<E> {
    fn device_type(&self) -> u32 {
        device_type::RNG
    }

    fn queue_max_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE]
    }

    fn process_queue(&mut self, _: usize, queue: &mut Queue, memory: &GuestMemory) -> Result<bool> {
        let mut used = false;
        let mut bytes = vec![0u8; MAX_PER_REQUEST];
        while let Some(chain) = queue.pop(memory)? {
            let n = chain.writable_len().min(MAX_PER_REQUEST as u64) as usize;
            self.entropy.fill(&mut bytes[..n])?;
            let mut writer = ChainWriter::new(memory, &chain);
            writer.write(&bytes[..n])?;
            queue.add_used(memory, chain.head, writer.written())?;
            used = true;
        }
        Ok(used)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::irq::RecordingIrq;
    use crate::memory::{GRANULE, GuestAddress};
    use crate::mmio::MmioDevice;
    use crate::virtio::mmio::{VirtioMmio, reg};
    use crate::virtio::test_driver::{RAM, TestDriver};
    use crate::virtio::{feature, status};

    /// Counts up from 1, so tests can see exactly what was written.
    struct Counting(u8);

    impl Entropy for Counting {
        fn fill(&mut self, buf: &mut [u8]) -> Result<()> {
            for b in buf {
                self.0 = self.0.wrapping_add(1);
                *b = self.0;
            }
            Ok(())
        }
    }

    fn w<D: VirtioDevice>(d: &mut VirtioMmio<D>, offset: u64, value: u32) {
        d.write(offset, &value.to_le_bytes());
    }

    fn running<E: Entropy>(entropy: E) -> (VirtioMmio<Rng<E>>, TestDriver, Arc<GuestMemory>) {
        let mem = Arc::new(GuestMemory::new(&[(GuestAddress(RAM), 128 * GRANULE)]).unwrap());
        let mut d = VirtioMmio::new(
            Rng::new(entropy),
            mem.clone(),
            Arc::new(RecordingIrq::new()),
        );
        let driver = TestDriver::new(mem.clone(), QUEUE_SIZE);
        w(&mut d, reg::STATUS, status::ACKNOWLEDGE | status::DRIVER);
        w(&mut d, reg::DRIVER_FEATURES_SEL, 1);
        w(
            &mut d,
            reg::DRIVER_FEATURES,
            (feature::VERSION_1 >> 32) as u32,
        );
        w(
            &mut d,
            reg::STATUS,
            status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK,
        );
        w(&mut d, reg::QUEUE_NUM, u32::from(QUEUE_SIZE));
        w(&mut d, reg::QUEUE_DESC_LOW, driver.desc as u32);
        w(&mut d, reg::QUEUE_DRIVER_LOW, driver.avail as u32);
        w(&mut d, reg::QUEUE_DEVICE_LOW, driver.used as u32);
        w(&mut d, reg::QUEUE_READY, 1);
        w(&mut d, reg::STATUS, 0xf);
        assert_eq!(d.status(), 0xf);
        (d, driver, mem)
    }

    const DATA: u64 = RAM + 0x10000;

    #[test]
    fn fills_the_buffers_it_is_given() {
        let (mut d, mut driver, mem) = running(Counting(0));
        let head = driver.add_chain(&[(DATA, 3, true), (DATA + 0x100, 2, true)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert_eq!(driver.take_used(), [(u32::from(head), 5)]);
        let mut a = [0u8; 3];
        let mut b = [0u8; 2];
        mem.read(GuestAddress(DATA), &mut a).unwrap();
        mem.read(GuestAddress(DATA + 0x100), &mut b).unwrap();
        assert_eq!((a, b), ([1, 2, 3], [4, 5]));
    }

    #[test]
    fn caps_each_request() {
        let (mut d, mut driver, _) = running(Counting(0));
        driver.add_chain(&[(DATA, 0x20000, true)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert_eq!(driver.take_used()[0].1, 64 * 1024, "64 KiB per request");
    }

    #[test]
    fn identifies_as_an_entropy_device() {
        let (mut d, _, _) = running(Counting(0));
        let mut id = [0u8; 4];
        d.read(reg::DEVICE_ID, &mut id);
        assert_eq!(
            u32::from_le_bytes(id),
            4,
            "virtio device ID 4: entropy source"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri isolates the host file system")]
    fn the_host_generator_works() {
        let (mut d, mut driver, mem) = running(OsEntropy::default());
        driver.add_chain(&[(DATA, 64, true)]);
        w(&mut d, reg::QUEUE_NOTIFY, 0);
        assert_eq!(driver.take_used()[0].1, 64);
        let mut out = [0u8; 64];
        mem.read(GuestAddress(DATA), &mut out).unwrap();
        assert!(
            out.iter().any(|&b| b != 0),
            "64 random bytes are not all zero"
        );
    }
}

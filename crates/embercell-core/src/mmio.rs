//! The MMIO bus: routes guest device accesses to emulated devices.
//!
//! Each device owns a range of guest physical addresses. A guest access is
//! handed to the device whose range holds the *whole* access, with the
//! address turned into an offset from the device's base. Accesses that hit no
//! device read as zero and ignore writes (counted, so they can be reported),
//! rather than crashing the VM: a guest probing for hardware is normal.

use std::sync::{Arc, Mutex};

use crate::error::{Error, ErrorKind, Result};

/// An emulated device reached through guest physical addresses.
///
/// `data` is always 1, 2, 4 or 8 bytes, little-endian. Offsets are relative
/// to the device's base and already checked to lie inside its range. Every
/// value the guest writes is untrusted.
pub trait MmioDevice: Send {
    /// A short name for logs.
    fn name(&self) -> &'static str;

    /// The guest reads `data.len()` bytes at `offset`. Fill `data`.
    fn read(&mut self, offset: u64, data: &mut [u8]);

    /// The guest writes `data` at `offset`.
    fn write(&mut self, offset: u64, data: &[u8]);
}

/// A device shared between the bus and whoever created it.
pub type SharedDevice = Arc<Mutex<dyn MmioDevice>>;

struct Slot {
    base: u64,
    len: u64,
    device: SharedDevice,
}

/// Routes guest accesses to devices by address.
#[derive(Default)]
pub struct MmioBus {
    /// Sorted by base, never overlapping.
    slots: Vec<Slot>,
}

/// What happened to an access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routed {
    /// A device handled it.
    Device,
    /// No device lives there: read as zero, write ignored.
    Unmapped,
}

fn check_size(len: usize) -> Result<()> {
    match len {
        1 | 2 | 4 | 8 => Ok(()),
        _ => Err(Error::from(ErrorKind::InvalidSize { len: len as u64 })),
    }
}

impl MmioBus {
    /// An empty bus.
    pub fn new() -> MmioBus {
        MmioBus::default()
    }

    /// Place `device` at `[base, base + len)`.
    pub fn insert(&mut self, base: u64, len: u64, device: SharedDevice) -> Result<()> {
        if len == 0 {
            return Err(Error::from(ErrorKind::InvalidSize { len }));
        }
        let end = base
            .checked_add(len)
            .ok_or(Error::from(ErrorKind::OutOfBounds { addr: base, len }))?;
        if self
            .slots
            .iter()
            .any(|s| base < s.base + s.len && s.base < end)
        {
            return Err(Error::from(ErrorKind::Overlap { start: base, len }));
        }
        let at = self.slots.partition_point(|s| s.base < base);
        self.slots.insert(at, Slot { base, len, device });
        Ok(())
    }

    fn find(&self, addr: u64, len: usize) -> Option<(&Slot, u64)> {
        let i = self
            .slots
            .partition_point(|s| s.base <= addr)
            .checked_sub(1)?;
        let slot = self.slots.get(i)?;
        let end = addr.checked_add(len as u64)?;
        (end <= slot.base + slot.len).then(|| (slot, addr - slot.base))
    }

    /// Route a guest read of `data.len()` bytes at `addr`.
    pub fn read(&self, addr: u64, data: &mut [u8]) -> Result<Routed> {
        check_size(data.len())?;
        match self.find(addr, data.len()) {
            Some((slot, offset)) => {
                lock(&slot.device).read(offset, data);
                Ok(Routed::Device)
            }
            None => {
                data.fill(0);
                Ok(Routed::Unmapped)
            }
        }
    }

    /// Route a guest write of `data` at `addr`.
    pub fn write(&self, addr: u64, data: &[u8]) -> Result<Routed> {
        check_size(data.len())?;
        match self.find(addr, data.len()) {
            Some((slot, offset)) => {
                lock(&slot.device).write(offset, data);
                Ok(Routed::Device)
            }
            None => Ok(Routed::Unmapped),
        }
    }
}

/// Lock a device, recovering it if another thread panicked while holding it:
/// a device's state is plain data, and one vCPU's panic must not wedge the
/// others.
fn lock(device: &SharedDevice) -> std::sync::MutexGuard<'_, dyn MmioDevice + 'static> {
    device
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Remembers the last access and answers reads with its offset.
    #[derive(Default)]
    struct Probe {
        writes: Vec<(u64, Vec<u8>)>,
    }

    impl MmioDevice for Probe {
        fn name(&self) -> &'static str {
            "probe"
        }
        fn read(&mut self, offset: u64, data: &mut [u8]) {
            let bytes = offset.to_le_bytes();
            data.copy_from_slice(&bytes[..data.len()]);
        }
        fn write(&mut self, offset: u64, data: &[u8]) {
            self.writes.push((offset, data.to_vec()));
        }
    }

    fn bus_with_probe() -> (MmioBus, Arc<Mutex<Probe>>) {
        let probe = Arc::new(Mutex::new(Probe::default()));
        let mut bus = MmioBus::new();
        bus.insert(0x1000, 0x100, probe.clone()).unwrap();
        (bus, probe)
    }

    #[test]
    fn devices_inserted_in_any_order_are_found() {
        struct Tag(u8);
        impl MmioDevice for Tag {
            fn name(&self) -> &'static str {
                "tag"
            }
            fn read(&mut self, _offset: u64, data: &mut [u8]) {
                data.fill(self.0);
            }
            fn write(&mut self, _offset: u64, _data: &[u8]) {}
        }
        let mut bus = MmioBus::new();
        for (i, base) in [0x3000u64, 0x1000, 0x5000, 0x2000, 0x4000]
            .into_iter()
            .enumerate()
        {
            bus.insert(base, 0x1000, Arc::new(Mutex::new(Tag(i as u8 + 1))))
                .unwrap();
        }
        for (base, tag) in [
            (0x1000u64, 2u8),
            (0x2000, 4),
            (0x3000, 1),
            (0x4000, 5),
            (0x5000, 3),
        ] {
            for addr in [base, base + 0xfff] {
                let mut b = [0u8; 1];
                assert_eq!(bus.read(addr, &mut b).unwrap(), Routed::Device);
                assert_eq!(b[0], tag, "device at {addr:#x}");
            }
        }
    }

    #[test]
    fn routes_by_offset() {
        let (bus, probe) = bus_with_probe();
        let mut data = [0u8; 4];
        assert_eq!(bus.read(0x1010, &mut data).unwrap(), Routed::Device);
        assert_eq!(u32::from_le_bytes(data), 0x10);
        bus.write(0x10fc, &[1, 2, 3, 4]).unwrap();
        assert_eq!(probe.lock().unwrap().writes, vec![(0xfc, vec![1, 2, 3, 4])]);
    }

    #[test]
    fn accesses_hanging_off_the_end_are_unmapped() {
        let (bus, probe) = bus_with_probe();
        let mut data = [0xffu8; 4];
        assert_eq!(bus.read(0x10fe, &mut data).unwrap(), Routed::Unmapped);
        assert_eq!(data, [0; 4]);
        assert_eq!(bus.write(0x0fff, &[1, 2]).unwrap(), Routed::Unmapped);
        assert_eq!(bus.read(u64::MAX, &mut [0u8; 8]).unwrap(), Routed::Unmapped);
        assert!(probe.lock().unwrap().writes.is_empty());
    }

    #[test]
    fn odd_sizes_are_refused() {
        let (bus, _) = bus_with_probe();
        assert!(bus.read(0x1000, &mut [0u8; 3]).is_err());
        assert!(bus.write(0x1000, &[]).is_err());
        assert!(bus.write(0x1000, &[0u8; 16]).is_err());
    }

    #[test]
    fn overlapping_devices_are_refused() {
        let (mut bus, probe) = bus_with_probe();
        assert!(bus.insert(0x10ff, 1, probe.clone()).is_err());
        assert!(bus.insert(0x0f00, 0x101, probe.clone()).is_err());
        assert!(bus.insert(0x1100, 0x100, probe.clone()).is_ok());
        assert!(bus.insert(0x0f00, 0x100, probe.clone()).is_ok());
        assert!(bus.insert(u64::MAX, 2, probe.clone()).is_err());
        assert!(bus.insert(0, 0, probe).is_err());
    }
}

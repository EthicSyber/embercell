//! Guest RAM, and the one checked path to it.
//!
//! This is the only module in the core allowed to use `unsafe`. It owns the
//! host allocations that back guest RAM, and every other module reaches them
//! only through [`GuestMemory::read`] and [`GuestMemory::write`].
//!
//! # Why the API copies instead of lending
//!
//! The guest's vCPUs can change guest RAM at any moment, including while a
//! device is reading it. If a device were handed a `&[u8]` into guest RAM, it
//! could check a value and then read it again after the guest changed it (a
//! time-of-check-to-time-of-use bug, the classic way to trick a device). So
//! this API never lends references: every read copies the bytes out once,
//! and the caller works only on its copy.
//!
//! # Why every byte is copied atomically
//!
//! Guest RAM is shared: the guest's vCPUs, and several host threads, can
//! read and write the same bytes at the same moment. In Rust's memory model,
//! two threads touching the same memory with ordinary loads and stores, one
//! of them writing, is undefined behaviour: the compiler may assume the
//! bytes cannot change and, for example, read them twice. So every copy goes
//! byte by byte through relaxed atomic operations ([`AtomicU8`]). Relaxed
//! byte atomics compile to plain byte loads and stores on ARM64 and x86-64,
//! so this costs nothing in correctness and little in speed; using one
//! access size everywhere also avoids mixed-size atomic accesses, which the
//! model does not allow to race. (Decision record 0002.)
//!
//! # Regions
//!
//! Guest RAM is one or more regions, each placed at a guest physical address.
//! Starts and lengths are multiples of [`GRANULE`] (16 KiB, the page size on
//! Apple Silicon, which also works for 4 KiB hosts). One access must lie
//! inside a single region: an access that crosses into another region or into
//! a gap is refused, like real hardware would fault.

use core::ptr::NonNull;
use core::sync::atomic::{AtomicU8, Ordering};
use std::alloc::{self, Layout};

use crate::error::{Error, ErrorKind, Result};

/// Alignment and size step for memory regions: 16 KiB.
pub const GRANULE: u64 = 16 * 1024;

/// Largest single region accepted: 64 GiB.
pub const MAX_REGION: u64 = 64 * 1024 * 1024 * 1024;

/// A guest physical address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GuestAddress(pub u64);

impl GuestAddress {
    /// `self + offset`, or `None` on overflow.
    pub fn checked_add(self, offset: u64) -> Option<GuestAddress> {
        self.0.checked_add(offset).map(GuestAddress)
    }
}

/// One block of guest RAM, backed by a zeroed, [`GRANULE`]-aligned host
/// allocation that lives as long as the region.
struct Region {
    start: u64,
    len: u64,
    host: NonNull<u8>,
}

impl Region {
    fn layout(len: u64) -> Result<Layout> {
        let size = usize::try_from(len).map_err(|_| Error::from(ErrorKind::InvalidSize { len }))?;
        Layout::from_size_align(size, GRANULE as usize)
            .map_err(|_| Error::from(ErrorKind::InvalidSize { len }))
    }

    fn new(start: u64, len: u64) -> Result<Region> {
        if len == 0 || len > MAX_REGION || len % GRANULE != 0 {
            return Err(Error::from(ErrorKind::InvalidSize { len }));
        }
        if start % GRANULE != 0 {
            return Err(Error::from(ErrorKind::Unaligned {
                value: start,
                align: GRANULE,
            }));
        }
        if start.checked_add(len).is_none() {
            return Err(Error::from(ErrorKind::OutOfBounds { addr: start, len }));
        }
        let layout = Self::layout(len)?;
        // SAFETY: `layout` has a non-zero size (checked above) and a valid,
        // power-of-two alignment (`Layout::from_size_align` succeeded).
        let ptr = unsafe { alloc::alloc_zeroed(layout) };
        let host = NonNull::new(ptr).ok_or(Error::from(ErrorKind::OutOfHostMemory { len }))?;
        Ok(Region { start, len, host })
    }

    fn end(&self) -> u64 {
        // Cannot overflow: checked in `Region::new`.
        self.start + self.len
    }

    /// The offset of `[addr, addr + len)` inside this region, if the whole
    /// access fits.
    fn offset_of(&self, addr: u64, len: u64) -> Option<usize> {
        let end = addr.checked_add(len)?;
        if addr >= self.start && end <= self.end() {
            // Fits in usize: the region's length does (checked at creation).
            Some((addr - self.start) as usize)
        } else {
            None
        }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // The layout was valid when the region was created, so it still is.
        if let Ok(layout) = Self::layout(self.len) {
            // SAFETY: `host` came from `alloc_zeroed` with this same layout
            // and is freed exactly once, here.
            unsafe { alloc::dealloc(self.host.as_ptr(), layout) };
        }
    }
}

/// A view of one region for a backend to map into the guest.
#[derive(Debug, Clone, Copy)]
pub struct RegionMapping {
    /// Guest physical address where the region starts.
    pub guest_start: GuestAddress,
    /// Length in bytes.
    pub len: u64,
    /// Host address of the backing memory. Getting it is safe; a backend that
    /// passes it to the hypervisor must not outlive the [`GuestMemory`].
    pub host: NonNull<u8>,
}

/// All of a guest's RAM.
///
/// Shared between vCPU threads and devices behind an `Arc`. All access goes
/// through [`read`](GuestMemory::read) and [`write`](GuestMemory::write),
/// which bounds-check and copy.
pub struct GuestMemory {
    /// Sorted by start address, never overlapping.
    regions: Vec<Region>,
}

// SAFETY: `GuestMemory` owns its allocations; the raw pointers are never
// handed out as references, only used for bounds-checked copies, so moving
// it to another thread is sound.
unsafe impl Send for GuestMemory {}
// SAFETY: concurrent `read`/`write`/`fill` calls touch guest RAM only through
// relaxed `AtomicU8` operations, so they never race in Rust's memory model.
// Guest RAM is shared with the guest anyway, which can change it at any
// time; callers get copies and treat every value as untrusted.
unsafe impl Sync for GuestMemory {}

impl GuestMemory {
    /// Create guest RAM from `(start, length)` pairs. Each must be a non-zero
    /// multiple of [`GRANULE`], at most [`MAX_REGION`], aligned, and not
    /// overlap another. The memory starts zeroed.
    pub fn new(layout: &[(GuestAddress, u64)]) -> Result<GuestMemory> {
        let mut regions: Vec<Region> = Vec::with_capacity(layout.len());
        for &(GuestAddress(start), len) in layout {
            let region = Region::new(start, len)?;
            let clash = regions
                .iter()
                .any(|r| region.start < r.end() && r.start < region.end());
            if clash {
                return Err(Error::from(ErrorKind::Overlap { start, len }));
            }
            regions.push(region);
        }
        regions.sort_by_key(|r| r.start);
        Ok(GuestMemory { regions })
    }

    /// Total bytes of guest RAM.
    pub fn size(&self) -> u64 {
        self.regions.iter().map(|r| r.len).sum()
    }

    /// The regions, for a backend to map into the guest.
    pub fn mappings(&self) -> impl Iterator<Item = RegionMapping> + '_ {
        self.regions.iter().map(|r| RegionMapping {
            guest_start: GuestAddress(r.start),
            len: r.len,
            host: r.host,
        })
    }

    /// Find the region and offset holding the whole access.
    fn locate(&self, addr: u64, len: u64) -> Result<(&Region, usize)> {
        // Regions are sorted: the only candidate is the last one starting at
        // or before `addr`.
        let i = self.regions.partition_point(|r| r.start <= addr);
        i.checked_sub(1)
            .and_then(|i| self.regions.get(i))
            .and_then(|r| r.offset_of(addr, len).map(|off| (r, off)))
            .ok_or(Error::from(ErrorKind::OutOfBounds { addr, len }))
    }

    /// Check that `[addr, addr + len)` lies inside one region of guest RAM,
    /// without touching it.
    pub fn check(&self, addr: GuestAddress, len: u64) -> Result<()> {
        self.locate(addr.0, len).map(|_| ())
    }

    /// The atomic byte at `off` in `region`.
    ///
    /// # Safety
    ///
    /// `off` must be less than the region's length.
    unsafe fn byte(region: &Region, off: usize) -> &AtomicU8 {
        // SAFETY: the caller keeps `off` inside the region's live allocation,
        // which lasts as long as `&region` does. Every access to guest RAM
        // from Rust goes through `AtomicU8` (this function is the only way
        // in), so no non-atomic access can race with it, and `u8` needs no
        // alignment.
        unsafe { AtomicU8::from_ptr(region.host.as_ptr().add(off)) }
    }

    /// Copy guest bytes at `addr` into `buf`.
    pub fn read(&self, addr: GuestAddress, buf: &mut [u8]) -> Result<()> {
        let (region, off) = self.locate(addr.0, buf.len() as u64)?;
        for (i, out) in buf.iter_mut().enumerate() {
            // SAFETY: `locate` proved `off + buf.len()` lies inside the region.
            *out = unsafe { Self::byte(region, off + i) }.load(Ordering::Relaxed);
        }
        Ok(())
    }

    /// Copy `data` into guest RAM at `addr`.
    pub fn write(&self, addr: GuestAddress, data: &[u8]) -> Result<()> {
        let (region, off) = self.locate(addr.0, data.len() as u64)?;
        for (i, &value) in data.iter().enumerate() {
            // SAFETY: `locate` proved `off + data.len()` lies inside the region.
            unsafe { Self::byte(region, off + i) }.store(value, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Fill `len` bytes at `addr` with `value`, without a source buffer.
    pub fn fill(&self, addr: GuestAddress, value: u8, len: u64) -> Result<()> {
        let (region, off) = self.locate(addr.0, len)?;
        // `locate` proved the range fits in the region, so in usize too.
        for i in 0..len as usize {
            // SAFETY: `locate` proved `off + len` lies inside the region.
            unsafe { Self::byte(region, off + i) }.store(value, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Read a little-endian `u8`, `u16`, `u32` or `u64`-sized value.
    pub fn read_le<const N: usize>(&self, addr: GuestAddress) -> Result<[u8; N]> {
        let mut bytes = [0u8; N];
        self.read(addr, &mut bytes)?;
        Ok(bytes)
    }

    /// Read a little-endian `u16`.
    pub fn read_u16(&self, addr: GuestAddress) -> Result<u16> {
        self.read_le::<2>(addr).map(u16::from_le_bytes)
    }

    /// Write a little-endian `u16`.
    pub fn write_u16(&self, addr: GuestAddress, value: u16) -> Result<()> {
        self.write(addr, &value.to_le_bytes())
    }

    /// Read a little-endian `u32`.
    pub fn read_u32(&self, addr: GuestAddress) -> Result<u32> {
        self.read_le::<4>(addr).map(u32::from_le_bytes)
    }

    /// Read a little-endian `u64`.
    pub fn read_u64(&self, addr: GuestAddress) -> Result<u64> {
        self.read_le::<8>(addr).map(u64::from_le_bytes)
    }

    /// Write a little-endian `u32`.
    pub fn write_u32(&self, addr: GuestAddress, value: u32) -> Result<()> {
        self.write(addr, &value.to_le_bytes())
    }

    /// Write a little-endian `u64`.
    pub fn write_u64(&self, addr: GuestAddress, value: u64) -> Result<()> {
        self.write(addr, &value.to_le_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng;

    const RAM: u64 = 0x4000_0000;

    fn two_regions() -> GuestMemory {
        GuestMemory::new(&[
            (GuestAddress(RAM), 4 * GRANULE),
            (GuestAddress(RAM + 8 * GRANULE), 2 * GRANULE),
        ])
        .unwrap()
    }

    #[test]
    fn starts_zeroed_and_round_trips() {
        let mem = two_regions();
        assert_eq!(mem.size(), 6 * GRANULE);
        assert_eq!(mem.read_u64(GuestAddress(RAM)).unwrap(), 0);
        mem.write_u64(GuestAddress(RAM + 8), 0x1122_3344_5566_7788)
            .unwrap();
        assert_eq!(
            mem.read_u64(GuestAddress(RAM + 8)).unwrap(),
            0x1122_3344_5566_7788
        );
        assert_eq!(mem.read_u32(GuestAddress(RAM + 8)).unwrap(), 0x5566_7788);
    }

    #[test]
    fn last_byte_of_a_region_is_reachable_and_the_next_is_not() {
        let mem = two_regions();
        let last = GuestAddress(RAM + 4 * GRANULE - 1);
        mem.write(last, &[0xab]).unwrap();
        assert_eq!(mem.read_le::<1>(last).unwrap(), [0xab]);
        assert!(
            mem.read_le::<2>(last).is_err(),
            "access ran past the region"
        );
        assert!(mem.read_le::<1>(GuestAddress(RAM + 4 * GRANULE)).is_err());
    }

    #[test]
    fn accesses_never_cross_into_another_region() {
        let mem = GuestMemory::new(&[
            (GuestAddress(RAM), GRANULE),
            (GuestAddress(RAM + GRANULE), GRANULE),
        ])
        .unwrap();
        assert!(mem.read_u32(GuestAddress(RAM + GRANULE - 2)).is_err());
        assert!(mem.read_u32(GuestAddress(RAM + GRANULE - 4)).is_ok());
    }

    #[test]
    fn bad_layouts_are_refused() {
        let g = GRANULE;
        assert_eq!(
            GuestMemory::new(&[(GuestAddress(RAM), 0)]).err(),
            Some(Error::from(ErrorKind::InvalidSize { len: 0 }))
        );
        assert!(GuestMemory::new(&[(GuestAddress(RAM), g + 1)]).is_err());
        assert!(GuestMemory::new(&[(GuestAddress(RAM + 1), g)]).is_err());
        assert!(GuestMemory::new(&[(GuestAddress(RAM), MAX_REGION + g)]).is_err());
        assert!(GuestMemory::new(&[(GuestAddress(u64::MAX - g + 1), g)]).is_err());
        assert_eq!(
            GuestMemory::new(&[(GuestAddress(RAM), 2 * g), (GuestAddress(RAM + g), g)]).err(),
            Some(Error::from(ErrorKind::Overlap {
                start: RAM + g,
                len: g
            }))
        );
    }

    #[test]
    fn overflowing_addresses_are_refused() {
        let mem = two_regions();
        let mut buf = [0u8; 16];
        assert!(mem.read(GuestAddress(u64::MAX - 3), &mut buf).is_err());
        assert!(mem.read(GuestAddress(0), &mut buf).is_err());
    }

    /// Randomized check against a simple model: an access succeeds exactly
    /// when it lies wholly inside one region, and never panics otherwise.
    #[test]
    fn random_accesses_match_the_model() {
        let mem = two_regions();
        let regions = [(RAM, 4 * GRANULE), (RAM + 8 * GRANULE, 2 * GRANULE)];
        let inside = |a: u64, l: u64| {
            a.checked_add(l)
                .is_some_and(|end| regions.iter().any(|&(s, n)| a >= s && end <= s + n))
        };
        let mut rng = Rng::new(0x0000_e1be_ce11);
        let mut buf = [0u8; 64];
        for _ in 0..crate::testutil::scaled(200_000) {
            let addr = match rng.below(4) {
                0 => rng.next_u64(),
                _ => RAM - 64 + rng.below(12 * GRANULE),
            };
            let len = rng.below(65);
            let ok = mem
                .read(GuestAddress(addr), &mut buf[..len as usize])
                .is_ok();
            assert_eq!(ok, inside(addr, len), "addr {addr:#x} len {len}");
        }
    }

    #[test]
    fn limits_and_address_arithmetic() {
        assert_eq!(MAX_REGION, 64 << 30, "64 GiB per region");
        assert_eq!(GRANULE, 16 << 10, "16 KiB, the Apple Silicon page size");
        assert_eq!(
            GuestAddress(0x1000).checked_add(0x10),
            Some(GuestAddress(0x1010))
        );
        assert_eq!(GuestAddress(u64::MAX).checked_add(1), None);
    }

    #[test]
    #[cfg_attr(miri, ignore = "64 MiB is slow to allocate under Miri")]
    fn large_regions_are_accepted() {
        let mem = GuestMemory::new(&[(GuestAddress(RAM), 64 << 20)]).unwrap();
        assert_eq!(mem.size(), 64 << 20);
        mem.write_u64(GuestAddress(RAM + (64 << 20) - 8), 7)
            .unwrap();
        assert_eq!(mem.read_u64(GuestAddress(RAM + (64 << 20) - 8)).unwrap(), 7);
    }

    #[test]
    fn shared_between_threads() {
        let mem = std::sync::Arc::new(two_regions());
        let writers: Vec<_> = (0..4u64)
            .map(|t| {
                let mem = mem.clone();
                std::thread::spawn(move || {
                    for i in 0..crate::testutil::scaled(1000) {
                        mem.write_u64(GuestAddress(RAM + t * 8), i).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        for t in 0..4u64 {
            assert_eq!(
                mem.read_u64(GuestAddress(RAM + t * 8)).unwrap(),
                crate::testutil::scaled(1000) - 1
            );
        }
    }
}

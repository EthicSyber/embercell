//! A stand-in for a guest's virtio driver, for tests: it lays out a split
//! virtqueue in guest memory and fills it the way Linux would, or the way a
//! hostile driver might.

use std::sync::Arc;

use super::queue::{DESC_F_NEXT, DESC_F_WRITE, Queue};
use crate::memory::{GuestAddress, GuestMemory};

/// Where test RAM starts.
pub const RAM: u64 = 0x4000_0000;

/// Where the driver puts its rings: the start of RAM.
const RINGS: u64 = RAM;

pub struct TestDriver {
    pub mem: Arc<GuestMemory>,
    pub size: u16,
    pub desc: u64,
    pub avail: u64,
    pub used: u64,
    next_desc: u16,
    avail_idx: u16,
    last_used: u16,
}

impl TestDriver {
    /// Rings for a queue of `size` entries, laid out at the start of RAM.
    pub fn new(mem: Arc<GuestMemory>, size: u16) -> TestDriver {
        Self::at(mem, size, RINGS)
    }

    /// Rings for a queue of `size` entries at `base`.
    pub fn at(mem: Arc<GuestMemory>, size: u16, base: u64) -> TestDriver {
        let n = u64::from(size);
        let desc = base;
        let avail = desc + 16 * n;
        let used = (avail + 6 + 2 * n + 3) & !3;
        // Start from clean rings.
        let end = used + 6 + 8 * n;
        mem.write(GuestAddress(base), &vec![0u8; (end - base) as usize])
            .unwrap();
        TestDriver {
            mem,
            size,
            desc,
            avail,
            used,
            next_desc: 0,
            avail_idx: 0,
            last_used: 0,
        }
    }

    /// A device-side queue pointed at these rings, ready to use.
    pub fn queue(&self) -> Queue {
        let mut q = Queue::new(self.size);
        q.desc_table = self.desc;
        q.avail_ring = self.avail;
        q.used_ring = self.used;
        q.ready = true;
        q
    }

    pub fn write_desc(&self, index: u16, addr: u64, len: u32, flags: u16, next: u16) {
        let at = GuestAddress(self.desc + 16 * u64::from(index));
        let mut raw = [0u8; 16];
        raw[0..8].copy_from_slice(&addr.to_le_bytes());
        raw[8..12].copy_from_slice(&len.to_le_bytes());
        raw[12..14].copy_from_slice(&flags.to_le_bytes());
        raw[14..16].copy_from_slice(&next.to_le_bytes());
        self.mem.write(at, &raw).unwrap();
    }

    /// Put `head` in the next available slot and publish it.
    pub fn publish(&mut self, head: u16) {
        let slot = u64::from(self.avail_idx % self.size);
        self.mem
            .write_u16(GuestAddress(self.avail + 4 + 2 * slot), head)
            .unwrap();
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.set_avail_idx(self.avail_idx);
    }

    pub fn set_avail_idx(&self, idx: u16) {
        self.mem
            .write_u16(GuestAddress(self.avail + 2), idx)
            .unwrap();
    }

    pub fn set_avail_flags(&self, flags: u16) {
        self.mem.write_u16(GuestAddress(self.avail), flags).unwrap();
    }

    /// Write a well-formed chain of `(address, length, device-writable)`
    /// buffers using fresh descriptors, and publish it. Returns its head.
    pub fn add_chain(&mut self, buffers: &[(u64, u32, bool)]) -> u16 {
        let head = self.next_desc;
        for (i, &(addr, len, writable)) in buffers.iter().enumerate() {
            let index = self.next_desc;
            self.next_desc = (self.next_desc + 1) % self.size;
            let last = i + 1 == buffers.len();
            let flags =
                if writable { DESC_F_WRITE } else { 0 } | if last { 0 } else { DESC_F_NEXT };
            self.write_desc(index, addr, len, flags, self.next_desc);
        }
        self.publish(head);
        head
    }

    /// Everything the device has put in the used ring since the last call:
    /// (head, bytes written).
    pub fn take_used(&mut self) -> Vec<(u32, u32)> {
        let idx = self.mem.read_u16(GuestAddress(self.used + 2)).unwrap();
        let mut out = Vec::new();
        while self.last_used != idx {
            let slot = u64::from(self.last_used % self.size);
            let at = self.used + 4 + 8 * slot;
            let id = self.mem.read_u32(GuestAddress(at)).unwrap();
            let len = self.mem.read_u32(GuestAddress(at + 4)).unwrap();
            out.push((id, len));
            self.last_used = self.last_used.wrapping_add(1);
        }
        out
    }
}

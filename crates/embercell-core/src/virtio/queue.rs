//! Split virtqueues (VIRTIO 1.2, section 2.7).
//!
//! A split virtqueue is three tables in guest memory, all set up by the
//! driver:
//!
//! ```text
//! descriptor table   size × 16 bytes:  addr u64 · len u32 · flags u16 · next u16
//! available ring     flags u16 · idx u16 · ring[size] u16        (driver → device)
//! used ring          flags u16 · idx u16 · ring[size] {id u32, len u32}
//!                                                                (device → driver)
//! ```
//!
//! The driver describes a request as a *chain* of descriptors linked by
//! `next`: first the buffers the device reads, then the ones it writes. It
//! puts the chain's first index in the available ring and bumps `idx`. The
//! device takes it ([`Queue::pop`]), does the work, and puts the head index
//! and the number of bytes it wrote in the used ring ([`Queue::add_used`]).
//!
//! Everything here is guest-controlled. [`Queue::pop`] copies every
//! descriptor of a chain out of guest memory once, then checks it: indices
//! in range, no loops, no more descriptors than the ring holds, readable
//! before writable, every buffer inside guest RAM, total length within
//! 4 GiB. Devices only ever see the checked copy.

use std::sync::atomic::{Ordering, fence};

use crate::error::{Error, ErrorKind, QueueFault, QueueTable, Result};
use crate::memory::{GuestAddress, GuestMemory};

/// The largest queue the specification allows.
pub const MAX_SIZE: u16 = 32768;

/// Descriptor flag: the chain continues at `next`.
pub const DESC_F_NEXT: u16 = 1;
/// Descriptor flag: the device writes this buffer (otherwise it reads it).
pub const DESC_F_WRITE: u16 = 2;
/// Descriptor flag: the buffer is a table of further descriptors. Only
/// allowed if the device offers `VIRTIO_F_INDIRECT_DESC`, which embercell
/// does not yet.
pub const DESC_F_INDIRECT: u16 = 4;
/// Available-ring flag: the driver does not want an interrupt when buffers
/// are used.
pub const AVAIL_F_NO_INTERRUPT: u16 = 1;

const DESC_SIZE: u64 = 16;

#[track_caller]
fn invalid(fault: QueueFault) -> Error {
    ErrorKind::InvalidQueue(fault).into()
}

/// One buffer of a chain, checked to lie inside guest RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Buffer {
    /// Guest address.
    pub addr: GuestAddress,
    /// Length in bytes.
    pub len: u32,
}

/// A request taken from the available ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescriptorChain {
    /// Index of the first descriptor, which goes back in the used ring.
    pub head: u16,
    /// Buffers the device reads, in order.
    pub readable: Vec<Buffer>,
    /// Buffers the device writes, in order.
    pub writable: Vec<Buffer>,
}

impl DescriptorChain {
    /// Total bytes the device may read.
    pub fn readable_len(&self) -> u64 {
        self.readable.iter().map(|b| u64::from(b.len)).sum()
    }

    /// Total bytes the device may write.
    pub fn writable_len(&self) -> u64 {
        self.writable.iter().map(|b| u64::from(b.len)).sum()
    }
}

/// One virtqueue's device-side state.
#[derive(Debug, Clone)]
pub struct Queue {
    max_size: u16,
    /// Number of entries, set by the driver.
    pub size: u16,
    /// The driver has finished setting the queue up.
    pub ready: bool,
    /// Guest address of the descriptor table.
    pub desc_table: u64,
    /// Guest address of the available ring.
    pub avail_ring: u64,
    /// Guest address of the used ring.
    pub used_ring: u64,
    next_avail: u16,
    next_used: u16,
}

impl Queue {
    /// A queue that may hold up to `max_size` entries.
    pub fn new(max_size: u16) -> Queue {
        Queue {
            max_size,
            size: max_size,
            ready: false,
            desc_table: 0,
            avail_ring: 0,
            used_ring: 0,
            next_avail: 0,
            next_used: 0,
        }
    }

    /// The most entries this queue may have.
    pub fn max_size(&self) -> u16 {
        self.max_size
    }

    /// Back to the state before the driver set the queue up.
    pub fn reset(&mut self) {
        *self = Queue::new(self.max_size);
    }

    /// Check the driver's setup: a power-of-two size no larger than the
    /// maximum, aligned tables, all inside guest RAM.
    pub fn validate(&self, memory: &GuestMemory) -> Result<()> {
        let size = u64::from(self.size);
        if self.size == 0 || self.size > self.max_size || !self.size.is_power_of_two() {
            return Err(invalid(QueueFault::BadSize {
                size: self.size,
                max: self.max_size,
            }));
        }
        let tables = [
            (
                QueueTable::Descriptors,
                self.desc_table,
                16,
                DESC_SIZE * size,
            ),
            (QueueTable::Available, self.avail_ring, 2, 4 + 2 * size + 2),
            (QueueTable::Used, self.used_ring, 4, 4 + 8 * size + 2),
        ];
        for (table, addr, align, len) in tables {
            if addr % align != 0 {
                return Err(invalid(QueueFault::MisalignedTable { table, addr }));
            }
            memory
                .check(GuestAddress(addr), len)
                .map_err(|_| invalid(QueueFault::TableOutsideRam { table, addr }))?;
        }
        Ok(())
    }

    fn slot(&self, index: u16) -> u64 {
        // `size` is a power of two (checked in `validate`).
        u64::from(index & (self.size - 1))
    }

    /// Take the next request from the available ring, or `None` if there is
    /// none. An error means the driver broke the rules and the queue cannot
    /// be trusted until a reset.
    pub fn pop(&mut self, memory: &GuestMemory) -> Result<Option<DescriptorChain>> {
        if !self.ready || self.size == 0 {
            return Ok(None);
        }
        let avail_idx = memory.read_u16(GuestAddress(self.avail_ring + 2))?;
        let pending = avail_idx.wrapping_sub(self.next_avail);
        if pending == 0 {
            return Ok(None);
        }
        if pending > self.size {
            return Err(invalid(QueueFault::AvailIndexAhead {
                avail_idx,
                next: self.next_avail,
                size: self.size,
            }));
        }
        // Read the ring entry only after seeing the index that published it.
        fence(Ordering::Acquire);
        let entry = GuestAddress(self.avail_ring + 4 + 2 * self.slot(self.next_avail));
        let head = memory.read_u16(entry)?;
        self.next_avail = self.next_avail.wrapping_add(1);
        self.read_chain(memory, head).map(Some)
    }

    fn read_chain(&self, memory: &GuestMemory, head: u16) -> Result<DescriptorChain> {
        let mut chain = DescriptorChain {
            head,
            readable: Vec::new(),
            writable: Vec::new(),
        };
        let mut index = head;
        let mut total: u64 = 0;
        for _ in 0..self.size {
            if index >= self.size {
                return Err(invalid(QueueFault::DescriptorOutOfRange {
                    index,
                    size: self.size,
                }));
            }
            // One copy of the descriptor; only the copy is used from here.
            let mut raw = [0u8; 16];
            memory.read(
                GuestAddress(self.desc_table + DESC_SIZE * u64::from(index)),
                &mut raw,
            )?;
            let addr = u64::from_le_bytes(raw[0..8].try_into().unwrap_or_default());
            let len = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
            let flags = u16::from_le_bytes([raw[12], raw[13]]);
            let next = u16::from_le_bytes([raw[14], raw[15]]);

            if flags & DESC_F_INDIRECT != 0 {
                return Err(invalid(QueueFault::IndirectNotOffered { index }));
            }
            total += u64::from(len);
            if total > u64::from(u32::MAX) {
                return Err(invalid(QueueFault::ChainTooLong { head }));
            }
            memory
                .check(GuestAddress(addr), u64::from(len))
                .map_err(|_| invalid(QueueFault::BufferOutsideRam { index, addr, len }))?;
            let buffer = Buffer {
                addr: GuestAddress(addr),
                len,
            };
            if flags & DESC_F_WRITE != 0 {
                chain.writable.push(buffer);
            } else if chain.writable.is_empty() {
                chain.readable.push(buffer);
            } else {
                return Err(invalid(QueueFault::ReadableAfterWritable { index }));
            }
            if flags & DESC_F_NEXT == 0 {
                return Ok(chain);
            }
            index = next;
        }
        Err(invalid(QueueFault::ChainLoops {
            head,
            size: self.size,
        }))
    }

    /// Return a request to the driver: chain `head`, of which the device
    /// wrote `written` bytes.
    pub fn add_used(&mut self, memory: &GuestMemory, head: u16, written: u32) -> Result<()> {
        let entry = self.used_ring + 4 + 8 * self.slot(self.next_used);
        memory.write_u32(GuestAddress(entry), u32::from(head))?;
        memory.write_u32(GuestAddress(entry + 4), written)?;
        // The entry must be visible before the index that publishes it.
        fence(Ordering::Release);
        self.next_used = self.next_used.wrapping_add(1);
        memory.write_u16(GuestAddress(self.used_ring + 2), self.next_used)
    }

    /// Whether the driver wants an interrupt for used buffers right now.
    pub fn should_notify(&self, memory: &GuestMemory) -> Result<bool> {
        let flags = memory.read_u16(GuestAddress(self.avail_ring))?;
        Ok(flags & AVAIL_F_NO_INTERRUPT == 0)
    }
}

/// Reads a chain's readable buffers as one stream of bytes.
pub struct ChainReader<'a> {
    memory: &'a GuestMemory,
    buffers: &'a [Buffer],
    index: usize,
    offset: u32,
}

impl<'a> ChainReader<'a> {
    /// A reader over `chain`'s readable buffers.
    pub fn new(memory: &'a GuestMemory, chain: &'a DescriptorChain) -> ChainReader<'a> {
        ChainReader {
            memory,
            buffers: &chain.readable,
            index: 0,
            offset: 0,
        }
    }

    /// Bytes not yet read.
    pub fn remaining(&self) -> u64 {
        let rest: u64 = self
            .buffers
            .iter()
            .skip(self.index)
            .map(|b| u64::from(b.len))
            .sum();
        rest - u64::from(self.offset)
    }

    /// Read up to `out.len()` bytes; returns how many were read.
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let mut done = 0;
        while done < out.len() {
            let Some(buffer) = self.buffers.get(self.index) else {
                break;
            };
            let left = (buffer.len - self.offset) as usize;
            if left == 0 {
                self.index += 1;
                self.offset = 0;
                continue;
            }
            let n = left.min(out.len() - done);
            let at = GuestAddress(buffer.addr.0 + u64::from(self.offset));
            self.memory.read(at, &mut out[done..done + n])?;
            done += n;
            self.offset += n as u32;
        }
        Ok(done)
    }

    /// Read exactly `out.len()` bytes, or fail if the chain is too short.
    pub fn read_exact(&mut self, out: &mut [u8]) -> Result<()> {
        let got = self.remaining();
        if self.read(out)? == out.len() {
            Ok(())
        } else {
            Err(invalid(QueueFault::RequestTooShort {
                needed: out.len() as u64,
                got,
            }))
        }
    }
}

/// Writes a chain's writable buffers as one stream of bytes.
pub struct ChainWriter<'a> {
    memory: &'a GuestMemory,
    buffers: &'a [Buffer],
    index: usize,
    offset: u32,
    written: u32,
}

impl<'a> ChainWriter<'a> {
    /// A writer over `chain`'s writable buffers.
    pub fn new(memory: &'a GuestMemory, chain: &'a DescriptorChain) -> ChainWriter<'a> {
        ChainWriter {
            memory,
            buffers: &chain.writable,
            index: 0,
            offset: 0,
            written: 0,
        }
    }

    /// Bytes of room left.
    pub fn remaining(&self) -> u64 {
        let rest: u64 = self
            .buffers
            .iter()
            .skip(self.index)
            .map(|b| u64::from(b.len))
            .sum();
        rest - u64::from(self.offset)
    }

    /// Bytes written so far: what goes in the used ring.
    pub fn written(&self) -> u32 {
        self.written
    }

    /// Write as much of `data` as fits; returns how many bytes were written.
    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        let mut done = 0;
        while done < data.len() {
            let Some(buffer) = self.buffers.get(self.index) else {
                break;
            };
            let left = (buffer.len - self.offset) as usize;
            if left == 0 {
                self.index += 1;
                self.offset = 0;
                continue;
            }
            let n = left.min(data.len() - done);
            let at = GuestAddress(buffer.addr.0 + u64::from(self.offset));
            self.memory.write(at, &data[done..done + n])?;
            done += n;
            self.offset += n as u32;
            // Chains are at most 4 GiB (checked in `pop`), so this fits.
            self.written += n as u32;
        }
        Ok(done)
    }

    /// Write all of `data`, or fail if the chain has too little room.
    pub fn write_all(&mut self, data: &[u8]) -> Result<()> {
        let room = self.remaining();
        if self.write(data)? == data.len() {
            Ok(())
        } else {
            Err(invalid(QueueFault::NoRoomForReply {
                needed: data.len() as u64,
                room,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::memory::GRANULE;
    use crate::testutil::Rng;
    use crate::virtio::test_driver::{RAM, TestDriver};

    fn memory() -> Arc<GuestMemory> {
        Arc::new(GuestMemory::new(&[(GuestAddress(RAM), 64 * GRANULE)]).unwrap())
    }

    const DATA: u64 = RAM + 0x8000;

    /// Which queue fault a result holds.
    fn queue_fault(result: Result<impl core::fmt::Debug>) -> QueueFault {
        match result.as_ref().map_err(|e| e.kind()) {
            Err(crate::error::ErrorKind::InvalidQueue(f)) => f.clone(),
            _ => panic!("expected a queue fault, got {result:?}"),
        }
    }

    #[test]
    fn tables_may_end_exactly_at_the_end_of_ram() {
        let mem = memory();
        let end = RAM + 64 * GRANULE;
        let size = 8u64; // tables of 128, 22 and 70 bytes
        let mut q = Queue::new(8);
        let mut place = |desc: u64, avail: u64, used: u64| {
            q.desc_table = desc;
            q.avail_ring = avail;
            q.used_ring = used;
            q.validate(&mem)
        };
        let (desc, avail, used) = (RAM, RAM + 0x1000, RAM + 0x2000);
        assert!(place(desc, avail, used).is_ok());
        assert!(
            place(end - 16 * size, avail, used).is_ok(),
            "descriptors to the last byte"
        );
        assert!(place(end - 16 * size + 16, avail, used).is_err());
        assert!(
            place(desc, end - (6 + 2 * size), used).is_ok(),
            "available ring to the last byte"
        );
        assert!(place(desc, end - (6 + 2 * size) + 2, used).is_err());
        assert!(
            place(desc, avail, end - 72).is_ok(),
            "used ring with 2 bytes to spare"
        );
        assert!(
            place(desc, avail, end - 68).is_err(),
            "used ring 2 bytes short"
        );
        // Larger queues need proportionally larger tables.
        let mut q = Queue::new(64);
        q.desc_table = end - 16 * 32;
        q.avail_ring = avail;
        q.used_ring = used;
        assert!(q.validate(&mem).is_err(), "64 descriptors need 1 KiB");
    }

    #[test]
    fn a_queue_that_is_not_ready_gives_nothing() {
        let mem = memory();
        let mut driver = TestDriver::new(mem.clone(), 8);
        let mut queue = driver.queue();
        driver.add_chain(&[(DATA, 4, false)]);
        queue.ready = false;
        assert_eq!(queue.pop(&mem).unwrap(), None);
        queue.ready = true;
        assert!(queue.pop(&mem).unwrap().is_some());
    }

    #[test]
    fn a_full_ring_of_requests_is_accepted() {
        let mem = memory();
        let mut driver = TestDriver::new(mem.clone(), 8);
        let mut queue = driver.queue();
        for i in 0..8 {
            driver.add_chain(&[(DATA + i * 0x10, 4, false)]);
        }
        for _ in 0..8 {
            assert!(queue.pop(&mem).unwrap().is_some());
        }
        assert_eq!(queue.pop(&mem).unwrap(), None);
    }

    #[test]
    fn chains_are_limited_to_4_gib_in_total() {
        // One buffer of exactly u32::MAX bytes is not too long; it is
        // outside RAM.
        let mem = memory();
        let mut driver = TestDriver::new(mem.clone(), 8);
        let mut queue = driver.queue();
        driver.add_chain(&[(DATA, u32::MAX, false)]);
        assert!(matches!(
            queue_fault(queue.pop(&mem)),
            QueueFault::BufferOutsideRam { .. }
        ));
    }

    #[test]
    #[cfg_attr(miri, ignore = "32 MiB of guest RAM is slow under Miri")]
    fn chains_of_more_than_4_gib_are_refused() {
        // 256 descriptors all naming the same 16 MiB + 1 buffer: each one is
        // inside RAM, but together they claim more than 4 GiB.
        let mem = Arc::new(GuestMemory::new(&[(GuestAddress(RAM), 32 << 20)]).unwrap());
        let mut driver = TestDriver::new(mem.clone(), 256);
        let mut queue = driver.queue();
        let len = (16 << 20) + 1;
        for i in 0..256u16 {
            let flags = if i < 255 { DESC_F_NEXT } else { 0 };
            driver.write_desc(i, RAM + (8 << 20), len, flags, i + 1);
        }
        driver.publish(0);
        assert_eq!(
            queue_fault(queue.pop(&mem)),
            QueueFault::ChainTooLong { head: 0 }
        );
    }

    #[test]
    fn readers_and_writers_track_partial_progress() {
        let mem = memory();
        let mut driver = TestDriver::new(mem.clone(), 8);
        let mut queue = driver.queue();
        mem.write(GuestAddress(DATA), b"hello").unwrap();
        mem.write(GuestAddress(DATA + 0x100), b"abc").unwrap();
        driver.add_chain(&[
            (DATA, 5, false),
            (DATA + 0x100, 3, false),
            (DATA + 0x200, 4, true),
            (DATA + 0x300, 2, true),
        ]);
        let chain = queue.pop(&mem).unwrap().unwrap();
        let mut reader = ChainReader::new(&mem, &chain);
        let mut got = Vec::new();
        let mut piece = [0u8; 2];
        let mut left = Vec::new();
        loop {
            left.push(reader.remaining());
            let n = reader.read(&mut piece).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&piece[..n]);
        }
        assert_eq!(got, b"helloabc");
        assert_eq!(left, [8, 6, 4, 2, 0]);

        let mut writer = ChainWriter::new(&mem, &chain);
        assert_eq!(writer.remaining(), 6);
        writer.write(b"xyz").unwrap();
        assert_eq!((writer.remaining(), writer.written()), (3, 3));
        writer.write(b"uvw").unwrap();
        assert_eq!((writer.remaining(), writer.written()), (0, 6));
        assert_eq!(
            &mem.read_le::<4>(GuestAddress(DATA + 0x200)).unwrap(),
            b"xyzu"
        );
        let mut tail = [0u8; 2];
        mem.read(GuestAddress(DATA + 0x300), &mut tail).unwrap();
        assert_eq!(&tail, b"vw");
    }

    #[test]
    fn takes_requests_in_order_and_returns_them() {
        let mem = memory();
        let mut driver = TestDriver::new(mem.clone(), 8);
        let mut queue = driver.queue();
        assert_eq!(queue.pop(&mem).unwrap(), None, "nothing yet");

        let a = driver.add_chain(&[(DATA, 16, false), (DATA + 0x100, 32, true)]);
        let b = driver.add_chain(&[(DATA + 0x200, 4, true)]);
        let first = queue.pop(&mem).unwrap().unwrap();
        assert_eq!(first.head, a);
        assert_eq!(
            first.readable,
            [Buffer {
                addr: GuestAddress(DATA),
                len: 16
            }]
        );
        assert_eq!(
            first.writable,
            [Buffer {
                addr: GuestAddress(DATA + 0x100),
                len: 32
            }]
        );
        let second = queue.pop(&mem).unwrap().unwrap();
        assert_eq!(second.head, b);
        assert_eq!(queue.pop(&mem).unwrap(), None);

        queue.add_used(&mem, b, 4).unwrap();
        queue.add_used(&mem, a, 32).unwrap();
        assert_eq!(driver.take_used(), [(u32::from(b), 4), (u32::from(a), 32)]);
    }

    #[test]
    #[cfg_attr(miri, ignore = "70,000 requests are too slow under Miri")]
    fn indices_wrap_around_past_65535() {
        let mem = memory();
        let mut driver = TestDriver::new(mem.clone(), 4);
        let mut queue = driver.queue();
        for i in 0..70_000u32 {
            let head = driver.add_chain(&[(DATA, 8, true)]);
            let chain = queue.pop(&mem).unwrap().unwrap();
            assert_eq!(chain.head, head);
            queue.add_used(&mem, head, i % 8).unwrap();
            assert_eq!(driver.take_used(), [(u32::from(head), i % 8)]);
        }
    }

    #[test]
    fn reader_and_writer_cross_buffer_boundaries() {
        let mem = memory();
        let mut driver = TestDriver::new(mem.clone(), 8);
        let mut queue = driver.queue();
        mem.write(GuestAddress(DATA), b"hello ").unwrap();
        mem.write(GuestAddress(DATA + 0x100), b"world").unwrap();
        driver.add_chain(&[
            (DATA, 6, false),
            (DATA + 0x100, 5, false),
            (DATA + 0x200, 3, true),
            (DATA + 0x300, 10, true),
        ]);
        let chain = queue.pop(&mem).unwrap().unwrap();
        let mut reader = ChainReader::new(&mem, &chain);
        assert_eq!(reader.remaining(), 11);
        let mut text = [0u8; 11];
        reader.read_exact(&mut text).unwrap();
        assert_eq!(&text, b"hello world");
        assert!(reader.read_exact(&mut [0u8; 1]).is_err(), "nothing left");

        let mut writer = ChainWriter::new(&mem, &chain);
        assert_eq!(writer.remaining(), 13);
        writer.write_all(b"HELLO WORLD").unwrap();
        assert_eq!(writer.written(), 11);
        assert!(writer.write_all(b"!!!").is_err(), "only 2 bytes left");
        assert_eq!(writer.written(), 13, "what fitted was written");
        let mut out = [0u8; 3];
        mem.read(GuestAddress(DATA + 0x200), &mut out).unwrap();
        assert_eq!(&out, b"HEL");
        let mut out = [0u8; 10];
        mem.read(GuestAddress(DATA + 0x300), &mut out).unwrap();
        assert_eq!(&out, b"LO WORLD!!");
    }

    #[test]
    fn honours_the_no_interrupt_flag() {
        let mem = memory();
        let driver = TestDriver::new(mem.clone(), 8);
        let queue = driver.queue();
        assert!(queue.should_notify(&mem).unwrap());
        driver.set_avail_flags(AVAIL_F_NO_INTERRUPT);
        assert!(!queue.should_notify(&mem).unwrap());
    }

    #[test]
    fn validate_refuses_bad_setups() {
        let mem = memory();
        let good = TestDriver::new(mem.clone(), 8).queue();
        assert!(good.validate(&mem).is_ok());
        let bad = |f: &dyn Fn(&mut Queue)| {
            let mut q = good.clone();
            f(&mut q);
            q.validate(&mem).is_err()
        };
        assert!(bad(&|q| q.size = 0));
        assert!(bad(&|q| q.size = 6), "not a power of two");
        assert!(bad(&|q| q.size = 16), "more than the maximum");
        assert!(bad(&|q| q.desc_table += 8));
        assert!(bad(&|q| q.avail_ring += 1));
        assert!(bad(&|q| q.used_ring += 2));
        assert!(
            bad(&|q| q.used_ring = RAM + 64 * GRANULE - 16),
            "runs off the end of RAM"
        );
        assert!(bad(&|q| q.desc_table = 0x1000), "not RAM at all");
    }

    #[test]
    fn refuses_broken_chains() {
        let mem = memory();
        type Case<'a> = (&'a str, &'a dyn Fn(&mut TestDriver));
        let cases: [Case; 7] = [
            ("loop", &|d| {
                d.write_desc(0, DATA, 8, DESC_F_NEXT, 1);
                d.write_desc(1, DATA, 8, DESC_F_NEXT, 0);
                d.publish(0);
            }),
            ("next out of range", &|d| {
                d.write_desc(0, DATA, 8, DESC_F_NEXT, 99);
                d.publish(0);
            }),
            ("head out of range", &|d| d.publish(8)),
            ("indirect", &|d| {
                d.write_desc(0, DATA, 16, DESC_F_INDIRECT, 0);
                d.publish(0);
            }),
            ("outside RAM", &|d| {
                d.write_desc(0, 0x10, 8, 0, 0);
                d.publish(0);
            }),
            ("readable after writable", &|d| {
                d.write_desc(0, DATA, 8, DESC_F_WRITE | DESC_F_NEXT, 1);
                d.write_desc(1, DATA, 8, 0, 0);
                d.publish(0);
            }),
            ("over 4 GiB", &|d| {
                d.write_desc(0, DATA, u32::MAX, DESC_F_NEXT, 1);
                d.write_desc(1, DATA, 8, 0, 0);
                d.publish(0);
            }),
        ];
        for (name, setup) in cases {
            let mut driver = TestDriver::new(mem.clone(), 8);
            let mut queue = driver.queue();
            setup(&mut driver);
            let err = queue.pop(&mem).unwrap_err();
            assert!(
                matches!(err.kind(), ErrorKind::InvalidQueue(_)),
                "{name}: {err:?}"
            );
            assert_eq!(err.audience(), crate::error::Audience::Guest);
        }
        // The available index running more than a ring's worth ahead.
        let driver = TestDriver::new(mem.clone(), 8);
        let mut queue = driver.queue();
        driver.set_avail_idx(9);
        assert_eq!(
            queue.pop(&mem).unwrap_err().kind(),
            &ErrorKind::InvalidQueue(QueueFault::AvailIndexAhead {
                avail_idx: 9,
                next: 0,
                size: 8
            })
        );
    }

    /// Random descriptor tables and rings, as a hostile driver might write
    /// them: `pop` always answers (a chain, nothing, or an error), never
    /// panics or spins, and every chain it accepts obeys the rules.
    #[test]
    fn random_rings_never_panic() {
        let mem = memory();
        let mut rng = Rng::new(0x0019_5eed);
        let (mut chains, mut refused) = (0u32, 0u32);
        for _ in 0..crate::testutil::scaled(20_000) {
            let mut driver = TestDriver::new(mem.clone(), 8);
            let mut queue = driver.queue();
            for i in 0..8 {
                let addr = match rng.below(3) {
                    0 => rng.next_u64(),
                    _ => DATA + rng.below(0x4000),
                };
                let len = match rng.below(3) {
                    0 => rng.next_u64() as u32,
                    _ => rng.below(0x200) as u32,
                };
                let flags = rng.below(8) as u16;
                let next = rng.below(10) as u16;
                driver.write_desc(i, addr, len, flags, next);
            }
            for _ in 0..1 + rng.below(4) {
                driver.publish(rng.below(10) as u16);
            }
            if rng.below(4) == 0 {
                driver.set_avail_idx(rng.next_u64() as u16);
            }
            for _ in 0..12 {
                match queue.pop(&mem) {
                    Ok(Some(chain)) => {
                        chains += 1;
                        assert!(chain.head < 8);
                        assert!(chain.readable.len() + chain.writable.len() <= 8);
                        assert!(chain.readable_len() + chain.writable_len() <= u64::from(u32::MAX));
                        for b in chain.readable.iter().chain(&chain.writable) {
                            assert!(mem.check(b.addr, u64::from(b.len)).is_ok());
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        refused += 1;
                        break;
                    }
                }
            }
        }
        if !cfg!(miri) {
            assert!(
                chains > 1000 && refused > 1000,
                "chains {chains}, refused {refused}"
            );
        }
    }
}

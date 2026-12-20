//! The Arm PL011 UART: the guest's serial port.
//!
//! The PL011 is the serial port on most ARM64 boards and on QEMU's `virt`
//! machine, and Linux has a driver for it built in (`amba-pl011`). With it,
//! the kernel's boot log and a login shell come out of the guest as bytes,
//! and keystrokes go back in.
//!
//! This model follows the PrimeCell UART (PL011) Technical Reference Manual,
//! revision r1p5, closely enough for Linux's driver and its `earlycon`:
//!
//! - **Transmit** is instant: a byte written to `DR` goes straight to the
//!   host sink, so the transmit FIFO always reads as empty, never full or
//!   busy. As in QEMU, bytes are sent whether or not the guest has set the
//!   enable bits, so early boot messages are never lost.
//! - **Receive** holds host input in a FIFO of 16 bytes (1 byte when the
//!   guest turns the FIFO off). Input that does not fit is dropped and
//!   flagged as an overrun, as on hardware.
//! - **Interrupts**: receive (raised while input is waiting), transmit
//!   (raised by each byte sent) and overrun, each masked by `IMSC` and
//!   cleared by `ICR`. The line is high while any unmasked one is pending.
//! - **Identification**: the PrimeCell ID registers that Linux's AMBA bus
//!   reads to recognise the device.
//!
//! Registers are 32 bits at 4-byte offsets. Reads and writes of 1, 2 or 4
//! bytes at a register's start are accepted (Linux uses 16- and 32-bit
//! accesses); other accesses read as zero and are ignored.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Arc;

use crate::irq::IrqLine;
use crate::mmio::MmioDevice;

/// Size of the device's address range.
pub const SIZE: u64 = 0x1000;

/// Register offsets.
pub mod reg {
    /// Data: write to send a byte, read to receive one.
    pub const DR: u64 = 0x000;
    /// Receive status (read) / error clear (write).
    pub const RSR_ECR: u64 = 0x004;
    /// Flags.
    pub const FR: u64 = 0x018;
    /// IrDA low-power counter.
    pub const ILPR: u64 = 0x020;
    /// Integer baud-rate divisor.
    pub const IBRD: u64 = 0x024;
    /// Fractional baud-rate divisor.
    pub const FBRD: u64 = 0x028;
    /// Line control.
    pub const LCR_H: u64 = 0x02c;
    /// Control.
    pub const CR: u64 = 0x030;
    /// Interrupt FIFO level select.
    pub const IFLS: u64 = 0x034;
    /// Interrupt mask set/clear.
    pub const IMSC: u64 = 0x038;
    /// Raw interrupt status.
    pub const RIS: u64 = 0x03c;
    /// Masked interrupt status.
    pub const MIS: u64 = 0x040;
    /// Interrupt clear (write-only).
    pub const ICR: u64 = 0x044;
    /// DMA control.
    pub const DMACR: u64 = 0x048;
    /// First of the eight peripheral and PrimeCell ID registers.
    pub const ID_BASE: u64 = 0xfe0;
}

/// Flag register bits.
pub mod flag {
    /// Busy transmitting.
    pub const BUSY: u32 = 1 << 3;
    /// Receive FIFO empty.
    pub const RXFE: u32 = 1 << 4;
    /// Transmit FIFO full.
    pub const TXFF: u32 = 1 << 5;
    /// Receive FIFO full.
    pub const RXFF: u32 = 1 << 6;
    /// Transmit FIFO empty.
    pub const TXFE: u32 = 1 << 7;
}

/// Interrupt bits, shared by `IMSC`, `RIS`, `MIS` and `ICR`.
pub mod int {
    /// Receive.
    pub const RX: u32 = 1 << 4;
    /// Transmit.
    pub const TX: u32 = 1 << 5;
    /// Receive timeout.
    pub const RT: u32 = 1 << 6;
    /// Overrun error.
    pub const OE: u32 = 1 << 10;
    /// Every interrupt bit.
    pub const ALL: u32 = 0x7ff;
}

/// The ID registers' values, as on QEMU's PL011 and real r1p5 parts:
/// part number 0x011, designer Arm (0x41), revision, then the PrimeCell ID.
const ID: [u8; 8] = [0x11, 0x10, 0x14, 0x00, 0x0d, 0xf0, 0x05, 0xb1];

const FIFO_DEPTH: usize = 16;
const LCR_H_FEN: u32 = 1 << 4;
const RSR_OE: u32 = 1 << 3;

/// A PL011 UART sending to `W` and raising its interrupt on an [`IrqLine`].
pub struct Pl011<W: Write + Send> {
    sink: W,
    irq: Arc<dyn IrqLine>,
    rx: VecDeque<u8>,
    rsr: u32,
    ibrd: u32,
    fbrd: u32,
    lcr_h: u32,
    cr: u32,
    ifls: u32,
    imsc: u32,
    ris: u32,
    dmacr: u32,
    ilpr: u32,
    irq_high: bool,
}

impl<W: Write + Send> Pl011<W> {
    /// A UART in its reset state.
    pub fn new(sink: W, irq: Arc<dyn IrqLine>) -> Pl011<W> {
        Pl011 {
            sink,
            irq,
            rx: VecDeque::with_capacity(FIFO_DEPTH),
            rsr: 0,
            ibrd: 0,
            fbrd: 0,
            lcr_h: 0,
            cr: 0x300, // TXE | RXE
            ifls: 0x12,
            imsc: 0,
            ris: 0,
            dmacr: 0,
            ilpr: 0,
            irq_high: false,
        }
    }

    /// The sink, for tests to inspect.
    pub fn sink(&self) -> &W {
        &self.sink
    }

    fn rx_capacity(&self) -> usize {
        if self.lcr_h & LCR_H_FEN != 0 {
            FIFO_DEPTH
        } else {
            1
        }
    }

    /// Host input for the guest (keystrokes). Returns how many bytes fit;
    /// the rest are dropped and flagged as an overrun.
    pub fn push_input(&mut self, bytes: &[u8]) -> usize {
        let room = self.rx_capacity().saturating_sub(self.rx.len());
        let taken = bytes.len().min(room);
        self.rx.extend(&bytes[..taken]);
        if taken < bytes.len() {
            self.rsr |= RSR_OE;
            self.ris |= int::OE;
        }
        if !self.rx.is_empty() {
            self.ris |= int::RX;
        }
        self.update_irq();
        taken
    }

    /// Whether the interrupt line is high.
    pub fn interrupt_pending(&self) -> bool {
        self.irq_high
    }

    fn update_irq(&mut self) {
        let high = self.ris & self.imsc != 0;
        if high != self.irq_high {
            self.irq_high = high;
            self.irq.set_level(high);
        }
    }

    fn flags(&self) -> u32 {
        let mut fr = flag::TXFE; // transmit is instant: always empty, never busy
        if self.rx.is_empty() {
            fr |= flag::RXFE;
        }
        if self.rx.len() >= self.rx_capacity() {
            fr |= flag::RXFF;
        }
        fr
    }

    /// Read a whole register. `DR` has a side effect: it takes a byte.
    fn read_register(&mut self, offset: u64) -> u32 {
        match offset {
            reg::DR => {
                let byte = self.rx.pop_front().map_or(0, u32::from);
                if self.rx.is_empty() {
                    self.ris &= !(int::RX | int::RT);
                }
                self.update_irq();
                byte
            }
            reg::RSR_ECR => self.rsr,
            reg::FR => self.flags(),
            reg::ILPR => self.ilpr,
            reg::IBRD => self.ibrd,
            reg::FBRD => self.fbrd,
            reg::LCR_H => self.lcr_h,
            reg::CR => self.cr,
            reg::IFLS => self.ifls,
            reg::IMSC => self.imsc,
            reg::RIS => self.ris,
            reg::MIS => self.ris & self.imsc,
            reg::DMACR => self.dmacr,
            o if (reg::ID_BASE..reg::ID_BASE + 32).contains(&o) => {
                // Offsets 0xfe0..0x1000 step by 4; one ID byte each.
                ID.get(((o - reg::ID_BASE) / 4) as usize)
                    .map_or(0, |&b| u32::from(b))
            }
            _ => 0,
        }
    }

    fn write_register(&mut self, offset: u64, value: u32) {
        match offset {
            reg::DR => {
                // A failing sink loses output but never stops the guest.
                let _ = self.sink.write_all(&[value as u8]);
                if value as u8 == b'\n' {
                    let _ = self.sink.flush();
                }
                self.ris |= int::TX;
            }
            reg::RSR_ECR => self.rsr = 0,
            reg::ILPR => self.ilpr = value & 0xff,
            reg::IBRD => self.ibrd = value & 0xffff,
            reg::FBRD => self.fbrd = value & 0x3f,
            reg::LCR_H => {
                let fifo_was_on = self.lcr_h & LCR_H_FEN != 0;
                self.lcr_h = value & 0xff;
                // Switching the FIFO off leaves room for one byte, as the
                // hardware's FIFO becomes a one-byte holding register.
                if fifo_was_on && self.lcr_h & LCR_H_FEN == 0 {
                    self.rx.truncate(1);
                }
            }
            reg::CR => self.cr = value & 0xffff,
            reg::IFLS => self.ifls = value & 0x3f,
            reg::IMSC => self.imsc = value & int::ALL,
            reg::ICR => self.ris &= !value,
            reg::DMACR => self.dmacr = value & 0x7,
            _ => {} // read-only or unknown: ignored
        }
        // Input still waiting keeps the receive interrupt raised.
        if !self.rx.is_empty() {
            self.ris |= int::RX;
        }
        self.update_irq();
    }
}

impl<W: Write + Send> MmioDevice for Pl011<W> {
    fn name(&self) -> &'static str {
        "pl011"
    }

    fn read(&mut self, offset: u64, data: &mut [u8]) {
        data.fill(0);
        if offset % 4 != 0 || data.len() > 4 {
            return;
        }
        let value = self.read_register(offset).to_le_bytes();
        data.copy_from_slice(&value[..data.len()]);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        if offset % 4 != 0 || data.is_empty() || data.len() > 4 {
            return;
        }
        let mut bytes = [0u8; 4];
        bytes[..data.len()].copy_from_slice(data);
        self.write_register(offset, u32::from_le_bytes(bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::irq::RecordingIrq;
    use crate::testutil::Rng;

    /// A sink that counts flushes, to check output is flushed per line.
    #[derive(Default)]
    struct Lines {
        bytes: Vec<u8>,
        flushes: usize,
    }

    impl Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn register_bits_match_the_manual() {
        // PL011 Technical Reference Manual, r1p5, section 3.3.
        assert_eq!(
            [flag::BUSY, flag::RXFE, flag::TXFF, flag::RXFF, flag::TXFE],
            [0x08, 0x10, 0x20, 0x40, 0x80]
        );
        assert_eq!(
            [int::RX, int::TX, int::RT, int::OE],
            [0x10, 0x20, 0x40, 0x400]
        );
    }

    #[test]
    fn registers_keep_exactly_their_implemented_bits() {
        let (mut u, _) = uart();
        let registers = [
            (reg::ILPR, 0xff),
            (reg::IBRD, 0xffff),
            (reg::FBRD, 0x3f),
            (reg::LCR_H, 0xff),
            (reg::CR, 0xffff),
            (reg::IFLS, 0x3f),
            (reg::IMSC, 0x7ff),
            (reg::DMACR, 0x7),
        ];
        for (offset, mask) in registers {
            write32(&mut u, offset, u32::MAX);
            assert_eq!(
                read32(&mut u, offset),
                mask,
                "register {offset:#x} after all ones"
            );
            write32(&mut u, offset, 0x5a5a_5a5a);
            assert_eq!(
                read32(&mut u, offset),
                0x5a5a_5a5a & mask,
                "register {offset:#x}"
            );
            write32(&mut u, offset, 0);
            assert_eq!(read32(&mut u, offset), 0, "register {offset:#x} after zero");
        }
        // Writing one register leaves the others alone.
        write32(&mut u, reg::IBRD, 0x1234);
        write32(&mut u, reg::FBRD, 0x15);
        assert_eq!(
            (read32(&mut u, reg::IBRD), read32(&mut u, reg::FBRD)),
            (0x1234, 0x15)
        );
    }

    #[test]
    fn flags_report_the_receive_fifo_exactly() {
        let (mut u, _) = uart();
        assert_eq!(
            read32(&mut u, reg::FR),
            0x90,
            "transmit empty, receive empty"
        );
        write32(&mut u, reg::LCR_H, LCR_H_FEN);
        u.push_input(b"x");
        assert_eq!(
            read32(&mut u, reg::FR),
            0x80,
            "transmit empty, a byte waiting"
        );
        u.push_input(&[b'y'; 15]);
        assert_eq!(read32(&mut u, reg::FR), 0xc0, "receive FIFO full");
    }

    #[test]
    fn input_that_fits_exactly_is_not_an_overrun() {
        let (mut u, _) = uart();
        assert_eq!(u.push_input(b"1"), 1, "FIFO off: one byte fits");
        assert_eq!(read32(&mut u, reg::RSR_ECR), 0);
        read32(&mut u, reg::DR);
        write32(&mut u, reg::LCR_H, LCR_H_FEN);
        assert_eq!(u.push_input(&[b'a'; 16]), 16);
        assert_eq!(read32(&mut u, reg::RSR_ECR), 0, "no overrun flagged");
        assert_eq!(read32(&mut u, reg::RIS) & int::OE, 0);
        assert_eq!(u.push_input(b"b"), 0);
        assert_eq!(read32(&mut u, reg::RSR_ECR), 0x8, "overrun is bit 3");
    }

    #[test]
    fn changing_the_line_settings_keeps_the_fifo_contents() {
        let (mut u, _) = uart();
        write32(&mut u, reg::LCR_H, LCR_H_FEN);
        u.push_input(b"hello");
        write32(&mut u, reg::LCR_H, LCR_H_FEN | 0x60); // 8 bits, FIFO still on
        let mut got = Vec::new();
        while read32(&mut u, reg::FR) & flag::RXFE == 0 {
            got.push(read32(&mut u, reg::DR) as u8);
        }
        assert_eq!(got, b"hello");
    }

    #[test]
    fn waiting_input_keeps_the_receive_interrupt_up() {
        let (mut u, irq) = uart();
        write32(&mut u, reg::IMSC, int::RX);
        u.push_input(b"k");
        assert!(irq.is_high());
        write32(&mut u, reg::ICR, int::ALL); // the driver clears everything
        assert_eq!(read32(&mut u, reg::RIS), int::RX, "the byte is still there");
        assert!(irq.is_high());
        read32(&mut u, reg::DR);
        assert_eq!(read32(&mut u, reg::RIS), 0);
        assert!(!irq.is_high());
    }

    #[test]
    fn output_is_flushed_once_per_line() {
        let mut u = Pl011::new(Lines::default(), Arc::new(crate::irq::NoIrq));
        for &b in b"ab\ncd" {
            u.write(reg::DR, &[b]);
        }
        assert_eq!(u.sink.bytes, b"ab\ncd");
        assert_eq!(u.sink.flushes, 1);
    }

    #[test]
    fn misaligned_or_oversized_accesses_do_nothing() {
        let (mut u, _) = uart();
        assert_eq!(u.name(), "pl011");
        u.write(reg::DR + 1, b"x");
        u.write(reg::DR, &[b'y'; 8]);
        u.write(reg::DR, &[]);
        assert!(u.sink.is_empty());
    }

    fn uart() -> (Pl011<Vec<u8>>, Arc<RecordingIrq>) {
        let irq = Arc::new(RecordingIrq::new());
        (Pl011::new(Vec::new(), irq.clone()), irq)
    }

    fn read32(u: &mut Pl011<Vec<u8>>, offset: u64) -> u32 {
        let mut b = [0u8; 4];
        u.read(offset, &mut b);
        u32::from_le_bytes(b)
    }

    fn write32(u: &mut Pl011<Vec<u8>>, offset: u64, value: u32) {
        u.write(offset, &value.to_le_bytes());
    }

    #[test]
    fn identifies_as_a_pl011() {
        let (mut u, _) = uart();
        let id: Vec<u32> = (0..8)
            .map(|i| read32(&mut u, reg::ID_BASE + 4 * i))
            .collect();
        assert_eq!(id, [0x11, 0x10, 0x14, 0x00, 0x0d, 0xf0, 0x05, 0xb1]);
        // Part number 0x011 from PeriphID0 and the low nibble of PeriphID1;
        // designer 0x41 (Arm) from PeriphID1 and PeriphID2.
        assert_eq!(id[0] | (id[1] & 0xf) << 8, 0x011);
        assert_eq!((id[1] >> 4) | (id[2] & 0xf) << 4, 0x41);
    }

    #[test]
    fn resets_like_the_manual_says() {
        let (mut u, irq) = uart();
        assert_eq!(read32(&mut u, reg::FR), flag::TXFE | flag::RXFE);
        assert_eq!(read32(&mut u, reg::CR), 0x300);
        assert_eq!(read32(&mut u, reg::IFLS), 0x12);
        assert_eq!(read32(&mut u, reg::RIS), 0);
        assert!(!irq.is_high());
    }

    #[test]
    fn sends_bytes_and_raises_the_transmit_interrupt() {
        let (mut u, irq) = uart();
        for &c in b"ok\n" {
            write32(&mut u, reg::DR, u32::from(c) | 0xff00); // high bits ignored
        }
        assert_eq!(u.sink(), b"ok\n");
        assert_eq!(read32(&mut u, reg::RIS) & int::TX, int::TX);
        assert!(!irq.is_high(), "masked until IMSC enables it");
        write32(&mut u, reg::IMSC, int::TX);
        assert!(irq.is_high());
        assert_eq!(read32(&mut u, reg::MIS), int::TX);
        write32(&mut u, reg::ICR, int::TX);
        assert!(!irq.is_high());
        assert_eq!(irq.changes(), 2);
    }

    #[test]
    fn receives_input_in_order() {
        let (mut u, irq) = uart();
        write32(&mut u, reg::LCR_H, LCR_H_FEN);
        write32(&mut u, reg::IMSC, int::RX | int::RT);
        assert_eq!(u.push_input(b"ls\r"), 3);
        assert!(irq.is_high());
        assert_eq!(read32(&mut u, reg::FR) & flag::RXFE, 0);
        let got: Vec<u8> = (0..3).map(|_| read32(&mut u, reg::DR) as u8).collect();
        assert_eq!(got, b"ls\r");
        assert_eq!(read32(&mut u, reg::FR) & flag::RXFE, flag::RXFE);
        assert!(!irq.is_high(), "nothing left to read");
        assert_eq!(read32(&mut u, reg::DR), 0, "empty reads as 0");
    }

    #[test]
    fn overruns_are_flagged_and_cleared() {
        let (mut u, _) = uart();
        // FIFO off (reset state): room for one byte.
        assert_eq!(u.push_input(b"ab"), 1);
        assert_eq!(read32(&mut u, reg::RSR_ECR), 0x8, "overrun is bit 3");
        assert_eq!(read32(&mut u, reg::RIS) & int::OE, int::OE);
        assert_eq!(read32(&mut u, reg::FR) & flag::RXFF, flag::RXFF);
        write32(&mut u, reg::RSR_ECR, 0);
        write32(&mut u, reg::ICR, int::OE);
        assert_eq!(read32(&mut u, reg::RSR_ECR), 0);
        assert_eq!(read32(&mut u, reg::DR), u32::from(b'a'));
        // FIFO on: room for 16.
        write32(&mut u, reg::LCR_H, LCR_H_FEN);
        assert_eq!(u.push_input(&[b'x'; 20]), 16);
        // Turning the FIFO off keeps only the oldest byte.
        write32(&mut u, reg::LCR_H, 0);
        assert_eq!(read32(&mut u, reg::DR), u32::from(b'x'));
        assert_eq!(read32(&mut u, reg::FR) & flag::RXFE, flag::RXFE);
    }

    #[test]
    fn accepts_16_and_8_bit_accesses_and_ignores_odd_ones() {
        let (mut u, _) = uart();
        u.write(reg::DR, b"A");
        u.write(reg::DR, &u16::from(b'B').to_le_bytes());
        u.write(reg::DR + 1, b"C"); // not at a register's start
        assert_eq!(u.sink(), b"AB");
        let mut half = [0u8; 2];
        u.read(reg::CR, &mut half);
        assert_eq!(u16::from_le_bytes(half), 0x300);
        let mut odd = [0xffu8; 2];
        u.read(reg::CR + 2, &mut odd);
        assert_eq!(odd, [0, 0]);
        assert_eq!(read32(&mut u, 0x800), 0, "unknown offsets read as 0");
    }

    /// Random accesses of every size at every offset: no panics, and the
    /// interrupt line always matches RIS & IMSC.
    #[test]
    fn random_register_traffic_keeps_the_line_consistent() {
        let (mut u, irq) = uart();
        let mut rng = Rng::new(0x0011);
        for _ in 0..crate::testutil::scaled(100_000) {
            // Half on real registers (0x00 to 0x48), half anywhere.
            let offset = match rng.below(2) {
                0 => 4 * rng.below(19),
                _ => rng.below(SIZE),
            };
            let len = [1usize, 2, 4, 8][rng.below(4) as usize];
            match rng.below(3) {
                0 => {
                    let mut buf = [0u8; 8];
                    u.read(offset, &mut buf[..len]);
                }
                1 => u.write(offset, &rng.next_u64().to_le_bytes()[..len]),
                _ => {
                    let n = rng.below(20) as usize;
                    u.push_input(&vec![b'z'; n]);
                }
            }
            let expected = read32(&mut u, reg::MIS) != 0;
            assert_eq!(irq.is_high(), expected);
            assert_eq!(u.interrupt_pending(), expected);
            assert!(u.rx.len() <= FIFO_DEPTH);
        }
        // Too few iterations under Miri to count on.
        if !cfg!(miri) {
            assert!(
                u.sink().len() > 500,
                "plenty of bytes were sent: {}",
                u.sink().len()
            );
        }
    }
}

//! A debug console: the simplest possible output device.
//!
//! Every byte the guest writes at offset 0 is passed to a sink. Reads return
//! zero. It is what version 0.1's hello guest prints through before the real
//! PL011 serial port exists, and it stays useful for tiny test guests.

use std::io::Write;

use crate::mmio::MmioDevice;

/// Register map: one write-only data register.
pub const DATA: u64 = 0x0;
/// Size of the device's address range.
pub const SIZE: u64 = 0x1000;

/// Writes guest bytes to a sink, such as stdout or a buffer in tests.
pub struct DebugConsole<W: Write + Send> {
    sink: W,
}

impl<W: Write + Send> DebugConsole<W> {
    /// A console writing to `sink`.
    pub fn new(sink: W) -> DebugConsole<W> {
        DebugConsole { sink }
    }

    /// The sink, for tests to inspect.
    pub fn sink(&self) -> &W {
        &self.sink
    }
}

impl<W: Write + Send> MmioDevice for DebugConsole<W> {
    fn name(&self) -> &'static str {
        "debug-console"
    }

    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        // Only the low byte is a character. A failing sink loses output but
        // must never stop the guest.
        if let (DATA, Some(&byte)) = (offset, data.first()) {
            let _ = self.sink.write_all(&[byte]);
            if byte == b'\n' {
                let _ = self.sink.flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn writes_low_bytes_and_flushes_per_line() {
        let mut c = DebugConsole::new(Lines::default());
        assert_eq!(c.name(), "debug-console");
        c.write(DATA, &0x0a68u16.to_le_bytes()); // only the low byte, 'h'
        c.write(DATA, b"i\n");
        c.write(DATA, b"!");
        c.write(4, b"x"); // not the data register
        c.write(DATA, &[]);
        assert_eq!(c.sink().bytes, b"hi!");
        assert_eq!(c.sink().flushes, 0, "no newline was the first byte yet");
        c.write(DATA, b"\n");
        assert_eq!(c.sink().flushes, 1);
    }

    #[test]
    fn reads_are_zero() {
        let mut c = DebugConsole::new(Vec::new());
        let mut buf = [0xffu8; 8];
        c.read(DATA, &mut buf);
        assert_eq!(buf, [0; 8]);
    }
}

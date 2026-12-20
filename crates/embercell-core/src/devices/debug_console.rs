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

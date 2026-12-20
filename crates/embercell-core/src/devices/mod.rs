//! Emulated devices.
//!
//! - [`debug_console`]: a one-register output device for tiny test guests.
//! - [`pl011`]: the Arm PL011 UART, the guest's serial port.
//!
//! Version 0.3 adds the PL031 clock; 0.4 the virtio devices.

pub mod debug_console;
pub mod pl011;

//! Virtio: the standard way a guest talks to virtual devices.
//!
//! Emulating real hardware register by register is slow, because every
//! access traps to the hypervisor. Virtio devices instead share rings of
//! buffer descriptions with the guest's driver in guest RAM: the driver puts
//! many requests in a ring and traps once to say "look", and the device
//! answers in another ring. Linux has drivers for every virtio device built
//! in, so a VM gets disks, networking and entropy without new guest drivers.
//!
//! The pieces (VIRTIO 1.2 specification):
//!
//! - [`queue`]: split virtqueues, the rings in guest memory (section 2.7),
//!   and readers and writers for the buffers they describe.
//! - [`mmio`]: the virtio-mmio transport, the register block through which
//!   the driver finds a device, agrees features and sets up queues (4.2).
//! - [`rng`]: the entropy device (5.4), the simplest real virtio device.
//! - [`VirtioDevice`]: what every device implements.
//!
//! Everything in a ring is written by the guest and may be wrong or hostile.
//! A ring that breaks the rules marks the device as needing a reset
//! (`DEVICE_NEEDS_RESET`), the specification's answer to a misbehaving
//! driver; it never panics the host.

pub mod mmio;
pub mod queue;
pub mod rng;

#[cfg(test)]
pub(crate) mod test_driver;

use crate::error::Result;
use crate::memory::GuestMemory;
use queue::Queue;

/// Device type numbers (section 5).
pub mod device_type {
    /// Network card.
    pub const NET: u32 = 1;
    /// Block device (disk).
    pub const BLOCK: u32 = 2;
    /// Console.
    pub const CONSOLE: u32 = 3;
    /// Entropy source.
    pub const RNG: u32 = 4;
    /// Input (keyboard, mouse).
    pub const INPUT: u32 = 18;
}

/// Feature bits every device shares (section 6).
pub mod feature {
    /// The device follows VIRTIO 1.x, not the legacy interface. embercell
    /// only offers modern devices, and refuses drivers that do not accept
    /// this bit.
    pub const VERSION_1: u64 = 1 << 32;
}

/// Device status bits, written by the driver as it sets the device up
/// (section 2.1).
pub mod status {
    /// The guest has noticed the device.
    pub const ACKNOWLEDGE: u32 = 1;
    /// The guest has a driver for it.
    pub const DRIVER: u32 = 2;
    /// The driver is set up and the device may run.
    pub const DRIVER_OK: u32 = 4;
    /// Features are agreed.
    pub const FEATURES_OK: u32 = 8;
    /// The device hit an error it cannot recover from without a reset.
    pub const DEVICE_NEEDS_RESET: u32 = 64;
    /// The driver gave up on the device.
    pub const FAILED: u32 = 128;
}

/// A virtio device, independent of the transport that carries it.
pub trait VirtioDevice: Send {
    /// The device type, such as [`device_type::RNG`].
    fn device_type(&self) -> u32;

    /// Device-specific feature bits offered. The transport adds
    /// [`feature::VERSION_1`].
    fn features(&self) -> u64 {
        0
    }

    /// The most entries each queue may have, one per queue. Each must be a
    /// power of two, at most [`queue::MAX_SIZE`].
    fn queue_max_sizes(&self) -> &[u16];

    /// Read device configuration space.
    fn read_config(&self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
    }

    /// Write device configuration space.
    fn write_config(&mut self, _offset: u64, _data: &[u8]) {}

    /// The driver finished setting up (DRIVER_OK) with these features.
    fn activate(&mut self, _features: u64) {}

    /// Back to the state before the driver found the device.
    fn reset(&mut self) {}

    /// The driver notified queue `index`. Take requests from it, answer
    /// them, and return whether any were answered (so the transport knows
    /// whether to interrupt the guest). An error means the queue is broken
    /// and the device needs a reset.
    fn process_queue(
        &mut self,
        index: usize,
        queue: &mut Queue,
        memory: &GuestMemory,
    ) -> Result<bool>;
}

//! Interrupt lines: how a device tells the guest "look at me".
//!
//! A device holds an [`IrqLine`] and raises or lowers it as its state
//! changes, like a wire between the device and the interrupt controller.
//! Version 0.3 connects these lines to the GICv3; until then, tests use
//! [`RecordingIrq`] to see what a device signalled.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// One level-triggered interrupt line.
pub trait IrqLine: Send + Sync {
    /// Drive the line high (asserted) or low.
    fn set_level(&self, high: bool);
}

/// A line connected to nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoIrq;

impl IrqLine for NoIrq {
    fn set_level(&self, _high: bool) {}
}

/// A line that remembers its level and counts changes, for tests.
#[derive(Debug, Default)]
pub struct RecordingIrq {
    level: AtomicBool,
    changes: AtomicU64,
}

impl RecordingIrq {
    /// A low line.
    pub fn new() -> RecordingIrq {
        RecordingIrq::default()
    }

    /// Whether the line is high.
    pub fn is_high(&self) -> bool {
        self.level.load(Ordering::SeqCst)
    }

    /// How many times the level changed.
    pub fn changes(&self) -> u64 {
        self.changes.load(Ordering::SeqCst)
    }
}

impl IrqLine for RecordingIrq {
    fn set_level(&self, high: bool) {
        if self.level.swap(high, Ordering::SeqCst) != high {
            self.changes.fetch_add(1, Ordering::SeqCst);
        }
    }
}

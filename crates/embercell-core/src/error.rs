//! The error type shared by the whole core.

use core::fmt;

/// Everything that can go wrong in embercell's core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A guest access fell outside guest memory, or crossed from one memory
    /// region into another.
    OutOfBounds {
        /// First guest address of the access.
        addr: u64,
        /// Length of the access in bytes.
        len: u64,
    },
    /// A memory region or device range overlaps one that already exists.
    Overlap {
        /// Start of the new range.
        start: u64,
        /// Length of the new range.
        len: u64,
    },
    /// A value that must be aligned is not.
    Unaligned {
        /// The value.
        value: u64,
        /// The alignment it needs.
        align: u64,
    },
    /// A size is zero, too large, or not one the operation accepts.
    InvalidSize {
        /// The size given.
        len: u64,
    },
    /// The host could not provide memory.
    OutOfHostMemory {
        /// The size requested.
        len: u64,
    },
    /// A device access hit an address where no device lives.
    NoDevice {
        /// The guest physical address.
        addr: u64,
    },
    /// A register is not valid for this architecture.
    InvalidRegister,
    /// A backend call failed.
    Backend {
        /// The operation that failed.
        op: &'static str,
        /// The host's error code.
        code: i64,
    },
    /// The mock backend ran out of scripted steps (a test bug).
    ScriptExhausted {
        /// The vCPU whose script ran out.
        vcpu: u32,
    },
    /// A virtqueue holds something no correct driver would put there.
    InvalidQueue(&'static str),
    /// A kernel image is malformed or cannot be placed.
    InvalidKernel(&'static str),
    /// A device tree is malformed, or a name or value in it is invalid.
    InvalidDeviceTree(&'static str),
    /// Something not implemented yet, or not supported on this host.
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::OutOfBounds { addr, len } => {
                write!(
                    f,
                    "guest access of {len} bytes at {addr:#x} is out of bounds"
                )
            }
            Error::Overlap { start, len } => {
                write!(f, "range {start:#x}+{len:#x} overlaps an existing one")
            }
            Error::Unaligned { value, align } => {
                write!(f, "{value:#x} is not aligned to {align:#x}")
            }
            Error::InvalidSize { len } => write!(f, "invalid size {len:#x}"),
            Error::OutOfHostMemory { len } => {
                write!(f, "the host could not allocate {len:#x} bytes")
            }
            Error::NoDevice { addr } => write!(f, "no device at {addr:#x}"),
            Error::InvalidRegister => write!(f, "invalid register"),
            Error::Backend { op, code } => write!(f, "backend call {op} failed with {code}"),
            Error::ScriptExhausted { vcpu } => {
                write!(f, "mock vCPU {vcpu} ran out of scripted steps")
            }
            Error::InvalidQueue(why) => write!(f, "invalid virtqueue: {why}"),
            Error::InvalidKernel(why) => write!(f, "invalid kernel image: {why}"),
            Error::InvalidDeviceTree(why) => write!(f, "invalid device tree: {why}"),
            Error::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for Error {}

/// The result type used throughout the core.
pub type Result<T> = core::result::Result<T, Error>;

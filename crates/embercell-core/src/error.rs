//! Diagnostics: errors that say exactly what went wrong and what to do.
//!
//! Every failure in embercell is an [`Error`], which carries:
//!
//! - a **kind** ([`ErrorKind`]) with the values involved, never just a
//!   string;
//! - a stable **code**, such as `E0301`, listed in `docs/ERRORS.md`;
//! - a **context** chain, added on the way out with [`ResultExt::context`]
//!   ("while loading the kernel ~/vm/Image", "while starting VM debian");
//! - the **source location** where it was raised, and a backtrace when
//!   `EMBERCELL_BACKTRACE=1` is set;
//! - from the catalogue, **why** it matters and **how to fix** it.
//!
//! Each kind belongs to one [`Audience`]: the person running embercell (a
//! mistake they can fix), the guest (misbehaviour that must never stop
//! embercell), or embercell itself (a bug). [`Error::report`] renders an
//! error for a terminal, in the style of rustc's diagnostics, and
//! [`Error::to_json`] for tools.
//!
//! The catalogue entry for every kind comes from an exhaustive `match`, so a
//! new kind cannot be added without its code, explanation and fix.

use core::fmt;
use std::backtrace::Backtrace;
use std::panic::Location;
use std::sync::{Arc, OnceLock};

/// Who an error is for, which decides how it is shown and handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// The person running embercell: a configuration, file or host problem
    /// they can fix. Shown as `error`.
    User,
    /// The guest broke a rule. Never fatal to embercell: the affected device
    /// stops or resets, and the fault is logged. Shown as `guest fault`.
    Guest,
    /// embercell itself is wrong. Shown as `internal error`, with what to put
    /// in a bug report.
    Bug,
}

impl Audience {
    /// The label a report starts with.
    pub fn label(self) -> &'static str {
        match self {
            Audience::User => "error",
            Audience::Guest => "guest fault",
            Audience::Bug => "internal error",
        }
    }

    /// The process exit code for a fatal error of this audience: 1 for a
    /// user error, 70 (`EX_SOFTWARE`) for a bug, 3 for a guest fault that a
    /// caller chose to treat as fatal.
    pub fn exit_code(self) -> u8 {
        match self {
            Audience::User => 1,
            Audience::Guest => 3,
            Audience::Bug => 70,
        }
    }
}

/// One catalogue entry: the fixed text for an error kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Stable code, such as `E0301`.
    pub code: &'static str,
    /// One-line title.
    pub title: &'static str,
    /// Who it is for.
    pub audience: Audience,
    /// Why it matters, in one or two sentences.
    pub why: &'static str,
    /// What to do about it.
    pub fix: &'static str,
}

/// Everything that can go wrong, with the values involved.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// A guest address range lies outside guest RAM, or crosses from one
    /// memory region into another.
    OutOfBounds {
        /// First guest address.
        addr: u64,
        /// Length in bytes.
        len: u64,
    },
    /// A memory region or device range overlaps one that already exists.
    Overlap {
        /// Start of the new range.
        start: u64,
        /// Its length.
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
    /// The host could not allocate memory.
    OutOfHostMemory {
        /// Bytes requested.
        len: u64,
    },
    /// A device-tree blob given to embercell is malformed.
    DeviceTreeRead(DtFault),
    /// embercell tried to build a malformed device tree.
    DeviceTreeBuild(DtFault),
    /// The kernel file is gzip-compressed.
    KernelGzip,
    /// The kernel file is an EFI zboot-compressed image.
    KernelZboot,
    /// The kernel file is not an ARM64 Linux `Image`.
    KernelNotImage {
        /// The magic number found where `ARM\x64` should be.
        magic: u32,
    },
    /// The kernel file is shorter than the 64-byte header.
    KernelTruncated {
        /// Its length.
        len: usize,
    },
    /// The kernel is built big-endian.
    KernelBigEndian,
    /// The kernel does not fit in the VM's RAM.
    KernelTooBig {
        /// Bytes the kernel needs.
        size: u64,
        /// Bytes of RAM in the region it would load into.
        ram_size: u64,
    },
    /// The header's `image_size` is smaller than the file.
    KernelSizeMismatch {
        /// `image_size` from the header.
        image_size: u64,
        /// The file's length.
        file_len: u64,
    },
    /// The guest's driver broke a virtqueue rule.
    InvalidQueue(QueueFault),
    /// A call into the host's hypervisor failed.
    Backend {
        /// The call.
        op: &'static str,
        /// The host's error code.
        code: i64,
    },
    /// A register outside the architecture's set was named.
    InvalidRegister,
    /// The host's random-number source could not be read.
    EntropyUnavailable,
    /// Something not supported yet, or not on this host.
    Unsupported(&'static str),
    /// A host file could not be read or written.
    File {
        /// The path.
        path: String,
        /// What the host said.
        reason: String,
    },
    /// The command line asked for something embercell does not understand.
    Usage(String),
    /// A self-check found embercell behaving wrongly.
    SelfCheck(String),
    /// embercell panicked: a bug that escaped the error paths.
    Panicked {
        /// The panic message.
        message: String,
        /// Where it panicked, as `file:line:column`.
        at: String,
    },
    /// A mock vCPU ran out of scripted steps (a test bug).
    MockScriptExhausted {
        /// The vCPU.
        vcpu: u32,
    },
    /// Code under test drove the mock backend out of order (a test bug).
    MockProtocol(&'static str),
}

// ---------------------------------------------------------------------------
// Device-tree faults

/// What is wrong in a device tree. [`DtProblem::reason`] describes each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum DtProblem {
    BadNodeName,
    BadPropertyName,
    RootNotEmpty,
    SecondRoot,
    DuplicateChild,
    NestedTooDeeply,
    ClosedOutOfOrder,
    PropertyOutsideNode,
    PropertyAfterChild,
    DuplicateProperty,
    BlobTooLarge,
    StringsTooLarge,
    PropertyTooLarge,
    RootNeverClosed,
    NulInString,
    EmptyReservation,
    ReservationWraps,
    OffsetOverflow,
    Truncated,
    StringOutOfBounds,
    UnterminatedString,
    NotUtf8,
    SectionOverflow,
    SectionOutside,
    ShorterThanHeader,
    BadMagic,
    BadTotalSize,
    UnsupportedVersion,
    MisalignedSection,
    NoEnd,
    EndNodeWithoutNode,
    EndBeforeRootClosed,
    UnknownToken,
    ValueOutOfBounds,
}

impl DtProblem {
    /// A short description.
    pub fn reason(self) -> &'static str {
        use DtProblem::*;
        match self {
            BadNodeName => "bad node name",
            BadPropertyName => "bad property name",
            RootNotEmpty => "the root must be named \"\"",
            SecondRoot => "a second root node",
            DuplicateChild => "two child nodes with the same name",
            NestedTooDeeply => "nodes nested too deeply",
            ClosedOutOfOrder => "nodes closed out of order",
            PropertyOutsideNode => "a property outside any node",
            PropertyAfterChild => "a property after a child node",
            DuplicateProperty => "two properties with the same name",
            BlobTooLarge => "blob larger than 2 MiB",
            StringsTooLarge => "strings block too large",
            PropertyTooLarge => "property too large",
            RootNeverClosed => "the root node was never closed",
            NulInString => "NUL inside a string property",
            EmptyReservation => "empty memory reservation",
            ReservationWraps => "memory reservation wraps around",
            OffsetOverflow => "offset overflow",
            Truncated => "truncated",
            StringOutOfBounds => "string out of bounds",
            UnterminatedString => "unterminated string",
            NotUtf8 => "name is not UTF-8",
            SectionOverflow => "section overflow",
            SectionOutside => "section outside the blob",
            ShorterThanHeader => "shorter than the header",
            BadMagic => "bad magic",
            BadTotalSize => "bad total size",
            UnsupportedVersion => "unsupported version",
            MisalignedSection => "misaligned section",
            NoEnd => "structure block ends without END",
            EndNodeWithoutNode => "END_NODE without a node",
            EndBeforeRootClosed => "END before the root node closed",
            UnknownToken => "unknown token",
            ValueOutOfBounds => "property value out of bounds",
        }
    }
}

/// A device-tree problem and where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DtFault {
    /// What is wrong.
    pub problem: DtProblem,
    /// Byte offset in the blob, when reading one.
    pub offset: Option<usize>,
    /// The node or property name involved.
    pub name: Option<String>,
    /// A value involved, such as a token, magic number or size.
    pub value: Option<u64>,
}

impl DtFault {
    /// A fault with no location.
    pub fn new(problem: DtProblem) -> DtFault {
        DtFault {
            problem,
            offset: None,
            name: None,
            value: None,
        }
    }

    /// The same fault at a byte offset.
    pub fn at(mut self, offset: usize) -> DtFault {
        self.offset = Some(offset);
        self
    }

    /// The same fault naming a node or property.
    pub fn named(mut self, name: &str) -> DtFault {
        self.name = Some(name.to_owned());
        self
    }

    /// The same fault with a value.
    pub fn value(mut self, value: u64) -> DtFault {
        self.value = Some(value);
        self
    }
}

impl fmt::Display for DtFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.problem.reason())?;
        if let Some(name) = &self.name {
            write!(f, " ({name:?})")?;
        }
        if let Some(value) = self.value {
            write!(f, ", value {value:#x}")?;
        }
        if let Some(offset) = self.offset {
            write!(f, " at byte {offset:#x}")?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Virtqueue faults

/// Which virtqueue table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTable {
    /// The descriptor table.
    Descriptors,
    /// The available ring.
    Available,
    /// The used ring.
    Used,
}

/// A virtqueue rule the guest's driver broke, with the values involved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueFault {
    /// The queue size is zero, not a power of two, or over the maximum.
    BadSize {
        /// Size the driver set.
        size: u16,
        /// The device's maximum.
        max: u16,
    },
    /// A table is not aligned as the specification requires.
    MisalignedTable {
        /// Which table.
        table: QueueTable,
        /// Its guest address.
        addr: u64,
    },
    /// A table lies outside guest RAM.
    TableOutsideRam {
        /// Which table.
        table: QueueTable,
        /// Its guest address.
        addr: u64,
    },
    /// The available index is more than a ring's worth ahead.
    AvailIndexAhead {
        /// The driver's index.
        avail_idx: u16,
        /// The next entry the device expected.
        next: u16,
        /// Queue size.
        size: u16,
    },
    /// A descriptor index is not below the queue size.
    DescriptorOutOfRange {
        /// The index.
        index: u16,
        /// Queue size.
        size: u16,
    },
    /// A descriptor asks for indirect descriptors, which were not offered.
    IndirectNotOffered {
        /// The descriptor.
        index: u16,
    },
    /// A chain's buffers add up to more than 4 GiB.
    ChainTooLong {
        /// The chain's first descriptor.
        head: u16,
    },
    /// A buffer lies outside guest RAM.
    BufferOutsideRam {
        /// The descriptor.
        index: u16,
        /// Its guest address.
        addr: u64,
        /// Its length.
        len: u32,
    },
    /// A device-readable buffer follows a device-writable one.
    ReadableAfterWritable {
        /// The descriptor.
        index: u16,
    },
    /// A chain is longer than the ring, so it must loop.
    ChainLoops {
        /// The chain's first descriptor.
        head: u16,
        /// Queue size.
        size: u16,
    },
    /// A request is shorter than its header.
    RequestTooShort {
        /// Bytes the header needs.
        needed: u64,
        /// Bytes the request has.
        got: u64,
    },
    /// The writable buffers have no room for the reply.
    NoRoomForReply {
        /// Bytes the reply needs.
        needed: u64,
        /// Bytes of room.
        room: u64,
    },
}

impl fmt::Display for QueueFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use QueueFault::*;
        let table = |t: &QueueTable| match t {
            QueueTable::Descriptors => "descriptor table",
            QueueTable::Available => "available ring",
            QueueTable::Used => "used ring",
        };
        match self {
            BadSize { size, max } => {
                write!(
                    f,
                    "queue size {size} must be a power of two from 1 to {max}"
                )
            }
            MisalignedTable { table: t, addr } => {
                write!(f, "{} at {addr:#x} is misaligned", table(t))
            }
            TableOutsideRam { table: t, addr } => {
                write!(f, "{} at {addr:#x} is outside guest RAM", table(t))
            }
            AvailIndexAhead {
                avail_idx,
                next,
                size,
            } => write!(
                f,
                "available index {avail_idx} is more than {size} entries ahead of {next}"
            ),
            DescriptorOutOfRange { index, size } => {
                write!(
                    f,
                    "descriptor index {index} is not below the queue size {size}"
                )
            }
            IndirectNotOffered { index } => {
                write!(
                    f,
                    "descriptor {index} uses indirect descriptors, which were not offered"
                )
            }
            ChainTooLong { head } => write!(f, "chain from descriptor {head} is longer than 4 GiB"),
            BufferOutsideRam { index, addr, len } => write!(
                f,
                "descriptor {index} points to {addr:#x}, length {len}, outside guest RAM"
            ),
            ReadableAfterWritable { index } => write!(
                f,
                "descriptor {index} is device-readable but follows a device-writable one"
            ),
            ChainLoops { head, size } => write!(
                f,
                "chain from descriptor {head} is longer than the {size}-entry ring, so it loops"
            ),
            RequestTooShort { needed, got } => {
                write!(f, "request has {got} bytes but its header needs {needed}")
            }
            NoRoomForReply { needed, room } => {
                write!(f, "reply needs {needed} bytes but the buffers hold {room}")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The catalogue

macro_rules! entry {
    ($name:ident, $code:literal, $audience:ident, $title:literal, $why:literal, $fix:expr) => {
        const $name: Entry = Entry {
            code: $code,
            title: $title,
            audience: Audience::$audience,
            why: $why,
            fix: $fix,
        };
    };
}

const REPORT: &str = "this is a bug in embercell; please report it with this whole message \
                      and the command that caused it";

entry!(
    E0101,
    "E0101",
    Guest,
    "address outside guest memory",
    "every guest address is checked before use; this one lies outside guest RAM or crosses between two memory regions",
    "nothing for the host to do: the access was refused; if a stock guest does this, check the VM's memory layout"
);
entry!(
    E0102,
    "E0102",
    User,
    "ranges overlap",
    "memory regions and device ranges must not share addresses",
    "move one of the ranges in the VM's configuration so they no longer overlap"
);
entry!(
    E0103,
    "E0103",
    User,
    "value not aligned",
    "memory regions must start on a 16 KiB boundary, the page size on Apple Silicon",
    "round the address in the VM's configuration to a multiple of the alignment shown"
);
entry!(
    E0104,
    "E0104",
    User,
    "invalid size",
    "the size is zero, too large, or not a size this operation accepts",
    "use a non-zero size that is a multiple of 16 KiB and at most 64 GiB per region"
);
entry!(
    E0105,
    "E0105",
    User,
    "the host is out of memory",
    "embercell could not allocate memory for the VM",
    "give the VM less memory, or free memory on the host"
);
entry!(
    E0201,
    "E0201",
    User,
    "invalid device-tree blob",
    "embercell reads device trees as untrusted input and checks every offset, size and name",
    "check the file is a compiled .dtb; to compile source, run `dtc -I dts -O dtb -o out.dtb in.dts`"
);
entry!(
    E0202,
    "E0202",
    Bug,
    "embercell built an invalid device tree",
    "the device tree describes the VM's hardware to the guest kernel and must be valid",
    REPORT
);
entry!(
    E0301,
    "E0301",
    User,
    "kernel image is gzip-compressed",
    "embercell boots uncompressed ARM64 Linux Image files; distributions often ship them gzipped as vmlinuz",
    "decompress it first: `gunzip -c vmlinuz > Image`, then use Image"
);
entry!(
    E0302,
    "E0302",
    User,
    "kernel image is EFI zboot-compressed",
    "embercell boots uncompressed ARM64 Linux Image files; this one is wrapped in an EFI zboot loader",
    "extract the Image inside it, for example with the kernel's `scripts/extract-vmlinux`, or build the kernel without CONFIG_EFI_ZBOOT"
);
entry!(
    E0303,
    "E0303",
    User,
    "not an ARM64 Linux kernel image",
    "an ARM64 Image has the magic \"ARM\\x64\" at byte 0x38 of its header",
    "use arch/arm64/boot/Image from an ARM64 kernel build, not vmlinux, an x86 kernel or another file"
);
entry!(
    E0304,
    "E0304",
    User,
    "kernel image is truncated",
    "the file is shorter than the 64-byte ARM64 Image header",
    "check the file was copied or downloaded completely"
);
entry!(
    E0305,
    "E0305",
    User,
    "big-endian kernel",
    "embercell runs little-endian guests only",
    "build the kernel little-endian (CONFIG_CPU_BIG_ENDIAN off), as every distribution does"
);
entry!(
    E0306,
    "E0306",
    User,
    "kernel does not fit in the VM's memory",
    "the kernel needs the memory its header states, from a 2 MiB boundary, all inside RAM",
    "give the VM more memory than the kernel needs, as shown, plus room for the initramfs and device tree"
);
entry!(
    E0307,
    "E0307",
    User,
    "kernel header is inconsistent",
    "the header says the kernel needs less memory than the file's own length",
    "the file may be corrupt or not a kernel; rebuild or download it again"
);
entry!(
    E0401,
    "E0401",
    Guest,
    "guest broke a virtqueue rule",
    "virtqueues are written by the guest; embercell checks every entry, and stops the device when one breaks the rules",
    "nothing for the host to do: the device is marked as needing a reset; if a stock Linux guest does this, report it, as it may be an embercell bug"
);
entry!(
    E0501,
    "E0501",
    User,
    "the host's hypervisor refused a call",
    "embercell runs VMs through the host's hypervisor (Hypervisor.framework or KVM)",
    "check the binary is signed with the hypervisor entitlement (`scripts/sign.sh`) and that no other VM app is holding the hypervisor"
);
entry!(
    E0502,
    "E0502",
    Bug,
    "invalid register",
    "a register outside the architecture's set was named",
    REPORT
);
entry!(
    E0601,
    "E0601",
    User,
    "cannot read the host's random-number source",
    "the virtio entropy device draws from /dev/urandom",
    "check /dev/urandom exists and is readable by your user"
);
entry!(
    E0602,
    "E0602",
    User,
    "not supported",
    "this feature is not implemented yet, or not available on this host",
    "see ROADMAP.md for when it arrives, or use a supported alternative"
);
entry!(
    E0603,
    "E0603",
    User,
    "cannot use a file",
    "embercell needs to read or write this file",
    "check the path is right and that your user may read it (or write its folder)"
);
entry!(
    E0604,
    "E0604",
    User,
    "command not understood",
    "the command or its arguments are not ones embercell knows",
    "run `embercell help` to see the commands and their arguments"
);
entry!(
    E0900,
    "E0900",
    Bug,
    "embercell panicked",
    "embercell's library code is written never to panic; a panic means a check is missing",
    REPORT
);
entry!(
    E0903,
    "E0903",
    Bug,
    "a self-check failed",
    "embercell checks its own behaviour (as `embercell selftest` does) and found it wrong",
    REPORT
);
entry!(
    E0901,
    "E0901",
    Bug,
    "mock vCPU ran out of script",
    "a test's scripted guest ended without a shutdown step",
    "end the script with MockStep::Exit(VcpuExit::Shutdown)"
);
entry!(
    E0902,
    "E0902",
    Bug,
    "mock backend driven out of order",
    "the code under test broke the backend's protocol, which a real hypervisor would also reject",
    REPORT
);

/// Every catalogue entry, in code order.
pub const CATALOGUE: &[Entry] = &[
    E0101, E0102, E0103, E0104, E0105, E0201, E0202, E0301, E0302, E0303, E0304, E0305, E0306,
    E0307, E0401, E0501, E0502, E0601, E0602, E0603, E0604, E0900, E0901, E0902, E0903,
];

impl ErrorKind {
    /// This kind's catalogue entry.
    pub fn entry(&self) -> &'static Entry {
        use ErrorKind::*;
        match self {
            OutOfBounds { .. } => &E0101,
            Overlap { .. } => &E0102,
            Unaligned { .. } => &E0103,
            InvalidSize { .. } => &E0104,
            OutOfHostMemory { .. } => &E0105,
            DeviceTreeRead(_) => &E0201,
            DeviceTreeBuild(_) => &E0202,
            KernelGzip => &E0301,
            KernelZboot => &E0302,
            KernelNotImage { .. } => &E0303,
            KernelTruncated { .. } => &E0304,
            KernelBigEndian => &E0305,
            KernelTooBig { .. } => &E0306,
            KernelSizeMismatch { .. } => &E0307,
            InvalidQueue(_) => &E0401,
            Backend { .. } => &E0501,
            InvalidRegister => &E0502,
            EntropyUnavailable => &E0601,
            Unsupported(_) => &E0602,
            File { .. } => &E0603,
            Usage(_) => &E0604,
            SelfCheck(_) => &E0903,
            Panicked { .. } => &E0900,
            MockScriptExhausted { .. } => &E0901,
            MockProtocol(_) => &E0902,
        }
    }

    /// The specifics of this occurrence: values, offsets, names.
    pub fn detail(&self) -> Option<String> {
        use ErrorKind::*;
        let mib = |n: u64| n.div_ceil(1024 * 1024);
        Some(match self {
            OutOfBounds { addr, len } => format!("{len} bytes at {addr:#x}"),
            Overlap { start, len } => format!("{start:#x} + {len:#x} overlaps an existing range"),
            Unaligned { value, align } => format!("{value:#x} is not a multiple of {align:#x}"),
            InvalidSize { len } => format!("size {len:#x}"),
            OutOfHostMemory { len } => format!("{} MiB requested", mib(*len)),
            DeviceTreeRead(fault) | DeviceTreeBuild(fault) => fault.to_string(),
            KernelNotImage { magic } => {
                format!("found {magic:#010x} at byte 0x38, expected 0x644d5241 (\"ARM\\x64\")")
            }
            KernelTruncated { len } => format!("the file is {len} bytes"),
            KernelTooBig { size, ram_size } => format!(
                "the kernel needs {} MiB from a 2 MiB boundary; the VM has {} MiB",
                mib(*size),
                ram_size / (1024 * 1024)
            ),
            KernelSizeMismatch {
                image_size,
                file_len,
            } => {
                format!("image_size is {image_size:#x} but the file is {file_len:#x} bytes")
            }
            InvalidQueue(fault) => fault.to_string(),
            Backend { op, code } => match hypervisor_code_name(*code) {
                Some(name) => format!("{op} returned {code:#x} ({name})"),
                None => format!("{op} returned {code:#x}"),
            },
            Unsupported(what) => (*what).to_owned(),
            File { path, reason } => format!("{path}: {reason}"),
            Usage(what) => what.clone(),
            SelfCheck(what) => what.clone(),
            Panicked { message, at } => format!("{message} (at {at})"),
            MockScriptExhausted { vcpu } => format!("vCPU {vcpu}"),
            MockProtocol(what) => (*what).to_owned(),
            KernelGzip => "the file starts with 1f 8b, the gzip signature".to_owned(),
            KernelZboot => "the file starts with \"MZ\" and has \"zimg\" at byte 4".to_owned(),
            KernelBigEndian => "bit 0 of the header's flags is set".to_owned(),
            InvalidRegister | EntropyUnavailable => return None,
        })
    }
}

/// What a Hypervisor.framework return code means (`hv_error.h`).
fn hypervisor_code_name(code: i64) -> Option<&'static str> {
    Some(match code {
        0xfae9_4001 => "HV_ERROR: the call failed",
        0xfae9_4002 => "HV_BUSY: the resource is in use",
        0xfae9_4003 => "HV_BAD_ARGUMENT",
        0xfae9_4004 => "HV_ILLEGAL_GUEST_STATE",
        0xfae9_4005 => "HV_NO_RESOURCES: the host is out of a resource",
        0xfae9_4006 => "HV_NO_DEVICE",
        0xfae9_4007 => "HV_DENIED: the binary lacks the hypervisor entitlement",
        0xfae9_400f => "HV_UNSUPPORTED: no hypervisor on this host, such as inside a VM",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// The error

struct Inner {
    kind: ErrorKind,
    context: Vec<String>,
    location: &'static Location<'static>,
    backtrace: Option<Arc<Backtrace>>,
}

/// An error with its kind, context, location and catalogue entry.
///
/// Two errors are equal when their kinds are equal: context and location
/// describe the path, not the error.
pub struct Error(Box<Inner>);

fn backtraces_wanted() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| backtrace_setting(std::env::var_os("EMBERCELL_BACKTRACE")))
}

/// Whether a value of `EMBERCELL_BACKTRACE` asks for backtraces: any value
/// but `0`, as with `RUST_BACKTRACE`.
fn backtrace_setting(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|v| v != "0")
}

impl Error {
    /// An error of `kind`, raised here.
    #[track_caller]
    pub fn new(kind: ErrorKind) -> Error {
        let backtrace = backtraces_wanted().then(|| Arc::new(Backtrace::force_capture()));
        Error(Box::new(Inner {
            kind,
            context: Vec::new(),
            location: Location::caller(),
            backtrace,
        }))
    }

    /// What went wrong.
    pub fn kind(&self) -> &ErrorKind {
        &self.0.kind
    }

    /// The catalogue entry.
    pub fn entry(&self) -> &'static Entry {
        self.0.kind.entry()
    }

    /// The stable code, such as `E0301`.
    pub fn code(&self) -> &'static str {
        self.entry().code
    }

    /// Who the error is for.
    pub fn audience(&self) -> Audience {
        self.entry().audience
    }

    /// What was being done, innermost first.
    pub fn context(&self) -> &[String] {
        &self.0.context
    }

    /// Where the error was raised.
    pub fn location(&self) -> &'static Location<'static> {
        self.0.location
    }

    /// Add what was being done when the error passed through.
    pub fn with_context(mut self, what: impl Into<String>) -> Error {
        self.0.context.push(what.into());
        self
    }

    /// A multi-line report for a terminal, coloured when `color` is set.
    pub fn report(&self, color: bool) -> String {
        let paint = |code: &str, text: &str| {
            if color {
                format!("\x1b[{code}m{text}\x1b[0m")
            } else {
                text.to_owned()
            }
        };
        let entry = self.entry();
        let head_color = match entry.audience {
            Audience::Guest => "1;33",
            _ => "1;31",
        };
        let mut out = format!(
            "{}{} {}\n",
            paint(
                head_color,
                &format!("{}[{}]:", entry.audience.label(), entry.code)
            ),
            "",
            paint("1", entry.title)
        );
        let bar = paint("1;36", "  =");
        if let Some(detail) = self.0.kind.detail() {
            out.push_str(&format!("{bar} detail: {detail}\n"));
        }
        for (i, what) in self.0.context.iter().enumerate() {
            let arrow = paint("1;36", if i == 0 { "  -->" } else { "   |" });
            out.push_str(&format!("{arrow} while {what}\n"));
        }
        out.push_str(&format!("{bar} why: {}\n", entry.why));
        out.push_str(&format!("{bar} fix: {}\n", entry.fix));
        let raised_here = !matches!(self.0.kind, ErrorKind::Panicked { .. });
        if raised_here && (entry.audience == Audience::Bug || self.0.backtrace.is_some()) {
            let at = self.0.location;
            out.push_str(&format!(
                "{bar} at: {}:{}:{} (embercell {})\n",
                at.file(),
                at.line(),
                at.column(),
                env!("CARGO_PKG_VERSION")
            ));
        }
        if let Some(backtrace) = &self.0.backtrace {
            out.push_str(&format!("{bar} backtrace:\n{backtrace}\n"));
        }
        out
    }

    /// The error as one JSON object, for tools.
    pub fn to_json(&self) -> String {
        let entry = self.entry();
        let at = self.0.location;
        let context: Vec<String> = self.0.context.iter().map(|c| json_string(c)).collect();
        format!(
            "{{\"code\":{},\"severity\":{},\"title\":{},\"detail\":{},\"context\":[{}],\
             \"why\":{},\"fix\":{},\"location\":{{\"file\":{},\"line\":{},\"column\":{}}},\
             \"version\":{}}}",
            json_string(entry.code),
            json_string(entry.audience.label()),
            json_string(entry.title),
            self.0
                .kind
                .detail()
                .map_or_else(|| "null".to_owned(), |d| json_string(&d)),
            context.join(","),
            json_string(entry.why),
            json_string(entry.fix),
            json_string(at.file()),
            at.line(),
            at.column(),
            json_string(env!("CARGO_PKG_VERSION")),
        )
    }
}

/// `s` as a JSON string, with quotes, backslashes and control characters
/// escaped.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl From<ErrorKind> for Error {
    #[track_caller]
    fn from(kind: ErrorKind) -> Error {
        Error::new(kind)
    }
}

impl Clone for Error {
    fn clone(&self) -> Error {
        Error(Box::new(Inner {
            kind: self.0.kind.clone(),
            context: self.0.context.clone(),
            location: self.0.location,
            backtrace: self.0.backtrace.clone(),
        }))
    }
}

impl PartialEq for Error {
    fn eq(&self, other: &Error) -> bool {
        self.0.kind == other.0.kind
    }
}

impl Eq for Error {}

/// One line: `error[E0301]: kernel image is gzip-compressed: detail`.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entry = self.entry();
        write!(
            f,
            "{}[{}]: {}",
            entry.audience.label(),
            entry.code,
            entry.title
        )?;
        if let Some(detail) = self.0.kind.detail() {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.report(false))
    }
}

impl std::error::Error for Error {}

impl Error {
    /// A file error for `path`, from the host's I/O error.
    #[track_caller]
    pub fn file(path: impl AsRef<std::path::Path>, error: &std::io::Error) -> Error {
        Error::new(ErrorKind::File {
            path: path.as_ref().display().to_string(),
            reason: error.to_string(),
        })
    }
}

/// The result type used throughout embercell.
pub type Result<T> = core::result::Result<T, Error>;

/// Adding context to results on their way out.
pub trait ResultExt<T> {
    /// Say what was being done if this is an error.
    fn context(self, what: impl Into<String>) -> Result<T>;

    /// Like [`context`](ResultExt::context), building the text only on error.
    fn with_context<S: Into<String>>(self, what: impl FnOnce() -> S) -> Result<T>;
}

impl<T> ResultExt<T> for Result<T> {
    fn context(self, what: impl Into<String>) -> Result<T> {
        self.map_err(|e| e.with_context(what))
    }

    fn with_context<S: Into<String>>(self, what: impl FnOnce() -> S) -> Result<T> {
        self.map_err(|e| e.with_context(what()))
    }
}

/// The mark and navigation line every page of `docs/` starts with.
const DOCS_HEADER: &str = "<p align=\"center\"><a href=\"../README.md\"><img src=\"../docs/assets/embercell-mark.png\" alt=\"embercell\" width=\"56\"></a><br>\n\
<sub><a href=\"../README.md\">README</a> · <a href=\"../ROADMAP.md\">Roadmap</a> · \
<a href=\"../CHANGELOG.md\">Changelog</a> · <a href=\"../docs/ARCHITECTURE.md\">Architecture</a> · \
<a href=\"../docs/CONVENTIONS.md\">Conventions</a> · <a href=\"../docs/TESTING.md\">Testing</a> · \
<a href=\"../docs/THREAT_MODEL.md\">Threat model</a> · <a href=\"../docs/ERRORS.md\">Errors</a> · \
<a href=\"../docs/decisions/README.md\">Decisions</a></sub></p>\n\n";

/// The catalogue as Markdown: the text of `docs/ERRORS.md`.
pub fn catalogue_markdown() -> String {
    let mut out = String::from(DOCS_HEADER);
    out.push_str(
        "# Error codes\n\n\
         Every embercell error has a stable code. This file is generated from the\n\
         catalogue in `crates/embercell-core/src/error.rs` by\n\
         `cargo run -p embercell -- errors > docs/ERRORS.md`; a test keeps them equal.\n\n\
         Severity: **error** is a problem you can fix; **guest fault** is the guest\n\
         breaking a rule, which embercell survives; **internal error** is a bug in\n\
         embercell.\n",
    );
    for e in CATALOGUE {
        out.push_str(&format!(
            "\n## {}: {}\n\n- Severity: {}\n- Why: {}\n- Fix: {}\n",
            e.code,
            e.title,
            e.audience.label(),
            e.why,
            e.fix
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One example of every kind.
    fn examples() -> Vec<ErrorKind> {
        use ErrorKind::*;
        vec![
            OutOfBounds {
                addr: 0x1000,
                len: 8,
            },
            Overlap {
                start: 0x1000,
                len: 0x100,
            },
            Unaligned {
                value: 0x4000_0001,
                align: 0x4000,
            },
            InvalidSize { len: 0 },
            OutOfHostMemory { len: 1 << 30 },
            DeviceTreeRead(DtFault::new(DtProblem::BadMagic).at(0).value(0xfeed_d00d)),
            DeviceTreeBuild(DtFault::new(DtProblem::BadNodeName).named("a b")),
            KernelGzip,
            KernelZboot,
            KernelNotImage { magic: 0 },
            KernelTruncated { len: 10 },
            KernelBigEndian,
            KernelTooBig {
                size: 64 << 20,
                ram_size: 32 << 20,
            },
            KernelSizeMismatch {
                image_size: 1,
                file_len: 2,
            },
            InvalidQueue(QueueFault::ChainLoops { head: 0, size: 8 }),
            Backend {
                op: "hv_vm_create",
                code: -1,
            },
            InvalidRegister,
            EntropyUnavailable,
            Unsupported("x86 guests"),
            File {
                path: "Image".into(),
                reason: "No such file or directory".into(),
            },
            Usage("unknown command \"frobnicate\"".into()),
            SelfCheck("pc is 0x0, expected 0x40000004".into()),
            Panicked {
                message: "index out of bounds".into(),
                at: "src/x.rs:1:1".into(),
            },
            MockScriptExhausted { vcpu: 0 },
            MockProtocol("device read was never completed"),
        ]
    }

    #[test]
    fn codes_are_unique_ordered_and_all_used() {
        let codes: Vec<&str> = CATALOGUE.iter().map(|e| e.code).collect();
        let mut sorted = codes.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, codes, "unique and in order");
        let used: Vec<&str> = examples().iter().map(|k| k.entry().code).collect();
        for code in &codes {
            assert!(used.contains(code), "{code} has no example kind");
        }
        for e in CATALOGUE {
            assert!(
                !e.title.is_empty() && !e.why.is_empty() && !e.fix.is_empty(),
                "{}",
                e.code
            );
            assert!(e.code.len() == 5 && e.code.starts_with('E'));
        }
    }

    #[test]
    fn the_docs_list_every_code() {
        let docs = include_str!("../../../docs/ERRORS.md");
        assert_eq!(
            docs,
            catalogue_markdown(),
            "docs/ERRORS.md is stale: run `cargo run -p embercell -- errors > docs/ERRORS.md`"
        );
    }

    fn loading() -> Result<()> {
        Err(ErrorKind::KernelGzip)?
    }

    #[test]
    fn reports_say_what_where_why_and_how() {
        let err = loading()
            .context("loading the kernel ~/vm/vmlinuz")
            .context("starting VM \"debian\"")
            .unwrap_err();
        assert_eq!(err.code(), "E0301");
        assert_eq!(err.audience(), Audience::User);
        assert!(err.location().file().ends_with("error.rs"));
        let text = err.report(false);
        let expected = "error[E0301]: kernel image is gzip-compressed\n  \
                        = detail: the file starts with 1f 8b, the gzip signature\n  \
                        --> while loading the kernel ~/vm/vmlinuz\n   \
                        | while starting VM \"debian\"\n  \
                        = why: embercell boots uncompressed ARM64 Linux Image files; \
                        distributions often ship them gzipped as vmlinuz\n  \
                        = fix: decompress it first: `gunzip -c vmlinuz > Image`, then use Image\n";
        if !backtraces_wanted() {
            assert_eq!(text, expected);
        }
        assert!(err.report(true).contains("\x1b[1;31merror[E0301]:\x1b[0m"));
        assert_eq!(
            err.to_string(),
            "error[E0301]: kernel image is gzip-compressed: \
             the file starts with 1f 8b, the gzip signature"
        );
    }

    #[test]
    fn guest_faults_and_bugs_look_different() {
        let guest = Error::new(ErrorKind::InvalidQueue(QueueFault::DescriptorOutOfRange {
            index: 9,
            size: 8,
        }));
        assert_eq!(
            guest.to_string(),
            "guest fault[E0401]: guest broke a virtqueue rule: \
             descriptor index 9 is not below the queue size 8"
        );
        let bug = Error::new(ErrorKind::InvalidRegister);
        let report = bug.report(false);
        assert!(report.starts_with("internal error[E0502]"));
        assert!(
            report.contains("= at: "),
            "bugs always show where they were raised"
        );
        assert!(report.contains("please report it"));
        assert_eq!(bug.audience().exit_code(), 70);
    }

    #[test]
    fn json_is_well_formed_and_escaped() {
        let err = Error::new(ErrorKind::DeviceTreeRead(
            DtFault::new(DtProblem::BadNodeName).named("say \"hi\""),
        ))
        .with_context("reading \"x.dtb\" back\\slash\nnew line\ttab\u{7}bell");
        let json = err.to_json();
        assert!(json.starts_with("{\"code\":\"E0201\",\"severity\":\"error\""));
        assert!(
            json.contains(
                r#""context":["reading \"x.dtb\" back\\slash\nnew line\ttab\u0007bell"]"#
            ),
            "{json}"
        );
        assert!(
            json.contains(r#"bad node name (\"say \\\"hi\\\"\")"#),
            "{json}"
        );
        // Balanced braces and quotes outside escapes: a cheap well-formedness check.
        let (mut depth, mut in_str, mut escaped) = (0i32, false, false);
        for c in json.chars() {
            match (in_str, escaped, c) {
                (true, true, _) => escaped = false,
                (true, false, '\\') => escaped = true,
                (true, false, '"') => in_str = false,
                (false, _, '"') => in_str = true,
                (false, _, '{' | '[') => depth += 1,
                (false, _, '}' | ']') => depth -= 1,
                _ => {}
            }
        }
        assert_eq!((depth, in_str), (0, false), "{json}");
    }

    #[test]
    fn every_kind_renders() {
        for kind in examples() {
            let err = Error::new(kind);
            assert!(err.report(false).contains(err.code()));
            assert!(err.to_json().contains(err.code()));
        }
    }

    #[test]
    fn details_carry_the_exact_values() {
        use ErrorKind::*;
        let d = |k: ErrorKind| k.detail().unwrap_or_default();
        assert_eq!(
            d(KernelTooBig {
                size: (64 << 20) + 1,
                ram_size: 32 << 20
            }),
            "the kernel needs 65 MiB from a 2 MiB boundary; the VM has 32 MiB",
            "sizes round up to whole MiB"
        );
        assert_eq!(d(OutOfHostMemory { len: 3 << 20 }), "3 MiB requested");
        assert_eq!(
            d(OutOfBounds {
                addr: 0x1000,
                len: 8
            }),
            "8 bytes at 0x1000"
        );
        assert_eq!(
            d(Unaligned {
                value: 0x4001,
                align: 0x4000
            }),
            "0x4001 is not a multiple of 0x4000"
        );
        assert_eq!(
            d(KernelSizeMismatch {
                image_size: 0x10,
                file_len: 0x20
            }),
            "image_size is 0x10 but the file is 0x20 bytes"
        );
        assert_eq!(
            d(Backend {
                op: "hv_vm_create",
                code: 0xfae94001
            }),
            "hv_vm_create returned 0xfae94001 (HV_ERROR: the call failed)"
        );
        assert_eq!(
            d(Backend {
                op: "hv_vm_create",
                code: 0xfae9_4007
            }),
            "hv_vm_create returned 0xfae94007 (HV_DENIED: the binary lacks the hypervisor entitlement)"
        );
        assert_eq!(
            d(Backend {
                op: "KVM_RUN",
                code: 4
            }),
            "KVM_RUN returned 0x4"
        );
        assert_eq!(ErrorKind::EntropyUnavailable.detail(), None);
    }

    #[test]
    fn guest_faults_are_yellow_and_errors_red() {
        let guest = Error::new(ErrorKind::InvalidQueue(QueueFault::ChainTooLong {
            head: 1,
        }));
        assert!(
            guest
                .report(true)
                .starts_with("\x1b[1;33mguest fault[E0401]:\x1b[0m")
        );
        let user = Error::new(ErrorKind::KernelGzip);
        assert!(
            user.report(true)
                .starts_with("\x1b[1;31merror[E0301]:\x1b[0m")
        );
        assert!(
            !user.report(false).contains('\x1b'),
            "no colour unless asked"
        );
    }

    #[test]
    fn debug_shows_the_whole_report() {
        let err = Error::new(ErrorKind::KernelZboot).with_context("loading x");
        assert_eq!(format!("{err:?}"), err.report(false));
    }

    #[test]
    fn every_queue_fault_says_what_and_where() {
        use QueueFault::*;
        use QueueTable::*;
        let cases = [
            (
                BadSize { size: 3, max: 64 },
                "queue size 3 must be a power of two from 1 to 64",
            ),
            (
                MisalignedTable {
                    table: Descriptors,
                    addr: 0x4000_0004,
                },
                "descriptor table at 0x40000004 is misaligned",
            ),
            (
                TableOutsideRam {
                    table: Available,
                    addr: 0x10,
                },
                "available ring at 0x10 is outside guest RAM",
            ),
            (
                TableOutsideRam {
                    table: Used,
                    addr: 0x20,
                },
                "used ring at 0x20 is outside guest RAM",
            ),
            (
                AvailIndexAhead {
                    avail_idx: 20,
                    next: 2,
                    size: 8,
                },
                "available index 20 is more than 8 entries ahead of 2",
            ),
            (
                DescriptorOutOfRange { index: 9, size: 8 },
                "descriptor index 9 is not below the queue size 8",
            ),
            (
                IndirectNotOffered { index: 4 },
                "descriptor 4 uses indirect descriptors, which were not offered",
            ),
            (
                ChainTooLong { head: 1 },
                "chain from descriptor 1 is longer than 4 GiB",
            ),
            (
                BufferOutsideRam {
                    index: 2,
                    addr: 0xdead_0000,
                    len: 16,
                },
                "descriptor 2 points to 0xdead0000, length 16, outside guest RAM",
            ),
            (
                ReadableAfterWritable { index: 5 },
                "descriptor 5 is device-readable but follows a device-writable one",
            ),
            (
                ChainLoops { head: 0, size: 8 },
                "chain from descriptor 0 is longer than the 8-entry ring, so it loops",
            ),
            (
                RequestTooShort { needed: 16, got: 4 },
                "request has 4 bytes but its header needs 16",
            ),
            (
                NoRoomForReply { needed: 8, room: 1 },
                "reply needs 8 bytes but the buffers hold 1",
            ),
        ];
        for (fault, text) in cases {
            assert_eq!(fault.to_string(), text);
        }
    }

    #[test]
    fn every_device_tree_problem_has_its_own_reason() {
        use DtProblem::*;
        let all = [
            BadNodeName,
            BadPropertyName,
            RootNotEmpty,
            SecondRoot,
            DuplicateChild,
            NestedTooDeeply,
            ClosedOutOfOrder,
            PropertyOutsideNode,
            PropertyAfterChild,
            DuplicateProperty,
            BlobTooLarge,
            StringsTooLarge,
            PropertyTooLarge,
            RootNeverClosed,
            NulInString,
            EmptyReservation,
            ReservationWraps,
            OffsetOverflow,
            Truncated,
            StringOutOfBounds,
            UnterminatedString,
            NotUtf8,
            SectionOverflow,
            SectionOutside,
            ShorterThanHeader,
            BadMagic,
            BadTotalSize,
            UnsupportedVersion,
            MisalignedSection,
            NoEnd,
            EndNodeWithoutNode,
            EndBeforeRootClosed,
            UnknownToken,
            ValueOutOfBounds,
        ];
        let mut reasons: Vec<&str> = all.iter().map(|p| p.reason()).collect();
        assert!(reasons.iter().all(|r| !r.is_empty()));
        reasons.sort_unstable();
        reasons.dedup();
        assert_eq!(reasons.len(), all.len(), "two problems share a reason");
        assert_eq!(
            DtFault::new(Truncated)
                .at(0x30)
                .value(4)
                .named("reg")
                .to_string(),
            "truncated (\"reg\"), value 0x4 at byte 0x30"
        );
    }

    #[test]
    fn hypervisor_codes_are_named() {
        let names = [
            (0xfae9_4001, "HV_ERROR"),
            (0xfae9_4002, "HV_BUSY"),
            (0xfae9_4003, "HV_BAD_ARGUMENT"),
            (0xfae9_4004, "HV_ILLEGAL_GUEST_STATE"),
            (0xfae9_4005, "HV_NO_RESOURCES"),
            (0xfae9_4006, "HV_NO_DEVICE"),
            (0xfae9_4007, "HV_DENIED"),
            (0xfae9_400f, "HV_UNSUPPORTED"),
        ];
        for (code, name) in names {
            let shown = hypervisor_code_name(code).unwrap_or_default();
            assert!(shown.starts_with(name), "{code:#x}: {shown}");
        }
        for unknown in [0, 0xfae9_4000, 0xfae9_4008, 0xfae9_4010] {
            assert_eq!(hypervisor_code_name(unknown), None, "{unknown:#x}");
        }
    }

    #[test]
    fn exit_codes_follow_the_audience() {
        assert_eq!(Audience::User.exit_code(), 1);
        assert_eq!(Audience::Guest.exit_code(), 3);
        assert_eq!(Audience::Bug.exit_code(), 70);
        assert_eq!(json_string("a\rb\u{0}"), "\"a\\rb\\u0000\"");
    }

    #[test]
    fn backtraces_are_asked_for_with_anything_but_zero() {
        let setting = |v: Option<&str>| backtrace_setting(v.map(Into::into));
        assert!(!setting(None));
        assert!(!setting(Some("0")));
        assert!(setting(Some("1")));
        assert!(setting(Some("full")));
        assert!(setting(Some("")), "set but empty still asks");
    }

    #[test]
    fn no_backtrace_or_location_unless_asked() {
        if std::env::var_os("EMBERCELL_BACKTRACE").is_some() {
            return; // the switch is tested from the command line in cli.rs
        }
        assert!(!backtraces_wanted());
        let report = Error::new(ErrorKind::KernelGzip).report(false);
        assert!(
            !report.contains("backtrace") && !report.contains("= at:"),
            "{report}"
        );
    }

    #[test]
    fn errors_compare_by_kind() {
        let a = Error::new(ErrorKind::KernelGzip).with_context("one");
        let b = Error::new(ErrorKind::KernelGzip).with_context("two");
        assert_eq!(a, b);
        assert_ne!(a, Error::new(ErrorKind::KernelZboot));
        assert_eq!(a.clone().context(), ["one"]);
    }
}

//! The flattened device tree (FDT): how a guest kernel learns its hardware.
//!
//! An ARM64 Linux kernel does not probe for hardware the way a PC does. At
//! boot, register `x0` holds the address of a *device tree blob* (DTB) that
//! lists every device: where RAM is, which CPUs exist, where the serial port
//! and interrupt controller live and which interrupts they use. embercell
//! writes that blob for each VM (version 0.3 fills in the real devices).
//!
//! This module has three parts:
//!
//! - The tree itself: [`DeviceTree`], [`Node`], [`Property`].
//! - [`FdtWriter`]: builds a blob step by step, checking names and structure
//!   as it goes ([`DeviceTree::to_blob`] uses it).
//! - [`DeviceTree::parse`]: reads a blob back, treating it as hostile.
//!
//! [`DeviceTree`]'s `Display` prints the tree as device-tree source (DTS),
//! which `dtc` can compile, so the tests check both directions against the
//! reference tool.
//!
//! # Blob layout (Devicetree Specification, chapter 5)
//!
//! ```text
//! ┌──────────────┬──────────────────────┬─────────────────┬──────────────┐
//! │ header (40 B)│ memory reservations  │ structure block │ strings block│
//! └──────────────┴──────────────────────┴─────────────────┴──────────────┘
//! ```
//!
//! Every number is big-endian. The structure block is a stream of tokens:
//! `BEGIN_NODE name`, `PROP len nameoff value`, `END_NODE`, ..., `END`.
//! Property names live once each in the strings block and are referred to by
//! offset.

mod reader;
mod writer;

use crate::error::{DtFault, DtProblem};

use core::fmt;

pub use writer::{FdtWriter, NodeToken};

/// The blob's magic number.
pub const MAGIC: u32 = 0xd00d_feed;
/// The format version written.
pub const VERSION: u32 = 17;
/// The oldest version a reader of ours must understand to read what we write.
pub const LAST_COMPATIBLE_VERSION: u32 = 16;
/// Size of the header.
pub const HEADER_SIZE: usize = 40;
/// Largest blob written or read: 2 MiB, the most an ARM64 Linux kernel
/// accepts.
pub const MAX_SIZE: usize = 2 * 1024 * 1024;
/// Deepest node nesting written or read. Real trees are under 10 deep.
pub const MAX_DEPTH: usize = 64;
/// Longest node name (without unit address) or property name.
pub const MAX_NAME: usize = 31;

pub(crate) const BEGIN_NODE: u32 = 1;
pub(crate) const END_NODE: u32 = 2;
pub(crate) const PROP: u32 = 3;
pub(crate) const NOP: u32 = 4;
pub(crate) const END: u32 = 9;

/// A whole device tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceTree {
    /// The physical ID of the CPU that boots.
    pub boot_cpuid: u32,
    /// Memory regions the kernel must not use.
    pub reservations: Vec<Reservation>,
    /// The root node, named `""`.
    pub root: Node,
}

/// A memory region reserved from the kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation {
    /// Physical start address.
    pub address: u64,
    /// Size in bytes.
    pub size: u64,
}

/// A node: a device, a bus or a group such as `cpus`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Node {
    /// The name, such as `memory@40000000`. The root's is `""`.
    pub name: String,
    /// Its properties, in order.
    pub properties: Vec<Property>,
    /// Its child nodes, in order.
    pub children: Vec<Node>,
}

/// A named value attached to a node. The bytes mean whatever the property's
/// binding says: big-endian 32-bit cells, NUL-terminated strings, or nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    /// The name, such as `reg` or `compatible`.
    pub name: String,
    /// The raw value.
    pub value: Vec<u8>,
}

impl Node {
    /// An empty node.
    pub fn new(name: &str) -> Node {
        Node {
            name: name.to_owned(),
            ..Node::default()
        }
    }

    /// The property called `name`.
    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }

    /// The child called `name`.
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|n| n.name == name)
    }

    /// The node at `path` below this one, such as `"cpus/cpu@0"`.
    pub fn find(&self, path: &str) -> Option<&Node> {
        path.split('/')
            .filter(|part| !part.is_empty())
            .try_fold(self, |node, part| node.child(part))
    }
}

impl Property {
    /// A property from raw bytes.
    pub fn new(name: &str, value: Vec<u8>) -> Property {
        Property {
            name: name.to_owned(),
            value,
        }
    }

    /// The value as one 32-bit cell.
    pub fn as_u32(&self) -> Option<u32> {
        Some(u32::from_be_bytes(self.value.as_slice().try_into().ok()?))
    }

    /// The value as one 64-bit number (two cells).
    pub fn as_u64(&self) -> Option<u64> {
        Some(u64::from_be_bytes(self.value.as_slice().try_into().ok()?))
    }

    /// The value as a list of 32-bit cells.
    pub fn as_cells(&self) -> Option<Vec<u32>> {
        if self.value.len() % 4 != 0 {
            return None;
        }
        Some(
            self.value
                .chunks_exact(4)
                .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                .collect(),
        )
    }

    /// The value as a list of NUL-terminated UTF-8 strings.
    pub fn as_strings(&self) -> Option<Vec<&str>> {
        let body = self.value.strip_suffix(&[0])?;
        body.split(|&b| b == 0)
            .map(|s| core::str::from_utf8(s).ok())
            .collect()
    }
}

/// Characters allowed in node names and unit addresses.
fn node_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b",._+-".contains(&c)
}

/// Characters allowed in property names.
fn property_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b",._+?#-".contains(&c)
}

/// Check a node name: `base` or `base@unit-address`, base 1 to 31 characters.
pub(crate) fn check_node_name(name: &str) -> Result<(), DtFault> {
    let bad = DtFault::new(DtProblem::BadNodeName).named(name);
    let (base, unit) = match name.split_once('@') {
        Some((base, unit)) => (base, Some(unit)),
        None => (name, None),
    };
    if base.is_empty() || base.len() > MAX_NAME || !base.bytes().all(node_char) {
        return Err(bad);
    }
    if let Some(unit) = unit {
        if unit.is_empty() || unit.len() > MAX_NAME || !unit.bytes().all(node_char) {
            return Err(bad);
        }
    }
    Ok(())
}

/// Check a property name: 1 to 31 allowed characters.
pub(crate) fn check_property_name(name: &str) -> Result<(), DtFault> {
    if name.is_empty() || name.len() > MAX_NAME || !name.bytes().all(property_char) {
        return Err(DtFault::new(DtProblem::BadPropertyName).named(name));
    }
    Ok(())
}

impl DeviceTree {
    /// Write this tree as a blob.
    pub fn to_blob(&self) -> crate::Result<Vec<u8>> {
        let mut w = FdtWriter::new();
        w.set_boot_cpuid(self.boot_cpuid);
        for r in &self.reservations {
            w.reserve_memory(r.address, r.size)?;
        }
        if !self.root.name.is_empty() {
            let fault = DtFault::new(DtProblem::RootNotEmpty).named(&self.root.name);
            return Err(crate::error::ErrorKind::DeviceTreeBuild(fault).into());
        }
        // Depth-first with an explicit stack, so a deep tree cannot overflow
        // the host's stack (the writer refuses past MAX_DEPTH anyway).
        enum Step<'a> {
            Enter(&'a Node),
            Leave(NodeToken),
        }
        let mut stack = vec![Step::Enter(&self.root)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Enter(node) => {
                    let token = w.begin_node(&node.name)?;
                    for p in &node.properties {
                        w.property(&p.name, &p.value)?;
                    }
                    stack.push(Step::Leave(token));
                    stack.extend(node.children.iter().rev().map(Step::Enter));
                }
                Step::Leave(token) => w.end_node(token)?,
            }
        }
        w.finish()
    }

    /// Read a blob. Every offset, size, name and token is checked; a bad
    /// blob is an error, never a panic.
    pub fn parse(blob: &[u8]) -> crate::Result<DeviceTree> {
        reader::parse(blob)
    }
}

/// Whether a value reads naturally as a list of strings in DTS.
fn printable_strings(value: &[u8]) -> bool {
    let Some(body) = value.strip_suffix(&[0]) else {
        return false;
    };
    !body.is_empty()
        && body.split(|&b| b == 0).all(|s| {
            !s.is_empty()
                && s.iter()
                    .all(|&c| (0x20..0x7f).contains(&c) && c != b'"' && c != b'\\')
        })
}

fn write_value(f: &mut fmt::Formatter<'_>, value: &[u8]) -> fmt::Result {
    if printable_strings(value) {
        let body = &value[..value.len() - 1];
        let mut first = true;
        for s in body.split(|&b| b == 0) {
            if !first {
                write!(f, ", ")?;
            }
            first = false;
            // Checked printable ASCII just above.
            write!(f, "\"{}\"", String::from_utf8_lossy(s))?;
        }
        Ok(())
    } else if value.len() % 4 == 0 {
        write!(f, "<")?;
        for (i, c) in value.chunks_exact(4).enumerate() {
            let cell = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
            write!(f, "{}{cell:#x}", if i == 0 { "" } else { " " })?;
        }
        write!(f, ">")
    } else {
        write!(f, "[")?;
        for (i, b) in value.iter().enumerate() {
            write!(f, "{}{b:02x}", if i == 0 { "" } else { " " })?;
        }
        write!(f, "]")
    }
}

fn write_node(f: &mut fmt::Formatter<'_>, node: &Node, depth: usize) -> fmt::Result {
    let indent = "\t".repeat(depth);
    let name = if depth == 0 { "/" } else { node.name.as_str() };
    writeln!(f, "{indent}{name} {{")?;
    for p in &node.properties {
        write!(f, "{indent}\t{}", p.name)?;
        if !p.value.is_empty() {
            write!(f, " = ")?;
            write_value(f, &p.value)?;
        }
        writeln!(f, ";")?;
    }
    for child in &node.children {
        if depth + 1 >= MAX_DEPTH {
            return writeln!(f, "{indent}\t/* deeper nodes omitted */");
        }
        write_node(f, child, depth + 1)?;
    }
    writeln!(f, "{indent}}};")
}

/// Device-tree source, as `dtc -O dts` would print it (without labels).
impl fmt::Display for DeviceTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "/dts-v1/;")?;
        writeln!(f)?;
        for r in &self.reservations {
            writeln!(f, "/memreserve/ {:#x} {:#x};", r.address, r.size)?;
        }
        if !self.reservations.is_empty() {
            writeln!(f)?;
        }
        write_node(f, &self.root, 0)
    }
}

#[cfg(test)]
mod tests;

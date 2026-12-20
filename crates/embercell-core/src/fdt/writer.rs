//! Building a device-tree blob step by step.

use std::collections::HashMap;

use super::{
    BEGIN_NODE, END, END_NODE, HEADER_SIZE, LAST_COMPATIBLE_VERSION, MAGIC, MAX_DEPTH, MAX_SIZE,
    PROP, VERSION, check_node_name, check_property_name,
};
use crate::error::{DtFault, DtProblem, Error, ErrorKind, Result};

/// A build error for `problem`.
#[track_caller]
fn bad(problem: DtProblem) -> Error {
    fault(DtFault::new(problem))
}

#[track_caller]
fn fault(fault: DtFault) -> Error {
    ErrorKind::DeviceTreeBuild(fault).into()
}

/// Proof that a node was begun, handed back to close it. Closing nodes in
/// the wrong order is caught by comparing depths.
#[derive(Debug)]
#[must_use = "every node must be closed with FdtWriter::end_node"]
pub struct NodeToken {
    depth: usize,
}

/// Per-node bookkeeping while it is open.
struct OpenNode {
    property_names: Vec<String>,
    child_names: Vec<String>,
    has_children: bool,
}

/// Writes a device-tree blob.
///
/// ```
/// # use embercell_core::fdt::{DeviceTree, FdtWriter};
/// let mut w = FdtWriter::new();
/// let root = w.begin_node("")?;
/// w.property_u32("#address-cells", 2)?;
/// w.property_string("compatible", "linux,dummy-virt")?;
/// let memory = w.begin_node("memory@40000000")?;
/// w.property_string("device_type", "memory")?;
/// w.property_u64_cells("reg", &[0x4000_0000, 0x0800_0000])?;
/// w.end_node(memory)?;
/// w.end_node(root)?;
/// let blob = w.finish()?;
///
/// let tree = DeviceTree::parse(&blob)?;
/// assert_eq!(tree.root.find("memory@40000000").unwrap().name, "memory@40000000");
/// # Ok::<(), embercell_core::Error>(())
/// ```
pub struct FdtWriter {
    structure: Vec<u8>,
    strings: Vec<u8>,
    string_offsets: HashMap<String, u32>,
    reservations: Vec<(u64, u64)>,
    boot_cpuid: u32,
    open: Vec<OpenNode>,
    root_done: bool,
}

impl Default for FdtWriter {
    fn default() -> FdtWriter {
        FdtWriter::new()
    }
}

impl FdtWriter {
    /// An empty writer.
    pub fn new() -> FdtWriter {
        FdtWriter {
            structure: Vec::new(),
            strings: Vec::new(),
            string_offsets: HashMap::new(),
            reservations: Vec::new(),
            boot_cpuid: 0,
            open: Vec::new(),
            root_done: false,
        }
    }

    /// Set the physical ID of the boot CPU (default 0).
    pub fn set_boot_cpuid(&mut self, id: u32) {
        self.boot_cpuid = id;
    }

    /// Reserve `[address, address + size)` from the kernel. A size of 0 would
    /// end the reservation list early, so it is refused.
    pub fn reserve_memory(&mut self, address: u64, size: u64) -> Result<()> {
        if size == 0 {
            return Err(fault(
                DtFault::new(DtProblem::EmptyReservation).value(address),
            ));
        }
        if address.checked_add(size).is_none() {
            return Err(fault(
                DtFault::new(DtProblem::ReservationWraps).value(address),
            ));
        }
        self.reservations.push((address, size));
        Ok(())
    }

    fn push_u32(&mut self, value: u32) {
        self.structure.extend_from_slice(&value.to_be_bytes());
    }

    fn pad(&mut self) {
        while self.structure.len() % 4 != 0 {
            self.structure.push(0);
        }
    }

    /// Open a node. The first must be the root, named `""`; every other
    /// name is checked against the specification.
    pub fn begin_node(&mut self, name: &str) -> Result<NodeToken> {
        if self.root_done {
            return Err(fault(DtFault::new(DtProblem::SecondRoot).named(name)));
        }
        if self.open.len() >= MAX_DEPTH {
            return Err(fault(DtFault::new(DtProblem::NestedTooDeeply).named(name)));
        }
        match self.open.last_mut() {
            None if !name.is_empty() => {
                return Err(fault(DtFault::new(DtProblem::RootNotEmpty).named(name)));
            }
            None => {}
            Some(parent) => {
                check_node_name(name).map_err(fault)?;
                if parent.child_names.iter().any(|n| n == name) {
                    return Err(fault(DtFault::new(DtProblem::DuplicateChild).named(name)));
                }
                parent.child_names.push(name.to_owned());
                parent.has_children = true;
            }
        }
        self.push_u32(BEGIN_NODE);
        self.structure.extend_from_slice(name.as_bytes());
        self.structure.push(0);
        self.pad();
        self.open.push(OpenNode {
            property_names: Vec::new(),
            child_names: Vec::new(),
            has_children: false,
        });
        Ok(NodeToken {
            depth: self.open.len(),
        })
    }

    /// Close the node `token` came from. It must be the innermost open one.
    pub fn end_node(&mut self, token: NodeToken) -> Result<()> {
        if token.depth != self.open.len() || self.open.is_empty() {
            return Err(bad(DtProblem::ClosedOutOfOrder));
        }
        self.open.pop();
        self.push_u32(END_NODE);
        if self.open.is_empty() {
            self.root_done = true;
        }
        Ok(())
    }

    fn string_offset(&mut self, name: &str) -> Result<u32> {
        if let Some(&off) = self.string_offsets.get(name) {
            return Ok(off);
        }
        let off = u32::try_from(self.strings.len()).map_err(|_| bad(DtProblem::StringsTooLarge))?;
        self.strings.extend_from_slice(name.as_bytes());
        self.strings.push(0);
        self.string_offsets.insert(name.to_owned(), off);
        Ok(off)
    }

    /// Add a property with a raw value to the innermost open node. All of a
    /// node's properties must come before its first child.
    pub fn property(&mut self, name: &str, value: &[u8]) -> Result<()> {
        check_property_name(name).map_err(fault)?;
        let node = self
            .open
            .last_mut()
            .ok_or_else(|| fault(DtFault::new(DtProblem::PropertyOutsideNode).named(name)))?;
        if node.has_children {
            return Err(fault(
                DtFault::new(DtProblem::PropertyAfterChild).named(name),
            ));
        }
        if node.property_names.iter().any(|n| n == name) {
            return Err(fault(
                DtFault::new(DtProblem::DuplicateProperty).named(name),
            ));
        }
        node.property_names.push(name.to_owned());
        let len = u32::try_from(value.len())
            .map_err(|_| fault(DtFault::new(DtProblem::PropertyTooLarge).named(name)))?;
        let off = self.string_offset(name)?;
        self.push_u32(PROP);
        self.push_u32(len);
        self.push_u32(off);
        self.structure.extend_from_slice(value);
        self.pad();
        Ok(())
    }

    /// A property with no value, such as `interrupt-controller`.
    pub fn property_empty(&mut self, name: &str) -> Result<()> {
        self.property(name, &[])
    }

    /// A property holding one 32-bit cell.
    pub fn property_u32(&mut self, name: &str, value: u32) -> Result<()> {
        self.property(name, &value.to_be_bytes())
    }

    /// A property holding one 64-bit value (two cells).
    pub fn property_u64(&mut self, name: &str, value: u64) -> Result<()> {
        self.property(name, &value.to_be_bytes())
    }

    /// A property holding 32-bit cells, such as `interrupts`.
    pub fn property_cells(&mut self, name: &str, cells: &[u32]) -> Result<()> {
        let bytes: Vec<u8> = cells.iter().flat_map(|c| c.to_be_bytes()).collect();
        self.property(name, &bytes)
    }

    /// A property holding 64-bit values, two cells each, such as `reg` when
    /// `#address-cells` and `#size-cells` are 2.
    pub fn property_u64_cells(&mut self, name: &str, values: &[u64]) -> Result<()> {
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        self.property(name, &bytes)
    }

    /// A property holding one string.
    pub fn property_string(&mut self, name: &str, value: &str) -> Result<()> {
        self.property_strings(name, &[value])
    }

    /// A property holding a list of strings, such as `compatible`. Strings
    /// may not contain NUL, which separates them.
    pub fn property_strings(&mut self, name: &str, values: &[&str]) -> Result<()> {
        let mut bytes = Vec::new();
        for s in values {
            if s.contains('\0') {
                return Err(fault(DtFault::new(DtProblem::NulInString).named(name)));
            }
            bytes.extend_from_slice(s.as_bytes());
            bytes.push(0);
        }
        self.property(name, &bytes)
    }

    /// Finish the blob. The root node must have been closed.
    pub fn finish(mut self) -> Result<Vec<u8>> {
        if !self.root_done {
            return Err(bad(DtProblem::RootNeverClosed));
        }
        self.push_u32(END);

        let rsvmap_size = (self.reservations.len() + 1) * 16;
        let off_rsvmap = HEADER_SIZE; // 40: already 8-aligned
        let off_struct = off_rsvmap + rsvmap_size;
        let off_strings = off_struct + self.structure.len();
        let total = off_strings + self.strings.len();
        if total > MAX_SIZE {
            return Err(fault(
                DtFault::new(DtProblem::BlobTooLarge).value(total as u64),
            ));
        }
        // All fit in u32: total <= MAX_SIZE.
        let header = [
            MAGIC,
            total as u32,
            off_struct as u32,
            off_strings as u32,
            off_rsvmap as u32,
            VERSION,
            LAST_COMPATIBLE_VERSION,
            self.boot_cpuid,
            self.strings.len() as u32,
            self.structure.len() as u32,
        ];
        let mut blob = Vec::with_capacity(total);
        for word in header {
            blob.extend_from_slice(&word.to_be_bytes());
        }
        for (address, size) in self.reservations.iter().chain([&(0, 0)]) {
            blob.extend_from_slice(&address.to_be_bytes());
            blob.extend_from_slice(&size.to_be_bytes());
        }
        blob.extend_from_slice(&self.structure);
        blob.extend_from_slice(&self.strings);
        debug_assert_eq!(blob.len(), total);
        Ok(blob)
    }
}

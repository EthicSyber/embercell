//! Reading a device-tree blob, treating every byte as hostile.

use super::{
    BEGIN_NODE, DeviceTree, END, END_NODE, HEADER_SIZE, MAGIC, MAX_DEPTH, MAX_SIZE, NOP, Node,
    PROP, Property, Reservation, check_node_name, check_property_name,
};
use crate::error::{Error, Result};

fn invalid(why: &'static str) -> Error {
    Error::InvalidDeviceTree(why)
}

fn be32(blob: &[u8], at: usize) -> Result<u32> {
    let end = at.checked_add(4).ok_or(invalid("offset overflow"))?;
    let bytes = blob.get(at..end).ok_or(invalid("truncated"))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn be64(blob: &[u8], at: usize) -> Result<u64> {
    let hi = u64::from(be32(blob, at)?);
    let lo = u64::from(be32(
        blob,
        at.checked_add(4).ok_or(invalid("offset overflow"))?,
    )?);
    Ok(hi << 32 | lo)
}

/// The NUL-terminated string starting at `at`, which must end before `limit`.
fn c_string(blob: &[u8], at: usize, limit: usize) -> Result<&str> {
    let area = blob.get(at..limit).ok_or(invalid("string out of bounds"))?;
    let len = area
        .iter()
        .position(|&b| b == 0)
        .ok_or(invalid("unterminated string"))?;
    core::str::from_utf8(&area[..len]).map_err(|_| invalid("name is not UTF-8"))
}

/// A section `[offset, offset + size)` checked to lie inside `total`.
fn section(offset: u32, size: u32, total: usize) -> Result<(usize, usize)> {
    let start = offset as usize;
    let end = start
        .checked_add(size as usize)
        .ok_or(invalid("section overflow"))?;
    if end > total {
        return Err(invalid("section outside the blob"));
    }
    Ok((start, end))
}

fn align4(n: usize) -> Result<usize> {
    n.checked_add(3)
        .map(|n| n & !3)
        .ok_or(invalid("offset overflow"))
}

pub(super) fn parse(blob: &[u8]) -> Result<DeviceTree> {
    if blob.len() < HEADER_SIZE {
        return Err(invalid("shorter than the header"));
    }
    let word = |i: usize| be32(blob, i * 4);
    if word(0)? != MAGIC {
        return Err(invalid("bad magic"));
    }
    let total = word(1)? as usize;
    if total > blob.len() || !(HEADER_SIZE..=MAX_SIZE).contains(&total) {
        return Err(invalid("bad total size"));
    }
    let blob = &blob[..total];
    let (off_struct, off_strings, off_rsvmap) = (word(2)?, word(3)?, word(4)?);
    let (version, last_compatible) = (word(5)?, word(6)?);
    let boot_cpuid = word(7)?;
    let (size_strings, size_struct) = (word(8)?, word(9)?);
    if version < 16 || last_compatible > 17 {
        return Err(invalid("unsupported version"));
    }
    if off_struct % 4 != 0 || off_rsvmap % 8 != 0 {
        return Err(invalid("misaligned section"));
    }
    let (struct_start, struct_end) = section(off_struct, size_struct, total)?;
    let (strings_start, strings_end) = section(off_strings, size_strings, total)?;

    // Memory reservations: (address, size) pairs until a (0, 0) entry.
    let mut reservations = Vec::new();
    let mut at = off_rsvmap as usize;
    loop {
        let (address, size) = (be64(blob, at)?, be64(blob, at + 8)?);
        at = at.checked_add(16).ok_or(invalid("offset overflow"))?;
        if address == 0 && size == 0 {
            break;
        }
        reservations.push(Reservation { address, size });
    }

    // The structure block, walked with an explicit stack of open nodes.
    let mut open: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    let mut at = struct_start;
    loop {
        if at >= struct_end {
            return Err(invalid("structure block ends without END"));
        }
        let token = be32(&blob[..struct_end], at)?;
        at += 4;
        match token {
            BEGIN_NODE => {
                if root.is_some() {
                    return Err(invalid("a second root node"));
                }
                let name = c_string(blob, at, struct_end)?;
                at = align4(at + name.len() + 1)?;
                if open.is_empty() {
                    if !name.is_empty() {
                        return Err(invalid("the root must be named \"\""));
                    }
                } else {
                    check_node_name(name)?;
                }
                if open.len() >= MAX_DEPTH {
                    return Err(invalid("nodes nested too deeply"));
                }
                open.push(Node::new(name));
            }
            END_NODE => {
                let node = open.pop().ok_or(invalid("END_NODE without a node"))?;
                match open.last_mut() {
                    Some(parent) => {
                        if parent.child(&node.name).is_some() {
                            return Err(invalid("two child nodes with the same name"));
                        }
                        parent.children.push(node);
                    }
                    None => root = Some(node),
                }
            }
            PROP => {
                let len = be32(&blob[..struct_end], at)? as usize;
                let name_off = be32(&blob[..struct_end], at + 4)? as usize;
                at += 8;
                let value_end = at.checked_add(len).ok_or(invalid("offset overflow"))?;
                let value = blob.get(at..value_end).filter(|_| value_end <= struct_end);
                let value = value
                    .ok_or(invalid("property value out of bounds"))?
                    .to_vec();
                at = align4(value_end)?;
                let name_at = strings_start
                    .checked_add(name_off)
                    .ok_or(invalid("offset overflow"))?;
                let name = c_string(blob, name_at, strings_end)?;
                check_property_name(name)?;
                let node = open
                    .last_mut()
                    .ok_or(invalid("a property outside any node"))?;
                if !node.children.is_empty() {
                    return Err(invalid("a property after a child node"));
                }
                if node.property(name).is_some() {
                    return Err(invalid("two properties with the same name"));
                }
                node.properties.push(Property::new(name, value));
            }
            NOP => {}
            END => {
                return match (root, open.is_empty()) {
                    (Some(root), true) => Ok(DeviceTree {
                        boot_cpuid,
                        reservations,
                        root,
                    }),
                    _ => Err(invalid("END before the root node closed")),
                };
            }
            _ => return Err(invalid("unknown token")),
        }
    }
}

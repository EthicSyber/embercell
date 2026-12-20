//! Reading a device-tree blob, treating every byte as hostile.
//!
//! Every refusal names the problem and, where there is one, the byte offset
//! in the blob and the name or value involved.

use super::{
    BEGIN_NODE, DeviceTree, END, END_NODE, HEADER_SIZE, MAGIC, MAX_DEPTH, MAX_SIZE, NOP, Node,
    PROP, Property, Reservation, check_node_name, check_property_name,
};
use crate::error::{DtFault, DtProblem, Error, ErrorKind, Result};

/// A read error for `problem` at byte `at`.
#[track_caller]
fn bad(problem: DtProblem, at: usize) -> Error {
    fault(DtFault::new(problem).at(at))
}

#[track_caller]
fn fault(fault: DtFault) -> Error {
    ErrorKind::DeviceTreeRead(fault).into()
}

fn be32(blob: &[u8], at: usize) -> Result<u32> {
    let end = at
        .checked_add(4)
        .ok_or_else(|| bad(DtProblem::OffsetOverflow, at))?;
    let bytes = blob
        .get(at..end)
        .ok_or_else(|| bad(DtProblem::Truncated, at))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn be64(blob: &[u8], at: usize) -> Result<u64> {
    let hi = u64::from(be32(blob, at)?);
    let next = at
        .checked_add(4)
        .ok_or_else(|| bad(DtProblem::OffsetOverflow, at))?;
    let lo = u64::from(be32(blob, next)?);
    Ok(hi << 32 | lo)
}

/// The NUL-terminated string starting at `at`, which must end before `limit`.
fn c_string(blob: &[u8], at: usize, limit: usize) -> Result<&str> {
    let area = blob
        .get(at..limit)
        .ok_or_else(|| bad(DtProblem::StringOutOfBounds, at))?;
    let len = area
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| bad(DtProblem::UnterminatedString, at))?;
    core::str::from_utf8(&area[..len]).map_err(|_| bad(DtProblem::NotUtf8, at))
}

/// A section `[offset, offset + size)` checked to lie inside `total`.
fn section(offset: u32, size: u32, total: usize) -> Result<(usize, usize)> {
    let start = offset as usize;
    let end = start
        .checked_add(size as usize)
        .ok_or_else(|| bad(DtProblem::SectionOverflow, start))?;
    if end > total {
        return Err(fault(
            DtFault::new(DtProblem::SectionOutside)
                .at(start)
                .value(size.into()),
        ));
    }
    Ok((start, end))
}

fn align4(n: usize) -> Result<usize> {
    n.checked_add(3)
        .map(|n| n & !3)
        .ok_or_else(|| bad(DtProblem::OffsetOverflow, n))
}

pub(super) fn parse(blob: &[u8]) -> Result<DeviceTree> {
    if blob.len() < HEADER_SIZE {
        return Err(fault(
            DtFault::new(DtProblem::ShorterThanHeader).value(blob.len() as u64),
        ));
    }
    let word = |i: usize| be32(blob, i * 4);
    let magic = word(0)?;
    if magic != MAGIC {
        return Err(fault(
            DtFault::new(DtProblem::BadMagic).at(0).value(magic.into()),
        ));
    }
    let total = word(1)? as usize;
    if total > blob.len() || !(HEADER_SIZE..=MAX_SIZE).contains(&total) {
        return Err(fault(
            DtFault::new(DtProblem::BadTotalSize)
                .at(4)
                .value(total as u64),
        ));
    }
    let blob = &blob[..total];
    let (off_struct, off_strings, off_rsvmap) = (word(2)?, word(3)?, word(4)?);
    let (version, last_compatible) = (word(5)?, word(6)?);
    let boot_cpuid = word(7)?;
    let (size_strings, size_struct) = (word(8)?, word(9)?);
    if version < 16 || last_compatible > 17 {
        return Err(fault(
            DtFault::new(DtProblem::UnsupportedVersion)
                .at(20)
                .value(version.into()),
        ));
    }
    if off_struct % 4 != 0 {
        return Err(fault(
            DtFault::new(DtProblem::MisalignedSection)
                .at(8)
                .value(off_struct.into()),
        ));
    }
    if off_rsvmap % 8 != 0 {
        return Err(fault(
            DtFault::new(DtProblem::MisalignedSection)
                .at(16)
                .value(off_rsvmap.into()),
        ));
    }
    let (struct_start, struct_end) = section(off_struct, size_struct, total)?;
    let (strings_start, strings_end) = section(off_strings, size_strings, total)?;

    // Memory reservations: (address, size) pairs until a (0, 0) entry.
    let mut reservations = Vec::new();
    let mut at = off_rsvmap as usize;
    loop {
        let (address, size) = (be64(blob, at)?, be64(blob, at + 8)?);
        at = at
            .checked_add(16)
            .ok_or_else(|| bad(DtProblem::OffsetOverflow, at))?;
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
            return Err(bad(DtProblem::NoEnd, at));
        }
        let token_at = at;
        let token = be32(&blob[..struct_end], at)?;
        at += 4;
        match token {
            BEGIN_NODE => {
                if root.is_some() {
                    return Err(bad(DtProblem::SecondRoot, token_at));
                }
                let name = c_string(blob, at, struct_end)?;
                at = align4(at + name.len() + 1)?;
                if open.is_empty() {
                    if !name.is_empty() {
                        return Err(fault(
                            DtFault::new(DtProblem::RootNotEmpty)
                                .at(token_at)
                                .named(name),
                        ));
                    }
                } else {
                    check_node_name(name).map_err(|f| fault(f.at(token_at)))?;
                }
                if open.len() >= MAX_DEPTH {
                    return Err(fault(
                        DtFault::new(DtProblem::NestedTooDeeply)
                            .at(token_at)
                            .named(name),
                    ));
                }
                open.push(Node::new(name));
            }
            END_NODE => {
                let node = open
                    .pop()
                    .ok_or_else(|| bad(DtProblem::EndNodeWithoutNode, token_at))?;
                match open.last_mut() {
                    Some(parent) => {
                        if parent.child(&node.name).is_some() {
                            return Err(fault(
                                DtFault::new(DtProblem::DuplicateChild)
                                    .at(token_at)
                                    .named(&node.name),
                            ));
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
                let value_end = at
                    .checked_add(len)
                    .ok_or_else(|| bad(DtProblem::OffsetOverflow, at))?;
                let value = blob.get(at..value_end).filter(|_| value_end <= struct_end);
                let value = value
                    .ok_or_else(|| {
                        fault(
                            DtFault::new(DtProblem::ValueOutOfBounds)
                                .at(at)
                                .value(len as u64),
                        )
                    })?
                    .to_vec();
                at = align4(value_end)?;
                let name_at = strings_start
                    .checked_add(name_off)
                    .ok_or_else(|| bad(DtProblem::OffsetOverflow, token_at))?;
                let name = c_string(blob, name_at, strings_end)?;
                check_property_name(name).map_err(|f| fault(f.at(token_at)))?;
                let in_node = |p: DtProblem| fault(DtFault::new(p).at(token_at).named(name));
                let node = open
                    .last_mut()
                    .ok_or_else(|| in_node(DtProblem::PropertyOutsideNode))?;
                if !node.children.is_empty() {
                    return Err(in_node(DtProblem::PropertyAfterChild));
                }
                if node.property(name).is_some() {
                    return Err(in_node(DtProblem::DuplicateProperty));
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
                    _ => Err(bad(DtProblem::EndBeforeRootClosed, token_at)),
                };
            }
            _ => {
                return Err(fault(
                    DtFault::new(DtProblem::UnknownToken)
                        .at(token_at)
                        .value(token.into()),
                ));
            }
        }
    }
}

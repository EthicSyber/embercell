use super::*;
use crate::testutil::Rng;

/// A small tree shaped like the one a VM will get in version 0.3.
fn virt_tree() -> DeviceTree {
    let cells = |v: &[u32]| v.iter().flat_map(|c| c.to_be_bytes()).collect::<Vec<u8>>();
    let strings = |v: &[&str]| {
        v.iter()
            .flat_map(|s| s.bytes().chain([0]))
            .collect::<Vec<u8>>()
    };
    let mut root = Node::new("");
    root.properties = vec![
        Property::new("#address-cells", cells(&[2])),
        Property::new("#size-cells", cells(&[2])),
        Property::new(
            "compatible",
            strings(&["embercell,virt", "linux,dummy-virt"]),
        ),
    ];
    let mut chosen = Node::new("chosen");
    chosen.properties = vec![Property::new("bootargs", strings(&["console=ttyAMA0"]))];
    let mut memory = Node::new("memory@40000000");
    memory.properties = vec![
        Property::new("device_type", strings(&["memory"])),
        Property::new("reg", cells(&[0, 0x4000_0000, 0, 0x0800_0000])),
    ];
    let mut cpus = Node::new("cpus");
    cpus.properties = vec![
        Property::new("#address-cells", cells(&[1])),
        Property::new("#size-cells", cells(&[0])),
    ];
    let mut cpu0 = Node::new("cpu@0");
    cpu0.properties = vec![
        Property::new("device_type", strings(&["cpu"])),
        Property::new("compatible", strings(&["arm,arm-v8"])),
        Property::new("reg", cells(&[0])),
        Property::new("enable-method", strings(&["psci"])),
    ];
    cpus.children = vec![cpu0];
    let mut gic = Node::new("intc@8000000");
    gic.properties = vec![
        Property::new("interrupt-controller", vec![]),
        Property::new("#interrupt-cells", cells(&[3])),
        Property::new("phandle", cells(&[1])),
    ];
    root.children = vec![chosen, memory, cpus, gic];
    DeviceTree {
        boot_cpuid: 0,
        reservations: vec![Reservation {
            address: 0x4800_0000,
            size: 0x1000,
        }],
        root,
    }
}

#[test]
fn writes_a_well_formed_header() {
    let blob = virt_tree().to_blob().unwrap();
    let word = |i: usize| u32::from_be_bytes(blob[i * 4..i * 4 + 4].try_into().unwrap());
    assert_eq!(word(0), MAGIC);
    assert_eq!(word(1) as usize, blob.len());
    assert_eq!(word(4), 40, "reservations follow the header");
    assert_eq!(word(2), 40 + 2 * 16, "one reservation plus the terminator");
    assert_eq!(word(5), 17);
    assert_eq!(word(6), 16);
    assert_eq!(word(3), word(2) + word(9), "strings follow the structure");
    // Property names are stored once: "compatible" appears twice in the tree.
    let strings = &blob[word(3) as usize..];
    assert_eq!(
        strings.windows(11).filter(|w| w == b"compatible\0").count(),
        1
    );
}

#[test]
fn reads_back_what_it_writes() {
    let tree = virt_tree();
    let blob = tree.to_blob().unwrap();
    let back = DeviceTree::parse(&blob).unwrap();
    assert_eq!(back, tree);
    assert_eq!(back.to_blob().unwrap(), blob);

    let cpu = back.root.find("/cpus/cpu@0").unwrap();
    assert_eq!(cpu.property("reg").unwrap().as_u32(), Some(0));
    assert_eq!(
        back.root
            .property("compatible")
            .unwrap()
            .as_strings()
            .unwrap(),
        ["embercell,virt", "linux,dummy-virt"]
    );
    let reg = back
        .root
        .find("memory@40000000")
        .unwrap()
        .property("reg")
        .unwrap();
    assert_eq!(reg.as_cells().unwrap(), [0, 0x4000_0000, 0, 0x0800_0000]);
    assert!(back.root.find("cpus/cpu@1").is_none());
}

#[test]
fn prints_device_tree_source() {
    let mut root = Node::new("");
    root.properties = vec![
        Property::new("model", b"embercell\0".to_vec()),
        Property::new("cells", vec![0, 0, 0, 1, 0xde, 0xad, 0xbe, 0xef]),
        Property::new("bytes", vec![1, 2, 3]),
        Property::new("flag", vec![]),
    ];
    root.children = vec![Node::new("child@1")];
    let tree = DeviceTree {
        root,
        ..DeviceTree::default()
    };
    let expected = "/dts-v1/;\n\n/ {\n\tmodel = \"embercell\";\n\tcells = <0x1 0xdeadbeef>;\n\
                    \tbytes = [01 02 03];\n\tflag;\n\tchild@1 {\n\t};\n};\n";
    assert_eq!(tree.to_string(), expected);
}

#[test]
fn property_accessors_read_the_right_widths() {
    let p = |bytes: &[u8]| Property::new("p", bytes.to_vec());
    assert_eq!(p(&[0, 0, 1, 2]).as_u32(), Some(0x102));
    assert_eq!(p(&[0, 0, 1]).as_u32(), None);
    assert_eq!(p(&[0, 0, 0, 1, 0, 0, 0, 2]).as_u64(), Some(0x1_0000_0002));
    assert_eq!(p(&[0, 0, 0, 1]).as_u64(), None);
    assert_eq!(p(&[0, 0, 0, 1, 0, 0, 0, 2]).as_cells(), Some(vec![1, 2]));
    assert_eq!(p(b"a\0bc\0").as_strings(), Some(vec!["a", "bc"]));
    assert_eq!(p(b"no terminator").as_strings(), None);
}

#[test]
fn names_may_be_31_characters_and_no_more() {
    let mut w = FdtWriter::new();
    let _root = w.begin_node("").unwrap();
    w.property(&"p".repeat(31), &[]).unwrap();
    assert!(w.property(&"q".repeat(32), &[]).is_err());
    let at31 = format!("n@{}", "1".repeat(31));
    let at32 = format!("m@{}", "1".repeat(32));
    assert!(w.begin_node(&at31).is_ok(), "a 31-character unit address");
    assert!(w.begin_node(&at32).is_err(), "a 32-character unit address");
}

#[test]
#[cfg_attr(miri, ignore = "megabytes of blob are slow under Miri")]
fn blobs_may_be_up_to_2_mib() {
    let tree_with = |len: usize| {
        let mut root = Node::new("");
        root.properties.push(Property::new("big", vec![0x5a; len]));
        DeviceTree {
            root,
            ..DeviceTree::default()
        }
    };
    let big = tree_with(1536 * 1024);
    let blob = big.to_blob().unwrap();
    assert_eq!(DeviceTree::parse(&blob).unwrap(), big);
    assert_eq!(
        err(tree_with(2 * 1024 * 1024).to_blob()),
        "blob larger than 2 MiB"
    );
}

#[test]
fn a_blob_of_exactly_2_mib_is_the_largest() {
    // Header 40, reservation terminator 16, root 8, property 12 + value,
    // END_NODE 4, END 4, the string "big\0" 4: 88 bytes around the value.
    let tree_with = |len: usize| {
        let mut root = Node::new("");
        root.properties.push(Property::new("big", vec![0; len]));
        DeviceTree {
            root,
            ..DeviceTree::default()
        }
    };
    let blob = tree_with(MAX_SIZE - 88).to_blob().unwrap();
    assert_eq!(blob.len(), MAX_SIZE);
    assert_eq!(DeviceTree::parse(&blob).unwrap(), tree_with(MAX_SIZE - 88));
    assert_eq!(
        err(tree_with(MAX_SIZE - 84).to_blob()),
        "blob larger than 2 MiB"
    );
}

#[test]
fn writer_helpers_encode_big_endian_cells() {
    let mut w = FdtWriter::new();
    let root = w.begin_node("").unwrap();
    w.property_empty("e").unwrap();
    w.property_u32("a", 0x0102_0304).unwrap();
    w.property_u64("b", 0x0102_0304_0506_0708).unwrap();
    w.property_cells("c", &[1, 2]).unwrap();
    w.property_u64_cells("d", &[3, 0x4_0000_0005]).unwrap();
    w.end_node(root).unwrap();
    let tree = DeviceTree::parse(&w.finish().unwrap()).unwrap();
    let value = |n: &str| tree.root.property(n).unwrap().value.clone();
    assert_eq!(value("e"), b"");
    assert_eq!(value("a"), [1, 2, 3, 4]);
    assert_eq!(value("b"), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(value("c"), [0, 0, 0, 1, 0, 0, 0, 2]);
    assert_eq!(value("d"), [0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5]);
}

#[test]
fn reader_accepts_every_version_it_claims() {
    let good = virt_tree().to_blob().unwrap();
    let with = |i: usize, v: u32| {
        let mut b = good.clone();
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        b
    };
    assert_eq!(
        DeviceTree::parse(&with(5, 16)).unwrap(),
        virt_tree(),
        "version 16"
    );
    assert_eq!(
        DeviceTree::parse(&with(6, 17)).unwrap(),
        virt_tree(),
        "last compatible 17"
    );
    assert_eq!(err(DeviceTree::parse(&with(6, 18))), "unsupported version");
    // A header alone is not "shorter than the header".
    assert_ne!(
        err(DeviceTree::parse(&good[..40])),
        "shorter than the header"
    );
}

#[test]
fn reservations_at_address_zero_are_kept() {
    let mut tree = virt_tree();
    tree.reservations.insert(
        0,
        Reservation {
            address: 0,
            size: 0x2000,
        },
    );
    let blob = tree.to_blob().unwrap();
    assert_eq!(DeviceTree::parse(&blob).unwrap(), tree);
}

#[test]
fn a_second_root_is_refused() {
    let mut w = FdtWriter::default();
    let root = w.begin_node("").unwrap();
    w.end_node(root).unwrap();
    assert_eq!(err(w.begin_node("")), "a second root node");
    assert_eq!(err(w.begin_node("x")), "a second root node");
    assert!(w.finish().is_ok(), "the first root still makes a blob");
}

#[test]
fn two_children_with_one_name_are_refused() {
    // The writer refuses to make such a blob.
    let mut w = FdtWriter::new();
    let _root = w.begin_node("").unwrap();
    let a = w.begin_node("cpu@0").unwrap();
    w.end_node(a).unwrap();
    assert_eq!(
        err(w.begin_node("cpu@0")),
        "two child nodes with the same name"
    );

    // The reader refuses one built directly: children "cpu@0" and "cpu@1",
    // then the second renamed to the first. Names and padding stay the
    // same length, so nothing else in the blob moves.
    let mut root = Node::new("");
    root.children = vec![Node::new("cpu@0"), Node::new("cpu@1")];
    let tree = DeviceTree {
        root,
        ..DeviceTree::default()
    };
    let mut blob = tree.to_blob().unwrap();
    let at = blob.windows(6).position(|w| w == b"cpu@1\0").unwrap();
    blob[at + 4] = b'0';
    assert_eq!(
        err(DeviceTree::parse(&blob)),
        "two child nodes with the same name"
    );
}

#[test]
fn reader_skips_nop_tokens() {
    // Splice a NOP after the root's BEGIN_NODE and name, then fix the
    // header's sizes and offsets.
    let good = virt_tree().to_blob().unwrap();
    let word = |b: &[u8], i: usize| u32::from_be_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    let off_struct = word(&good, 2) as usize;
    let mut blob = good[..off_struct + 8].to_vec();
    blob.extend_from_slice(&4u32.to_be_bytes()); // FDT_NOP
    blob.extend_from_slice(&good[off_struct + 8..]);
    for (i, grow) in [(1, 4), (3, 4), (9, 4)] {
        let v = word(&blob, i) + grow;
        blob[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    assert_eq!(DeviceTree::parse(&blob).unwrap(), virt_tree());
}

#[test]
fn source_shows_strings_only_when_they_are_strings() {
    let shown = |value: &[u8]| {
        let mut root = Node::new("");
        root.properties.push(Property::new("v", value.to_vec()));
        DeviceTree {
            root,
            ..DeviceTree::default()
        }
        .to_string()
    };
    assert!(shown(b"ok\0").contains("v = \"ok\";"));
    assert!(shown(b"a\0b\0").contains("v = \"a\", \"b\";"));
    // Everything below is not a clean list of printable strings.
    assert!(shown(b"\0").contains("v = [00];"), "one empty string");
    assert!(
        shown(b"a\0\0").contains("v = [61 00 00];"),
        "an empty string in the list"
    );
    assert!(shown(b"x\"y\0").contains("v = <0x78227900>;"), "a quote");
    assert!(
        shown(b"x\\y\0").contains("v = <0x785c7900>;"),
        "a backslash"
    );
    assert!(
        shown(b"\x01ab\0").contains("v = <0x1616200>;"),
        "a control character"
    );
    assert!(shown(b"abc").contains("v = [61 62 63];"), "no terminator");
}

#[test]
fn source_output_stops_at_the_depth_limit() {
    fn chain(n: usize) -> Node {
        let mut node = Node::new("n");
        for _ in 1..n {
            node = Node {
                name: "n".into(),
                properties: vec![],
                children: vec![node],
            };
        }
        node
    }
    let tree = |nodes: usize| DeviceTree {
        root: Node {
            name: String::new(),
            properties: vec![],
            children: vec![chain(nodes - 1)],
        },
        ..DeviceTree::default()
    };
    assert!(!tree(MAX_DEPTH).to_string().contains("omitted"));
    let deep = tree(MAX_DEPTH + 1).to_string();
    assert_eq!(
        deep.matches(" {").count(),
        MAX_DEPTH,
        "{} levels printed",
        MAX_DEPTH
    );
    assert!(deep.contains("/* deeper nodes omitted */"));
}

// ---------------------------------------------------------------------------
// Random trees

const NODE_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789,._+-";
const PROP_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789,._+?#-";

fn random_name(rng: &mut Rng, chars: &[u8], max: u64) -> String {
    (0..1 + rng.below(max))
        .map(|_| chars[rng.below(chars.len() as u64) as usize] as char)
        .collect()
}

fn random_node(rng: &mut Rng, name: String, depth: usize) -> Node {
    let mut node = Node::new(&name);
    for i in 0..rng.below(5) {
        // A numeric suffix keeps names unique within the node.
        let name = format!("{}{i}", random_name(rng, PROP_CHARS, 20));
        let value = (0..rng.below(24)).map(|_| rng.next_u64() as u8).collect();
        node.properties.push(Property::new(&name, value));
    }
    if depth < 5 {
        for i in 0..rng.below(4) {
            let mut name = format!("{}{i}", random_name(rng, NODE_CHARS, 12));
            if rng.below(2) == 0 {
                name.push_str(&format!("@{:x}", rng.next_u64()));
            }
            node.children.push(random_node(rng, name, depth + 1));
        }
    }
    node
}

fn random_tree(rng: &mut Rng) -> DeviceTree {
    DeviceTree {
        boot_cpuid: rng.below(4) as u32,
        reservations: (0..rng.below(3))
            .map(|_| Reservation {
                address: rng.below(1 << 40),
                size: 1 + rng.below(1 << 20),
            })
            .collect(),
        root: random_node(rng, String::new(), 0),
    }
}

#[test]
fn random_trees_round_trip() {
    let mut rng = Rng::new(0x0fd7);
    for _ in 0..crate::testutil::scaled(2_000) {
        let tree = random_tree(&mut rng);
        let blob = tree.to_blob().unwrap();
        let back = DeviceTree::parse(&blob).unwrap();
        assert_eq!(back, tree);
        assert_eq!(back.to_blob().unwrap(), blob);
    }
}

// ---------------------------------------------------------------------------
// Refusals

/// The problem's reason, from a read or build error.
fn err(result: crate::Result<impl core::fmt::Debug>) -> &'static str {
    use crate::error::ErrorKind;
    match result.as_ref().map_err(|e| e.kind()) {
        Err(ErrorKind::DeviceTreeRead(f) | ErrorKind::DeviceTreeBuild(f)) => f.problem.reason(),
        _ => panic!("expected a device-tree error, got {result:?}"),
    }
}

#[test]
fn faults_say_where_and_what() {
    use crate::error::{DtFault, DtProblem, ErrorKind};
    let mut blob = virt_tree().to_blob().unwrap();
    let off_struct = u32::from_be_bytes(blob[8..12].try_into().unwrap()) as usize;
    blob[off_struct..off_struct + 4].copy_from_slice(&7u32.to_be_bytes());
    let e = DeviceTree::parse(&blob).unwrap_err();
    assert_eq!(
        e.kind(),
        &ErrorKind::DeviceTreeRead(
            DtFault::new(DtProblem::UnknownToken)
                .at(off_struct)
                .value(7)
        )
    );
    assert_eq!(
        e.to_string(),
        format!(
            "error[E0201]: invalid device-tree blob: unknown token, value 0x7 at byte {off_struct:#x}"
        )
    );
    // Building names the offending node.
    let mut w = FdtWriter::new();
    let _root = w.begin_node("").unwrap();
    let e = w.begin_node("bad name").unwrap_err();
    assert_eq!(
        e.code(),
        "E0202",
        "a tree embercell builds wrongly is a bug"
    );
    assert!(
        e.to_string().contains("bad node name (\"bad name\")"),
        "{e}"
    );
}

#[test]
fn writer_refuses_bad_names() {
    let mut w = FdtWriter::new();
    let _root = w.begin_node("").unwrap();
    for bad in [
        "",
        "a/b",
        "spa ce",
        "@1",
        "a@",
        "x@1@2",
        "thirty-two-characters-long-name!",
    ] {
        assert!(w.begin_node(bad).is_err(), "{bad:?}");
    }
    assert!(w.begin_node(&"a".repeat(32)).is_err());
    assert!(w.begin_node(&"a".repeat(31)).is_ok());
    for bad in ["", "a b", "a/b", "na=me", &"p".repeat(32)] {
        assert!(w.property(bad, &[]).is_err(), "{bad:?}");
    }
}

#[test]
fn writer_refuses_bad_structure() {
    // The root must come first and be named "".
    assert_eq!(
        err(FdtWriter::new().begin_node("x")),
        "the root must be named \"\""
    );
    // Properties need a node, and come before children.
    assert_eq!(
        err(FdtWriter::new().property("a", &[])),
        "a property outside any node"
    );
    let mut w = FdtWriter::new();
    let root = w.begin_node("").unwrap();
    w.property("a", &[]).unwrap();
    assert_eq!(
        err(w.property("a", &[])),
        "two properties with the same name"
    );
    let child = w.begin_node("c").unwrap();
    w.end_node(child).unwrap();
    assert_eq!(err(w.property("b", &[])), "a property after a child node");
    assert_eq!(err(w.begin_node("c")), "two child nodes with the same name");
    // Nodes close innermost first.
    let outer = w.begin_node("outer").unwrap();
    let inner = w.begin_node("inner").unwrap();
    assert_eq!(err(w.end_node(outer)), "nodes closed out of order");
    w.end_node(inner).unwrap();
    // Unfinished trees cannot be finished.
    let mut w2 = FdtWriter::new();
    let _root2 = w2.begin_node("").unwrap();
    assert_eq!(err(w2.finish()), "the root node was never closed");
    drop(root);
    // Strings may not hide NULs; reservations must be real.
    let mut w3 = FdtWriter::new();
    let _r = w3.begin_node("").unwrap();
    assert_eq!(
        err(w3.property_string("s", "a\0b")),
        "NUL inside a string property"
    );
    assert!(w3.reserve_memory(0x1000, 0).is_err());
    assert!(w3.reserve_memory(u64::MAX, 2).is_err());
}

#[test]
fn writer_and_reader_limit_depth() {
    fn chain(depth: usize) -> Node {
        let mut node = Node::new("n");
        for _ in 1..depth {
            node = Node {
                name: "n".into(),
                properties: vec![],
                children: vec![node],
            };
        }
        node
    }
    let tree_of = |depth| DeviceTree {
        root: Node {
            name: String::new(),
            properties: vec![],
            children: vec![chain(depth - 1)],
        },
        ..DeviceTree::default()
    };
    let blob = tree_of(MAX_DEPTH).to_blob().unwrap();
    assert_eq!(DeviceTree::parse(&blob).unwrap(), tree_of(MAX_DEPTH));
    assert_eq!(
        err(tree_of(MAX_DEPTH + 1).to_blob()),
        "nodes nested too deeply"
    );

    // A blob built byte by byte, one level too deep, is refused by the reader too.
    let mut deep = blob.clone();
    let struct_off = u32::from_be_bytes(deep[8..12].try_into().unwrap()) as usize;
    // Wrap the whole structure in one more node: BEGIN_NODE "n" ... END_NODE.
    let mut extra = Vec::new();
    extra.extend_from_slice(&BEGIN_NODE.to_be_bytes());
    extra.extend_from_slice(b"n\0\0\0");
    let root_begin = struct_off + 8; // after the root's BEGIN_NODE and its empty name
    deep.splice(root_begin..root_begin, extra);
    let end_at = deep.len() - 4 - 4; // before END and the root's END_NODE (no strings)
    deep.splice(end_at..end_at, END_NODE.to_be_bytes());
    let fix = |blob: &mut Vec<u8>, i: usize, v: u32| {
        blob[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes())
    };
    let total = deep.len() as u32;
    fix(&mut deep, 1, total);
    fix(&mut deep, 3, total); // strings block is empty, at the end
    fix(&mut deep, 9, total - struct_off as u32);
    assert_eq!(err(DeviceTree::parse(&deep)), "nodes nested too deeply");
}

#[test]
fn reader_refuses_broken_blobs() {
    let good = virt_tree().to_blob().unwrap();
    let with = |i: usize, v: u32| {
        let mut b = good.clone();
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        b
    };
    assert_eq!(
        err(DeviceTree::parse(&good[..39])),
        "shorter than the header"
    );
    assert_eq!(err(DeviceTree::parse(&with(0, 0xfeed_d00d))), "bad magic");
    assert_eq!(
        err(DeviceTree::parse(&good[..good.len() - 1])),
        "bad total size"
    );
    assert_eq!(
        err(DeviceTree::parse(&with(1, 0x0100_0000))),
        "bad total size"
    );
    assert_eq!(err(DeviceTree::parse(&with(5, 15))), "unsupported version");
    assert_eq!(err(DeviceTree::parse(&with(2, 41))), "misaligned section");
    assert_eq!(
        err(DeviceTree::parse(&with(9, 0xffff_0000))),
        "section outside the blob"
    );
    assert_eq!(
        err(DeviceTree::parse(&with(8, u32::MAX))),
        "section outside the blob"
    );

    // A structure block cut short before END.
    let size_struct = u32::from_be_bytes(good[36..40].try_into().unwrap());
    assert_eq!(
        err(DeviceTree::parse(&with(9, size_struct - 4))),
        "structure block ends without END"
    );

    // An unknown token where the root's BEGIN_NODE should be.
    let off_struct = u32::from_be_bytes(good[8..12].try_into().unwrap()) as usize;
    let mut bad_token = good.clone();
    bad_token[off_struct..off_struct + 4].copy_from_slice(&7u32.to_be_bytes());
    assert_eq!(err(DeviceTree::parse(&bad_token)), "unknown token");
}

/// Random corruption of a valid blob: flipped bytes, words set to awkward
/// values, truncation. The reader must answer every one without panicking.
#[test]
fn reader_survives_random_corruption() {
    let good = virt_tree().to_blob().unwrap();
    let mut rng = Rng::new(0xbad_b10b);
    let awkward = [0, 1, 2, 3, 4, 9, 0x7fff_ffff, 0xffff_fffc, u32::MAX];
    let (mut parsed, mut refused) = (0, 0);
    for _ in 0..crate::testutil::scaled(200_000) {
        let mut blob = good.clone();
        for _ in 0..1 + rng.below(4) {
            let i = rng.below(blob.len() as u64) as usize;
            if rng.below(2) == 0 {
                blob[i] ^= 1 << rng.below(8);
            } else {
                let at = i & !3;
                let v = awkward[rng.below(awkward.len() as u64) as usize];
                if at + 4 <= blob.len() {
                    blob[at..at + 4].copy_from_slice(&v.to_be_bytes());
                }
            }
        }
        if rng.below(8) == 0 {
            blob.truncate(rng.below(blob.len() as u64) as usize);
        }
        match DeviceTree::parse(&blob) {
            Ok(_) => parsed += 1,
            Err(_) => refused += 1,
        }
    }
    // Both outcomes happen, so the corruption is reaching real decisions.
    if !cfg!(miri) {
        assert!(
            parsed > 0 && refused > 0,
            "parsed {parsed}, refused {refused}"
        );
    }
}

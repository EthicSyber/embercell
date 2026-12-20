//! Checks embercell's device-tree writer and reader against `dtc`, the
//! reference device-tree compiler, used here as a test-only tool.
//!
//! Each test is skipped (with a note) when `dtc` is not installed:
//! `brew install dtc` on macOS, `apt install device-tree-compiler` on Debian
//! and Ubuntu.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers: a failure to run dtc fails the test"
)]

use std::io::Write;
use std::process::{Command, Stdio};

use embercell_core::fdt::{DeviceTree, FdtWriter, Node, Property};

fn dtc_available() -> bool {
    let found = Command::new("dtc")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        eprintln!("note: dtc not installed, skipping the dtc reference checks");
    }
    found
}

/// Run `dtc` with `args`, feeding `input` on stdin, and return stdout.
/// Fails the test, with dtc's message, if dtc reports an error.
fn dtc(args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut child = Command::new("dtc")
        .args(args)
        .args(["-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start dtc");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "dtc {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn sample() -> Vec<u8> {
    let mut w = FdtWriter::new();
    w.reserve_memory(0x4800_0000, 0x1000).unwrap();
    let root = w.begin_node("").unwrap();
    w.property_u32("#address-cells", 2).unwrap();
    w.property_u32("#size-cells", 2).unwrap();
    w.property_strings("compatible", &["embercell,virt", "linux,dummy-virt"])
        .unwrap();
    let chosen = w.begin_node("chosen").unwrap();
    w.property_string("bootargs", "console=ttyAMA0 earlycon")
        .unwrap();
    w.end_node(chosen).unwrap();
    let memory = w.begin_node("memory@40000000").unwrap();
    w.property_string("device_type", "memory").unwrap();
    w.property_u64_cells("reg", &[0x4000_0000, 0x0800_0000])
        .unwrap();
    w.end_node(memory).unwrap();
    let uart = w.begin_node("pl011@9000000").unwrap();
    w.property_strings("compatible", &["arm,pl011", "arm,primecell"])
        .unwrap();
    w.property_u64_cells("reg", &[0x0900_0000, 0x1000]).unwrap();
    w.property_cells("interrupts", &[0, 1, 4]).unwrap();
    w.end_node(uart).unwrap();
    w.end_node(root).unwrap();
    w.finish().unwrap()
}

/// dtc accepts our blob, and decompiling then recompiling it gives back the
/// same tree.
#[test]
fn dtc_reads_our_blobs() {
    if !dtc_available() {
        return;
    }
    let blob = sample();
    let source = dtc(&["-q", "-I", "dtb", "-O", "dts"], &blob);
    let text = String::from_utf8(source.clone()).unwrap();
    // dtc prints string lists as "a", "b" or as "a\0b", depending on version.
    assert!(
        text.contains("embercell,virt") && text.contains("linux,dummy-virt"),
        "{text}"
    );
    assert!(text.contains("pl011@9000000 {"), "{text}");
    assert!(text.contains("/memreserve/"), "{text}");
    let again = dtc(&["-q", "-I", "dts", "-O", "dtb"], &source);
    assert_eq!(
        DeviceTree::parse(&again).unwrap(),
        DeviceTree::parse(&blob).unwrap()
    );
}

/// The source we print compiles with dtc to the same tree.
#[test]
fn dtc_compiles_our_source() {
    if !dtc_available() {
        return;
    }
    let tree = DeviceTree::parse(&sample()).unwrap();
    let compiled = dtc(
        &["-q", "-I", "dts", "-O", "dtb"],
        tree.to_string().as_bytes(),
    );
    assert_eq!(DeviceTree::parse(&compiled).unwrap(), tree);
}

/// We read what dtc writes, including the parts of DTS we never print
/// ourselves: labels and phandle references, which dtc resolves.
#[test]
fn we_read_dtc_blobs() {
    if !dtc_available() {
        return;
    }
    let source = br#"/dts-v1/;
/ {
    #address-cells = <2>;
    #size-cells = <2>;
    interrupt-parent = <&gic>;
    gic: intc@8000000 {
        compatible = "arm,gic-v3";
        interrupt-controller;
        #interrupt-cells = <3>;
        reg = <0x0 0x08000000 0x0 0x10000>, <0x0 0x080a0000 0x0 0xf60000>;
    };
    timer {
        compatible = "arm,armv8-timer";
        interrupts = <1 13 4>, <1 14 4>, <1 11 4>, <1 10 4>;
    };
    data { bytes = [de ad be ef 01]; mixed = "a", "bc"; };
};
"#;
    let blob = dtc(&["-q", "-I", "dts", "-O", "dtb"], source);
    let tree = DeviceTree::parse(&blob).unwrap();
    let gic = tree.root.find("intc@8000000").unwrap();
    let phandle = gic
        .property("phandle")
        .expect("dtc gives referenced nodes a phandle");
    assert_eq!(
        tree.root.property("interrupt-parent").unwrap().as_u32(),
        phandle.as_u32()
    );
    assert_eq!(
        gic.property("interrupt-controller").unwrap().value,
        Vec::<u8>::new()
    );
    let timer = tree.root.find("timer").unwrap();
    assert_eq!(
        timer
            .property("interrupts")
            .unwrap()
            .as_cells()
            .unwrap()
            .len(),
        12
    );
    let data = tree.root.find("data").unwrap();
    assert_eq!(
        data.property("bytes").unwrap().value,
        [0xde, 0xad, 0xbe, 0xef, 0x01]
    );
    assert_eq!(
        data.property("mixed").unwrap().as_strings().unwrap(),
        ["a", "bc"]
    );
}

/// Random trees survive our writer, dtc's decompiler and compiler, and our
/// reader unchanged.
#[test]
fn random_trees_survive_a_trip_through_dtc() {
    if !dtc_available() {
        return;
    }
    let mut state = 0x00d7_c0deu64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..40 {
        let mut root = Node::new("");
        for i in 0..1 + next() % 5 {
            let mut child = Node::new(&format!("node{i}@{:x}", next() % 0x1_0000));
            for j in 0..next() % 4 {
                let len = (next() % 12) as usize;
                let value = (0..len).map(|_| next() as u8).collect();
                child
                    .properties
                    .push(Property::new(&format!("p{j}-x"), value));
            }
            root.children.push(child);
        }
        let tree = DeviceTree {
            root,
            ..DeviceTree::default()
        };
        let blob = tree.to_blob().unwrap();
        let source = dtc(&["-q", "-I", "dtb", "-O", "dts"], &blob);
        let again = dtc(&["-q", "-I", "dts", "-O", "dtb"], &source);
        assert_eq!(DeviceTree::parse(&again).unwrap(), tree, "round {round}");
    }
}

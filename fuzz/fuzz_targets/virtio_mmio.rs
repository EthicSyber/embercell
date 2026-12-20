#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| embercell_core::fuzz_targets::virtio_mmio(data));

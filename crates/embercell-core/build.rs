//! Rebuild the API docs when their theme changes. Cargo does not track the
//! file `.cargo/config.toml` hands rustdoc with `--html-in-header`, so
//! without this a new theme only appears after `cargo clean --doc`.
fn main() {
    println!("cargo::rerun-if-changed=../../docs/rustdoc/header.html");
}

//! The command line as a user meets it: exit codes, reports and JSON.

#![allow(
    clippy::expect_used,
    reason = "test helpers: failing to start the binary fails the test"
)]

use std::process::{Command, Output};

fn embercell(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_embercell"))
        .args(args)
        .env("NO_COLOR", "1")
        .env_remove("EMBERCELL_BACKTRACE")
        .output()
        .expect("run embercell")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn help_and_version_succeed() {
    let out = embercell(&["help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("inspect-kernel <Image>"));
    let out = embercell(&["version"]);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("embercell "));
}

#[test]
fn unknown_commands_are_usage_errors() {
    let out = embercell(&["frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    let err = stderr(&out);
    assert!(
        err.starts_with("error[E0604]: command not understood"),
        "{err}"
    );
    assert!(err.contains("= fix: run `embercell help`"), "{err}");
    let out = embercell(&["--error-format=xml", "help"]);
    assert_eq!(out.status.code(), Some(2));
}

/// Off Apple Silicon there is no hypervisor backend yet: a clear refusal.
/// (On a Mac, `test_all.sh` runs `cargo run -p embercell -- hello`, which
/// signs the binary first; the bare binary here would be refused HV_DENIED.)
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
#[test]
fn hello_needs_apple_silicon_here() {
    let out = embercell(&["hello"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.starts_with("error[E0602]: not supported"), "{err}");
    assert!(err.contains("needs macOS on Apple Silicon"), "{err}");
}

#[test]
fn missing_files_say_which_and_how_to_fix() {
    let out = embercell(&["dump-dtb", "/no/such/file.dtb"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.starts_with("error[E0603]: cannot use a file"), "{err}");
    assert!(err.contains("/no/such/file.dtb"), "{err}");
    assert!(
        err.contains("--> while reading the device tree /no/such/file.dtb"),
        "{err}"
    );
}

#[test]
fn embercell_backtrace_adds_the_location_and_a_backtrace() {
    let run = |value: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_embercell"));
        cmd.args(["inspect-kernel", "/no/such/Image"])
            .env("NO_COLOR", "1");
        match value {
            Some(v) => cmd.env("EMBERCELL_BACKTRACE", v),
            None => cmd.env_remove("EMBERCELL_BACKTRACE"),
        };
        stderr(&cmd.output().expect("run embercell"))
    };
    for off in [None, Some("0")] {
        let report = run(off);
        assert!(
            !report.contains("backtrace:") && !report.contains("= at:"),
            "{report}"
        );
    }
    let report = run(Some("1"));
    assert!(
        report.contains("= at: ") && report.contains("backtrace:"),
        "{report}"
    );
}

#[test]
fn json_errors_are_one_object_per_line() {
    let out = embercell(&["--error-format=json", "inspect-kernel", "/no/such/Image"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("{\"code\":\"E0603\",\"severity\":\"error\""),
        "{err}"
    );
    assert!(
        err.contains("\"context\":[\"inspecting the kernel /no/such/Image\"]"),
        "{err}"
    );
}

#[test]
fn panics_are_reported_as_internal_errors() {
    let out = embercell(&["debug-panic"]);
    assert_eq!(out.status.code(), Some(70), "a bug exits with EX_SOFTWARE");
    let err = stderr(&out);
    assert!(
        err.starts_with("internal error[E0900]: embercell panicked"),
        "{err}"
    );
    assert!(
        err.contains("debug-panic was asked for (at crates/embercell/src/main.rs:"),
        "{err}"
    );
    assert!(err.contains("please report it"), "{err}");
    let out = embercell(&["--error-format=json", "debug-panic"]);
    assert!(stderr(&out).starts_with("{\"code\":\"E0900\",\"severity\":\"internal error\""));
}

#[test]
fn the_catalogue_command_matches_the_docs() {
    let out = embercell(&["errors"]);
    let docs = include_str!("../../../docs/ERRORS.md");
    assert_eq!(String::from_utf8_lossy(&out.stdout), docs);
}

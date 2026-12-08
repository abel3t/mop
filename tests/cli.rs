//! Only what needs no scan of this machine: these must be quick, and must never read or delete
//! anything.

use std::process::{Command, Output, Stdio};

fn mop(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mop"));
    c.args(args).stdin(Stdio::null());
    c
}

fn run(c: &mut Command) -> (i32, String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = c.output().expect("mop runs");
    (
        status.code().unwrap_or(-1),
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    )
}

#[test]
fn version_and_help_need_nothing() {
    let (code, out, _) = run(&mut mop(&["--version"]));
    assert_eq!(code, 0);
    assert_eq!(out.trim(), format!("mop {}", env!("CARGO_PKG_VERSION")));
    // Homebrew's formula test runs this with its own HOME: it must not care.
    let (code, out, _) = run(mop(&["--version"]).env("HOME", "/"));
    assert_eq!(code, 0, "{out}");
    let (code, out, _) = run(&mut mop(&["--help"]));
    assert_eq!(code, 0);
    assert!(
        out.contains("mop scan") && out.contains("mop list") && out.contains("mop delete"),
        "{out}"
    );
}

#[test]
fn an_unknown_command_is_refused() {
    let (code, _, err) = run(&mut mop(&["sweep"]));
    assert_eq!(code, 2);
    assert!(err.contains("unknown command `sweep`"), "{err}");
}

#[test]
fn a_home_that_is_not_yours_stops_everything() {
    // (An empty HOME is not one: the account's home is used, as it should.)
    for home in ["/", "/tmp"] {
        let (code, _, err) = run(mop(&["delete", "trash"]).env("HOME", home));
        assert_eq!(code, 2, "HOME={home}: {err}");
        assert!(err.contains("HOME"), "HOME={home}: {err}");
    }
}

#[test]
fn the_screens_need_a_terminal() {
    // stdout is a pipe here.
    let (code, _, err) = run(&mut mop(&[]));
    assert_eq!(code, 2);
    assert!(err.contains("needs a terminal"), "{err}");
}

#[test]
fn scan_takes_no_folder() {
    // There is no browsing the disk by folder: only what mop can explain is offered.
    let (code, _, err) = run(&mut mop(&["scan", "/tmp"]));
    assert_eq!(code, 2);
    assert!(err.contains("takes no arguments"), "{err}");
}

#[test]
fn list_never_deletes_and_clean_is_gone() {
    // --path is what delete takes: list refuses it before scanning anything.
    let (code, _, err) = run(&mut mop(&["list", "trash", "--path", "/x"]));
    assert_eq!(code, 2);
    assert!(err.contains("mop delete"), "{err}");
    let (code, _, err) = run(&mut mop(&["delete", "trash", "--yes"]));
    assert_eq!(code, 2);
    assert!(err.contains("unknown option `--yes`"), "{err}");
    let (code, _, _) = run(&mut mop(&["clean"]));
    assert_eq!(code, 2);
}

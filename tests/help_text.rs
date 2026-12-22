//! `xfs --help` describes what the driver does now (#65).
//!
//! It said the driver would "(eventually)" mount volumes long after `mount`
//! worked, and that `info` prints a root NID, which is an EROFS field.
//!
//! Each test runs the `xfs` binary and reads the help a user sees.

use std::process::Command;

/// What `xfs <args>` prints, which must be a success.
fn help(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_xfs"))
        .args(args)
        .output()
        .expect("run xfs");
    assert!(
        out.status.success(),
        "xfs {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("help is UTF-8")
}

#[test]
fn the_summary_says_the_driver_mounts_volumes() {
    let help = help(&["--help"]);
    // Only what comes before the usage line: the command list below it names
    // `mount` whatever the summary says.
    let (summary, _) = help.split_once("Usage:").expect("a usage line");
    let summary = summary.to_lowercase();
    assert!(
        summary.contains("mount"),
        "the summary does not mention mounting: {summary}"
    );
    assert!(
        !summary.contains("eventually"),
        "the summary puts mounting in the future: {summary}"
    );
}

#[test]
fn info_is_described_with_xfs_fields() {
    let help = help(&["info", "--help"]).to_lowercase();
    assert!(
        help.contains("root inode") && !help.contains("nid"),
        "`xfs info` prints a root inode, and XFS has no NID: {help}"
    );
}

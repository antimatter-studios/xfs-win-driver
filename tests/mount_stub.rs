//! A build that has no WinFsp mount says so with an error.
//!
//! `Mount::run` blocks until the volume is dismounted, so its success
//! means a volume was mounted and later dismounted. A build without the
//! `mount` feature, or for a target other than Windows, can do neither,
//! and the caller's exit status is all a launcher or a script can see
//! (#40).
//!
//! Both tests open a real XFS image first, so the error they see is the
//! stub's and not a failure to read the disk. CI's `fixtures` job builds
//! that image and fails if any test skipped.

#![cfg(not(all(windows, feature = "mount")))]

// This file does not use every helper in `common`.
#[allow(dead_code)]
mod common;

use std::process::Command;

use common::fixture_or_skip;
use xfs_win_driver::mount::Mount;

/// What this build lacks, as the error has to name it.
fn missing() -> &'static str {
    if cfg!(feature = "mount") {
        "the target is not Windows"
    } else {
        "the `mount` feature is not enabled"
    }
}

#[test]
fn a_build_without_the_mount_returns_an_error_naming_what_is_missing() {
    let Some(img) = fixture_or_skip() else { return };
    let m = Mount::open(&img, None).expect("Mount::open on a real XFS image");

    let message = match m.run("X:") {
        Ok(()) => panic!("the mount stub reported success with nothing mounted"),
        Err(e) => e.to_string(),
    };
    assert!(message.contains("xfs"), "{message}");
    assert!(message.contains(missing()), "{message}");
}

#[test]
fn the_mount_command_exits_non_zero_when_the_build_has_no_mount() {
    let Some(img) = fixture_or_skip() else { return };
    let out = Command::new(env!("CARGO_BIN_EXE_xfs"))
        .arg("mount")
        .arg(&img)
        .args(["--drive", "X:"])
        .output()
        .expect("run the xfs binary");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "`xfs mount` exited {} with nothing mounted: {stderr}",
        out.status
    );
    assert!(stderr.contains(missing()), "{stderr}");
}

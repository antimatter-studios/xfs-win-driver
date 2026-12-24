//! A `--scratch-sidecar` that cannot be written is an error, never a
//! warning beside exit 0 (#47).
//!
//! The sidecar holds every change made to the mounted volume, and it is
//! written only at dismount. A path that cannot be written was accepted at
//! mount time; the failure was then printed as a warning, the changes were
//! dropped, and `xfs mount` exited 0.
//!
//! The tests of the path run the `xfs` binary on a disk that does not
//! exist, so the sidecar has to be refused before the disk is opened. A
//! build without `overlay-sidecar` refuses the option whatever the path is
//! (`release_has_sidecar.rs`), so this file needs the feature; CI's
//! `fixtures` job runs it with the feature on.

#![cfg(feature = "overlay-sidecar")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// The code of `mod winfsp_adapter`, without its comments. It compiles only
/// for Windows, so no test on another host can call it.
fn winfsp_adapter() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/mount.rs");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let code: Vec<&str> = text
        .lines()
        .skip_while(|line| !line.starts_with("mod winfsp_adapter {"))
        .take_while(|line| *line != "}")
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    let code = code.join("\n");
    assert!(
        code.contains("host.unmount();"),
        "mod winfsp_adapter, with its dismount, was not found in src/mount.rs"
    );
    code
}

/// The adapter had its own copy of the dismount policy, and that copy
/// turned a failed write into a warning. The policy is applied outside the
/// adapter, where a test on any host sees what becomes of the error.
#[test]
fn the_winfsp_adapter_does_not_apply_the_dismount_policy_itself() {
    let adapter = winfsp_adapter();
    let own: Vec<&str> = adapter
        .lines()
        .filter(|line| {
            ["dismount_policy", "DismountPolicy", "write_sidecar"]
                .iter()
                .any(|name| line.contains(name))
        })
        .map(str::trim)
        .collect();
    assert!(
        own.is_empty(),
        "the WinFsp adapter applies the dismount policy itself, where a failed sidecar \
         write is only a warning and `xfs mount` exits 0 with the changes lost: {own:#?}"
    );
}

/// `xfs mount` on a disk that does not exist, with this sidecar.
fn mount_missing_disk(dir: &Path, sidecar: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xfs"))
        .arg("mount")
        .arg(dir.join("no-such-disk.img"))
        .args(["--drive", "X:", "--scratch-sidecar"])
        .arg(sidecar)
        .output()
        .expect("run the xfs binary")
}

fn assert_refused(dir: &Path, sidecar: &Path) {
    let out = mount_missing_disk(dir, sidecar);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        !stderr.contains("opening XFS on"),
        "the disk was opened before {} was refused: {stderr}",
        sidecar.display()
    );
    assert!(
        stderr.contains("--scratch-sidecar") && stderr.contains(&sidecar.display().to_string()),
        "the error does not name the option and the path: {stderr}"
    );
}

/// The sidecar was accepted: the missing disk is what failed.
fn assert_accepted(dir: &Path, sidecar: &Path) {
    let out = mount_missing_disk(dir, sidecar);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("opening XFS on"), "{stderr}");
}

#[test]
fn a_sidecar_in_a_missing_directory_is_refused_before_the_disk_is_opened() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let missing = dir.path().join("no-such-directory");
    assert_refused(dir.path(), &missing.join("changes.json"));
    assert!(!missing.exists(), "the check created the directory");
}

#[test]
fn a_sidecar_that_is_a_directory_is_refused_before_the_disk_is_opened() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let taken = dir.path().join("a-directory");
    fs::create_dir(&taken).expect("create the directory");
    assert_refused(dir.path(), &taken);
    assert!(taken.is_dir(), "the check removed the directory");
}

/// An earlier sidecar may be the only copy of somebody's changes.
#[test]
fn the_check_leaves_an_existing_sidecar_as_it_was() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let sidecar = dir.path().join("changes.json");
    fs::write(&sidecar, b"an earlier sidecar").expect("write the earlier sidecar");
    let before = fs::metadata(&sidecar).unwrap().modified().unwrap();
    assert_accepted(dir.path(), &sidecar);
    assert_eq!(fs::read(&sidecar).unwrap(), b"an earlier sidecar");
    assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), before);
}

#[test]
fn the_check_leaves_no_file_behind_when_the_mount_fails() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    assert_accepted(dir.path(), &dir.path().join("changes.json"));
    let left = fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(left, 0, "the check left a file behind");
}

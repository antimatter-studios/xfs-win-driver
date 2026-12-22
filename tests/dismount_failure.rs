//! A sidecar write that fails at dismount is the mount's result (#47).
//!
//! `host_then_dismount` is what the Windows mount runs its WinFsp host
//! through. Here the host is a closure, so the dismount runs on any host;
//! `unwritable_sidecar.rs` holds the adapter to leaving the policy to it.

use std::fs;

use xfs_win_driver::mount::{host_then_dismount, DismountPolicy};
use xfs_win_driver::overlay::Overlay;

/// The directory goes while the volume is mounted, so the path passed the
/// check and the write is what fails.
#[test]
fn a_sidecar_write_that_fails_at_dismount_is_an_error() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let sub = dir.path().join("gone-by-dismount");
    fs::create_dir(&sub).expect("create the directory");
    let sidecar = sub.join("changes.json");
    let policy = DismountPolicy::Sidecar(sidecar.clone());
    policy.check().expect("the path is writable at mount time");

    let overlay = Overlay::new();
    let result = host_then_dismount(&overlay, &policy, || {
        overlay.write_file("/small.txt", b"KEPT".to_vec(), 0o100644);
        fs::remove_dir(&sub).expect("remove the directory");
        Ok(())
    });

    let message = format!("{:#}", result.expect_err("the changes were lost"));
    assert!(message.contains("changes were not saved"), "{message}");
    assert!(
        message.contains(&sidecar.display().to_string()),
        "{message}"
    );
}

/// The control: the same dismount with the directory still there.
#[cfg(feature = "overlay-sidecar")]
#[test]
fn a_dismount_that_writes_the_sidecar_succeeds() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let sidecar = dir.path().join("changes.json");
    let overlay = Overlay::new();
    host_then_dismount(&overlay, &DismountPolicy::Sidecar(sidecar.clone()), || {
        overlay.write_file("/small.txt", b"KEPT".to_vec(), 0o100644);
        Ok(())
    })
    .expect("write the sidecar");
    let json = fs::read_to_string(&sidecar).expect("the sidecar exists");
    assert!(json.contains("/small.txt"), "{json}");
}

/// A mount that never started has no changes to save, and must not replace
/// an earlier sidecar with an empty one.
#[test]
fn a_host_that_fails_leaves_an_earlier_sidecar_alone() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let sidecar = dir.path().join("changes.json");
    fs::write(&sidecar, b"an earlier sidecar").expect("write the earlier sidecar");
    let result = host_then_dismount(
        &Overlay::new(),
        &DismountPolicy::Sidecar(sidecar.clone()),
        || Err(anyhow::anyhow!("the drive letter is taken")),
    );
    assert!(result.unwrap_err().to_string().contains("drive letter"));
    assert_eq!(fs::read(&sidecar).unwrap(), b"an earlier sidecar");
}

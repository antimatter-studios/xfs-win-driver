//! A create at a name whose lookup fails is refused, unless the failure
//! says that the name does not exist (#84).
//!
//! The image is the one `scripts/build-fixtures.sh` makes, copied, with one
//! byte of one file's inode changed. The directory still names the file, but
//! the inode fails its checksum, so whatever is there cannot be read.
//!
//! This file needs the image, so it is behind the `overlay-sidecar` feature,
//! which CI's `fixtures` job turns on for it. It fails, not skips, without
//! the image.

#![cfg(feature = "overlay-sidecar")]

// This file does not use every helper in `common`.
#[allow(dead_code)]
mod common;

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use fs_xfs::Error;
use tempfile::TempDir;
use xfs_win_driver::mount::{ntstatus, ntstatus_for, CreateError, Mount};

const DAMAGED: &str = "/dir/one.txt";

fn image() -> PathBuf {
    common::fixture().expect(
        "no XFS fixture: build it with `sudo scripts/build-fixtures.sh`, or set XFS_TEST_IMAGE",
    )
}

/// Mounts a copy of the image in which the inode of [`DAMAGED`] fails its
/// checksum. The copy lives as long as the returned directory.
fn mount_damaged() -> (TempDir, Mount) {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("a scratch directory");
    let copy = scratch.path().join("damaged.img");
    fs::copy(image(), &copy).expect("copy the image");

    let last_byte = {
        let fs = common::mount(&copy);
        let inode = fs.lookup_path(DAMAGED).expect("look up the file");
        let start = fs.inode_offset(inode.ino).expect("find its inode");
        start + u64::from(fs.superblock().inodesize) - 1
    };
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&copy)
        .expect("open the copy");
    let mut byte = [0u8];
    file.seek(SeekFrom::Start(last_byte)).expect("seek");
    file.read_exact(&mut byte).expect("read the byte");
    byte[0] ^= 0xff;
    file.seek(SeekFrom::Start(last_byte)).expect("seek");
    file.write_all(&byte).expect("change the byte");
    drop(file);

    let mount = Mount::open_direct(&copy).expect("open the damaged image");
    let err = mount
        .fs
        .lookup_path(DAMAGED)
        .expect_err("the damaged file is still readable");
    assert!(
        !matches!(err, Error::NotFound | Error::NotADirectory),
        "the lookup must fail for the damage, not for a missing name: {err}"
    );
    (scratch, mount)
}

fn assert_refused(is_dir: bool) {
    let (_scratch, mount) = mount_damaged();
    let lookup = mount
        .fs
        .lookup_path(DAMAGED)
        .expect_err("the damaged file is still readable");
    let err = mount
        .create_path(DAMAGED, is_dir)
        .expect_err("a create at a name that cannot be read succeeded");
    assert_eq!(mount.overlay.changes_count(), 0, "nothing is staged");
    assert!(
        matches!(err, CreateError::Underlay(_)),
        "the create failed for something other than the unreadable lookup: {err:?}"
    );
    assert_eq!(
        err.ntstatus(),
        ntstatus_for(&lookup),
        "the create reported the wrong status for the unreadable lookup"
    );
    assert_ne!(
        err.ntstatus(),
        ntstatus::OBJECT_NAME_COLLISION,
        "an unreadable name was reported as a name collision"
    );
}

#[test]
fn a_file_created_at_a_name_that_cannot_be_read_is_refused() {
    assert_refused(false);
}

#[test]
fn a_directory_created_at_a_name_that_cannot_be_read_is_refused() {
    assert_refused(true);
}

#[test]
fn a_name_the_image_does_not_have_is_free_to_create() {
    let mount = Mount::open_direct(&image()).expect("open the image");
    let path = "/dir/new.txt";
    assert_eq!(mount.fs.lookup_path(path).unwrap_err(), Error::NotFound);
    mount.create_path(path, false).expect("create");
    assert_eq!(mount.read_path(path), Ok(Vec::new()));
    assert_eq!(mount.overlay.changes_count(), 1);
}

/// Where a directory has replaced a file of the image, the image answers "not
/// a directory" for every name in it. Those names are free too.
#[test]
fn a_name_below_what_the_image_has_as_a_file_is_free_to_create() {
    let mount = Mount::open_direct(&image()).expect("open the image");
    mount.overlay.create_dir("/empty.txt", 0o040755);
    let path = "/empty.txt/new.txt";
    assert_eq!(
        mount.fs.lookup_path(path).unwrap_err(),
        Error::NotADirectory
    );
    mount.create_path(path, false).expect("create");
    assert_eq!(mount.read_path(path), Ok(Vec::new()));
    assert_eq!(mount.overlay.changes_count(), 2);
}

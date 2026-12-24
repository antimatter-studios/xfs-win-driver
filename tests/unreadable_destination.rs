//! A rename onto a name whose lookup fails is refused, unless the failure
//! says that the name does not exist (#77).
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
use xfs_win_driver::mount::Mount;

const SOURCE: &str = "/small.txt";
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

fn assert_refused(replace_if_exists: bool) {
    let (_scratch, mount) = mount_damaged();
    let renamed = mount.rename_path(SOURCE, DAMAGED, replace_if_exists);
    assert!(
        renamed.is_err(),
        "a rename onto a destination that cannot be read succeeded"
    );
    assert_eq!(mount.overlay.changes_count(), 0, "nothing is staged");
    assert_eq!(
        mount.read_path(SOURCE).expect("the source is still there"),
        b"hello xfs"
    );
}

#[test]
fn a_destination_that_cannot_be_read_is_not_a_free_name() {
    assert_refused(false);
}

/// Permission to replace a file is not permission to replace something
/// unknown: it may be a directory.
#[test]
fn a_destination_that_cannot_be_read_is_not_replaced() {
    assert_refused(true);
}

#[test]
fn a_name_the_image_does_not_have_is_free() {
    let mount = Mount::open_direct(&image()).expect("open the image");
    let to = "/dir/new.txt";
    assert_eq!(mount.fs.lookup_path(to).unwrap_err(), Error::NotFound);
    mount.rename_path(SOURCE, to, false).expect("rename");
    assert_eq!(mount.read_path(to).expect("read it"), b"hello xfs");
}

/// Where a directory has replaced a file of the image, the image answers "not
/// a directory" for every name in it. Those names are free too.
#[test]
fn a_name_below_what_the_image_has_as_a_file_is_free() {
    let mount = Mount::open_direct(&image()).expect("open the image");
    mount.overlay.create_dir("/empty.txt", 0o040755);
    let to = "/empty.txt/new.txt";
    assert_eq!(mount.fs.lookup_path(to).unwrap_err(), Error::NotADirectory);
    mount.rename_path(SOURCE, to, false).expect("rename");
    assert_eq!(mount.read_path(to).expect("read it"), b"hello xfs");
}

//! Only an empty directory is deleted (#72), as `RemoveDirectoryW`
//! documents. What counts is what the mount shows: the image's entries
//! without those deleted in the mount, and those created in it.
//!
//! This file needs the `overlay-sidecar` feature, to compare the overlay's
//! entries, and the image `scripts/build-fixtures.sh` makes. CI's `fixtures`
//! job runs it with both, and it fails, not skips, without the image.

#![cfg(feature = "overlay-sidecar")]

// This file does not use every helper in `common`.
#[allow(dead_code)]
mod common;

use xfs_win_driver::mount::Mount;

const DIR_MODE: u16 = 0o040755;
const FILE_MODE: u16 = 0o100644;
const REFUSED: Result<(), &str> = Err("delete: directory not empty");

fn open() -> Mount {
    let image = common::fixture().expect(
        "no XFS fixture: build it with `sudo scripts/build-fixtures.sh`, or set XFS_TEST_IMAGE",
    );
    Mount::open_direct(&image).expect("open the image")
}

/// Asks to delete `path`, and checks that it is refused and that the overlay
/// is as it was.
fn assert_refused(mount: &Mount, path: &str) {
    let overlay = || serde_json::to_string(&mount.overlay.snapshot()).expect("serialize");
    let before = overlay();
    assert_eq!(mount.delete_path(path), REFUSED, "{path}");
    assert_eq!(overlay(), before, "{path}: the overlay changed");
}

#[test]
fn a_directory_with_files_of_the_image_is_refused() {
    let mount = open();
    for path in ["/dir", "/dir/nested", "/dir/nested/deep", "/manyentries"] {
        assert_refused(&mount, path);
    }
    let leaf = mount.read_path("/dir/nested/deep/leaf.txt");
    assert_eq!(leaf, Ok(b"level three".to_vec()));
}

#[test]
fn a_directory_with_a_file_created_in_the_mount_is_refused() {
    let mount = open();
    mount.overlay.create_dir("/made", DIR_MODE);
    mount
        .overlay
        .create_file("/made/new.txt", b"new".to_vec(), FILE_MODE);
    assert_refused(&mount, "/made");
    assert_eq!(mount.read_path("/made/new.txt"), Ok(b"new".to_vec()));
}

#[test]
fn a_directory_with_only_an_empty_directory_in_it_is_refused() {
    let mount = open();
    mount.overlay.create_dir("/made", DIR_MODE);
    mount.overlay.create_dir("/made/inner", DIR_MODE);
    assert_refused(&mount, "/made");
}

/// The image's file is deleted, and one created since is in its place.
#[test]
fn a_directory_emptied_of_the_images_files_and_filled_again_is_refused() {
    let mount = open();
    mount.delete_path("/dir/nested/deep/leaf.txt").unwrap();
    mount
        .overlay
        .create_file("/dir/nested/deep/new.txt", b"new".to_vec(), FILE_MODE);
    assert_refused(&mount, "/dir/nested/deep");
}

/// A file of the image that was changed in the mount is still a file.
#[test]
fn a_directory_whose_file_was_changed_is_refused() {
    let mount = open();
    mount
        .write_path("/dir/nested/deep/leaf.txt", 0, b"LEVEL")
        .unwrap();
    assert_refused(&mount, "/dir/nested/deep");
}

/// Control: from the innermost out, each directory is empty when its turn
/// comes, though the image still has entries in every one.
#[test]
fn a_directory_whose_entries_were_all_deleted_is_deleted() {
    let mount = open();
    for path in [
        "/dir/nested/deep/leaf.txt",
        "/dir/nested/deep",
        "/dir/nested",
        "/dir/one.txt",
        "/dir",
    ] {
        assert_eq!(mount.delete_path(path), Ok(()), "{path}");
    }
    assert_eq!(mount.read_path("/dir/one.txt"), Err("not found"));
}

/// Control: a directory that took a deleted one's place has nothing in it,
/// whatever the image has there.
#[test]
fn an_empty_directory_created_in_a_deleted_ones_place_is_deleted() {
    let mount = open();
    mount.overlay.delete("/dir");
    mount.overlay.create_dir("/dir", DIR_MODE);
    assert_eq!(mount.delete_path("/dir"), Ok(()));
}

/// Control: files, and a directory whose name begins a full one's.
#[test]
fn files_and_empty_directories_are_deleted() {
    let mount = open();
    mount.overlay.create_dir("/di", DIR_MODE);
    for path in ["/di", "/small.txt", "/link-to-small"] {
        assert_eq!(mount.delete_path(path), Ok(()), "{path}");
    }
    assert_eq!(mount.read_path("/dir/one.txt"), Ok(b"level one".to_vec()));
}

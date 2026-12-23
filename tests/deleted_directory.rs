//! The files of a deleted directory are gone, and stay gone when the
//! directory is created again (#69).
//!
//! The image still holds them. Each test compares three things over the
//! image `scripts/build-fixtures.sh` makes: what the mount reads, what it
//! lists, and what a `--scratch-sidecar` says is left. The sidecar is read as
//! an outside reader does, from its JSON and the image's paths alone; a
//! directory that hides what the image has beneath it is `"opaque": true`.
//!
//! This file needs the `overlay-sidecar` feature and the image. CI's
//! `fixtures` job runs it with both, and it fails, not skips, without the
//! image.

#![cfg(feature = "overlay-sidecar")]

// This file does not use every helper in `common`.
#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::Value;
use xfs_win_driver::mount::{underlay_children, DismountPolicy, Mount};
use xfs_win_driver::overlay::OverlayEntry;

const DIR_MODE: u16 = 0o040755;
const FILE_MODE: u16 = 0o100644;

/// Files of the image: two below `/dir`, at different depths, and two that
/// are not.
const IMAGE_FILES: [&str; 4] = [
    "/dir/nested/deep/leaf.txt",
    "/dir/one.txt",
    "/manyentries/entry-1.txt",
    "/small.txt",
];
const OUTSIDE_DIR: [&str; 2] = ["/manyentries/entry-1.txt", "/small.txt"];

/// Mounts the image, checks that it has [`IMAGE_FILES`], makes `changes`,
/// writes the sidecar, and returns the mount and the sidecar's entries.
fn sidecar_after(changes: impl FnOnce(&Mount)) -> (Mount, BTreeMap<String, Value>) {
    let image = common::fixture().expect(
        "no XFS fixture: build it with `sudo scripts/build-fixtures.sh`, or set XFS_TEST_IMAGE",
    );
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let sidecar = scratch.path().join("overlay.json");
    let mount = Mount::open_direct(&image)
        .expect("open the image")
        .with_dismount_policy(DismountPolicy::Sidecar(sidecar.clone()));
    assert_eq!(left_in_mount(&mount), IMAGE_FILES, "the untouched image");
    changes(&mount);
    mount.apply_dismount_policy().expect("write the sidecar");

    let raw = fs::read(&sidecar).expect("read the sidecar");
    let typed: Vec<(String, OverlayEntry)> = serde_json::from_slice(&raw).expect("parse");
    assert_eq!(typed, mount.overlay.snapshot(), "the sidecar reads back");
    let pairs: Vec<(String, Value)> = serde_json::from_slice(&raw).expect("parse as JSON");
    (mount, pairs.into_iter().collect())
}

/// The image's files that the mount still reads.
fn left_in_mount(mount: &Mount) -> Vec<&'static str> {
    IMAGE_FILES
        .into_iter()
        .filter(|path| match mount.read_path(path) {
            Ok(_) => true,
            Err("not found") => false,
            Err(e) => panic!("{path}: {e}"),
        })
        .collect()
}

/// The image's files that the sidecar leaves in place: neither replaced by an
/// entry of their own, nor below a path that hides what the image has there.
fn left_by_sidecar(entries: &BTreeMap<String, Value>) -> Vec<&'static str> {
    let hides =
        |entry: &Value| entry.get("CreatedDir").is_none() || entry["CreatedDir"]["opaque"] == true;
    IMAGE_FILES
        .into_iter()
        .filter(|path| {
            let below_hidden = path
                .match_indices('/')
                .skip(1)
                .any(|(end, _)| entries.get(&path[..end]).is_some_and(hides));
            !entries.contains_key(*path) && !below_hidden
        })
        .collect()
}

/// The names in directory `path`, merged from the image and the overlay as
/// the mount's `read_directory` does.
fn listed(mount: &Mount, path: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Ok(inode) = mount.fs.lookup_path(path) {
        let children =
            underlay_children(&mount.fs, &mount.overlay, &inode, path).expect("list the image");
        names.extend(children.into_iter().map(|(name, _)| name));
    }
    for (name, entry) in mount.overlay.iter_dir(path) {
        if !entry.is_deleted() {
            names.insert(name);
        }
    }
    names
}

fn names(expected: &[&str]) -> BTreeSet<String> {
    expected.iter().map(|name| name.to_string()).collect()
}

#[test]
fn a_deleted_directorys_files_are_not_found() {
    let (mount, entries) = sidecar_after(|m| m.overlay.delete("/dir"));
    assert_eq!(left_in_mount(&mount), OUTSIDE_DIR);
    assert_eq!(listed(&mount, "/dir"), names(&[]));
    assert_eq!(listed(&mount, "/dir/nested"), names(&[]));
    assert_eq!(left_by_sidecar(&entries), OUTSIDE_DIR);
}

#[test]
fn a_directory_created_again_does_not_bring_its_files_back() {
    let (mount, entries) = sidecar_after(|m| {
        m.overlay.delete("/dir");
        m.overlay.create_dir("/dir", DIR_MODE);
    });
    assert_eq!(left_in_mount(&mount), OUTSIDE_DIR);
    assert_eq!(listed(&mount, "/dir"), names(&[]));
    assert_eq!(left_by_sidecar(&entries), OUTSIDE_DIR);
}

/// The subdirectory is created by name as well, inside a parent that hides
/// the image's one.
#[test]
fn a_subdirectory_created_again_does_not_bring_its_files_back() {
    let (mount, entries) = sidecar_after(|m| {
        m.overlay.delete("/dir");
        m.overlay.create_dir("/dir", DIR_MODE);
        m.overlay.create_dir("/dir/nested", DIR_MODE);
        m.overlay.create_dir("/dir/nested/deep", DIR_MODE);
    });
    assert_eq!(left_in_mount(&mount), OUTSIDE_DIR);
    assert_eq!(listed(&mount, "/dir"), names(&["nested"]));
    assert_eq!(listed(&mount, "/dir/nested/deep"), names(&[]));
    assert_eq!(left_by_sidecar(&entries), OUTSIDE_DIR);
}

#[test]
fn a_file_created_below_a_deleted_directory_is_the_only_one_there() {
    let (mount, entries) = sidecar_after(|m| {
        m.overlay.delete("/dir");
        m.overlay
            .create_file("/dir/nested/new.txt", b"new".to_vec(), FILE_MODE);
    });
    assert_eq!(mount.read_path("/dir/nested/new.txt"), Ok(b"new".to_vec()));
    assert_eq!(left_in_mount(&mount), OUTSIDE_DIR);
    assert_eq!(listed(&mount, "/dir"), names(&["nested"]));
    assert_eq!(listed(&mount, "/dir/nested"), names(&["new.txt"]));
    assert!(listed(&mount, "/").contains("dir"));
    assert_eq!(left_by_sidecar(&entries), OUTSIDE_DIR);
}

/// Files made or changed in the mount go with their directory too.
#[test]
fn a_deleted_directorys_staged_files_are_gone_as_well() {
    let (mount, entries) = sidecar_after(|m| {
        m.overlay
            .create_file("/dir/staged.txt", b"staged".to_vec(), FILE_MODE);
        m.write_path("/dir/one.txt", 0, b"LEVEL").expect("write");
        m.overlay.delete("/dir");
        m.overlay.create_dir("/dir", DIR_MODE);
    });
    assert_eq!(mount.read_path("/dir/staged.txt"), Err("not found"));
    assert_eq!(left_in_mount(&mount), OUTSIDE_DIR);
    assert_eq!(listed(&mount, "/dir"), names(&[]));
    assert!(!entries.contains_key("/dir/staged.txt"), "{entries:?}");
    assert_eq!(left_by_sidecar(&entries), OUTSIDE_DIR);
}

/// Control: `/di` and `/dir/nest` begin the names of directories of the
/// image. Deleting them, or creating them again, hides nothing of those.
#[test]
fn a_directory_whose_name_begins_with_a_deleted_ones_stays() {
    let (mount, entries) = sidecar_after(|m| {
        for path in ["/di", "/dir/nest"] {
            m.overlay.create_dir(path, DIR_MODE);
            m.overlay.delete(path);
        }
        m.overlay.create_dir("/di", DIR_MODE);
    });
    assert_eq!(left_in_mount(&mount), IMAGE_FILES);
    assert_eq!(listed(&mount, "/dir"), names(&["nested", "one.txt"]));
    assert_eq!(left_by_sidecar(&entries), IMAGE_FILES);
}

/// Control: a directory that took no deleted one's place hides nothing, and
/// its entry is written as it always was.
#[test]
fn a_directory_that_hides_nothing_is_not_opaque() {
    let (mount, entries) = sidecar_after(|m| {
        m.overlay.create_dir("/new", DIR_MODE);
        m.overlay.create_dir("/dir", DIR_MODE);
        m.overlay
            .create_file("/dir/new.txt", b"new".to_vec(), FILE_MODE);
    });
    for path in ["/new", "/dir"] {
        let created = &entries[path]["CreatedDir"];
        assert!(created.is_object(), "{path}: {created}");
        assert!(created.get("opaque").is_none(), "{path}: {created}");
    }
    assert_eq!(left_in_mount(&mount), IMAGE_FILES);
    assert_eq!(
        listed(&mount, "/dir"),
        names(&["nested", "new.txt", "one.txt"])
    );
    assert_eq!(left_by_sidecar(&entries), IMAGE_FILES);
}

/// Control: a sidecar written before the marker existed still parses.
#[test]
fn a_sidecar_without_the_marker_still_parses() {
    let old = r#"[["/dir", {"CreatedDir": {"mode": 16877, "mtime": 1}}], ["/f", "Deleted"]]"#;
    let entries: Vec<(String, OverlayEntry)> = serde_json::from_str(old).expect("parse");
    assert!(entries[0].1.is_dir());
    assert!(entries[1].1.is_deleted());
}

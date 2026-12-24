//! Renaming a directory in the mount takes everything in it along (#70).
//!
//! Each test renames a directory of the image `scripts/build-fixtures.sh`
//! makes, and compares what the mount then reads and lists at the new path
//! with what `mkfs.xfs` and the kernel put there, and at the old path with
//! nothing.
//!
//! This file needs the `overlay-sidecar` feature and the image. CI's
//! `fixtures` job runs it with both, and it fails, not skips, without the
//! image.

#![cfg(feature = "overlay-sidecar")]

// This file does not use every helper in `common`.
#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use xfs_win_driver::mount::{underlay_children, DismountPolicy, Mount};

const DIR_MODE: u16 = 0o040755;
const FILE_MODE: u16 = 0o100644;

/// Mounts the image.
fn mount() -> Mount {
    let image = common::fixture().expect(
        "no XFS fixture: build it with `sudo scripts/build-fixtures.sh`, or set XFS_TEST_IMAGE",
    );
    Mount::open_direct(&image).expect("open the image")
}

/// Mounts `xfs-withlink.img`, which `scripts/build-fixtures.sh` puts beside
/// the image [`mount`] opens.
fn mount_with_link() -> Mount {
    let image = common::fixture()
        .expect(
            "no XFS fixture: build it with `sudo scripts/build-fixtures.sh`, or set XFS_TEST_IMAGE",
        )
        .with_file_name("xfs-withlink.img");
    assert!(
        image.exists(),
        "no {}: build it with `sudo scripts/build-fixtures.sh`",
        image.display()
    );
    Mount::open_direct(&image).expect("open the image with a link")
}

/// The names in directory `path`, merged from the image and the overlay as
/// the mount's `read_directory` does.
fn listed(mount: &Mount, path: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Ok(inode) = mount.fs.lookup_path(path) {
        if inode.is_dir() {
            let children =
                underlay_children(&mount.fs, &mount.overlay, &inode, path).expect("list the image");
            names.extend(children.into_iter().map(|(name, _)| name));
        }
    }
    for (name, entry) in mount.overlay.iter_dir(path) {
        if !entry.is_deleted() {
            names.insert(name);
        }
    }
    names
}

/// Every file below directory `dir`, found by listing, as its path from
/// `dir` and its content. A directory is there too, with no content, so an
/// empty one counts.
fn tree(mount: &Mount, dir: &str) -> BTreeMap<String, Option<String>> {
    let mut found = BTreeMap::new();
    for name in listed(mount, dir) {
        let path = format!("{dir}/{name}");
        match mount.read_path(&path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).expect("the files here are text");
                found.insert(name, Some(text));
            }
            Err("not a regular file") => {
                for (below, content) in tree(mount, &path) {
                    found.insert(format!("{name}/{below}"), content);
                }
                found.insert(name, None);
            }
            Err(e) => panic!("{path} is listed but does not read: {e}"),
        }
    }
    found
}

/// What [`tree`] is expected to find.
fn expected(entries: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
    entries
        .iter()
        .map(|(path, content)| (path.to_string(), content.map(str::to_string)))
        .collect()
}

/// What the image has in `/dir`.
fn image_dir() -> BTreeMap<String, Option<String>> {
    expected(&[
        ("nested", None),
        ("nested/deep", None),
        ("nested/deep/leaf.txt", Some("level three")),
        ("one.txt", Some("level one")),
    ])
}

/// Nothing is left at `path`: its parent does not list it, and neither it
/// nor any of `below` can be opened by its full path.
fn assert_gone(mount: &Mount, path: &str, below: &[&str]) {
    let (parent, name) = path.rsplit_once('/').expect("an absolute path");
    let parent = if parent.is_empty() { "/" } else { parent };
    assert!(!listed(mount, parent).contains(name), "{path} is listed");
    assert_eq!(listed(mount, path), BTreeSet::new(), "{path} lists files");
    assert_eq!(mount.read_path(path), Err("not found"), "{path}");
    for leaf in below {
        let old = format!("{path}/{leaf}");
        assert_eq!(mount.read_path(&old), Err("not found"), "{old}");
    }
}

const DIR_PATHS: [&str; 4] = ["nested", "nested/deep", "nested/deep/leaf.txt", "one.txt"];

#[test]
fn the_images_files_and_subdirectories_move() {
    let m = mount();
    assert_eq!(tree(&m, "/dir"), image_dir(), "the untouched image");
    m.rename_path("/dir", "/moved", false).expect("rename");
    assert_eq!(tree(&m, "/moved"), image_dir());
    assert!(listed(&m, "/").contains("moved"));
    assert_gone(&m, "/dir", &DIR_PATHS);
}

/// A directory with more entries than fit in its inode, into another one.
#[test]
fn a_large_directory_moves_below_another() {
    let m = mount();
    m.rename_path("/manyentries", "/dir/nested/many", false)
        .expect("rename");
    let all: BTreeMap<String, Option<String>> = (1..=200)
        .map(|i| (format!("entry-{i}.txt"), Some(format!("e{i}"))))
        .collect();
    assert_eq!(tree(&m, "/dir/nested/many"), all);
    assert_eq!(
        m.read_path("/dir/nested/deep/leaf.txt"),
        Ok(b"level three".to_vec()),
        "the directory it moved into keeps its own files"
    );
    assert_gone(&m, "/manyentries", &["entry-1.txt", "entry-200.txt"]);
}

/// Files and directories made, changed and deleted in the mount before the
/// rename are the same after it.
#[test]
fn what_was_staged_before_the_rename_moves() {
    let m = mount();
    m.overlay
        .create_file("/dir/new.txt", b"new".to_vec(), FILE_MODE);
    m.overlay.create_dir("/dir/made", DIR_MODE);
    m.overlay
        .create_file("/dir/made/inner.txt", b"inner".to_vec(), FILE_MODE);
    m.overlay
        .create_file("/dir/nested/deep/gone.txt", b"gone".to_vec(), FILE_MODE);
    m.overlay.delete("/dir/nested/deep/gone.txt");
    m.write_path("/dir/nested/deep/leaf.txt", 0, b"LEVEL")
        .expect("write");
    m.overlay.delete("/dir/one.txt");
    let staged = expected(&[
        ("made", None),
        ("made/inner.txt", Some("inner")),
        ("nested", None),
        ("nested/deep", None),
        ("nested/deep/leaf.txt", Some("LEVEL three")),
        ("new.txt", Some("new")),
    ]);
    assert_eq!(tree(&m, "/dir"), staged, "before the rename");

    m.rename_path("/dir", "/moved", false).expect("rename");
    assert_eq!(tree(&m, "/moved"), staged);
    assert_eq!(m.read_path("/moved/one.txt"), Err("not found"));
    assert_gone(&m, "/dir", &DIR_PATHS);
    assert_gone(&m, "/dir", &["new.txt", "made", "made/inner.txt"]);
}

/// A directory made in the mount, which the image knows nothing of.
#[test]
fn a_directory_made_in_the_mount_moves() {
    let m = mount();
    m.overlay.create_dir("/made", DIR_MODE);
    m.overlay.create_dir("/made/sub", DIR_MODE);
    m.overlay
        .create_file("/made/sub/a.txt", b"a".to_vec(), FILE_MODE);
    m.rename_path("/made", "/moved", false).expect("rename");
    assert_eq!(
        tree(&m, "/moved"),
        expected(&[("sub", None), ("sub/a.txt", Some("a"))])
    );
    assert_gone(&m, "/made", &["sub", "sub/a.txt"]);
}

/// Renamed away, changed, and renamed back: the old name shows what the
/// directory holds now, not what the image has there.
#[test]
fn a_directory_renamed_back_has_what_it_held() {
    let m = mount();
    m.rename_path("/dir", "/moved", false).expect("rename");
    m.write_path("/moved/one.txt", 0, b"LEVEL").expect("write");
    m.overlay.delete("/moved/nested/deep/leaf.txt");
    m.rename_path("/moved", "/dir", false).expect("rename back");
    assert_eq!(
        tree(&m, "/dir"),
        expected(&[
            ("nested", None),
            ("nested/deep", None),
            ("one.txt", Some("LEVEL one")),
        ])
    );
    assert_eq!(m.read_path("/dir/nested/deep/leaf.txt"), Err("not found"));
    assert_gone(&m, "/moved", &DIR_PATHS);
}

/// A directory does not take an existing one's place, even when the caller
/// asks to replace it (#75): the rename is refused, and both directories keep
/// what they held.
#[test]
fn a_replaced_directorys_files_do_not_show_through() {
    let m = mount();
    m.overlay
        .create_file("/manyentries/staged.txt", b"staged".to_vec(), FILE_MODE);
    let mut held: BTreeMap<String, Option<String>> = (1..=200)
        .map(|i| (format!("entry-{i}.txt"), Some(format!("e{i}"))))
        .collect();
    held.insert("staged.txt".to_string(), Some("staged".to_string()));
    assert_eq!(tree(&m, "/manyentries"), held, "before the rename");

    assert_eq!(
        m.rename_path("/dir", "/manyentries", true),
        Err("rename: destination is a directory")
    );
    assert_eq!(tree(&m, "/dir"), image_dir());
    assert_eq!(tree(&m, "/manyentries"), held);
    assert_eq!(
        m.read_path("/manyentries/staged.txt"),
        Ok(b"staged".to_vec())
    );
    assert_eq!(m.overlay.changes_count(), 1, "only staged.txt is staged");
}

/// A directory cannot go below itself, and trying changes nothing.
#[test]
fn a_directory_does_not_move_into_itself() {
    let m = mount();
    m.rename_path("/dir", "/dir/nested/dir", false)
        .expect_err("a directory was moved into itself");
    assert_eq!(tree(&m, "/dir"), image_dir());
    assert_eq!(m.overlay.changes_count(), 0);
}

/// The overlay has no way to hold a symbolic link. A directory with one in
/// it is refused whole, instead of moved without it.
#[test]
fn a_directory_that_cannot_move_whole_stays() {
    let m = mount_with_link();
    assert_eq!(
        listed(&m, "/withlink"),
        BTreeSet::from(["file.txt".to_string(), "link".to_string()])
    );
    m.rename_path("/withlink", "/moved", false)
        .expect_err("a directory was moved without its symbolic link");
    assert_eq!(m.overlay.changes_count(), 0);
    assert_eq!(
        m.read_path("/withlink/file.txt"),
        Ok(b"beside a link".to_vec())
    );
    assert_eq!(m.read_path("/moved/file.txt"), Err("not found"));
}

/// Control: `/dir2` begins with the name of the directory that moves.
#[test]
fn a_directory_whose_name_begins_with_the_renamed_ones_stays() {
    let m = mount();
    m.overlay
        .create_file("/dir2/a.txt", b"a".to_vec(), FILE_MODE);
    m.rename_path("/dir", "/moved", false).expect("rename");
    assert_eq!(m.read_path("/dir2/a.txt"), Ok(b"a".to_vec()));
}

/// The sidecar records the move: the old directory is deleted, and each file
/// is an entry of its own at the new path.
#[test]
fn the_sidecar_has_the_files_at_the_new_path() {
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let sidecar = scratch.path().join("overlay.json");
    let m = mount().with_dismount_policy(DismountPolicy::Sidecar(sidecar.clone()));
    m.rename_path("/dir", "/moved", false).expect("rename");
    m.apply_dismount_policy().expect("write the sidecar");

    let raw = std::fs::read(&sidecar).expect("read the sidecar");
    let pairs: Vec<(String, Value)> = serde_json::from_slice(&raw).expect("parse as JSON");
    let entries: BTreeMap<String, Value> = pairs.into_iter().collect();
    assert_eq!(
        entries.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "/dir",
            "/moved",
            "/moved/nested",
            "/moved/nested/deep",
            "/moved/nested/deep/leaf.txt",
            "/moved/one.txt",
        ]
    );
    assert_eq!(entries["/dir"], "Deleted");
    assert_eq!(
        entries["/moved/one.txt"]["Created"]["content"],
        serde_json::json!(b"level one".to_vec())
    );
}

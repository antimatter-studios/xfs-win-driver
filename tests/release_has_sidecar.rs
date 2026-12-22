//! `--scratch-sidecar` keeps the user's changes, or the mount is refused.
//!
//! The release was built without the `overlay-sidecar` feature, yet its
//! `xfs.exe` accepted the option and reported the missing feature only at
//! dismount, when the overlay holding every change was dropped (#44).
//!
//! - The release is built with the feature, and CI's Windows check compiles
//!   the features the release has.
//! - A build without the feature refuses the option before it opens the
//!   disk, so nothing can be mounted and then lost.
//! - A build with the feature writes the changes. CI's `fixtures` job runs
//!   this file a second time with the feature on.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

/// The feature sets given to `cargo <subcommand>` in a workflow, one for
/// each command line. Comments and step names are not commands.
fn feature_sets(workflow: &str, subcommand: &str) -> Vec<BTreeSet<String>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".github/workflows")
        .join(workflow);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    text.lines()
        .map(str::trim_start)
        .map(|line| line.strip_prefix("run: ").unwrap_or(line))
        .filter(|line| line.starts_with(&format!("cargo {subcommand} ")))
        .map(|line| {
            let mut words = line.split_whitespace();
            let mut features = BTreeSet::new();
            while let Some(word) = words.next() {
                let list = match word.strip_prefix("--features") {
                    Some("") => words.next(),
                    Some(rest) => rest.strip_prefix('='),
                    None => None,
                };
                features.extend(
                    list.into_iter()
                        .flat_map(|l| l.split(','))
                        .map(String::from),
                );
            }
            features
        })
        .collect()
}

/// `xfs mount` on a disk that does not exist, with `extra` appended.
fn mount_missing_disk(extra: &[&str]) -> Output {
    let dir = tempfile::tempdir().expect("a scratch directory");
    Command::new(env!("CARGO_BIN_EXE_xfs"))
        .arg("mount")
        .arg(dir.path().join("no-such-disk.img"))
        .args(["--drive", "X:"])
        .args(extra)
        .output()
        .expect("run the xfs binary")
}

#[test]
fn the_release_is_built_with_the_sidecar_feature() {
    let builds = feature_sets("release.yml", "build");
    assert!(!builds.is_empty(), "release.yml has no cargo build command");
    for features in builds {
        assert!(
            features.contains("mount") && features.contains("overlay-sidecar"),
            "the released xfs.exe is built with {features:?}, so --scratch-sidecar cannot write"
        );
    }
}

#[test]
fn ci_compiles_the_features_the_release_has_on_windows() {
    let checked = feature_sets("ci.yml", "check");
    for features in feature_sets("release.yml", "build") {
        assert!(
            checked.contains(&features),
            "the release is built with {features:?}, but CI only checks {checked:?}"
        );
    }
}

/// The control for the two tests below: without the option, the missing
/// disk is what fails.
#[test]
fn a_mount_without_the_option_fails_on_the_missing_disk() {
    let out = mount_missing_disk(&[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("opening XFS on"), "{stderr}");
    assert!(!stderr.contains("overlay-sidecar"), "{stderr}");
}

#[cfg(not(feature = "overlay-sidecar"))]
#[test]
fn a_build_without_the_feature_refuses_the_option_before_opening_the_disk() {
    let out = mount_missing_disk(&["--scratch-sidecar", "changes.json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("--scratch-sidecar") && stderr.contains("overlay-sidecar"),
        "the option was accepted by a build that cannot write the sidecar; it failed only on: {stderr}"
    );
    assert!(
        !stderr.contains("opening XFS on"),
        "the disk was opened before the option was refused: {stderr}"
    );
}

#[cfg(feature = "overlay-sidecar")]
#[test]
fn a_build_with_the_feature_accepts_the_option() {
    let out = mount_missing_disk(&["--scratch-sidecar", "changes.json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("opening XFS on"), "{stderr}");
}

#[cfg(feature = "overlay-sidecar")]
#[allow(dead_code)]
mod common;

#[cfg(feature = "overlay-sidecar")]
#[test]
fn a_build_with_the_feature_writes_the_changes_at_dismount() {
    use xfs_win_driver::mount::{DismountPolicy, Mount};

    let img = common::fixture().unwrap_or_else(|| panic!("{}", common::skip_reason()));
    let dir = tempfile::tempdir().expect("a scratch directory");
    let sidecar = dir.path().join("changes.json");
    let m = Mount::open(&img, None)
        .expect("Mount::open on a real XFS image")
        .with_dismount_policy(DismountPolicy::Sidecar(sidecar.clone()));

    m.write_path("/small.txt", 0, b"KEPT")
        .expect("stage a write");
    let expected = m.read_path("/small.txt").expect("read it back");
    assert!(expected.starts_with(b"KEPT"));
    m.apply_dismount_policy().expect("write the sidecar");

    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(&sidecar).expect("the sidecar exists"))
            .expect("the sidecar is JSON");
    let entries = json.as_array().expect("a list of changes");
    assert_eq!(entries.len(), 1, "{json}");
    assert_eq!(entries[0][0], "/small.txt", "{json}");
    let change = entries[0][1]
        .as_object()
        .and_then(|o| o.values().next())
        .expect("one kind of change");
    assert_eq!(change["content"], serde_json::json!(expected), "{json}");
}

//! A `--scratch-sidecar` that is the disk being mounted is refused (#50).
//!
//! The sidecar is written at dismount with `std::fs::write`, which truncates
//! what is there. Given the mounted image, it replaced the filesystem with a
//! few hundred bytes of JSON.
//!
//! Each test runs the `xfs` binary on a file that is not an XFS image. A
//! command that names the sidecar was refused before the disk was opened; one
//! that complains about XFS was not. No test here can reach a dismount.
//!
//! A build without `overlay-sidecar` cannot write a sidecar at all, so this
//! file needs the feature. CI runs it on Linux, macOS and Windows.

#![cfg(feature = "overlay-sidecar")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const IMAGE: &[u8] = b"the only copy of somebody's filesystem";

struct Scratch {
    dir: tempfile::TempDir,
}

impl Scratch {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a scratch directory");
        fs::write(dir.path().join("disk.img"), IMAGE).expect("write the image");
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn mount(&self, disk: &Path, sidecar: &Path) -> Output {
        Command::new(env!("CARGO_BIN_EXE_xfs"))
            .current_dir(self.dir.path())
            .arg("mount")
            .arg(disk)
            .args(["--drive", "X:", "--scratch-sidecar"])
            .arg(sidecar)
            .output()
            .expect("run xfs")
    }

    fn assert_refused(&self, disk: impl AsRef<Path>, sidecar: impl AsRef<Path>) {
        let (disk, sidecar) = (disk.as_ref(), sidecar.as_ref());
        let out = self.mount(disk, sidecar);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("--scratch-sidecar")
                && stderr.contains("nothing was mounted"),
            "disk {} and sidecar {} were accepted: {stderr}",
            disk.display(),
            sidecar.display()
        );
        self.assert_image_unchanged();
    }

    /// The sidecar was accepted: the disk, which is not XFS, is what failed.
    fn assert_accepted(&self, disk: impl AsRef<Path>, sidecar: impl AsRef<Path>) {
        let out = self.mount(disk.as_ref(), sidecar.as_ref());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("opening XFS on"), "{stderr}");
        assert!(!stderr.contains("--scratch-sidecar"), "{stderr}");
        self.assert_image_unchanged();
    }

    fn assert_image_unchanged(&self) {
        assert_eq!(fs::read(self.path("disk.img")).unwrap(), IMAGE);
    }
}

#[test]
fn the_image_itself_is_refused() {
    let s = Scratch::new();
    s.assert_refused("disk.img", "disk.img");
    s.assert_refused(s.path("disk.img"), s.path("disk.img"));
}

#[test]
fn a_relative_and_an_absolute_spelling_are_the_same_file() {
    let s = Scratch::new();
    fs::create_dir(s.path("sub")).expect("create a directory");
    s.assert_refused("disk.img", s.path("disk.img"));
    s.assert_refused(s.path("disk.img"), "disk.img");
    s.assert_refused("disk.img", Path::new("sub").join("..").join("disk.img"));
}

#[test]
fn a_symlink_to_the_image_is_refused() {
    let s = Scratch::new();
    #[cfg(unix)]
    std::os::unix::fs::symlink(s.path("disk.img"), s.path("link.json")).expect("make a symlink");
    // Needs an administrator, as a CI runner is, or developer mode.
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(s.path("disk.img"), s.path("link.json"))
        .expect("make a symlink");
    s.assert_refused("disk.img", "link.json");
    s.assert_refused("link.json", "disk.img");
}

#[test]
fn a_hard_link_to_the_image_is_refused() {
    let s = Scratch::new();
    fs::hard_link(s.path("disk.img"), s.path("link.json")).expect("make a hard link");
    s.assert_refused("disk.img", "link.json");
    s.assert_refused("link.json", "disk.img");
}

/// A raw disk or partition is never a sidecar, whichever disk is mounted: a
/// partition of the mounted disk has another name and another identity, and
/// writing to it overwrites the filesystem all the same.
#[test]
fn a_device_is_refused() {
    let s = Scratch::new();
    #[cfg(unix)]
    let device = "/dev/null";
    #[cfg(windows)]
    let device = r"\\.\PhysicalDrive0";
    s.assert_refused("disk.img", device);
    s.assert_refused(device, device);
}

#[cfg(windows)]
#[test]
fn windows_spellings_of_the_image_are_refused() {
    let s = Scratch::new();
    let absolute = s.path("disk.img");
    let text = absolute.to_str().expect("a UTF-8 path").to_string();
    s.assert_refused("disk.img", "DISK.IMG");
    s.assert_refused(&absolute, text.to_uppercase());
    s.assert_refused(&absolute, text.replace('\\', "/"));
    s.assert_refused("disk.img", "disk.img.");
    // `canonicalize` answers with a `\\?\` path.
    let verbatim = fs::canonicalize(&absolute).expect("canonicalize");
    assert!(verbatim.to_str().unwrap().starts_with(r"\\?\"));
    s.assert_refused(&absolute, &verbatim);
    s.assert_refused(&verbatim, &absolute);
    s.assert_refused(&absolute, format!(r"\\.\{text}"));
}

#[cfg(windows)]
#[test]
fn the_image_through_another_drive_letter_is_refused() {
    struct Subst;
    impl Drop for Subst {
        fn drop(&mut self) {
            let _ = Command::new("subst").args(["Q:", "/D"]).status();
        }
    }
    let s = Scratch::new();
    let made = Command::new("subst")
        .arg("Q:")
        .arg(s.dir.path())
        .status()
        .expect("run subst");
    assert!(made.success(), "subst could not make Q:");
    let _subst = Subst;
    s.assert_refused("disk.img", r"Q:\disk.img");
    s.assert_refused(r"Q:\disk.img", "disk.img");
}

/// The control: a file with the image's own bytes is still another file.
#[test]
fn another_file_is_accepted_and_left_as_it_was() {
    let s = Scratch::new();
    fs::write(s.path("changes.json"), IMAGE).expect("write an earlier sidecar");
    s.assert_accepted("disk.img", "changes.json");
    assert_eq!(fs::read(s.path("changes.json")).unwrap(), IMAGE);
}

/// The usual case: a sidecar that does not exist cannot be the image.
#[test]
fn a_sidecar_that_does_not_exist_yet_is_accepted_and_not_created() {
    let s = Scratch::new();
    s.assert_accepted("disk.img", "changes.json");
    assert!(!s.path("changes.json").exists());
}

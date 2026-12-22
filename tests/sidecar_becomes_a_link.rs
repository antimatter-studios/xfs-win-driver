//! A `--scratch-sidecar` path that becomes a link to the image while the
//! volume is mounted does not cost the image (#53), and nor does one whose
//! directory becomes a link to the image's directory (#59).
//!
//! The path is checked before the mount and written at the dismount, which
//! can be hours later. No check made before the mount can see what it is by
//! then.
//!
//! Each test formats an image, stages a change, changes what the sidecar path
//! is and applies the dismount policy. None of it needs WinFsp or a fixture.
//! The image is the smallest XFS allows, 300 MiB, and mostly holes.
//!
//! A build without `overlay-sidecar` cannot write a sidecar at all, so this
//! file is for builds with it, and CI runs it that way.

#![cfg(feature = "overlay-sidecar")]

use std::fs::{self, File};
use std::hash::{DefaultHasher, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};

use xfs_win_driver::mount::{DismountPolicy, Mount};
use xfs_win_driver::sidecar::refuse_the_disk;

const EARLIER: &[u8] = b"an earlier sidecar";

struct Mounted {
    dir: tempfile::TempDir,
    sidecar: PathBuf,
    image: (u64, u64),
    mount: Mount,
}

impl Mounted {
    /// Mount `disk.img` with `changes.json` as its sidecar, which does not
    /// exist yet, and stage a change.
    fn new() -> Self {
        Self::with_sidecar(Path::new("changes.json"))
    }

    /// The same with `out/<name>` as the sidecar, `out` being an ordinary
    /// empty directory beside the image.
    fn with_sidecar_in_out(name: &str) -> Self {
        Self::with_sidecar(&Path::new("out").join(name))
    }

    fn with_sidecar(relative: &Path) -> Self {
        let dir = tempfile::tempdir().expect("a scratch directory");
        let disk = dir.path().join("disk.img");
        let sidecar = dir.path().join(relative);
        fs::create_dir_all(sidecar.parent().expect("its directory")).expect("create it");
        File::create(&disk)
            .and_then(|file| file.set_len(fs_xfs::mkfs::MIN_DEVICE_BYTES))
            .expect("create the image");
        let device = fs_core::FileDevice::open_rw(&disk).expect("open the image to format it");
        fs_xfs::mkfs::format(&device, &fs_xfs::mkfs::Options::default()).expect("format the image");
        drop(device);
        refuse_the_disk(&disk, &sidecar).expect("the check before the mount accepts the sidecar");
        let mount = Mount::open_direct(&disk)
            .expect("open the image")
            .with_dismount_policy(DismountPolicy::Sidecar(sidecar.clone()));
        mount
            .overlay
            .create_file("/staged.txt", b"staged".to_vec(), 0o100644);
        Self {
            image: fingerprint(&disk),
            dir,
            sidecar,
            mount,
        }
    }

    fn disk(&self) -> PathBuf {
        self.dir.path().join("disk.img")
    }

    fn sidecar(&self) -> PathBuf {
        self.sidecar.clone()
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("out")
    }

    /// Dismount. The image keeps its bytes, nothing extra is left beside it,
    /// and success means that the sidecar holds the staged change.
    fn dismount(&self) -> anyhow::Result<()> {
        let result = self.mount.apply_dismount_policy();
        assert!(
            fingerprint(&self.disk()) == self.image,
            "the image's bytes changed: the dismount wrote over it, and returned {result:?}"
        );
        for entry in fs::read_dir(self.dir.path()).expect("list the directory") {
            let name = entry.expect("a directory entry").file_name();
            assert!(
                name == "disk.img" || name == "changes.json" || name == "out",
                "the dismount left {name:?} behind"
            );
        }
        if result.is_ok() {
            let json = fs::read(self.sidecar()).expect("read the sidecar");
            let json: serde_json::Value =
                serde_json::from_slice(&json).expect("the sidecar is JSON");
            assert!(
                json.to_string().contains("/staged.txt"),
                "the dismount reported a save that did not happen: {json}"
            );
        }
        result
    }
}

/// The length and a hash of every byte: several 300 MiB images held in memory
/// at once would be too much.
fn fingerprint(path: &Path) -> (u64, u64) {
    let mut file = File::open(path).expect("open the image to read it");
    let mut hasher = DefaultHasher::new();
    let mut chunk = vec![0u8; 1 << 20];
    let mut len = 0;
    loop {
        let n = file.read(&mut chunk).expect("read the image");
        if n == 0 {
            return (len, hasher.finish());
        }
        hasher.write(&chunk[..n]);
        len += n as u64;
    }
}

/// The sidecar path is missing, and then an earlier sidecar, before it
/// becomes a link to the image.
fn becomes_a_link(link: fn(&Path, &Path)) {
    let m = Mounted::new();
    for earlier in [false, true] {
        if earlier {
            let _ = fs::remove_file(m.sidecar());
            fs::write(m.sidecar(), EARLIER).expect("write an earlier sidecar");
            refuse_the_disk(&m.disk(), &m.sidecar()).expect("an earlier sidecar is accepted");
            fs::remove_file(m.sidecar()).expect("remove the earlier sidecar");
        }
        link(&m.disk(), &m.sidecar());
        // Saved or refused: `dismount` checks that the answer is true.
        let _ = m.dismount();
    }
}

#[test]
fn a_sidecar_that_becomes_a_symlink_to_the_image() {
    becomes_a_link(|image, link| {
        #[cfg(unix)]
        std::os::unix::fs::symlink(image, link).expect("make a symlink");
        // Needs an administrator, as a CI runner is, or developer mode.
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(image, link).expect("make a symlink");
    });
}

#[test]
fn a_sidecar_that_becomes_a_hard_link_to_the_image() {
    becomes_a_link(|image, link| fs::hard_link(image, link).expect("make a hard link"));
}

/// What a dismount already did right, and has to go on doing.
#[test]
fn an_ordinary_sidecar_is_saved_and_one_that_cannot_be_is_an_error() {
    let m = Mounted::new();
    m.dismount().expect("save a new sidecar");

    fs::write(m.sidecar(), EARLIER).expect("write an earlier sidecar");
    m.dismount().expect("save over an earlier sidecar");

    fs::write(m.sidecar(), EARLIER).expect("write an earlier sidecar");
    let writable = fs::metadata(m.sidecar())
        .expect("its metadata")
        .permissions();
    let mut protected = writable.clone();
    protected.set_readonly(true);
    fs::set_permissions(m.sidecar(), protected).expect("write-protect it");
    m.dismount()
        .expect_err("a write-protected sidecar is not saved over");
    assert_eq!(fs::read(m.sidecar()).expect("read it"), EARLIER);
    fs::set_permissions(m.sidecar(), writable).expect("allow writing again");

    fs::remove_file(m.sidecar()).expect("remove the sidecar");
    fs::create_dir(m.sidecar()).expect("create a directory");
    m.dismount()
        .expect_err("a sidecar that was not saved is reported");
    assert!(m.sidecar().is_dir(), "the dismount removed the directory");
}

/// `out` becomes a link to the image's directory, so that the sidecar path
/// names the image itself and not a link to it.
fn directory_becomes_a_link(link: fn(&Path, &Path)) {
    let m = Mounted::with_sidecar_in_out("disk.img");
    fs::remove_dir(m.out()).expect("remove the empty directory");
    link(m.dir.path(), &m.out());
    let error = m
        .dismount()
        .expect_err("saving there would replace the image");
    let error = format!("{error:#}");
    assert!(error.contains("were not saved"), "{error}");
}

#[test]
fn a_sidecar_directory_that_becomes_a_symlink_to_the_images_directory() {
    directory_becomes_a_link(symlink_dir);
}

/// A junction needs no administrator.
#[cfg(windows)]
#[test]
fn a_sidecar_directory_that_becomes_a_junction_to_the_images_directory() {
    directory_becomes_a_link(junction);
}

/// Only the image is refused. Through the same link, another name is saved,
/// and so is a name that is a hard link to the image, which keeps its own.
fn other_names_through_the_link_are_saved(link: fn(&Path, &Path)) {
    let m = Mounted::with_sidecar_in_out("changes.json");
    m.dismount().expect("save in an ordinary directory");
    fs::remove_dir_all(m.out()).expect("remove the directory");
    link(m.dir.path(), &m.out());
    m.dismount().expect("save a new file beside the image");
    fs::remove_file(m.sidecar()).expect("remove the sidecar");
    fs::hard_link(m.disk(), m.sidecar()).expect("make a hard link");
    m.dismount().expect("replace the hard link");
}

#[test]
fn a_sidecar_that_is_not_the_image_is_saved_through_a_directory_symlink() {
    other_names_through_the_link_are_saved(symlink_dir);
}

#[cfg(windows)]
#[test]
fn a_sidecar_that_is_not_the_image_is_saved_through_a_junction() {
    other_names_through_the_link_are_saved(junction);
}

fn symlink_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("make a symlink");
    // Needs an administrator, as a CI runner is, or developer mode.
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link).expect("make a symlink");
}

#[cfg(windows)]
fn junction(target: &Path, link: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("run mklink");
    assert!(made.status.success(), "mklink /J failed: {made:?}");
}

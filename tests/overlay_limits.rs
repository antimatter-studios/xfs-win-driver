//! The in-memory overlay has to refuse work larger than its budget
//! instead of asking the allocator for an arbitrary amount (#103).

use std::fs::File;

use xfs_win_driver::mount::Mount;

const FILE_CAP: u64 = 64 * 1024 * 1024;
const ENTRY_CAP: usize = 65_536;

fn empty_mount() -> (tempfile::TempDir, Mount) {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let disk = dir.path().join("disk.img");
    File::create(&disk)
        .and_then(|file| file.set_len(fs_xfs::mkfs::MIN_DEVICE_BYTES))
        .expect("create the image");
    let device = fs_core::FileDevice::open_rw(&disk).expect("open the image to format it");
    fs_xfs::mkfs::format(&device, &fs_xfs::mkfs::Options::default()).expect("format the image");
    drop(device);
    let mount = Mount::open_direct(&disk).expect("open the image");
    (dir, mount)
}

#[test]
fn a_write_past_the_file_cap_is_refused_without_allocating() {
    let (_dir, mount) = empty_mount();
    mount
        .overlay
        .create_file("/file", b"x".to_vec(), 0o100644);
    assert!(mount.write_path("/file", FILE_CAP + 1, b"x").is_err());
    // And a write whose end does not even fit a usize.
    assert!(mount.write_path("/file", u64::MAX - 8, b"x").is_err());
}

#[test]
fn set_file_size_beyond_the_cap_is_refused_without_allocating() {
    let (_dir, mount) = empty_mount();
    mount
        .overlay
        .create_file("/file", b"x".to_vec(), 0o100644);
    assert!(mount.set_size_path("/file", FILE_CAP + 1).is_err());
    assert!(mount.set_size_path("/file", u64::MAX).is_err());
}

#[test]
fn the_overlay_entry_cap_is_enforced() {
    let (_dir, mount) = empty_mount();
    for i in 0..ENTRY_CAP {
        mount
            .overlay
            .create_file(&format!("/filled/{i}"), Vec::new(), 0o100644);
    }
    assert_eq!(mount.overlay.changes_count(), ENTRY_CAP);
    assert!(
        mount.create_path("/overflow", false).is_err(),
        "creating beyond the entry cap must fail cleanly"
    );
}

#[test]
fn overwrite_truncates_and_reports_a_bounded_allocation_hint() {
    let (_dir, mount) = empty_mount();
    mount
        .overlay
        .create_file("/file", b"hello".to_vec(), 0o100644);
    let allocated = mount
        .overwrite_path("/file", 12_345)
        .expect("overwrite with a small hint");
    assert_eq!(allocated, 16_384, "the hint is rounded up to 4096");
    assert_eq!(mount.read_path("/file").expect("read"), Vec::<u8>::new());

    let allocated = mount
        .overwrite_path("/file", u64::MAX)
        .expect("an enormous hint must not allocate");
    assert_eq!(allocated, u64::MAX - 4095);
}

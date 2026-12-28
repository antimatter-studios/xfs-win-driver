//! A 4Kn GPT disk is mounted at start_lba * 4096, with checked slice
//! geometry and a refusal when the partition runs past the device.

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::sync::Arc;

use fs_core::BlockRead;
use winfsp_fs_skeleton::device::{BlockSource, FileSource};
use winfsp_fs_skeleton::partition::Partition;
use xfs_win_driver::mount::{partition_byte_range, Mount};

const SECTOR: u64 = 4096;
const PART_START_LBA: u64 = 16;
const PART_SECTORS: u64 = 76800; // 300 MiB at 4Kn

struct FourKnSource(FileSource);

impl BlockSource for FourKnSource {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.0.read_at(offset, buf)
    }
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn sector_size(&self) -> u64 {
        SECTOR
    }
}

#[test]
fn a_4kn_gpt_partition_mounts_at_the_sector_scaled_offset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = PART_START_LBA * SECTOR;
    let tail = 64 * SECTOR;
    let disk_len = base + PART_SECTORS * SECTOR + tail;

    // Format a real XFS filesystem, then place it at the 4Kn partition's
    // real byte offset.
    let xfs_path = dir.path().join("xfs.img");
    let xfs_file = File::create(&xfs_path).expect("create xfs image");
    xfs_file.set_len(fs_xfs::mkfs::MIN_DEVICE_BYTES).expect("size xfs image");
    drop(xfs_file);
    let device = fs_core::FileDevice::open_rw(&xfs_path).expect("open xfs image");
    fs_xfs::mkfs::format(&device, &fs_xfs::mkfs::Options::default()).expect("format xfs");
    drop(device);
    let expected = {
        let dev = fs_core::FileDevice::open(&xfs_path).expect("reopen xfs image");
        let fs = fs_xfs::Filesystem::mount(Arc::new(dev) as Arc<dyn BlockRead>)
            .expect("read formatted superblock");
        fs.superblock().uuid
    };

    let disk_path = dir.path().join("disk.img");
    let mut disk = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&disk_path)
        .expect("create disk");
    disk.set_len(disk_len).expect("size disk");

    // Protective MBR.
    let mut mbr = [0u8; 512];
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    mbr[446 + 4] = 0xEE;
    disk.seek(SeekFrom::Start(0)).unwrap();
    disk.write_all(&mbr).unwrap();

    // GPT header in logical sector 1.
    let mut hdr = [0u8; 512];
    hdr[0..8].copy_from_slice(b"EFI PART");
    hdr[12..16].copy_from_slice(&92u32.to_le_bytes());
    hdr[72..80].copy_from_slice(&2u64.to_le_bytes());
    hdr[80..84].copy_from_slice(&1u32.to_le_bytes());
    hdr[84..88].copy_from_slice(&128u32.to_le_bytes());
    disk.seek(SeekFrom::Start(SECTOR)).unwrap();
    disk.write_all(&hdr).unwrap();

    // Partition entry array at logical sector 2.
    let mut entry = [0u8; 128];
    entry[0..16].copy_from_slice(&[
        0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47,
        0x7D, 0xE4,
    ]);
    entry[32..40].copy_from_slice(&PART_START_LBA.to_le_bytes());
    entry[40..48].copy_from_slice(&(PART_START_LBA + PART_SECTORS - 1).to_le_bytes());
    disk.seek(SeekFrom::Start(2 * SECTOR)).unwrap();
    disk.write_all(&entry).unwrap();

    // Put the formatted filesystem at the partition's byte offset.
    let mut src = File::open(&xfs_path).expect("open xfs image to copy");
    disk.seek(SeekFrom::Start(base)).unwrap();
    std::io::copy(&mut src, &mut disk).expect("copy xfs image into partition");
    disk.sync_all().unwrap();
    drop(disk);

    let parts = winfsp_fs_skeleton::partition::list_from_source(&FourKnSource(
        FileSource::open(&disk_path).expect("open disk source"),
    ))
    .expect("parse 4Kn GPT");
    assert_eq!(parts.len(), 1);
    let p = &parts[0];
    assert_eq!(p.sector_size, SECTOR);
    assert_eq!(p.start_lba, PART_START_LBA);
    assert_eq!(p.num_sectors, PART_SECTORS);

    let (slice_base, slice_len) =
        partition_byte_range(p, disk_len).expect("slice geometry");
    assert_eq!(slice_base, base);
    assert_eq!(slice_len, PART_SECTORS * SECTOR);

    let mount = Mount::open_partition_from_source(
        &disk_path,
        Arc::new(FourKnSource(FileSource::open(&disk_path).expect("open disk source"))),
        1,
    )
    .expect("mount the 4Kn partition");
    assert_eq!(
        mount.fs.superblock().uuid,
        expected,
        "the mounted filesystem did not come from the 4Kn partition's byte offset"
    );
    assert!(mount.fs.root().expect("root").is_dir());
}

#[test]
fn partition_geometry_refuses_overflow_and_past_end() {
    let p = Partition {
        start_lba: u64::MAX,
        num_sectors: 1,
        sector_size: 4096,
        kind: "GPT:linux".into(),
        name: None,
    };
    assert!(partition_byte_range(&p, u64::MAX).is_err(), "base overflow accepted");

    let p = Partition {
        start_lba: 1,
        num_sectors: u64::MAX,
        sector_size: 4096,
        kind: "GPT:linux".into(),
        name: None,
    };
    assert!(partition_byte_range(&p, u64::MAX).is_err(), "length overflow accepted");

    let p = Partition {
        start_lba: 10,
        num_sectors: 100,
        sector_size: 4096,
        kind: "GPT:linux".into(),
        name: None,
    };
    assert!(
        partition_byte_range(&p, 10 * 4096 + 99 * 4096).is_err(),
        "a partition past the end of the device was accepted"
    );
}

//! XFS mount handle and (with the `mount` feature) WinFsp adapter.
//!
//! `Mount` opens an XFS image — either a regular file path or, on
//! Windows, a raw device like `\\.\PhysicalDriveN` — optionally seeking
//! into a specific partition's byte range. The opened
//! `fs_xfs::Filesystem` is then exposed to WinFsp via the
//! `FileSystemContext` trait.
//!
//! The volume is never written to. XFS is a read-write format; it is
//! this driver that opens every volume read-only. By default the mount
//! still accepts writes, and stages them in an in-memory `Overlay` whose
//! fate at dismount is the `DismountPolicy`. With `--ro`
//! (`WriteMode::ReadOnly`) WinFsp's `read_only_volume` flag is set on
//! `VolumeParams`, so Explorer renders the drive as RO and the cache
//! manager short-circuits writes, and a callback that would stage a
//! change returns `STATUS_MEDIA_WRITE_PROTECTED`.
//!
//! Structure mirrors `ext4-win-driver/src/mount.rs` for consistency
//! across our Windows driver family. Code was written independently;
//! no verbatim copies of winfsp-rs example filesystems or xfsprogs.

use anyhow::{anyhow, bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_core::BlockRead;
use fs_xfs::inode::Inode;
use fs_xfs::Filesystem;
use winfsp_fs_skeleton::device::{BlockSource, FileSource};
use winfsp_fs_skeleton::partition;

use crate::overlay::{
    is_beneath, normalize_path, Overlay, OverlayEntry, OverlayError, OverlayLookup,
    MAX_OVERLAY_FILE_BYTES,
};
#[cfg(feature = "overlay-sidecar")]
use crate::replace_file::replace_file;

/// A `BlockRead` shim that:
///   - Forwards every read into a `FileSource` (sector-aligned raw-disk
///     reads on Windows, plain `pread` on Unix).
///   - Optionally offsets every read by `base` so we can hand the
///     XFS reader a partition slice without it knowing about the
///     surrounding disk.
///   - Reports `len` as the device size, so `BlockRead::size_bytes`
///     correctly reflects the slice's length.
struct PartitionDevice {
    src: Arc<dyn BlockSource>,
    base: u64,
    len: u64,
}

impl BlockRead for PartitionDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or(fs_core::Error::ShortRead {
                offset,
                want: buf.len(),
                got: 0,
            })?;
        if end > self.len {
            return Err(fs_core::Error::ShortRead {
                offset,
                want: buf.len(),
                got: self.len.saturating_sub(offset) as usize,
            });
        }
        self.src
            .read_at(self.base + offset, buf)
            .map_err(fs_core::Error::Io)
    }

    fn size_bytes(&self) -> u64 {
        self.len
    }
}

/// Byte offset and length of a partition slice, using the partition's
/// own logical sector size (512 on classic disks, 4096 on 4Kn devices).
///
/// Both products and their sum are checked: a corrupted partition table
/// must fail to mount rather than wrap around to a random offset or a
/// slice that runs past the device.
pub fn partition_byte_range(
    p: &partition::Partition,
    device_size: u64,
) -> Result<(u64, u64)> {
    let sector = p.sector_size;
    if sector == 0 || !sector.is_power_of_two() {
        bail!("implausible partition logical sector size: {sector}");
    }
    let base = p
        .start_lba
        .checked_mul(sector)
        .ok_or_else(|| anyhow!("partition geometry overflows u64"))?;
    let len = p
        .num_sectors
        .checked_mul(sector)
        .ok_or_else(|| anyhow!("partition geometry overflows u64"))?;
    let end = base
        .checked_add(len)
        .ok_or_else(|| anyhow!("partition geometry overflows u64"))?;
    if end > device_size {
        bail!("partition extends past device end: {end} > {device_size} bytes");
    }
    Ok((base, len))
}

/// SDDL base every entry starts from: SYSTEM and Administrators keep
/// full control, and the owner/group/other bits decide what Builtin
/// Users may read or traverse.
const ENTRY_SECURITY_BASE_SDDL: &str = "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)";

/// POSIX owner and group of one mounted entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PosixOwner {
    /// Owning POSIX user id.
    pub uid: u32,
    /// Owning POSIX group id.
    pub gid: u32,
}

/// Configurable POSIX UID/GID to Windows SID mapping policy.
///
/// The default map is empty with no fallback: no POSIX identity is mapped,
/// so the descriptor stays fail-closed and every local Windows user is
/// treated as POSIX `other`. An unmapped UID or GID simply has no allow
/// ACE, so it grants nothing beyond SYSTEM/Administrators and the mode's
/// `other` bits.
///
/// Explicit entries map one UID or GID to a Windows SID string (for
/// example a local account's `S-1-5-21-...` SID, which is the SID carried
/// in that user's Windows access token). Turning on the WSL fallback maps
/// any UID/GID without an explicit entry to the WSL-style SIDs
/// `S-1-22-1-<uid>` and `S-1-22-2-<gid>`; explicit entries always win.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PosixIdMap {
    uid_sids: BTreeMap<u32, String>,
    gid_sids: BTreeMap<u32, String>,
    wsl_fallback: bool,
}

/// Validate a Windows SID string for safe placement in an SDDL ACE.
///
/// Accepts only the canonical `S-1-<authority>(-<subauthority>)+` form with
/// decimal numbers, so a mapped SID can never inject SDDL syntax.
fn validate_sid(sid: &str) -> Result<()> {
    let mut parts = sid.split('-');
    if parts.next() != Some("S") {
        bail!("invalid SID {sid:?}: must start with S-");
    }
    let revision = parts
        .next()
        .ok_or_else(|| anyhow!("invalid SID {sid:?}: missing revision"))?;
    if revision != "1" {
        bail!("invalid SID {sid:?}: revision must be 1");
    }
    let authority = parts
        .next()
        .ok_or_else(|| anyhow!("invalid SID {sid:?}: missing identifier authority"))?;
    let parse_decimal = |text: &str, what: &str| -> Result<u64> {
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            bail!("invalid SID {sid:?}: {what} {text:?} is not decimal");
        }
        text.parse::<u64>()
            .map_err(|_| anyhow!("invalid SID {sid:?}: {what} {text:?} is out of range"))
    };
    if parse_decimal(authority, "identifier authority")? > 0x0000_FFFF_FFFF_FFFF {
        bail!("invalid SID {sid:?}: identifier authority is out of range");
    }
    let mut subauthorities = 0usize;
    for part in parts {
        if parse_decimal(part, "subauthority")? > u32::MAX as u64 {
            bail!("invalid SID {sid:?}: subauthority is out of range");
        }
        subauthorities += 1;
        if subauthorities > 15 {
            bail!("invalid SID {sid:?}: too many subauthorities");
        }
    }
    if subauthorities == 0 {
        bail!("invalid SID {sid:?}: missing subauthority");
    }
    Ok(())
}

impl PosixIdMap {
    /// An empty map: no POSIX identity is mapped (the fail-closed default).
    pub fn new() -> Self {
        Self::default()
    }

    /// True when no explicit mapping and no fallback is configured.
    pub fn is_empty(&self) -> bool {
        self.uid_sids.is_empty() && self.gid_sids.is_empty() && !self.wsl_fallback
    }

    /// Add an explicit UID -> Windows SID mapping.
    pub fn insert_uid(&mut self, uid: u32, sid: &str) -> Result<()> {
        validate_sid(sid).with_context(|| format!("uid {uid} maps to invalid SID {sid:?}"))?;
        self.uid_sids.insert(uid, sid.to_string());
        Ok(())
    }

    /// Add an explicit GID -> Windows SID mapping.
    pub fn insert_gid(&mut self, gid: u32, sid: &str) -> Result<()> {
        validate_sid(sid).with_context(|| format!("gid {gid} maps to invalid SID {sid:?}"))?;
        self.gid_sids.insert(gid, sid.to_string());
        Ok(())
    }

    /// Builder-style [`Self::insert_uid`].
    pub fn with_uid(mut self, uid: u32, sid: &str) -> Result<Self> {
        self.insert_uid(uid, sid)?;
        Ok(self)
    }

    /// Builder-style [`Self::insert_gid`].
    pub fn with_gid(mut self, gid: u32, sid: &str) -> Result<Self> {
        self.insert_gid(gid, sid)?;
        Ok(self)
    }

    /// Map any UID/GID without an explicit entry to WSL-style SIDs
    /// (`S-1-22-1-<uid>` for users, `S-1-22-2-<gid>` for groups).
    pub fn with_wsl_fallback(mut self) -> Self {
        self.wsl_fallback = true;
        self
    }

    /// Resolve a POSIX UID to its Windows SID, if a policy maps it.
    pub fn resolve_uid(&self, uid: u32) -> Option<String> {
        self.uid_sids
            .get(&uid)
            .cloned()
            .or_else(|| self.wsl_fallback.then(|| format!("S-1-22-1-{uid}")))
    }

    /// Resolve a POSIX GID to its Windows SID, if a policy maps it.
    pub fn resolve_gid(&self, gid: u32) -> Option<String> {
        self.gid_sids
            .get(&gid)
            .cloned()
            .or_else(|| self.wsl_fallback.then(|| format!("S-1-22-2-{gid}")))
    }

    fn parse_mapping(kind: &str, spec: &str) -> Result<(u32, String)> {
        let (id_text, sid) = spec
            .split_once('=')
            .ok_or_else(|| anyhow!("{kind} map entry {spec:?} must have the form {kind}=SID"))?;
        let id = id_text.parse::<u32>().map_err(|_| {
            anyhow!("{kind} map entry {spec:?} has an invalid {kind} number {id_text:?}")
        })?;
        validate_sid(sid)?;
        Ok((id, sid.to_string()))
    }

    /// Parse a `UID=SID` mapping specification (for `--uid-map`).
    pub fn parse_uid_mapping(spec: &str) -> Result<(u32, String)> {
        Self::parse_mapping("UID", spec)
    }

    /// Parse a `GID=SID` mapping specification (for `--gid-map`).
    pub fn parse_gid_mapping(spec: &str) -> Result<(u32, String)> {
        Self::parse_mapping("GID", spec)
    }
}

/// Parsed POSIX access ACL permissions.
struct PosixAcl {
    owner: u8,
    group_obj: u8,
    mask: Option<u8>,
    named_users: Vec<(u32, u8)>,
    named_groups: Vec<(u32, u8)>,
    other: u8,
}

/// Parse a VFS `system.posix_acl_access` xattr. Returns `None` when the
/// value is malformed or incomplete, so the caller can fail closed.
fn parse_posix_acl(acl: &[u8]) -> Option<PosixAcl> {
    const VERSION: u32 = 2;
    const USER_OBJ: u16 = 0x01;
    const USER: u16 = 0x02;
    const GROUP_OBJ: u16 = 0x04;
    const GROUP: u16 = 0x08;
    const MASK: u16 = 0x10;
    const OTHER: u16 = 0x20;
    if acl.len() < 4 {
        return None;
    }
    let version = u32::from_le_bytes(acl[0..4].try_into().expect("4 bytes"));
    if version != VERSION {
        return None;
    }
    let entries = &acl[4..];
    if entries.is_empty() || !entries.len().is_multiple_of(8) {
        return None;
    }
    let mut owner = None;
    let mut group_obj = None;
    let mut mask = None;
    let mut other = None;
    let mut named_users = Vec::new();
    let mut named_groups = Vec::new();
    for entry in entries.as_chunks::<8>().0 {
        let tag = u16::from_le_bytes(entry[0..2].try_into().expect("2 bytes"));
        let perm = u16::from_le_bytes(entry[2..4].try_into().expect("2 bytes"));
        let id = u32::from_le_bytes(entry[4..8].try_into().expect("4 bytes"));
        if perm & !0o007 != 0 {
            return None;
        }
        let perm = perm as u8;
        match tag {
            USER_OBJ => {
                if owner.replace(perm).is_some() {
                    return None;
                }
            }
            GROUP_OBJ => {
                if group_obj.replace(perm).is_some() {
                    return None;
                }
            }
            MASK => {
                if mask.replace(perm).is_some() {
                    return None;
                }
            }
            OTHER => {
                if other.replace(perm).is_some() {
                    return None;
                }
            }
            USER => {
                if id == u32::MAX || named_users.iter().any(|(u, _)| *u == id) {
                    return None;
                }
                named_users.push((id, perm));
            }
            GROUP => {
                if id == u32::MAX || named_groups.iter().any(|(g, _)| *g == id) {
                    return None;
                }
                named_groups.push((id, perm));
            }
            _ => return None,
        }
    }
    let owner = owner?;
    let group_obj = group_obj?;
    let other = other?;
    if (!named_users.is_empty() || !named_groups.is_empty()) && mask.is_none() {
        return None;
    }
    Some(PosixAcl {
        owner,
        group_obj,
        mask,
        named_users,
        named_groups,
        other,
    })
}

/// The Windows file rights for a POSIX rwx permission triple.
fn mapped_rights(perms: u8) -> String {
    let mut rights = String::new();
    if perms & 0o004 != 0 {
        rights.push_str("FR");
    }
    if perms & 0o002 != 0 {
        rights.push_str("FW");
    }
    if perms & 0o001 != 0 {
        rights.push_str("FX");
    }
    rights
}

fn push_mapped_ace(sddl: &mut String, perms: u8, sid: Option<String>) {
    if perms == 0 {
        return;
    }
    let Some(sid) = sid else {
        return;
    };
    let rights = mapped_rights(perms);
    if !rights.is_empty() {
        sddl.push_str(&format!("(A;;{rights};;;{sid})"));
    }
}

/// Build the Windows security descriptor SDDL for one mounted entry with a
/// configurable POSIX UID/GID to Windows SID mapping.
///
/// SYSTEM and Administrators always have full control. Builtin Users keep
/// only the read/execute rights the `other` bits allow, exactly as the
/// fail-closed default did. Owner, owning group, and named-user/named-group
/// ACL entries are emitted as allow ACEs for their mapped SIDs; an unmapped
/// ID is omitted, so it grants nothing. When no ACL is present, owner and
/// group permissions come from the XFS mode; when an ACL is present it
/// supplies all entry permissions and its mask limits named entries, the
/// owning group, and named users/groups (the owning user and `other` are
/// unmasked). A present but malformed ACL fails closed.
pub fn entry_security_sddl_with_mapping(
    mode: u16,
    acl_access: Option<&[u8]>,
    owner: Option<PosixOwner>,
    id_map: &PosixIdMap,
) -> String {
    let mut sddl = String::from(ENTRY_SECURITY_BASE_SDDL);
    let parsed_acl = match acl_access {
        Some(acl) => match parse_posix_acl(acl) {
            Some(parsed) => Some(parsed),
            None => return sddl,
        },
        None => None,
    };
    let (
        owner_perms,
        group_obj_perms,
        mask,
        other_perms,
        named_users,
        named_groups,
    ) = match parsed_acl {
        Some(acl) => (
            acl.owner,
            acl.group_obj,
            acl.mask,
            acl.other,
            acl.named_users,
            acl.named_groups,
        ),
        None => (
            ((mode >> 6) & 0o007) as u8,
            ((mode >> 3) & 0o007) as u8,
            None,
            (mode & 0o007) as u8,
            Vec::new(),
            Vec::new(),
        ),
    };
    let effective = |perms: u8| match mask {
        Some(mask) => perms & mask,
        None => perms,
    };
    if let Some(owner) = owner {
        push_mapped_ace(&mut sddl, owner_perms, id_map.resolve_uid(owner.uid));
        push_mapped_ace(
            &mut sddl,
            effective(group_obj_perms),
            id_map.resolve_gid(owner.gid),
        );
    }
    for (uid, perms) in named_users {
        push_mapped_ace(&mut sddl, effective(perms), id_map.resolve_uid(uid));
    }
    for (gid, perms) in named_groups {
        push_mapped_ace(&mut sddl, effective(perms), id_map.resolve_gid(gid));
    }
    if other_perms & 0o004 != 0 {
        sddl.push_str("(A;;FR;;;BU)");
    }
    if other_perms & 0o001 != 0 {
        sddl.push_str("(A;;FX;;;BU)");
    }
    sddl
}

/// Build the Windows security descriptor SDDL for one mounted entry with the
/// default fail-closed mapping (every local user is POSIX `other`).
///
/// SYSTEM and Administrators always have full control. Builtin Users get
/// only the read/execute rights the XFS "other" permission bits allow
/// (or the access ACL's `other` entry when one is present), so a 0600
/// file or 0700 directory is not readable by every local user. Owner and
/// group SIDs are not mapped by this default; use
/// [`entry_security_sddl_with_mapping`] with a [`PosixIdMap`] to map them.
pub fn entry_security_sddl(mode: u16, acl_access: Option<&[u8]>) -> String {
    entry_security_sddl_with_mapping(mode, acl_access, None, &PosixIdMap::default())
}

/// What to do with the in-memory read-write overlay when the user
/// presses Ctrl-C / dismounts. This driver never writes to the volume,
/// so any writes the user made through the WinFsp surface are
/// stash-and-replay state — the `DismountPolicy` decides where (or
/// whether) that state ends up persisted.
#[derive(Debug, Clone, Default)]
pub enum DismountPolicy {
    /// Drop the overlay. Any writes the user made vanish on dismount —
    /// the canonical "read-only volume that pretended to be writable"
    /// posture, useful for sandbox scenarios where the original image
    /// must never be modified.
    #[default]
    Discard,
    /// Serialise the overlay to a JSON sidecar at the given path.
    /// Requires the `overlay-sidecar` Cargo feature.
    Sidecar(PathBuf),
    // NO `Rebuild` VARIANT, unlike erofs-win-driver. That mode
    // serialises the overlay back into a fresh image, and for EROFS it
    // does so through `fs_erofs::mkfs::build_image`, which takes a whole
    // tree. `fs_xfs::mkfs::format` makes an empty volume, and nothing
    // here copies the merged tree into one. rust-fs-xfs's own writers
    // could not yet do that for every tree: as of 0.12.1 they refuse a
    // directory whose entries need more than one block.
    //
    // Left absent rather than stubbed. A variant that always returns
    // "not supported" is a promise in the type that the code cannot
    // keep, and `--scratch-rebuild` would appear in `--help` as though
    // it might work. It can come back once a merged tree can be written
    // into a new volume.
}

/// Per-mount writability flag. `Writable` is the new default — writes
/// are accepted and staged in the overlay. `ReadOnly` short-circuits
/// every mutating callback at the WinFsp boundary so the volume rejects
/// writes from the cache manager up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WriteMode {
    #[default]
    Writable,
    ReadOnly,
}

/// RAII handle around an opened `fs_xfs::Filesystem`.
///
/// `pub(crate)` fields so the WinFsp adapter (defined further down) and
/// the smoke tests can both reach in for the underlying `Filesystem`
/// without going through extra accessors.
pub struct Mount {
    /// The opened XFS volume. Read by:
    ///   - the WinFsp adapter (Windows + `feature = "mount"`)
    ///   - the cross-platform smoke tests in this module
    ///
    /// On non-Windows builds without `--features mount` the field is
    /// constructed but only consumed by tests; the dead-code allow keeps
    /// `cargo build` quiet on macOS / Linux dev hosts.
    #[cfg_attr(not(any(test, all(windows, feature = "mount"))), allow(dead_code))]
    pub fs: Filesystem,
    /// Original image path, kept for diagnostic messages.
    #[allow(dead_code)]
    image: PathBuf,
    /// Read-write overlay layered atop the read-only underlay. Cross-
    /// platform field so the overlay's behaviour can be exercised via
    /// the integration tests on macOS without WinFsp linked in.
    pub overlay: Arc<Overlay>,
    /// Serialises read-modify-write mutations (write, resize, overwrite,
    /// rename) so concurrent handles cannot lose each other's changes.
    mutation_lock: std::sync::Mutex<()>,
    /// What to do with the overlay on dismount. Configured via the CLI
    /// `--scratch-*` flags; defaults to `Discard`.
    pub dismount_policy: DismountPolicy,
    /// Whether this mount accepts writes at all. `--ro` flips this to
    /// `ReadOnly` and every mutating callback returns
    /// `STATUS_MEDIA_WRITE_PROTECTED` (under `feature = "mount"`).
    pub write_mode: WriteMode,
    /// Configurable POSIX UID/GID to Windows SID mapping used by the
    /// WinFsp security callbacks. Empty by default (fail-closed).
    pub id_map: PosixIdMap,
}

// `Filesystem` is `Send + Sync` (it holds an `Arc<dyn BlockRead>`),
// so `Mount` is too — no manual unsafe impls needed.

/// Why a create at a path was refused before anything was staged.
#[derive(Debug)]
pub enum CreateError {
    /// A file or directory already has that name.
    Exists,
    /// Looking up the name in the image failed, and not because it is
    /// absent: the volume is damaged or the device refused a read.
    Underlay(fs_xfs::Error),
    /// The overlay had no room for the new entry.
    Overlay(OverlayError),
}

impl CreateError {
    /// The NTSTATUS the WinFsp `create` callback returns for this refusal.
    pub fn ntstatus(&self) -> i32 {
        match self {
            CreateError::Exists => ntstatus::OBJECT_NAME_COLLISION,
            CreateError::Underlay(err) => ntstatus_for(err),
            CreateError::Overlay(OverlayError::TooManyEntries) => {
                ntstatus::INSUFFICIENT_RESOURCES
            }
            CreateError::Overlay(_) => ntstatus::DISK_FULL,
        }
    }
}

/// Round a logical size up to the 4 KiB allocation unit, saturating at the
/// largest multiple that fits in `u64` instead of overflowing (#103).
pub fn allocation_size_for(file_size: u64) -> u64 {
    file_size.saturating_add(4095) & !4095
}

/// Portable wording for an overlay refusal.
fn overlay_error_str(err: OverlayError) -> &'static str {
    match err {
        OverlayError::FileTooLarge => "overlay full: file too large",
        OverlayError::TotalTooLarge => "overlay full: total size exceeded",
        OverlayError::TooManyEntries => "overlay full: too many entries",
    }
}

impl Mount {
    /// Open an XFS image. `partition` selects a 1-indexed partition
    /// in a whole-disk image; `None` or `Some(0)` means "treat `image`
    /// as the XFS volume directly."
    ///
    /// Treating `Some(0)` the same as `None` mirrors ext4-win-driver and
    /// lets the auto-mount watcher pass `--part 0` unconditionally
    /// through the fixed WinFsp.Launcher CommandLine template when a
    /// disk arrives without a partition table.
    pub fn open(image: &Path, partition: Option<usize>) -> Result<Self> {
        match partition {
            None | Some(0) => Self::open_direct(image),
            Some(n) => Self::open_partition(image, n),
        }
    }

    /// Open the image as a single, unsliced XFS volume.
    pub fn open_direct(image: &Path) -> Result<Self> {
        // Wrap the raw FileSource in a zero-offset slice so we use the
        // same code path everywhere — the `Filesystem` stays oblivious
        // to whether it's reading the full file or a partition slice.
        let src: Arc<dyn BlockSource> = Arc::new(FileSource::open(image)?);
        let len = src.size();
        let dev: Arc<dyn BlockRead> = Arc::new(PartitionDevice { src, base: 0, len });
        let fs = Filesystem::mount(dev).map_err(|e| {
            anyhow!(
                "open XFS at {}: {e}{}",
                image.display(),
                partition_hint(image)
            )
        })?;
        Ok(Self {
            fs,
            image: image.to_path_buf(),
            overlay: Arc::new(Overlay::over(image)),
            mutation_lock: std::sync::Mutex::new(()),
            dismount_policy: DismountPolicy::default(),
            write_mode: WriteMode::default(),
            id_map: PosixIdMap::default(),
        })
    }

    /// Open the Nth partition (1-indexed) inside `image` as an XFS
    /// volume. Bounds-checks the partition geometry against the device
    /// size before handing the slice to `Filesystem::open`.
    pub fn open_partition(image: &Path, n: usize) -> Result<Self> {
        let src: Arc<dyn BlockSource> = Arc::new(FileSource::open(image)?);
        Self::open_partition_from_source(image, src, n)
    }

    /// Open the Nth partition (1-indexed) from an already opened block
    /// source, using the source's logical sector size for both partition
    /// table parsing and the mounted slice's byte offset and length.
    pub fn open_partition_from_source(
        image: &Path,
        src: Arc<dyn BlockSource>,
        n: usize,
    ) -> Result<Self> {
        let parts = partition::list_from_source(src.as_ref())
            .with_context(|| format!("listing partitions in {}", image.display()))?;
        if parts.is_empty() {
            bail!("no partitions found in {}", image.display());
        }
        if n == 0 || n > parts.len() {
            bail!("--part {n} out of range (1..={})", parts.len());
        }
        let p = &parts[n - 1];
        let sector = p.sector_size;
        if sector == 0 || !sector.is_power_of_two() {
            bail!("implausible partition logical sector size: {sector}");
        }
        let base = p
            .start_lba
            .checked_mul(sector)
            .ok_or_else(|| anyhow!("partition geometry overflows u64"))?;
        let len = p
            .num_sectors
            .checked_mul(sector)
            .ok_or_else(|| anyhow!("partition geometry overflows u64"))?;
        let end = base
            .checked_add(len)
            .ok_or_else(|| anyhow!("partition geometry overflows u64"))?;
        if end > src.size() {
            bail!(
                "partition {n} extends past device end: {end} > {} bytes",
                src.size()
            );
        }
        let dev: Arc<dyn BlockRead> = Arc::new(PartitionDevice { src, base, len });
        let fs = Filesystem::mount(dev).map_err(|e| {
            anyhow!(
                "open XFS at {} partition {n} ({}): {e}",
                image.display(),
                p.kind
            )
        })?;
        Ok(Self {
            fs,
            image: image.to_path_buf(),
            overlay: Arc::new(Overlay::over(image)),
            mutation_lock: std::sync::Mutex::new(()),
            dismount_policy: DismountPolicy::default(),
            write_mode: WriteMode::default(),
            id_map: PosixIdMap::default(),
        })
    }

    /// Configure the POSIX UID/GID to Windows SID mapping policy used by
    /// the per-entry security descriptors. Builder-style — chained after
    /// `open` / `open_direct` / `open_partition`.
    pub fn with_id_map(mut self, id_map: PosixIdMap) -> Self {
        self.id_map = id_map;
        self
    }

    /// Configure the dismount policy. Builder-style — chained after
    /// `open` / `open_direct` / `open_partition`.
    pub fn with_dismount_policy(mut self, policy: DismountPolicy) -> Self {
        self.dismount_policy = policy;
        self
    }

    /// Configure the write mode. Used to honour the CLI's `--ro` flag.
    pub fn with_write_mode(mut self, mode: WriteMode) -> Self {
        self.write_mode = mode;
        self
    }

    /// Read a file's full contents through the merged overlay+underlay
    /// surface. Returns `Ok(content)` on hit (Created / Modified / underlay
    /// regular file), `Err("not found")` for tombstoned / nonexistent
    /// paths, and `Err("not a regular file")` for dirs / symlinks. Used
    /// by the integration tests to verify the read path WITHOUT linking
    /// the WinFsp adapter — the WinFsp `read` callback uses the same
    /// precedence rules.
    /// Read a whole file, fetching the raw inode fork the reader needs.
    ///
    /// `rust-fs-xfs` threads the raw inode bytes through `read_file` and
    /// `read_dir`, because an XFS inode keeps its extents and inline
    /// data in that fork -- the parsed `Inode` alone is not enough. So
    /// every read here is really two: resolve, then re-fetch.
    ///
    /// `lookup_path` has already read those bytes and discarded them,
    /// which is the waste `Filesystem::open` removes -- a `File` holds
    /// the fork from the lookup onward. Callers that resolve a path and
    /// then read it should use that instead. This helper stays for the
    /// callers that already hold an `Inode` (the WinFsp context caches
    /// one) and so have nothing left to open from.
    fn read_whole(&self, inode: &Inode) -> std::result::Result<Vec<u8>, &'static str> {
        if inode.size > MAX_OVERLAY_FILE_BYTES {
            return Err("file too large for the overlay");
        }
        let (inode, raw) = self
            .fs
            .read_inode_raw(inode.ino)
            .map_err(|_| "underlay read error")?;
        self.fs
            .read_file(&inode, &raw)
            .map_err(|_| "underlay read error")
    }

    pub fn read_path(&self, unix_path: &str) -> std::result::Result<Vec<u8>, &'static str> {
        match self.overlay.lookup(unix_path) {
            OverlayLookup::Hit(OverlayEntry::Created { content, .. })
            | OverlayLookup::Hit(OverlayEntry::Modified { content, .. }) => Ok(content),
            OverlayLookup::Hit(OverlayEntry::CreatedDir { .. }) => Err("not a regular file"),
            OverlayLookup::Hit(OverlayEntry::Deleted) => Err("not found"),
            OverlayLookup::Deleted => Err("not found"),
            OverlayLookup::Miss => {
                let inode = self.fs.lookup_path(unix_path).map_err(|_| "not found")?;
                if !inode.is_regular_file() {
                    return Err("not a regular file");
                }
                self.read_whole(&inode)
            }
        }
    }

    /// Stage a write through the overlay using the same read-modify-write
    /// semantics the WinFsp `write` callback applies. `offset` may
    /// extend past current EOF; intermediate bytes are zero-filled.
    /// Used by integration tests to drive the cross-platform write path.
    pub fn write_path(
        &self,
        unix_path: &str,
        offset: u64,
        buf: &[u8],
    ) -> std::result::Result<(), &'static str> {
        let _guard = self.mutation_lock.lock().expect("mutation lock poisoned");
        // Resolve current content + mode from overlay-or-underlay.
        let (mut content, mode) = match self.overlay.lookup(unix_path) {
            OverlayLookup::Hit(OverlayEntry::Created { content, mode, .. })
            | OverlayLookup::Hit(OverlayEntry::Modified { content, mode, .. }) => (content, mode),
            OverlayLookup::Hit(OverlayEntry::CreatedDir { .. }) => {
                return Err("write on directory")
            }
            OverlayLookup::Hit(OverlayEntry::Deleted) | OverlayLookup::Deleted => {
                return Err("write on tombstoned path")
            }
            OverlayLookup::Miss => match self.fs.lookup_path(unix_path) {
                Ok(inode) if inode.is_regular_file() => (self.read_whole(&inode)?, inode.mode),
                Ok(_) => return Err("write on non-regular underlay entry"),
                Err(_) => return Err("write on missing path"),
            },
        };
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or("offset+len overflow")?;
        self.overlay
            .check_new_size(unix_path, end)
            .map_err(overlay_error_str)?;
        if end > content.len() as u64 {
            content.resize(end as usize, 0);
        }
        content[offset as usize..offset as usize + buf.len()].copy_from_slice(buf);
        self.overlay
            .try_write_file(unix_path, content, mode)
            .map_err(overlay_error_str)
    }

    /// Truncate or zero-extend `unix_path` to `new_size` through the
    /// overlay. Read-modify-write against the merged surface; result
    /// always lands as a `Modified` (or `Created`) overlay entry. Used
    /// by integration tests to simulate the WinFsp `set_file_size`
    /// callback cross-platform.
    pub fn set_size_path(
        &self,
        unix_path: &str,
        new_size: u64,
    ) -> std::result::Result<(), &'static str> {
        let _guard = self.mutation_lock.lock().expect("mutation lock poisoned");
        let (mut content, mode) = match self.overlay.lookup(unix_path) {
            OverlayLookup::Hit(OverlayEntry::Created { content, mode, .. })
            | OverlayLookup::Hit(OverlayEntry::Modified { content, mode, .. }) => (content, mode),
            OverlayLookup::Hit(OverlayEntry::CreatedDir { .. }) => {
                return Err("set_size on directory")
            }
            OverlayLookup::Hit(OverlayEntry::Deleted) | OverlayLookup::Deleted => {
                return Err("set_size on tombstoned path")
            }
            OverlayLookup::Miss => match self.fs.lookup_path(unix_path) {
                Ok(inode) if inode.is_regular_file() => (self.read_whole(&inode)?, inode.mode),
                Ok(_) => return Err("set_size on non-regular underlay entry"),
                Err(_) => return Err("set_size on missing path"),
            },
        };
        self.overlay
            .check_new_size(unix_path, new_size)
            .map_err(overlay_error_str)?;
        content.resize(new_size as usize, 0);
        self.overlay
            .try_write_file(unix_path, content, mode)
            .map_err(overlay_error_str)
    }

    /// WinFsp `overwrite`: truncate the file to zero length and return the
    /// bounded, 4 KiB-rounded allocation hint. Never pre-allocates content
    /// from the caller's (possibly enormous) hint (#103).
    pub fn overwrite_path(
        &self,
        unix_path: &str,
        allocation_size: u64,
    ) -> std::result::Result<u64, &'static str> {
        let _guard = self.mutation_lock.lock().expect("mutation lock poisoned");
        let mode = match self.overlay.lookup(unix_path) {
            OverlayLookup::Hit(OverlayEntry::Created { mode, .. })
            | OverlayLookup::Hit(OverlayEntry::Modified { mode, .. }) => mode,
            OverlayLookup::Hit(OverlayEntry::CreatedDir { .. }) => {
                return Err("overwrite on directory")
            }
            OverlayLookup::Hit(OverlayEntry::Deleted) | OverlayLookup::Deleted => {
                return Err("overwrite on tombstoned path")
            }
            OverlayLookup::Miss => match self.fs.lookup_path(unix_path) {
                Ok(inode) if inode.is_regular_file() => inode.mode,
                Ok(_) => return Err("overwrite on non-regular underlay entry"),
                Err(_) => return Err("overwrite on missing path"),
            },
        };
        self.overlay
            .try_write_file(unix_path, Vec::new(), mode)
            .map_err(overlay_error_str)?;
        Ok(allocation_size
            .checked_next_multiple_of(4096)
            .unwrap_or(u64::MAX - 4095))
    }

    /// Create a file or directory at `unix_path`, staged in the overlay.
    ///
    /// A name is free only when the overlay has no entry for it (or a
    /// tombstone) and the image's lookup either finds nothing or answers
    /// `NotFound` or `NotADirectory`. Any other lookup failure refuses the
    /// create with that error, so a damaged or unreadable name is never
    /// mistaken for a free one. Nothing is staged unless the name is free.
    ///
    /// This lived inside the `cfg(windows)` WinFsp `create` callback, where
    /// nothing off Windows could reach it. The callback now calls this.
    pub fn create_path(
        &self,
        unix_path: &str,
        is_dir: bool,
    ) -> std::result::Result<(), CreateError> {
        match self.overlay.lookup(unix_path) {
            OverlayLookup::Hit(_) => return Err(CreateError::Exists),
            OverlayLookup::Deleted => {}
            OverlayLookup::Miss => match self.fs.lookup_path(unix_path) {
                Ok(_) => return Err(CreateError::Exists),
                // Only these say the image does not have the name. The
                // second is its answer below a file, whose place a staged
                // directory may have taken.
                Err(fs_xfs::Error::NotFound | fs_xfs::Error::NotADirectory) => {}
                Err(err) => return Err(CreateError::Underlay(err)),
            },
        }
        if is_dir {
            self.overlay
                .try_create_dir(unix_path, 0o040755)
                .map_err(CreateError::Overlay)?;
        } else {
            self.overlay
                .try_create_file(unix_path, Vec::new(), 0o100644)
                .map_err(CreateError::Overlay)?;
        }
        Ok(())
    }

    /// Rename `from` to `to`, staged entirely in the overlay.
    ///
    /// `Overlay::rename` deliberately refuses a source it has no entry
    /// for -- it moves overlay state and knows nothing about the image.
    /// Most renames a user performs are exactly that case, though: the
    /// file exists only in the underlay and has never been written to.
    /// So the source is read out of the image first and staged at the
    /// destination, and the old path is tombstoned.
    ///
    /// A directory takes everything beneath it along: what is staged
    /// there moves, and what only the image has is read and staged at the
    /// new path, so the whole tree is then held in memory. If any of it
    /// cannot be staged, such as a symbolic link, the rename fails and
    /// nothing has changed.
    ///
    /// `replace_if_exists` replaces a file, never a directory, not even an
    /// empty one: Windows refuses that, and replacing one would drop
    /// everything in it.
    ///
    /// This lived inside the `cfg(windows)` WinFsp `rename` callback,
    /// where nothing off Windows could reach it -- so the one operation
    /// with real underlay-to-overlay promotion logic was the one
    /// operation with no portable test. The callback now calls this.
    pub fn rename_path(
        &self,
        from: &str,
        to: &str,
        replace_if_exists: bool,
    ) -> std::result::Result<(), &'static str> {
        if from == to {
            return Ok(());
        }
        let _guard = self.mutation_lock.lock().expect("mutation lock poisoned");

        // Resolve the source content, promoting from the underlay when
        // the overlay has never seen it.
        let (content, mode, is_dir) = match self.overlay.lookup(from) {
            OverlayLookup::Hit(OverlayEntry::Created { content, mode, .. })
            | OverlayLookup::Hit(OverlayEntry::Modified { content, mode, .. }) => {
                (content, mode, false)
            }
            OverlayLookup::Hit(OverlayEntry::CreatedDir { mode, .. }) => (Vec::new(), mode, true),
            OverlayLookup::Hit(OverlayEntry::Deleted) | OverlayLookup::Deleted => {
                return Err("rename: source not found")
            }
            OverlayLookup::Miss => {
                let inode = self
                    .fs
                    .lookup_path(from)
                    .map_err(|_| "rename: source not found")?;
                if inode.is_dir() {
                    (Vec::new(), inode.mode, true)
                } else if inode.is_regular_file() {
                    (self.read_whole(&inode)?, inode.mode, false)
                } else {
                    return Err("rename: source is not a file or directory");
                }
            }
        };

        if is_dir && is_beneath(to, from) {
            return Err("rename: a directory cannot move into itself");
        }

        // A tombstone at the destination means it was deleted through
        // the overlay, so the name is free even though the image still
        // has it -- checking the underlay here would resurrect it.
        let (dest_exists, dest_is_dir) = match self.overlay.lookup(to) {
            OverlayLookup::Hit(OverlayEntry::Deleted) | OverlayLookup::Deleted => (false, false),
            OverlayLookup::Hit(entry) => (true, entry.is_dir()),
            OverlayLookup::Miss => match self.fs.lookup_path(to) {
                Ok(inode) => (true, inode.is_dir()),
                // Only these say the image does not have the name. The
                // second is its answer below a file, whose place a staged
                // directory may have taken.
                Err(fs_xfs::Error::NotFound | fs_xfs::Error::NotADirectory) => (false, false),
                Err(_) => return Err("underlay read error"),
            },
        };
        if dest_exists && !replace_if_exists {
            return Err("rename: destination exists");
        }
        if dest_is_dir {
            return Err("rename: destination is a directory");
        }

        if is_dir {
            let from_image = self.image_tree(from)?;
            // Only a name the image certainly does not have hides nothing.
            let hides_image = !matches!(self.fs.lookup_path(to), Err(fs_xfs::Error::NotFound));
            return self.overlay.move_dir(from, to, from_image, hides_image);
        }
        self.overlay
            .try_create_file(to, content, mode)
            .map_err(overlay_error_str)?;
        self.overlay.delete(from);
        Ok(())
    }

    /// Directory `root` and everything beneath it that the mount shows
    /// straight from the image, as the entries that would stage it. Each
    /// has its path from `root`: empty for `root` itself, and otherwise
    /// with a leading `/`.
    ///
    /// Fails if any of it cannot be read or cannot be staged, because the
    /// caller is about to hide the image's copy.
    fn image_tree(
        &self,
        root: &str,
    ) -> std::result::Result<Vec<(String, OverlayEntry)>, &'static str> {
        use fs_xfs::Error as E;
        let root = normalize_path(root);
        let top = match self.fs.lookup_path(&root) {
            Ok(inode) => inode,
            // The directory was made in the mount.
            Err(E::NotFound | E::NotADirectory) => return Ok(Vec::new()),
            Err(_) => return Err("underlay read error"),
        };
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![(String::new(), top)];
        while let Some((below, inode)) = pending.pop() {
            let from_image = match self.overlay.lookup(&format!("{root}{below}")) {
                OverlayLookup::Deleted => continue,
                OverlayLookup::Hit(entry) if !entry.is_dir() => continue,
                // A staged directory still shows the image's files in it.
                OverlayLookup::Hit(_) => false,
                OverlayLookup::Miss => true,
            };
            let mtime = u64::try_from(inode.mtime.sec).unwrap_or(0);
            let mode = inode.mode;
            if !inode.is_dir() {
                if !from_image {
                    continue;
                }
                if !inode.is_regular_file() {
                    return Err("rename: the directory holds something that cannot be moved");
                }
                let content = self.read_whole(&inode)?;
                found.push((
                    below,
                    OverlayEntry::Created {
                        content,
                        mode,
                        mtime,
                    },
                ));
                continue;
            }
            // Only a damaged image reaches one directory twice, and a loop
            // would never end.
            if !seen.insert(inode.ino) {
                return Err("underlay read error");
            }
            let (dir, raw) = self
                .fs
                .read_inode_raw(inode.ino)
                .map_err(|_| "underlay read error")?;
            let children = self
                .fs
                .read_dir(&dir, &raw)
                .map_err(|_| "underlay read error")?;
            for child in children {
                if child.name == b"." || child.name == b".." {
                    continue;
                }
                // The mount cannot list such a name, so it would be lost
                // without a trace.
                let name = std::str::from_utf8(&child.name)
                    .map_err(|_| "rename: the directory holds something that cannot be moved")?;
                let inode = self
                    .fs
                    .read_inode(child.ino)
                    .map_err(|_| "underlay read error")?;
                pending.push((format!("{below}/{name}"), inode));
            }
            if from_image {
                found.push((
                    below,
                    OverlayEntry::CreatedDir {
                        mode,
                        mtime,
                        opaque: false,
                    },
                ));
            }
        }
        Ok(found)
    }

    /// Whether `path` may be deleted: a directory only when the mount shows
    /// nothing in it. The WinFsp `set_delete` callback calls this.
    ///
    /// An entry of the image whose name is not UTF-8 counts, though Windows
    /// is never shown it: deleting the directory would lose it unseen. A
    /// directory that cannot be read is not deleted either.
    pub fn check_delete(&self, path: &str) -> std::result::Result<(), &'static str> {
        const NOT_EMPTY: &str = "delete: directory not empty";
        let is_overlay_dir = match self.overlay.lookup(path) {
            OverlayLookup::Hit(entry) if entry.is_dir() => true,
            OverlayLookup::Hit(_) | OverlayLookup::Deleted => return Ok(()),
            OverlayLookup::Miss => false,
        };
        if self
            .overlay
            .iter_dir(path)
            .iter()
            .any(|(_, entry)| !entry.is_deleted())
        {
            return Err(NOT_EMPTY);
        }
        if self.overlay.hides_underlay_beneath(path) {
            return Ok(());
        }
        let dir = match self.fs.lookup_path(path) {
            Ok(inode) if inode.is_dir() => inode,
            Ok(_) => return Ok(()),
            // Only the overlay has this directory, or nothing does.
            Err(e) if is_overlay_dir && ntstatus_for(&e) == ntstatus::OBJECT_NAME_NOT_FOUND => {
                return Ok(())
            }
            Err(e) if ntstatus_for(&e) == ntstatus::OBJECT_NAME_NOT_FOUND => {
                return Err("delete: not found")
            }
            Err(_) => return Err("underlay read error"),
        };
        let (dir, raw) = self
            .fs
            .read_inode_raw(dir.ino)
            .map_err(|_| "underlay read error")?;
        let children = self
            .fs
            .read_dir(&dir, &raw)
            .map_err(|_| "underlay read error")?;
        let left = children
            .iter()
            .filter(|e| e.name != b"." && e.name != b"..")
            .any(|e| match std::str::from_utf8(&e.name) {
                Ok(name) => {
                    let child = format!("{}/{name}", path.trim_end_matches('/'));
                    !matches!(self.overlay.lookup(&child), OverlayLookup::Deleted)
                }
                Err(_) => true,
            });
        if left {
            return Err(NOT_EMPTY);
        }
        Ok(())
    }

    /// Delete `path`, staged entirely in the overlay, if
    /// [`check_delete`](Self::check_delete) allows it. The WinFsp `cleanup`
    /// callback calls this, so a test off Windows reaches what it does.
    pub fn delete_path(&self, path: &str) -> std::result::Result<(), &'static str> {
        self.check_delete(path)?;
        self.overlay.delete(path);
        Ok(())
    }

    /// Apply the configured `DismountPolicy`. Public so the integration
    /// tests can drive it directly without going through a real WinFsp
    /// host. `host_then_dismount` applies the same policy after a mount.
    ///
    /// `Discard` clears the overlay and returns Ok. `Sidecar` writes a
    /// JSON dump (requires the `overlay-sidecar` feature).
    pub fn apply_dismount_policy(&self) -> Result<()> {
        self.dismount_policy.apply(&self.overlay)
    }

    /// Mount this filesystem on a Windows drive letter / empty
    /// directory. Blocks until the user presses Ctrl-C.
    ///
    /// A build without the `mount` feature, or for a target other than
    /// Windows, has no WinFsp mount and returns an error naming what is
    /// missing. It still compiles, so the rest of the CLI stays usable
    /// as a development tool.
    pub fn run(self, mount_point: &str) -> Result<()> {
        run_impl(self, mount_point)
    }
}

#[cfg(not(all(windows, feature = "mount")))]
fn run_impl(_mount: Mount, _mount_point: &str) -> Result<()> {
    let missing = if cfg!(feature = "mount") {
        "the target is not Windows"
    } else {
        "the `mount` feature is not enabled"
    };
    bail!("xfs: this build has no WinFsp mount: {missing} (it needs Windows and --features mount)")
}

#[cfg(all(windows, feature = "mount"))]
fn run_impl(mount: Mount, mount_point: &str) -> Result<()> {
    // The host takes ownership of `mount`, so what the dismount needs is
    // taken first.
    let overlay = mount.overlay.clone();
    let policy = mount.dismount_policy.clone();
    host_then_dismount(&overlay, &policy, || {
        winfsp_adapter::run(mount, mount_point)
    })
}

// ---------------------------------------------------------------------------
// Dismount-policy implementations.
// ---------------------------------------------------------------------------

impl DismountPolicy {
    /// Refuse a policy that could not be carried out at dismount. To be
    /// called before anything is mounted, while there are no changes to
    /// lose (#47).
    ///
    /// It cannot promise the write will succeed: the disk may fill up, or
    /// the directory may go, while the volume is mounted.
    pub fn check(&self) -> Result<()> {
        match self {
            DismountPolicy::Discard => Ok(()),
            DismountPolicy::Sidecar(path) => check_writable(path).with_context(|| {
                format!(
                    "--scratch-sidecar cannot be written to {}; nothing was mounted",
                    path.display()
                )
            }),
        }
    }

    fn apply(&self, overlay: &Overlay) -> Result<()> {
        match self {
            DismountPolicy::Discard => {
                overlay.clear();
                Ok(())
            }
            DismountPolicy::Sidecar(path) => write_sidecar(overlay, path),
        }
    }
}

/// Run `host` until the volume is dismounted, then apply `policy`.
///
/// A policy that fails is an error, because by then the overlay is the only
/// copy of the user's changes and the exit status is all a launcher or a
/// script sees (#47). A host that fails never served the volume, so there is
/// nothing to keep and an earlier sidecar is left alone.
pub fn host_then_dismount(
    overlay: &Overlay,
    policy: &DismountPolicy,
    host: impl FnOnce() -> Result<()>,
) -> Result<()> {
    host()?;
    policy
        .apply(overlay)
        .context("the volume was dismounted, but its changes were not saved")
}

/// Whether a file can be written at `path`, found out by opening one.
///
/// An existing file is opened without being truncated and nothing is written
/// to it: it may be an earlier sidecar. A file that was not there is created
/// and removed again.
fn check_writable(path: &Path) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::io::ErrorKind;

    match OpenOptions::new().write(true).open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // `create_new`, so that what is removed is what was created.
            drop(OpenOptions::new().write(true).create_new(true).open(path)?);
            std::fs::remove_file(path)
        }
        opened => opened.map(drop),
    }
}

/// Serialise the overlay's snapshot to a JSON sidecar at `path`.
/// `overlay-sidecar` feature gate: emits a hard error if the feature is
/// off so users who try the CLI flag without the feature get a clear
/// diagnostic rather than a silent no-op.
#[cfg(feature = "overlay-sidecar")]
fn write_sidecar(overlay: &Overlay, path: &Path) -> Result<()> {
    let snap = overlay.snapshot();
    let json =
        serde_json::to_vec_pretty(&snap).map_err(|e| anyhow!("serialise overlay snapshot: {e}"))?;
    // Since it was checked, the path may have become a link to the image, or
    // its directory a link to the image's.
    replace_file(path, &json, overlay.image()).with_context(|| {
        format!(
            "write overlay sidecar to {}; the staged changes were not saved",
            path.display()
        )
    })?;
    Ok(())
}

#[cfg(not(feature = "overlay-sidecar"))]
fn write_sidecar(_overlay: &Overlay, path: &Path) -> Result<()> {
    bail!(
        "--scratch-sidecar requires the `overlay-sidecar` feature; rebuild with \
         `cargo build --features overlay-sidecar` (requested path: {})",
        path.display()
    );
}

// ---------------------------------------------------------------------------
// Directory listing and error mapping, outside the WinFsp adapter so the
// tests in `tests/` can reach them on any host.
// ---------------------------------------------------------------------------

/// Raw NTSTATUS values a reader error is reported to Windows as.
///
/// Spelled out here rather than taken from the `windows` crate so the
/// mapping compiles, and is tested, on every host. The WinFsp adapter
/// asserts at compile time that each one equals the `windows` crate's
/// constant of the same name.
pub mod ntstatus {
    /// `STATUS_OBJECT_NAME_NOT_FOUND`.
    pub const OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034_u32 as i32;
    /// `STATUS_OBJECT_NAME_COLLISION`.
    pub const OBJECT_NAME_COLLISION: i32 = 0xC000_0035_u32 as i32;
    /// `STATUS_INVALID_DEVICE_REQUEST`.
    pub const INVALID_DEVICE_REQUEST: i32 = 0xC000_0010_u32 as i32;
    /// `STATUS_IO_DEVICE_ERROR`: the request failed because the device
    /// could not complete the read.
    pub const IO_ERROR: i32 = 0xC000_0185_u32 as i32;
    /// `STATUS_FILE_CORRUPT_ERROR`.
    pub const FILE_CORRUPT_ERROR: i32 = 0xC000_0102_u32 as i32;
    /// `STATUS_DISK_FULL`: the overlay's byte budget is exhausted.
    pub const DISK_FULL: i32 = 0xC000_007F_u32 as i32;
    /// `STATUS_INSUFFICIENT_RESOURCES`: the overlay's entry budget is exhausted.
    pub const INSUFFICIENT_RESOURCES: i32 = 0xC000_009A_u32 as i32;
    /// `STATUS_NOT_SUPPORTED`.
    pub const NOT_SUPPORTED: i32 = 0xC000_00BB_u32 as i32;
}

/// The NTSTATUS, as its raw value, that a reader error is returned to
/// Windows as.
///
/// - Lookup-style failures collapse to `STATUS_OBJECT_NAME_NOT_FOUND`
///   -- Explorer and consumer apps treat that uniformly.
/// - A read the device refused is `STATUS_IO_DEVICE_ERROR`, so Windows
///   says the volume is misbehaving rather than showing an empty folder.
/// - Metadata that does not describe a valid filesystem -- a bad
///   checksum, a block whose header names another block, impossible
///   geometry -- is `STATUS_FILE_CORRUPT_ERROR`.
/// - Everything else becomes `STATUS_INVALID_DEVICE_REQUEST`, so it
///   surfaces without being confused with "no such file".
pub fn ntstatus_for(err: &fs_xfs::Error) -> i32 {
    use fs_xfs::Error as E;
    match err {
        // No BadDirent: XFS's error type has no dirent-specific
        // corruption variant, unlike EROFS's. NotAFile joins the
        // lookup-style failures for the same reason the others do --
        // to a caller they all mean "that path is not what you asked
        // for".
        E::NotFound | E::NotADirectory | E::NotAFile => ntstatus::OBJECT_NAME_NOT_FOUND,
        E::Io(_) => ntstatus::IO_ERROR,
        E::NotXfs { .. }
        | E::BadSuperblock(_)
        | E::ChecksumMismatch { .. }
        | E::BlockIdentityMismatch { .. }
        | E::CorruptLog(_)
        | E::InvalidGeometry(_) => ntstatus::FILE_CORRUPT_ERROR,
        _ => ntstatus::INVALID_DEVICE_REQUEST,
    }
}

/// The underlay's entries in directory `dir`, at `dir_path`, each with
/// its inode: `.` and `..` left out, and names the overlay has
/// tombstoned left out.
///
/// A name that is not UTF-8 is left out too: Windows cannot be handed
/// it.
///
/// # Errors
///
/// Any failure to read the directory, or to read one of its children's
/// inodes, fails the whole listing. Reporting what could be read instead
/// would show Windows an empty or a short folder, and an empty folder is
/// the one answer a user cannot tell from a correct one: it looks like
/// the files are gone.
pub fn underlay_children(
    fs: &Filesystem,
    overlay: &Overlay,
    dir: &Inode,
    dir_path: &str,
) -> fs_xfs::Result<Vec<(String, Inode)>> {
    let mut pairs = Vec::new();
    let (dir, raw) = fs.read_inode_raw(dir.ino)?;
    let children = fs.read_dir(&dir, &raw)?;
    for e in children {
        if e.name == b"." || e.name == b".." {
            continue;
        }
        let name = match std::str::from_utf8(&e.name) {
            Ok(s) => s.to_string(),
            Err(_) => continue,
        };
        let child_path = if dir_path == "/" {
            format!("/{name}")
        } else {
            format!("{dir_path}/{name}")
        };
        // Tombstoned: skip.
        if matches!(overlay.lookup(&child_path), OverlayLookup::Deleted) {
            continue;
        }
        pairs.push((name, fs.read_inode(e.ino)?));
    }
    Ok(pairs)
}

fn partition_hint(image: &Path) -> String {
    match partition::list(image) {
        Ok(parts) if !parts.is_empty() => {
            let mut s =
                String::from("\nhint: this looks like a partitioned device. Try --part N:\n");
            for (i, p) in parts.iter().enumerate() {
                s.push_str(&format!(
                    "  {}: {} sectors @ LBA {} ({})\n",
                    i + 1,
                    p.num_sectors,
                    p.start_lba,
                    p.kind,
                ));
            }
            s
        }
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------------
// WinFsp adapter (feature = "mount", windows only)
// ---------------------------------------------------------------------------

#[cfg(all(windows, feature = "mount"))]
mod winfsp_adapter {
    //! Bridge between WinFsp's `FileSystemContext` and a read-write
    //! overlay layered atop `fs_xfs::Filesystem`.
    //!
    //! Reads consult the in-memory overlay first; on Miss they fall
    //! through to the read-only XFS underlay. Writes always land in
    //! the overlay — the underlay image is never touched. On dismount,
    //! the overlay is either discarded or serialised to a JSON sidecar,
    //! controlled by the `DismountPolicy` configured at mount time.
    //!
    //! Path conversions: WinFsp gives backslash-separated UTF-16 paths
    //! (`\foo\bar`); XFS's lookup_path wants slash-separated UTF-8
    //! (`/foo/bar`). Done in [`winpath_to_unix`].
    //!
    //! Time conversions: XFS stores 64-bit unix-epoch seconds + nsec;
    //! Windows FILETIME is 100-ns intervals since 1601-01-01. The
    //! constant offset between the two epochs is 11644473600 seconds.
    //!
    //! API references (winfsp-rs, GPL-3, vendored at ../winfsp-rs):
    //!   - `winfsp::filesystem::FileSystemContext` — the trait we impl
    //!   - `winfsp::filesystem::{FileInfo, OpenFileInfo, VolumeInfo,
    //!     DirInfo, DirMarker, FileSecurity, WideNameInfo}`
    //!   - `winfsp::host::{FileSystemHost, VolumeParams}`
    //! All implementations below are original; the structure mirrors
    //! `ext4-win-driver/src/mount.rs` but without verbatim copies. The
    //! overlay implementation is independent of overlayfs / unionfs /
    //! fuse-overlayfs (all GPL-licensed reference projects).
    //!
    //! License posture: this module is the only place that links against
    //! the GPL-3 winfsp-rs crate. The rest of xfs-win-driver and all
    //! of `rust-fs-xfs` (MIT) flow upward into the GPL-3 unit cleanly
    //! under the GPL-3's one-way compatibility rule.

    use anyhow::{anyhow, Context, Result};
    use std::collections::BTreeSet;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use widestring::U16CStr;
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{
        HLOCAL, LocalFree, STATUS_ACCESS_DENIED, STATUS_DIRECTORY_NOT_EMPTY, STATUS_END_OF_FILE,
        STATUS_INVALID_DEVICE_REQUEST, STATUS_IO_DEVICE_ERROR, STATUS_MEDIA_WRITE_PROTECTED,
        STATUS_NOT_A_DIRECTORY, STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_NOT_FOUND,
    };
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{GetSecurityDescriptorLength, PSECURITY_DESCRIPTOR};
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_REPARSE_POINT,
    };
    use windows::Win32::System::LibraryLoader::{
        LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use winfsp::filesystem::{
        DirInfo, DirMarker, FileInfo, FileSecurity, FileSystemContext, ModificationDescriptor,
        OpenFileInfo, VolumeInfo, WideNameInfo,
    };
    use winfsp::host::{FileSystemHost, FineGuard, VolumeParams};
    use winfsp::Result as FspResult;
    // FILE_FLAGS_AND_ATTRIBUTES from winfsp_sys is the bindgen u32
    // alias the FileSystemContext trait expects; the windows crate's
    // same-named newtype struct(u32) is signature-incompatible (see
    // E0053 trait-method-incompatible-type errors when the wrong one
    // is in scope on x64 / arm64 builds).
    use winfsp_sys::{FILE_ACCESS_RIGHTS, FILE_FLAGS_AND_ATTRIBUTES};

    use fs_xfs::inode::{FileType, Inode};
    use fs_xfs::Filesystem;

    use super::{Mount, OverlayEntry, OverlayError, OverlayLookup, WriteMode};
    use crate::open_files::{OpenFile, OpenFiles};

    /// IO_REPARSE_TAG_SYMLINK — Microsoft public symlink tag. We surface
    /// XFS symlinks as Windows reparse points so Explorer can render
    /// them (and follow them, with the right privilege). The literal is
    /// stable across NT versions; pulling it from `windows` would
    /// require an extra feature gate.
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

    // The Unix-to-FILETIME conversion lives in winfsp-fs-skeleton.
    // This module had the fourth copy of it in the family -- erofs and
    // ext4 had two more, at three different widths between them -- and
    // this one took `u64` seconds, which cannot even express XFS's
    // `Timestamp.sec`. The shared one takes `i64`, so an XFS timestamp
    // passes through unchanged and a date before 1970 survives.
    use winfsp_fs_skeleton::translate::unix_to_filetime;

    /// `\foo\bar` (UTF-16) → `/foo/bar` (UTF-8). Empty path becomes "/".
    fn winpath_to_unix(name: &U16CStr) -> Result<String> {
        let s = name.to_string().context("path is invalid UTF-16")?;
        if s.is_empty() {
            return Ok("/".into());
        }
        Ok(s.replace('\\', "/"))
    }

    /// Translate an XFS inode into a Windows file-attribute bitmap.
    /// `read_only` is parameterised because the volume is no longer
    /// unconditionally RO — the WinFsp adapter sets it true when the
    /// `--ro` flag is passed and false otherwise. DIRECTORY when
    /// applicable. REPARSE_POINT for symlinks so Explorer renders them
    /// as shortcuts.
    fn file_attributes(inode: &Inode, read_only: bool) -> u32 {
        let mut a = if read_only {
            FILE_ATTRIBUTE_READONLY.0
        } else {
            FILE_ATTRIBUTE_NORMAL.0
        };
        if inode.is_dir() {
            a |= FILE_ATTRIBUTE_DIRECTORY.0;
            // NORMAL is mutually exclusive with DIRECTORY in
            // the Windows attribute model — strip it.
            a &= !FILE_ATTRIBUTE_NORMAL.0;
        }
        if inode.is_symlink() {
            a |= FILE_ATTRIBUTE_REPARSE_POINT.0;
        }
        a
    }

    /// Populate `FileInfo` from an XFS `Inode`.
    fn populate_file_info(inode: &Inode, info: &mut FileInfo, read_only: bool) {
        info.file_attributes = file_attributes(inode, read_only);
        info.reparse_tag = if inode.is_symlink() {
            IO_REPARSE_TAG_SYMLINK
        } else {
            0
        };
        info.file_size = inode.size;
        // Round allocation up to 4 KiB. XFS doesn't track on-disk
        // allocation distinct from logical size for our purposes.
        info.allocation_size = super::allocation_size_for(inode.size);
        let ft = unix_to_filetime(inode.mtime.sec, inode.mtime.nsec);
        info.creation_time = ft;
        info.last_access_time = ft;
        info.last_write_time = ft;
        info.change_time = ft;
        info.index_number = inode.ino;
        info.hard_links = 0;
        info.ea_size = 0;
    }

    /// Populate `FileInfo` from an overlay entry. Used when the read
    /// callback sees a `Hit` and skips the underlay entirely. Mirrors
    /// `populate_file_info` for inode-backed entries but pulls size /
    /// mode / mtime from the overlay payload instead.
    fn populate_overlay_file_info(entry: &OverlayEntry, info: &mut FileInfo, read_only: bool) {
        let is_dir = entry.is_dir();
        let mut a = if read_only {
            FILE_ATTRIBUTE_READONLY.0
        } else {
            FILE_ATTRIBUTE_NORMAL.0
        };
        if is_dir {
            a |= FILE_ATTRIBUTE_DIRECTORY.0;
            a &= !FILE_ATTRIBUTE_NORMAL.0;
        }
        info.file_attributes = a;
        info.reparse_tag = 0;
        info.file_size = entry.content().map(|c| c.len() as u64).unwrap_or(0);
        info.allocation_size = super::allocation_size_for(info.file_size);
        // The overlay stamps entries with unsigned seconds; the shared
        // converter takes signed. Checked rather than cast: `u64::MAX
        // as i64` is -1, which would render as 1969.
        let ft = unix_to_filetime(i64::try_from(entry.mtime()).unwrap_or(i64::MAX), 0);
        info.creation_time = ft;
        info.last_access_time = ft;
        info.last_write_time = ft;
        info.change_time = ft;
        // Synthetic NIDs for overlay entries — pick something that
        // can't collide with a real XFS NID. We use the high bit set
        // and hash the path-id contribution at callsites if collision
        // matters; here we just zero it out (Explorer doesn't rely on
        // it for write-staged paths).
        info.index_number = 0;
        info.hard_links = 0;
        info.ea_size = 0;
    }

    /// Read a whole file, fetching the raw inode fork alongside it.
    ///
    /// XFS threads the raw bytes through `read_file` because an inode
    /// keeps its extents and inline data in that fork. `lookup_path`
    /// has already read and discarded them, so this is a second read --
    /// the cost a handle-style reader API would remove.
    fn read_whole(fs: &Filesystem, inode: &Inode) -> FspResult<Vec<u8>> {
        if inode.size > super::MAX_OVERLAY_FILE_BYTES {
            return Err(winfsp::FspError::from(
                windows::Win32::Foundation::NTSTATUS(super::ntstatus::DISK_FULL),
            ));
        }
        let (inode, raw) = fs.read_inode_raw(inode.ino).map_err(err_to_status)?;
        fs.read_file(&inode, &raw)
            .map_err(|e| err_to_status(e).into())
    }

    /// Map an overlay budget refusal to the NTSTATUS Windows expects.
    fn overlay_error_status(err: OverlayError) -> winfsp::FspError {
        let raw = match err {
            OverlayError::TooManyEntries => super::ntstatus::INSUFFICIENT_RESOURCES,
            OverlayError::FileTooLarge | OverlayError::TotalTooLarge => {
                super::ntstatus::DISK_FULL
            }
        };
        winfsp::FspError::from(windows::Win32::Foundation::NTSTATUS(raw))
    }

    /// Map an `fs_xfs::Error` to an NTSTATUS suitable for returning
    /// from a WinFsp callback. The mapping itself is
    /// [`super::ntstatus_for`], outside this module so it is tested on
    /// every host.
    fn err_to_status(err: fs_xfs::Error) -> windows::Win32::Foundation::NTSTATUS {
        windows::Win32::Foundation::NTSTATUS(super::ntstatus_for(&err))
    }

    // The raw values `ntstatus_for` returns are the `windows` crate's
    // constants, checked where both are in scope.
    const _: () = {
        use windows::Win32::Foundation::{STATUS_FILE_CORRUPT_ERROR, STATUS_IO_DEVICE_ERROR};
        assert!(STATUS_OBJECT_NAME_NOT_FOUND.0 == super::ntstatus::OBJECT_NAME_NOT_FOUND);
        assert!(STATUS_OBJECT_NAME_COLLISION.0 == super::ntstatus::OBJECT_NAME_COLLISION);
        assert!(STATUS_INVALID_DEVICE_REQUEST.0 == super::ntstatus::INVALID_DEVICE_REQUEST);
        assert!(STATUS_IO_DEVICE_ERROR.0 == super::ntstatus::IO_ERROR);
        assert!(STATUS_FILE_CORRUPT_ERROR.0 == super::ntstatus::FILE_CORRUPT_ERROR);
    };

    /// Look up a path in the wrapped XFS volume, mapping any failure
    /// to an NTSTATUS the WinFsp callback can return directly.
    fn lookup(fs: &Filesystem, unix_path: &str) -> FspResult<Inode> {
        fs.lookup_path(unix_path)
            .map_err(|e| err_to_status(e).into())
    }

    /// Per-open file handle state.
    ///
    /// `file` is where the open file is now, which a rename changes, and
    /// its inode: `None` when the path is overlay-only (no underlay
    /// counterpart) — e.g. a freshly Created file or CreatedDir. Read /
    /// write callbacks dispatch on its path against the overlay first; on
    /// Miss they consult the underlay via the cached inode.
    pub struct XfsFileContext {
        pub file: Arc<OpenFile<Inode>>,
        pub is_dir: bool,
        /// True if this open handle has been marked for delete via
        /// `set_delete`. The actual tombstone is staged in `cleanup`.
        pub pending_delete: Mutex<bool>,
    }

    /// Filesystem-wide state shared across all WinFsp callbacks.
    pub struct XfsContext {
        mount: Mount,
        open_files: OpenFiles<Inode>,
        label: String,
        total_size: u64,
    }

    impl XfsContext {
        pub fn new(mount: Mount) -> Result<Self> {
            let sb = mount.fs.superblock();
            let label = sb.fname.clone();
            let total_size = sb.dblocks * u64::from(sb.blocksize);
            Ok(Self {
                mount,
                open_files: OpenFiles::default(),
                label,
                total_size,
            })
        }

        fn fs(&self) -> &Filesystem {
            &self.mount.fs
        }

        fn is_read_only(&self) -> bool {
            self.mount.write_mode == WriteMode::ReadOnly
        }

        /// `true` if the volume must reject write callbacks. On a
        /// read-only mount we return `STATUS_MEDIA_WRITE_PROTECTED` —
        /// distinct from `INVALID_DEVICE_REQUEST` so apps that probe
        /// writability get a clearer error.
        fn ensure_writable(&self) -> FspResult<()> {
            if self.is_read_only() {
                Err(STATUS_MEDIA_WRITE_PROTECTED.into())
            } else {
                Ok(())
            }
        }

        /// Resolve a path's full content for the write callback. Looks
        /// up the overlay first; on Miss reads the underlay file in
        /// full. Returns `(content, mode)` or NotFound.
        ///
        /// Read-then-write race resolution: this is taken under the
        /// caller's effective lock (the WinFsp callback dispatches
        /// per-handle, and writes against the same path serialise
        /// inside the overlay's RwLock at insertion time). A racing
        /// reader could see the pre-write content; but the XFS
        /// underlay never changes, so any read consulting the
        /// underlay at the same time gets a consistent snapshot.
        fn read_full(&self, unix_path: &str) -> FspResult<(Vec<u8>, u16)> {
            match self.mount.overlay.lookup(unix_path) {
                OverlayLookup::Hit(OverlayEntry::Created { content, mode, .. })
                | OverlayLookup::Hit(OverlayEntry::Modified { content, mode, .. }) => {
                    Ok((content, mode))
                }
                OverlayLookup::Hit(OverlayEntry::CreatedDir { .. }) => {
                    Err(STATUS_INVALID_DEVICE_REQUEST.into())
                }
                // `lookup` translates a stored `Deleted` entry into the
                // top-level `Deleted` arm, so `Hit(Deleted)` shouldn't
                // arise in practice -- but the type system can't know
                // that, and treating it as "logically gone" matches
                // the contract anyway.
                OverlayLookup::Hit(OverlayEntry::Deleted) | OverlayLookup::Deleted => {
                    Err(STATUS_OBJECT_NAME_NOT_FOUND.into())
                }
                OverlayLookup::Miss => {
                    let inode = self
                        .fs()
                        .lookup_path(unix_path)
                        .map_err(|e| err_to_status(e))?;
                    if !inode.is_regular_file() {
                        return Err(STATUS_INVALID_DEVICE_REQUEST.into());
                    }
                    let buf = read_whole(self.fs(), &inode)?;
                    Ok((buf, inode.mode))
                }
            }
        }
    }

    impl FileSystemContext for XfsContext {
        type FileContext = XfsFileContext;

        fn get_security_by_name(
            &self,
            file_name: &U16CStr,
            security_descriptor: Option<&mut [c_void]>,
            _resolve_reparse: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
        ) -> FspResult<FileSecurity> {
            let unix_path = winpath_to_unix(file_name).map_err(|_| STATUS_OBJECT_NAME_NOT_FOUND)?;
            let read_only = self.is_read_only();
            // Overlay-first lookup. A `Deleted` tombstone hides any
            // underlay file even if get_security_by_name is the first
            // touchpoint after a delete.
            let (attrs, mode, acl, owner) = match self.mount.overlay.lookup(&unix_path) {
                OverlayLookup::Deleted => return Err(STATUS_OBJECT_NAME_NOT_FOUND.into()),
                OverlayLookup::Hit(entry) => {
                    let a = if entry.is_dir() {
                        let mut a = if read_only {
                            FILE_ATTRIBUTE_READONLY.0
                        } else {
                            FILE_ATTRIBUTE_NORMAL.0
                        };
                        a |= FILE_ATTRIBUTE_DIRECTORY.0;
                        a &= !FILE_ATTRIBUTE_NORMAL.0;
                        a
                    } else if read_only {
                        FILE_ATTRIBUTE_READONLY.0
                    } else {
                        FILE_ATTRIBUTE_NORMAL.0
                    };
                    (a, entry.mode(), None, None)
                }
                OverlayLookup::Miss => {
                    let inode = lookup(self.fs(), &unix_path)?;
                    let acl = self
                        .fs()
                        .read_inode_raw(inode.ino)
                        .ok()
                        .and_then(|(inode, raw)| {
                            self.fs()
                                .get_xattr(&inode, &raw, b"system.posix_acl_access")
                                .ok()
                                .flatten()
                        });
                    (
                        file_attributes(&inode, read_only),
                        inode.mode,
                        acl,
                        Some(super::PosixOwner {
                            uid: inode.uid,
                            gid: inode.gid,
                        }),
                    )
                }
            };
            let sddl = super::entry_security_sddl_with_mapping(
                mode,
                acl.as_deref(),
                owner,
                &self.mount.id_map,
            );
            let descriptor = entry_security_descriptor(&sddl);
            if let Some(buf) = security_descriptor {
                if buf.len() < descriptor.len() {
                    return Ok(FileSecurity {
                        reparse: false,
                        sz_security_descriptor: descriptor.len() as u64,
                        attributes: attrs,
                    });
                }
                let dst = unsafe {
                    std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len())
                };
                dst[..descriptor.len()].copy_from_slice(&descriptor);
            }
            Ok(FileSecurity {
                reparse: false,
                sz_security_descriptor: descriptor.len() as u64,
                attributes: attrs,
            })
        }

        fn open(
            &self,
            file_name: &U16CStr,
            _create_options: u32,
            _granted_access: FILE_ACCESS_RIGHTS,
            file_info: &mut OpenFileInfo,
        ) -> FspResult<Self::FileContext> {
            let unix_path = winpath_to_unix(file_name).map_err(|_| STATUS_OBJECT_NAME_NOT_FOUND)?;
            let read_only = self.is_read_only();
            match self.mount.overlay.lookup(&unix_path) {
                OverlayLookup::Deleted => Err(STATUS_OBJECT_NAME_NOT_FOUND.into()),
                OverlayLookup::Hit(entry) => {
                    let is_dir = entry.is_dir();
                    populate_overlay_file_info(&entry, file_info.as_mut(), read_only);
                    Ok(XfsFileContext {
                        file: self.open_files.open(unix_path, None),
                        is_dir,
                        pending_delete: Mutex::new(false),
                    })
                }
                OverlayLookup::Miss => {
                    let inode = lookup(self.fs(), &unix_path)?;
                    populate_file_info(&inode, file_info.as_mut(), read_only);
                    let is_dir = inode.is_dir();
                    Ok(XfsFileContext {
                        file: self.open_files.open(unix_path, Some(inode)),
                        is_dir,
                        pending_delete: Mutex::new(false),
                    })
                }
            }
        }

        fn close(&self, _context: Self::FileContext) {
            // Plain owned data — nothing to release.
        }

        fn get_file_info(
            &self,
            context: &Self::FileContext,
            file_info: &mut FileInfo,
        ) -> FspResult<()> {
            let read_only = self.is_read_only();
            // Overlay precedence — a write between open and stat must
            // surface the new size / mtime.
            match self.mount.overlay.lookup(&context.file.path()) {
                OverlayLookup::Hit(entry) => {
                    populate_overlay_file_info(&entry, file_info, read_only);
                    Ok(())
                }
                OverlayLookup::Deleted => Err(STATUS_OBJECT_NAME_NOT_FOUND.into()),
                OverlayLookup::Miss => {
                    let inode = context.file.underlay().ok_or_else(|| {
                        // Overlay-only handle whose entry vanished
                        // between `open` and `get_file_info`.
                        winfsp::FspError::from(STATUS_OBJECT_NAME_NOT_FOUND)
                    })?;
                    populate_file_info(&inode, file_info, read_only);
                    Ok(())
                }
            }
        }

        fn read(
            &self,
            context: &Self::FileContext,
            buffer: &mut [u8],
            offset: u64,
        ) -> FspResult<u32> {
            if context.is_dir {
                return Err(STATUS_INVALID_DEVICE_REQUEST.into());
            }
            // Overlay-first dispatch: a Hit means the user wrote /
            // created this file, the underlay is bypassed entirely.
            if let OverlayLookup::Hit(entry) = self.mount.overlay.lookup(&context.file.path()) {
                let content = match entry.content() {
                    Some(c) => c.to_vec(),
                    None => return Err(STATUS_INVALID_DEVICE_REQUEST.into()),
                };
                let size = content.len() as u64;
                if offset >= size {
                    return Err(STATUS_END_OF_FILE.into());
                }
                let remaining = (size - offset) as usize;
                let take = buffer.len().min(remaining);
                buffer[..take].copy_from_slice(&content[offset as usize..offset as usize + take]);
                return Ok(take as u32);
            }
            if let OverlayLookup::Deleted = self.mount.overlay.lookup(&context.file.path()) {
                return Err(STATUS_OBJECT_NAME_NOT_FOUND.into());
            }
            let inode = context
                .file
                .underlay()
                .ok_or_else(|| winfsp::FspError::from(STATUS_OBJECT_NAME_NOT_FOUND))?;
            if offset >= inode.size {
                return Err(STATUS_END_OF_FILE.into());
            }
            let remaining = inode.size - offset;
            let take = (buffer.len() as u64).min(remaining) as usize;
            // `read_at` is the ranged read, and it is what this callback
            // wants: WinFsp asks for a window, and this returns exactly
            // that window. `read_file` is a thin wrapper over the same
            // function with offset 0 -- reaching for it here would read
            // the WHOLE FILE on every callback, which is O(size) per
            // read and quadratic over a sequential scan.
            //
            // Holes and unwritten extents come back as zeros rather
            // than stale disk contents, and a short return means end of
            // file rather than an error.
            let (inode, raw) = self.fs().read_inode_raw(inode.ino).map_err(err_to_status)?;
            let n = self
                .fs()
                .read_at(&inode, &raw, offset, &mut buffer[..take])
                .map_err(err_to_status)?;
            Ok(n as u32)
        }

        fn read_directory(
            &self,
            context: &Self::FileContext,
            _pattern: Option<&U16CStr>,
            marker: DirMarker,
            buffer: &mut [u8],
        ) -> FspResult<u32> {
            if !context.is_dir {
                return Err(STATUS_NOT_A_DIRECTORY.into());
            }
            let read_only = self.is_read_only();

            // Build the merged listing: underlay entries first, with
            // overlay-tombstoned names filtered out, then overlay-only
            // Created / CreatedDir entries appended.
            //
            // We materialise into a sorted Vec<(name, FileInfo)> because
            // WinFsp's DirInfo buffer expects insertion in name order
            // for resume-after-marker correctness.

            // 1. Build the underlay child set.
            let underlay_inode = context.file.underlay();
            //
            // A directory the reader cannot list, or a child it cannot
            // read, fails the whole call: reporting an empty or a short
            // listing instead is the one answer a user cannot tell from
            // a correct one.
            let mut underlay_pairs: Vec<(String, Inode)> = match underlay_inode.as_ref() {
                Some(inode) => super::underlay_children(
                    self.fs(),
                    &self.mount.overlay,
                    inode,
                    &context.file.path(),
                )
                .map_err(err_to_status)?,
                None => Vec::new(),
            };

            // 2. Overlay-only entries under this dir.
            let mut overlay_pairs: Vec<(String, OverlayEntry)> = Vec::new();
            let mut underlay_names: BTreeSet<String> =
                underlay_pairs.iter().map(|(n, _)| n.clone()).collect();
            for (leaf, entry) in self.mount.overlay.iter_dir(&context.file.path()) {
                if entry.is_deleted() {
                    continue;
                }
                if underlay_names.contains(&leaf) {
                    // Overlay shadows underlay — replace the underlay
                    // pair with the overlay entry.
                    underlay_pairs.retain(|(n, _)| n != &leaf);
                    underlay_names.remove(&leaf);
                }
                overlay_pairs.push((leaf, entry));
            }

            // 3. Sort merged listing for deterministic resume.
            let mut all: Vec<MergedEntry> = Vec::new();
            for (name, inode) in underlay_pairs {
                all.push(MergedEntry::Underlay(name, inode));
            }
            for (name, entry) in overlay_pairs {
                all.push(MergedEntry::Overlay(name, entry));
            }
            all.sort_by(|a, b| a.name().cmp(b.name()));

            // 4. Resume after marker if set.
            let resume_after = marker.inner_as_cstr().map(|m| m.to_string_lossy());
            let mut started = resume_after.is_none();
            let mut cursor: u32 = 0;
            let mut dir_info: DirInfo<255> = DirInfo::new();

            for entry in &all {
                let name = entry.name();
                if !started {
                    if Some(name.to_string()) == resume_after.as_ref().map(|s| s.to_string()) {
                        started = true;
                    }
                    continue;
                }
                dir_info.reset();
                match entry {
                    MergedEntry::Underlay(_, inode) => {
                        populate_file_info(inode, dir_info.file_info_mut(), read_only)
                    }
                    MergedEntry::Overlay(_, ovl) => {
                        populate_overlay_file_info(ovl, dir_info.file_info_mut(), read_only)
                    }
                }
                if dir_info.set_name(name).is_err() {
                    continue;
                }
                if !dir_info.append_to_buffer(buffer, &mut cursor) {
                    break;
                }
            }
            DirInfo::<255>::finalize_buffer(buffer, &mut cursor);
            Ok(cursor)
        }

        fn get_volume_info(&self, out_volume_info: &mut VolumeInfo) -> FspResult<()> {
            out_volume_info.total_size = self.total_size;
            // On a writable mount we don't track real free-space; the
            // overlay can grow until the host runs out of RAM. Report
            // a generous synthetic budget so apps that gate on
            // available space don't refuse to write.
            out_volume_info.free_size = if self.is_read_only() {
                0
            } else {
                // Half of total_size, capped at 1 GiB. Synthetic — the
                // underlay is RO, so "free" is purely overlay headroom.
                self.total_size.min(1 << 30)
            };
            let label = if self.label.is_empty() {
                "xfs"
            } else {
                self.label.as_str()
            };
            out_volume_info.set_volume_label(label);
            Ok(())
        }

        // -----------------------------------------------------------------
        // Reparse-point / symlink support.
        //
        // We surface symlinks via FILE_ATTRIBUTE_REPARSE_POINT + the
        // IO_REPARSE_TAG_SYMLINK tag. Implementing the full
        // `get_reparse_point` callback would require synthesising the
        // REPARSE_DATA_BUFFER on the wire. Phase 0 keeps this simple
        // by resolving symlinks within the XFS layer when explicitly
        // asked (via `Filesystem::resolve_path`), and otherwise treats
        // them as opaque entries Explorer can show but not traverse
        // automatically. A future revision can wire `get_reparse_point`
        // through if symlink-traversal is needed.
        // -----------------------------------------------------------------

        fn get_security(
            &self,
            context: &Self::FileContext,
            security_descriptor: Option<&mut [c_void]>,
        ) -> FspResult<u64> {
            let unix_path = context.file.path();
            let (mode, acl, owner) = match self.mount.overlay.lookup(&unix_path) {
                OverlayLookup::Deleted => return Err(STATUS_OBJECT_NAME_NOT_FOUND.into()),
                OverlayLookup::Hit(entry) => (entry.mode(), None, None),
                OverlayLookup::Miss => {
                    let inode = lookup(self.fs(), &unix_path)?;
                    let acl = self
                        .fs()
                        .read_inode_raw(inode.ino)
                        .ok()
                        .and_then(|(inode, raw)| {
                            self.fs()
                                .get_xattr(&inode, &raw, b"system.posix_acl_access")
                                .ok()
                                .flatten()
                        });
                    (
                        inode.mode,
                        acl,
                        Some(super::PosixOwner {
                            uid: inode.uid,
                            gid: inode.gid,
                        }),
                    )
                }
            };
            let sddl = super::entry_security_sddl_with_mapping(
                mode,
                acl.as_deref(),
                owner,
                &self.mount.id_map,
            );
            let descriptor = entry_security_descriptor(&sddl);
            if let Some(buf) = security_descriptor {
                if buf.len() >= descriptor.len() {
                    let dst = unsafe {
                        std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len())
                    };
                    dst[..descriptor.len()].copy_from_slice(&descriptor);
                }
            }
            Ok(descriptor.len() as u64)
        }

        fn set_security(
            &self,
            _context: &Self::FileContext,
            _security_information: u32,
            _modification_descriptor: ModificationDescriptor,
        ) -> FspResult<()> {
            // The descriptor is fixed per volume; instead of pretending a
            // change was stored, report explicitly that it was not (#104).
            Err(winfsp::FspError::from(
                windows::Win32::Foundation::NTSTATUS(super::ntstatus::NOT_SUPPORTED),
            ))
        }

        // -----------------------------------------------------------------
        // Write callbacks: every mutation lands in the overlay.
        // -----------------------------------------------------------------

        fn create(
            &self,
            file_name: &U16CStr,
            _create_options: u32,
            _granted_access: FILE_ACCESS_RIGHTS,
            file_attributes: FILE_FLAGS_AND_ATTRIBUTES,
            _security_descriptor: Option<&[c_void]>,
            _allocation_size: u64,
            _extra_buffer: Option<&[u8]>,
            _extra_buffer_is_reparse_point: bool,
            file_info: &mut OpenFileInfo,
        ) -> FspResult<Self::FileContext> {
            self.ensure_writable()?;
            let unix_path = winpath_to_unix(file_name).map_err(|_| STATUS_OBJECT_NAME_NOT_FOUND)?;

            let is_dir = (file_attributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
            // The name-free decision and the staging live outside this
            // adapter, so `Mount::create_path` is tested off Windows.
            self.mount.create_path(&unix_path, is_dir).map_err(|e| {
                winfsp::FspError::from(windows::Win32::Foundation::NTSTATUS(e.ntstatus()))
            })?;
            let read_only = self.is_read_only();
            if is_dir {
                let entry = match self.mount.overlay.lookup(&unix_path) {
                    OverlayLookup::Hit(e) => e,
                    _ => return Err(STATUS_INVALID_DEVICE_REQUEST.into()),
                };
                populate_overlay_file_info(&entry, file_info.as_mut(), read_only);
                Ok(XfsFileContext {
                    file: self.open_files.open(unix_path, None),
                    is_dir: true,
                    pending_delete: Mutex::new(false),
                })
            } else {
                let entry = match self.mount.overlay.lookup(&unix_path) {
                    OverlayLookup::Hit(e) => e,
                    _ => return Err(STATUS_INVALID_DEVICE_REQUEST.into()),
                };
                populate_overlay_file_info(&entry, file_info.as_mut(), read_only);
                Ok(XfsFileContext {
                    file: self.open_files.open(unix_path, None),
                    is_dir: false,
                    pending_delete: Mutex::new(false),
                })
            }
        }

        fn write(
            &self,
            context: &Self::FileContext,
            buffer: &[u8],
            offset: u64,
            write_to_eof: bool,
            constrained_io: bool,
            file_info: &mut FileInfo,
        ) -> FspResult<u32> {
            self.ensure_writable()?;
            if context.is_dir {
                return Err(STATUS_INVALID_DEVICE_REQUEST.into());
            }
            // Read-modify-write serialised with every other mutation by
            // the mount's mutation lock (#104).
            let _guard = self
                .mount
                .mutation_lock
                .lock()
                .expect("mutation lock poisoned");
            let (mut content, mode) = self.read_full(&context.file.path())?;
            let effective_offset = if write_to_eof {
                content.len() as u64
            } else {
                offset
            };
            let end = effective_offset
                .checked_add(buffer.len() as u64)
                .ok_or_else(|| winfsp::FspError::from(STATUS_INVALID_DEVICE_REQUEST))?;
            if constrained_io {
                // constrained_io: don't extend beyond current EOF; clamp
                // the write length to the available tail.
                let cur_size = content.len() as u64;
                if effective_offset >= cur_size {
                    file_info.file_size = cur_size;
                    file_info.allocation_size = super::allocation_size_for(cur_size);
                    return Ok(0);
                }
                let take = ((cur_size - effective_offset) as usize).min(buffer.len());
                content[effective_offset as usize..effective_offset as usize + take]
                    .copy_from_slice(&buffer[..take]);
                self.mount
                    .overlay
                    .try_write_file(&context.file.path(), content, mode)
                    .map_err(overlay_error_status)?;
                if let OverlayLookup::Hit(entry) = self.mount.overlay.lookup(&context.file.path()) {
                    populate_overlay_file_info(&entry, file_info, self.is_read_only());
                }
                return Ok(take as u32);
            }
            // Unconstrained: extend the buffer if the write goes past EOF.
            self.mount
                .overlay
                .check_new_size(&context.file.path(), end)
                .map_err(overlay_error_status)?;
            if end > content.len() as u64 {
                content.resize(end as usize, 0);
            }
            content[effective_offset as usize..effective_offset as usize + buffer.len()]
                .copy_from_slice(buffer);
            self.mount
                .overlay
                .try_write_file(&context.file.path(), content, mode)
                .map_err(overlay_error_status)?;
            if let OverlayLookup::Hit(entry) = self.mount.overlay.lookup(&context.file.path()) {
                populate_overlay_file_info(&entry, file_info, self.is_read_only());
            }
            Ok(buffer.len() as u32)
        }

        fn set_file_size(
            &self,
            context: &Self::FileContext,
            new_size: u64,
            _set_allocation_size: bool,
            file_info: &mut FileInfo,
        ) -> FspResult<()> {
            self.ensure_writable()?;
            if context.is_dir {
                return Err(STATUS_INVALID_DEVICE_REQUEST.into());
            }
            let _guard = self
                .mount
                .mutation_lock
                .lock()
                .expect("mutation lock poisoned");
            let (mut content, mode) = self.read_full(&context.file.path())?;
            self.mount
                .overlay
                .check_new_size(&context.file.path(), new_size)
                .map_err(overlay_error_status)?;
            content.resize(new_size as usize, 0);
            self.mount
                .overlay
                .try_write_file(&context.file.path(), content, mode)
                .map_err(overlay_error_status)?;
            if let OverlayLookup::Hit(entry) = self.mount.overlay.lookup(&context.file.path()) {
                populate_overlay_file_info(&entry, file_info, self.is_read_only());
            }
            Ok(())
        }

        fn overwrite(
            &self,
            context: &Self::FileContext,
            _file_attributes: FILE_FLAGS_AND_ATTRIBUTES,
            _replace_file_attributes: bool,
            allocation_size: u64,
            _extra_buffer: Option<&[u8]>,
            file_info: &mut FileInfo,
        ) -> FspResult<()> {
            self.ensure_writable()?;
            if context.is_dir {
                return Err(STATUS_INVALID_DEVICE_REQUEST.into());
            }
            let allocated = self
                .mount
                .overwrite_path(&context.file.path(), allocation_size)
                .map_err(|msg| match msg {
                    "overlay full: too many entries" => overlay_error_status(
                        OverlayError::TooManyEntries,
                    ),
                    "overlay full: file too large" => {
                        overlay_error_status(OverlayError::FileTooLarge)
                    }
                    "overlay full: total size exceeded" => {
                        overlay_error_status(OverlayError::TotalTooLarge)
                    }
                    _ => winfsp::FspError::from(STATUS_INVALID_DEVICE_REQUEST),
                })?;
            if let OverlayLookup::Hit(entry) = self.mount.overlay.lookup(&context.file.path()) {
                populate_overlay_file_info(&entry, file_info, self.is_read_only());
                file_info.allocation_size = allocated;
            }
            Ok(())
        }

        fn rename(
            &self,
            _context: &Self::FileContext,
            file_name: &U16CStr,
            new_file_name: &U16CStr,
            replace_if_exists: bool,
        ) -> FspResult<()> {
            self.ensure_writable()?;
            let from = winpath_to_unix(file_name).map_err(|_| STATUS_OBJECT_NAME_NOT_FOUND)?;
            let to = winpath_to_unix(new_file_name).map_err(|_| STATUS_OBJECT_NAME_NOT_FOUND)?;

            // The promotion logic used to live here, which put the one
            // write operation that reads from the underlay out of reach
            // of every non-Windows test. It is `Mount::rename_path` now;
            // this maps its errors onto the statuses WinFsp expects.
            self.mount
                .rename_path(&from, &to, replace_if_exists)
                .map_err(|e| match e {
                    "rename: destination exists" => STATUS_OBJECT_NAME_COLLISION,
                    // What NTFS answers.
                    "rename: destination is a directory" => STATUS_ACCESS_DENIED,
                    // Same split `err_to_status` makes: a path problem
                    // reads as not-found, anything else as a device
                    // error. "underlay read error" lands in the second.
                    "rename: source not found" => STATUS_OBJECT_NAME_NOT_FOUND,
                    _ => STATUS_INVALID_DEVICE_REQUEST,
                })?;
            // This handle, and every other one the rename moved.
            self.open_files.renamed(&from, &to);
            Ok(())
        }

        fn set_delete(
            &self,
            context: &Self::FileContext,
            _file_name: &U16CStr,
            delete_file: bool,
        ) -> FspResult<()> {
            self.ensure_writable()?;
            if delete_file {
                self.mount
                    .check_delete(&context.file.path())
                    .map_err(|e| match e {
                        "delete: directory not empty" => STATUS_DIRECTORY_NOT_EMPTY,
                        "delete: not found" => STATUS_OBJECT_NAME_NOT_FOUND,
                        _ => STATUS_IO_DEVICE_ERROR,
                    })?;
            }
            *context.pending_delete.lock().unwrap() = delete_file;
            Ok(())
        }

        fn cleanup(&self, context: &Self::FileContext, _file_name: Option<&U16CStr>, _flags: u32) {
            if !self.is_read_only() && *context.pending_delete.lock().unwrap() {
                // Checked again: something may have been created in the
                // directory since `set_delete`. `cleanup` has no status to
                // answer with, so it is then left as it is.
                let _ = self.mount.delete_path(&context.file.path());
            }
        }

        fn flush(
            &self,
            _context: Option<&Self::FileContext>,
            _file_info: &mut FileInfo,
        ) -> FspResult<()> {
            // Overlay is in-memory; flush is a no-op. The Sidecar
            // dismount policy handles persistence at unmount time.
            Ok(())
        }

        fn set_basic_info(
            &self,
            _context: &Self::FileContext,
            _file_attributes: u32,
            _creation_time: u64,
            _last_access_time: u64,
            _last_write_time: u64,
            _last_change_time: u64,
            file_info: &mut FileInfo,
        ) -> FspResult<()> {
            // Accept-and-ignore; the overlay carries mtime per-entry but
            // we don't currently expose a way to set it externally.
            // Populate `file_info` with whatever we currently know so
            // the caller's stat snapshot stays consistent.
            let read_only = self.is_read_only();
            match self.mount.overlay.lookup(&_context.file.path()) {
                OverlayLookup::Hit(entry) => {
                    populate_overlay_file_info(&entry, file_info, read_only);
                }
                OverlayLookup::Miss => {
                    if let Some(inode) = _context.file.underlay() {
                        populate_file_info(&inode, file_info, read_only);
                    }
                }
                OverlayLookup::Deleted => return Err(STATUS_OBJECT_NAME_NOT_FOUND.into()),
            }
            Ok(())
        }
    }

    /// Helper enum for `read_directory`'s merge step. Holds either an
    /// underlay-resolved `Inode` (cheap clone) or an `OverlayEntry`
    /// (already cloned out of the overlay map).
    enum MergedEntry {
        Underlay(String, Inode),
        Overlay(String, OverlayEntry),
    }

    impl MergedEntry {
        fn name(&self) -> &str {
            match self {
                MergedEntry::Underlay(n, _) | MergedEntry::Overlay(n, _) => n.as_str(),
            }
        }
    }

    // The `Inode` returned from `read_inode` / `lookup_path` carries
    // file_type + nid + size etc. but no `Clone` derive on the
    // `FileType` enum is needed — `Inode` already derives `Clone`.
    fn _file_type_assertion(_: FileType) {}

    /// The security descriptor every entry on the mounted volume reports.
    ///
    /// Protected (no inherited ACEs): SYSTEM and Administrators get full
    /// control, Builtin Users get read and traverse/list. A mounted volume
    /// can therefore be browsed by every local user, but only an elevated
    /// caller can change it through the WinFsp write callbacks. Without
    /// this descriptor WinFsp supplies a default that is writable by every
    /// local user, including on the auto-mounted drives a SYSTEM service
    /// creates in a shared session.
    ///
    /// The users' read/traverse ACE is spelled with explicit file rights
    /// (`FRFX`), because Windows did not honor the generic `GRGX` spelling
    /// in the descriptor WinFsp passes to the I/O manager.
    pub const VOLUME_SECURITY_SDDL: &str =
        "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;BU)(A;;GRGX;;;BU)";

    /// The `winfsp-*.dll` that matches the binary's architecture.
    fn winfsp_dll_name() -> &'static str {
        if cfg!(target_arch = "x86_64") {
            "winfsp-x64.dll"
        } else if cfg!(target_arch = "x86") {
            "winfsp-x86.dll"
        } else if cfg!(target_arch = "aarch64") {
            "winfsp-a64.dll"
        } else {
            panic!("unsupported architecture")
        }
    }

    /// Read `InstallDir` from one WinFsp registry view.
    fn read_winfsp_install_dir(subkey: PCWSTR) -> Option<PathBuf> {
        let mut size = 0u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey,
                w!("InstallDir"),
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size as *mut u32),
            )
        };
        if status.is_err() || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey,
                w!("InstallDir"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size as *mut u32),
            )
        };
        if status.is_err() {
            return None;
        }
        let len = (size as usize / 2).saturating_sub(1);
        let dir = String::from_utf16(&buf[..len]).ok()?;
        (!dir.is_empty()).then(|| PathBuf::from(dir))
    }

    /// Load WinFsp from the directory its installer registered, by full
    /// path, before `winfsp_init` gets a chance to load a bare-name DLL.
    ///
    /// The mount helper is spawned as SYSTEM by WinFsp.Launcher. Bare-name
    /// `LoadLibraryW("winfsp-x64.dll")` searches the application directory,
    /// then the current directory, then PATH; preloading the registered
    /// full path makes the later delay-load resolve the already-loaded
    /// module instead of whatever a writable search directory holds.
    ///
    /// Any future entry point that initializes WinFsp must call this first;
    /// `tests/security_posture.rs` guards that invariant (#104).
    fn preload_winfsp() -> Result<()> {
        let install_dir = read_winfsp_install_dir(w!("SOFTWARE\\WOW6432Node\\WinFsp"))
            .or_else(|| read_winfsp_install_dir(w!("SOFTWARE\\WinFsp")))
            .ok_or_else(|| anyhow!("WinFsp is not installed: InstallDir not found in registry"))?;
        let dll = install_dir.join("bin").join(winfsp_dll_name());
        let wide = HSTRING::from(dll.as_os_str());
        unsafe {
            LoadLibraryExW(
                &wide,
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .map_err(|e| anyhow!("load WinFsp from {}: {e}", dll.display()))?;
        }
        Ok(())
    }

    /// Convert one per-entry SDDL string to its self-relative security
    /// descriptor bytes, cached by SDDL because there are only a handful
    /// of permission combinations.
    fn entry_security_descriptor(sddl: &str) -> Vec<u8> {
        static CACHE: std::sync::OnceLock<
            Mutex<std::collections::HashMap<String, Vec<u8>>>,
        > = std::sync::OnceLock::new();
        let mut cache = CACHE
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .expect("security descriptor cache poisoned");
        cache
            .entry(sddl.to_string())
            .or_insert_with(|| {
                let wide = HSTRING::from(sddl);
                let mut descriptor = PSECURITY_DESCRIPTOR::default();
                let mut size = 0u32;
                unsafe {
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        &wide,
                        SDDL_REVISION_1,
                        &mut descriptor,
                        Some(&mut size as *mut u32),
                    )
                    .expect("entry SDDL is a valid security descriptor");
                    let len = GetSecurityDescriptorLength(descriptor) as usize;
                    let bytes =
                        std::slice::from_raw_parts(descriptor.0.cast::<u8>(), len).to_vec();
                    let _ = LocalFree(Some(HLOCAL(descriptor.0)));
                    bytes
                }
            })
            .clone()
    }

    /// Mount the given XFS source on a Windows mount point.
    ///
    /// `mount_point` accepts a drive letter (`X:`) or a path to an
    /// empty directory. Blocks until the user presses Ctrl-C, then
    /// unmounts. Mirrors `ext4-win-driver`'s `run` entry point.
    ///
    /// The staged changes are the caller's to keep or drop once this
    /// returns: see `host_then_dismount`.
    pub fn run(mount: Mount, mount_point: &str) -> Result<()> {
        preload_winfsp()?;
        let _init = winfsp::winfsp_init().context("WinFsp not installed?")?;

        let read_only = mount.write_mode == WriteMode::ReadOnly;

        let ctx = XfsContext::new(mount)?;
        let block_size = ctx.fs().superblock().blocksize;
        let sector = block_size.min(4096) as u16;

        let mut params = VolumeParams::new();
        params
            .sector_size(sector)
            .sectors_per_allocation_unit(1)
            .max_component_length(255)
            .file_info_timeout(1000)
            .case_sensitive_search(true)
            .case_preserved_names(true)
            .unicode_on_disk(true)
            .filesystem_name("xfs")
            // The volume's own, so Windows never takes two volumes for one.
            .volume_serial_number(winfsp_fs_skeleton::translate::volume_serial(
                &ctx.fs().superblock().uuid,
            ));
        // `--ro` actually means read-only now: flip the volume flag so
        // the cache manager short-circuits writes at the kernel level
        // and Explorer renders the volume as RO. Writable is the default.
        if read_only {
            params.read_only_volume(true);
        }

        // Named rather than inferred: winfsp-rs 0.13.0 carries the
        // locking strategy as a type parameter, and two impls' methods
        // collide when it is left open -- E0034 at the mount() call.
        let mut host = FileSystemHost::<_, FineGuard>::new(params, ctx)
            .map_err(|e| anyhow!("FileSystemHost::new failed: {e}"))?;

        host.mount(mount_point)
            .map_err(|e| anyhow!("mount({mount_point}) failed: {e}"))?;
        host.start()
            .map_err(|e| anyhow!("FileSystemHost::start failed: {e}"))?;

        let banner = if read_only { "RO" } else { "RW (overlay)" };
        println!("xfs mounted at {mount_point} ({banner}). Ctrl-C to unmount.");
        // Block until Ctrl-C; WinFsp's host runs on its own threads.
        let (tx, rx) = std::sync::mpsc::channel();
        ctrlc::set_handler(move || {
            let _ = tx.send(());
        })
        .ok();
        let _ = rx.recv();

        host.stop();
        host.unmount();
        Ok(())
    }
}

#[cfg(all(windows, feature = "mount"))]
pub use winfsp_adapter::run as run_winfsp;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// NO UNIT TESTS IN THIS FILE, deliberately.
//
// It used to have four, built on a `build_simple_image()` inherited from
// erofs-win-driver that wrote an EROFS superblock -- so XFS read offset
// 0, found zeros, and every one of them failed. They were briefly gated
// behind a feature flag, which quietened the failure without making the
// tests true.
//
// Everything in this file needs a mounted filesystem, so the honest
// place for its coverage is `tests/`, against images a real `mkfs.xfs`
// produced (`scripts/build-fixtures.sh`). What the four covered is
// covered there:
//
//   mount_open_direct_smoke               -> mount_open_reads_a_real_filesystem
//   mount_open_part_zero_treated_as_direct-> a_partition_index_on_an_unpartitioned_image_is_refused
//   volume_info_math_matches_superblock   -> volume_totals_match_the_superblock
//   mount_open_partition_out_of_range     -> a_partition_index_on_an_unpartitioned_image_is_refused
//
// A unit test here would have to fake a filesystem, and a fake is what
// got this file into trouble in the first place.

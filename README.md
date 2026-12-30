# xfs-win-driver

## Overview

Windows-first userspace tooling for **XFS** volumes, built on the [rust-fs-xfs](https://github.com/antimatter-studios/rust-fs-xfs) library (crate `rust-fs-xfs`) and the [WinFsp](https://winfsp.dev/) FUSE-equivalent for Windows.

XFS is a journalling filesystem used mainly on Linux. This driver lets Windows users browse XFS disks and disk images as drive letters.

Scope:

1. **Auto-mount service** — plug an XFS-bearing SD card or USB stick into Windows and the `XfsWatcher` service mounts it on a free drive letter in the active console session. Detach and it unmounts cleanly.
2. **Right-click verb** — "Mount as xfs" on `.img` files in Explorer for offline disk images.
3. **CLI browser** — open an XFS image or raw device; list/read files without mounting. Cross-platform (macOS/Linux work too — handy for testing).
4. **Read-write overlay** — this driver never writes to the XFS volume. It presents a writable drive by staging every change in an in-memory overlay layer, then discards the changes or archives them to a JSON sidecar on dismount. See [Read/write semantics](#readwrite-semantics) below.
5. **Setup.exe** — bundles WinFsp via a Burn bootstrapper, so end users only run one installer.

The library lives in the [rust-fs-xfs](https://github.com/antimatter-studios/rust-fs-xfs) project (crate `rust-fs-xfs`), path-depended at `../rust-fs-xfs/`; this crate is the distribution unit.

The Windows-driver scaffolding (SCM service, disk-arrival watcher, WinFsp.Launcher integration, partition-table walker, raw-device I/O, installer + CI templates) lives in [winfsp-fs-skeleton](https://github.com/antimatter-studios/winfsp-fs-skeleton). xfs-win-driver is the **second consumer** of that skeleton (after `ext4-win-driver`). See [The skeleton split](#the-skeleton-split) below for the boundary.

## Status

Released as a pre-release: [v0.1.2](https://github.com/antimatter-studios/xfs-win-driver/releases/tag/v0.1.2).

- [x] CLI: `info`, `ls`, `cat`, `watch`, `service`, `mount`
- [x] MBR/GPT partition parsing (via the skeleton's `partition` module)
- [x] `--part N` mounts a partition slice via WinFsp's `FileSystemContext`
- [x] Win32 raw-device support (`\\.\X:`, `\\.\PhysicalDriveN`, `\\?\STORAGE#Disk#...`) with sector-aligned reads for 4Kn / advanced-format drives
- [x] **WinFsp read-only mount** — `FileSystemContext` impl over the `rust-fs-xfs` reader; see [What the driver can read](#what-the-driver-can-read)
- [x] **WinFsp read-write mount** via in-memory overlay layer — `create`/`write`/`set_file_size`/`overwrite`/`rename`/`set_delete` all wired; reads consult the overlay first then fall through to the XFS underlay
- [x] Two dismount policies: `--scratch-discard` (default) and `--scratch-sidecar PATH` (JSON dump of changes; needs the `overlay-sidecar` build feature)
- [x] **`XfsWatcher` SCM service** — subscribes to disk-class arrivals (`GUID_DEVINTERFACE_DISK`), walks the partition table, probes each partition for the XFS superblock magic (`XFSB`, at offset 0), and asks WinFsp.Launcher to spawn a per-partition mount in the active console session
- [x] **Right-click .img → Mount as xfs** verb registered under `HKCR\SystemFileAssociations\.img`
- [x] **MSI + Burn bundle** that auto-installs WinFsp if missing
- [x] **x64, x86 + arm64 Setup.exe** built per release tag by GH Actions (`.github/workflows/release.yml`)
- [x] 31 tests passing (8 backend + 14 overlay unit + 9 integration)

Shipped in v0.1.0:

- [x] First versioned release (`v0.1.0`, pre-release)
- [x] Runtime testing on Windows x64 with WinFsp installed — the release workflow installs the x64 installer silently on a Windows runner and runs the matrix against the installed driver; the manual real-device checklist remains in [`installer/RELEASE-CHECKLIST.md`](./installer/RELEASE-CHECKLIST.md)

Not yet shipped:

- [ ] winget submission (manifests staged at [`winget/`](./winget/); the first version is submitted by hand)

Out of scope (intentionally):

- **Mutating XFS volumes in place.** This driver opens every volume read-only and never writes to it. The "writable mount" is a UI fiction backed by an in-memory overlay; persistence options are documented below.
- **Code-signing certificate** — the per-year cost isn't justified for an unsponsored side project. Setup.exe will continue to trip SmartScreen on first download until that changes.

## Install (end users)

Once released, download `xfs-win-driver-<ver>-<arch>-Setup.exe` (`arch` is `x64`, `x86` or `arm64`) from [Releases](https://github.com/antimatter-studios/xfs-win-driver/releases), run it, accept the GPL-3 prompt. The installer:

- chains the WinFsp MSI if WinFsp isn't already installed,
- drops `xfs.exe` and `Mount-Xfs.ps1` into `C:\Program Files\xfs-win-driver\`,
- registers `XfsWatcher` as an automatic Windows service and starts it,
- registers the `xfs-mount` service-class with WinFsp.Launcher,
- registers the "Mount as xfs" right-click verb on `.img` files.

`Setup.exe /quiet` works for unattended installs. SCCM/Intune deploys should push the bare MSI separately, after pushing WinFsp.

## Usage

Plug in an XFS-bearing SD card or USB stick: nothing else needed. The service picks it up, finds the XFS partition(s), and mounts each on a free drive letter (E: upward).

CLI (works on any host — macOS/Linux for browsing; Windows for browsing + mounting):

```
xfs info  <image>                        # superblock fields: version, sizes, root inode, label
xfs ls    <image> [path]                 # directory listing (default: /)
xfs cat   <image> <path>                 # print file contents to stdout
```

Manual WinFsp mount (Windows + `mount` feature):

```
xfs mount <image> --drive X:                                   # read-write overlay (default)
xfs mount <image> --drive X: --ro                              # read-only (rejects writes)
xfs mount <whole-disk.img> --drive X: --part 1                 # mount partition 1
xfs mount <image> --drive X: --scratch-sidecar changes.json    # archive writes on dismount
xfs mount <image> --drive X: --uid-map 1000=S-1-5-21-...-1001  # map POSIX uid to Windows SID
xfs mount <image> --drive X: --gid-map 1000=S-1-5-21-...-1001  # map POSIX gid to Windows SID
xfs mount <image> --drive X: --wsl-sid-map                      # map unlisted ids to S-1-22-*
```

Then browse `X:` in Explorer, or `Get-ChildItem X:\`, etc. Ctrl-C to unmount.

Watch mode (Windows only; foreground variant of the service, useful for dev / debugging):

```
xfs watch                                  # foreground; logs each arrival
```

### Read/write semantics

**This driver never writes to the XFS volume.** XFS itself is a read-write filesystem; the limit is this driver's. It presents a writable volume to Windows by capturing every write in an **in-memory overlay layer**; reads consult the overlay first and fall through to the XFS underlay only on miss.

Two dismount policies decide what happens to the staged writes, and `--ro` refuses writes altogether:

| Flag | What it does | When to use |
|---|---|---|
| `--scratch-discard` (default) | Overlay is dropped. The image on disk is unchanged. | Read-only browsing of an image you don't want to modify |
| `--scratch-sidecar <PATH>` | Overlay state serialized to a JSON file at `<PATH>` on dismount. The released installers have it; a build without the [`overlay-sidecar` feature](#optional-sidecar-feature) refuses the option | Audit what was edited; replay later |
| `--ro` | Reject all writes at the WinFsp callback layer with `STATUS_MEDIA_WRITE_PROTECTED` | Force read-only even on the "default" R/W mount |

Every mounted entry reports a security descriptor derived from its XFS mode and access ACL: SYSTEM and Administrators get full control, and Builtin Users get only the read/traverse rights the mode's "other" bits (or the ACL's `other` entry) allow. An owner-only file (0600) or directory (0700) is therefore not readable by every local user.

By default no POSIX UID/GID is mapped to a Windows SID, so the descriptor is fail-closed: every local user is treated as POSIX "other", and files that rely on owner or group permissions alone are limited to SYSTEM and Administrators. Configure the mapping per mount to grant owner, owning-group, and named-user/named-group ACL entries to the corresponding Windows principals:

- `--uid-map UID=SID` and `--gid-map GID=SID` add explicit mappings (repeatable). The SID is a validated Windows SID string such as `S-1-5-21-...-1001`; `UID`/`GID` are decimal POSIX ids.
- `--wsl-sid-map` maps any id without an explicit entry to the WSL-style SIDs `S-1-22-1-<uid>` and `S-1-22-2-<gid>`. Explicit entries take precedence.

Owner, group, and named ACL permissions map read/write/execute to the Windows `FR`/`FW`/`FX` rights; an ACL mask limits named entries and the owning group. Builtin Users keep the same read/traverse-only behavior as the default. Windows performs the access check against the caller's token, so an explicit table should name the SID that token carries. An unmapped id is omitted from the descriptor (fail-closed, granting nothing beyond `other`, SYSTEM, and Administrators), and a malformed ACL still grants nothing beyond SYSTEM and Administrators. Invalid mapping specs are refused before the volume is opened. Writes through the WinFsp callbacks require an elevated caller; automatic mounts created by the SYSTEM service use the same per-entry descriptors (add the mapping flags to WinFsp.Launcher's command line if auto-mounts need them).

In a sidecar, a `CreatedDir` entry with `"opaque": true` took a deleted directory's place: the image's files below that path are gone, except where an entry of their own says otherwise. A sidecar from an older driver never has the field, so its absence there does not show that nothing was deleted.

**Caveat: the overlay is in-memory.** Large writes can OOM. There is no streaming-to-disk overflow path, and no option writes the changes into an XFS volume or a new image. Renaming a directory reads all of its files into memory too, and is refused if the directory holds something the overlay cannot, such as a symbolic link. Do not use a mounted volume for multi-GB writes, or for changes you need to keep as files.

The right-click verb invokes [`installer/Mount-Xfs.ps1`](./installer/Mount-Xfs.ps1) which takes a `-ReadOnly` switch. To force the verb itself read-only, edit `HKCR\SystemFileAssociations\.img\shell\MountAsXfs\command` to add `-ReadOnly` to the script invocation.

To force every auto-mount through `XfsWatcher` to be read-only, edit `HKLM\SOFTWARE\WOW6432Node\WinFsp\Services\xfs-mount\CommandLine` (32-bit registry view) and append ` --ro` to the default `mount "%2" --drive "%1" --part %3` template.

### What the driver can read

What `rust-fs-xfs` 0.12 reads from an XFS volume:

- On-disk versions v5 and v4; on v5, metadata checksums (CRC32C) and block identities are checked
- Inode versions 1, 2 and 3, including `bigtime` timestamps and 64-bit extent counts
- Files stored as inline extent lists or a block-map B+tree; holes and unwritten extents read as zeros
- Directories in short, block, leaf and node form
- Symbolic links, stored inline or in remote blocks
- Volumes made with `finobt`, `rmapbt`, `reflink`, `inobtcnt`, `ftype`, sparse inodes, a metadata UUID, parent pointers or exchange-range
- A volume with a dirty log: the log is replayed in memory, and the device is not written

The library also reads extended attributes and POSIX ACLs, but this driver does not expose them to Windows. A mounted symbolic link is shown as a link, and Windows cannot follow it.

What is refused, with an error:

- A volume whose log is on a separate device
- A volume marked as needing repair, or with an incompatible feature the library does not know, such as the metadata directory tree (`metadir`)
- The data of a file on a realtime device; the rest of that volume still reads

See the [rust-fs-xfs README](https://github.com/antimatter-studios/rust-fs-xfs/blob/main/README.md) for the full feature matrix. Its write support is not used here.

### Performance

The library caches 512 filesystem blocks per mount by default, which is 2 MiB at the usual 4 KiB block size. The cache is sized for metadata: it saves re-reading the same B+tree and directory blocks for every path.

## The skeleton split

The platform plumbing was extracted into [winfsp-fs-skeleton](https://github.com/antimatter-studios/winfsp-fs-skeleton) so the same scaffolding can host filesystem drivers (ext4, ntfs, ...) without copy-paste. The boundary:

| Lives in skeleton (reusable) | Lives here (XFS-specific) |
|---|---|
| `service::run<B>` — SCM dispatcher + WinFsp.Launcher | [`src/main.rs`](./src/main.rs) — `XfsBackend` impl (4 const + 1 fn), CLI dispatch |
| `watch::run<B>` — foreground variant | [`src/mount.rs`](./src/mount.rs) — WinFsp `FileSystemContext` impl, rust-fs-xfs callbacks |
| `partition` — MBR/GPT parsing | [`src/probe.rs`](./src/probe.rs) — `is_xfs` magic-byte predicate |
| `device` — `BlockSource` + sector-aligned `FileSource` | [`src/overlay.rs`](./src/overlay.rs) — in-memory R/W overlay layer |
| `probe` — drive-letter selection, `GUID_DEVINTERFACE_DISK`, `DEV_BROADCAST_DEVICEINTERFACE_W` parsing | |
| `templates/installer/` — WiX MSI + Burn shapes | [`installer/`](./installer/) — XFS-customised copies of the templates |
| `templates/release.yml` — GH Actions x64 + x86 + arm64 build matrix | [`.github/workflows/release.yml`](./.github/workflows/release.yml) |
| `templates/winget/` — manifest skeleton | [`winget/`](./winget/) |

The public seam is one trait + four constants:

```rust
use winfsp_fs_skeleton::FsBackend;

struct XfsBackend;
impl FsBackend for XfsBackend {
    const FS_NAME: &'static str = "xfs";
    const SERVICE_NAME: &'static str = "XfsWatcher";
    const LAUNCHER_SERVICE_CLASS: &'static str = "xfs-mount";
    const FILE_EXTENSION: &'static str = "img";
    fn detect(bytes: &[u8]) -> bool { probe::is_xfs(bytes) }
}
```

`Cmd::Watch` and `Cmd::Service` in [`src/main.rs`](./src/main.rs) just hand off:

```rust
Cmd::Watch   => winfsp_fs_skeleton::watch::run::<XfsBackend>(),
Cmd::Service => winfsp_fs_skeleton::service::run::<XfsBackend>(),
```

## Build

CLI only (any platform):

```
cargo build --release
```

WinFsp mount + auto-mount service (Windows only):

```
cargo build --release --features mount
```

The `mount` feature pulls in the `winfsp` / `winfsp-sys` / `windows` / `widestring` crates from the path-depended fork at `../winfsp-rs/`. On non-Windows targets the WinFsp adapter is `cfg`-gated to nothing, so the same source tree builds cleanly on macOS/Linux for unit testing the cross-platform overlay layer.

The release profile statically links the C runtime via [`.cargo/config.toml`](./.cargo/config.toml) so the binary has no `libunwind.dll` import — required for the SCM session-0 launch path where the LocalSystem PATH doesn't reach the LLVM-MinGW runtime dir. `panic = "abort"` is set in `Cargo.toml` for the same release profile.

### Optional sidecar feature

```
cargo build --release --features mount,overlay-sidecar
```

The `overlay-sidecar` feature pulls `serde` + `serde_json` and enables `--scratch-sidecar PATH` to serialize the overlay state on dismount. The released installers are built with it. It is off by default in a source build, to keep the binary small; without it, `--scratch-sidecar` is refused before anything is mounted.

### WinFsp build prerequisites

- **WinFsp 2.1+** installed on the build/run machine ([winfsp.dev](https://winfsp.dev/) → MSI, or `winget install WinFsp.WinFsp`).
- A forked [winfsp-rs](https://github.com/antimatter-studios/winfsp-rs) is path-depended at `../winfsp-rs/` on the `fix/guard-strategy-constant-type` branch (the upstream PR is pending). The fork also requires:
  - `LLVM` for `libclang.dll` (`winget install LLVM.LLVM`)
  - LLVM-MinGW (`winget install MartinStorsjo.LLVM-MinGW.UCRT`)
- `LIBCLANG_PATH=C:\Program Files\LLVM\bin` so bindgen can find `libclang.dll`.
- [winfsp-fs-skeleton](https://github.com/antimatter-studios/winfsp-fs-skeleton) is path-depended at `../winfsp-fs-skeleton/`; pure Rust, no extra toolchain requirements.

### Building the installer

After `cargo build --release --features mount` finishes:

```powershell
installer\build.ps1 -ExePath target\release\xfs.exe -Arch arm64
```

Produces `dist\xfs-win-driver-<ver>-arm64.msi` and `dist\xfs-win-driver-<ver>-arm64-Setup.exe`. The script PE-sniffs `-ExePath` to catch arch mismatches before WiX does. For 32-bit Windows use `-Arch x86` (built for `i686-pc-windows-gnullvm`).

`x86` installs under `Program Files (x86)`; `x64` and `arm64` install under `Program Files`.

## Testing

```
cargo test                                            # 31 tests on macOS/Linux/Windows
cargo test --features mount,overlay-sidecar           # adds dismount-sidecar test path
```

Tests run cross-platform — the WinFsp adapter is cfg-gated, so the overlay layer + read paths are exercised on macOS via cross-platform helpers (`Mount::read_path` / `write_path` / `set_size_path`) that mirror the WinFsp callback semantics.

For end-to-end runtime testing on a Windows host:

```
cargo test --features mount -- --ignored full_winfsp_mount_smoke
```

This requires WinFsp installed and runs only on Windows. (The `--ignored` test count above is currently 1.)

## Known limitations

- **This driver never writes to the XFS volume**. The "writable mount" is an in-memory overlay, and the only way to keep a record of the changes is `--scratch-sidecar`.
- **Overlay is in-memory**. Large writes (multi-GB) can OOM.
- **One device per mount**. A volume with an external log is refused, and files on a realtime device cannot be read.
- **Right-click verb caveat**: opening an `.img` containing multiple partitions via "Mount as xfs" mounts only the first detected XFS partition. Use the CLI with `--part N` for partition selection.
- **Windows runtime testing pending**: development happens on macOS where the cross-platform paths are exercised. The actual WinFsp-on-Windows mount path is compile-clean but hasn't been smoke-tested on a real Windows host yet. Contributors with a WinFsp-equipped Windows 11 box welcomed.

## License

GPL-3.0-or-later — inherited from the WinFsp Rust bindings link line. The CLI subcommands that don't link winfsp (`info`, `ls`, `cat`) work cross-platform and could be relicensed if split out, but the single-license declaration keeps the distribution unit simple. `watch` doesn't link winfsp either, but it works only on Windows.

The underlying [rust-fs-xfs](https://github.com/antimatter-studios/rust-fs-xfs) library (crate `rust-fs-xfs`) is **MIT** — one-way compatible (MIT flows cleanly into GPL-3 distributions). All transitive dependencies are permissive (MIT / Apache-2 / BSD / Zlib / 0BSD); no GPL/LGPL pulled in. A pre-distribution IP audit confirms the cleanroom posture.

`mkfs.xfs` is run as a separate program to build the test images (`scripts/build-fixtures.sh`) — never linked, never source-copied.

## Acknowledgements

XFS was created at Silicon Graphics; its Linux documentation is at [docs.kernel.org](https://docs.kernel.org/filesystems/xfs/index.html). WinFsp by [Bill Zissimopoulos](https://winfsp.dev/). Sister project [ext4-win-driver](https://github.com/antimatter-studios/ext4-win-driver) was the first consumer of the `winfsp-fs-skeleton` and inspired this driver's structure.

# Changelog

Notable changes to `xfs-win-driver`, newest first. Sections for releases before this
file existed were drawn from the commits between their tags; from here on each
release's section is written before it is tagged, and the GitHub release's
notes are that section (rust-fs-core's `release-notes`).

Changes not yet released are fragments in [`changelog.d/`](changelog.d/), one per
pull request; a release gathers them into a section here.

## [Unreleased]

## [0.1.2] — 2026-12-30

### Added

- **Windows x86 (i686) installers.** The release workflow builds an x86 leg
  for `i686-pc-windows-gnullvm`, resolving the newest LLVM-MinGW UCRT i686
  archive at run time; the installer accepts PE Machine `0x14C` and uses
  `ProgramFilesFolder`, and the installed matrix runs against the x86
  installer under `Program Files (x86)` (#90).
- Winget manifests and submission include the x86 Setup.exe, and the
  installed-driver verification scripts know `Program Files (x86)`.

- **Mounted entries map POSIX ownership to Windows SIDs when configured.**
  `--uid-map UID=SID` / `--gid-map GID=SID` and `--wsl-sid-map` add owner,
  group, and named-user/named-group ACL allow ACEs for mapped IDs while
  SYSTEM and Administrators keep full control. With no mapping configured
  the descriptor remains fail-closed, treating every local user as POSIX
  `other`; unmapped IDs grant nothing beyond that.

### Changed

- **The installer bundles the newest WinFsp release.** It is resolved when
  the installer is built, and its checksum and signature are verified (#56).

### Fixed

- the in-memory overlay enforces per-file, total-byte and entry-count limits and reports a clean disk-full or insufficient-resources error instead of allocating without bound
- overwrite truncates to zero and reports a bounded, saturating allocation hint instead of the always-zero hint
- file allocation sizes round up without overflowing near `u64::MAX`
- sidecar replacement preserves the destination DACL on Windows and uses unpredictable temporary filenames
- `get_security` returns the effective descriptor and `set_security` reports `STATUS_NOT_SUPPORTED` rather than false success
- overlay write, resize, overwrite and rename read-modify-write paths are serialised

- **The winget manifests carry the v0.1.1 installer hashes.** The arm64 and
  x64 SHA-256 digests match the published v0.1.1 `Setup.exe` assets instead of
  the v0.1.0 installers they replaced.

### Security

- **4Kn partitions mount with their own logical sector size.** Partition
  slice offsets and lengths use `Partition.sector_size` with checked
  arithmetic, rejecting overflow and partitions past the device end.
- **Mounted entries report per-entry security descriptors.** SYSTEM and
  Administrators keep full control, while Builtin Users receive only the
  read/traverse rights permitted by the XFS mode's other bits (or the
  access ACL's other entry), so owner-only files are not world-readable.
- **The WinFsp launcher command line quotes its substituted arguments.**
  Disk and drive arguments containing quotes or control characters are
  refused before the volume is opened.
- **Installer helpers invoke PowerShell by full path with `-NoProfile`,
  and an empty WinFsp SHA-256 fails the bundle build unless
  `-AllowUnverifiedWinFsp` is passed explicitly.**

## [0.1.1] — 2026-12-27

### Fixed

- **A handle that is open across a rename keeps working.** After a rename,
  every handle open on the file, or on anything below a renamed directory,
  still used the old path: reads and queries failed with "file not found", and
  a delete through the handle left the file at its new path (#74).

- **A rename no longer hides a file it cannot read.** Renaming onto a name
  whose file or directory could not be read, because the volume is damaged or
  the device failed, succeeded and hid what was there. It is now refused, and
  nothing changes (#77).

- **Creating a file no longer hides one it cannot read.** Creating a file or
  directory at a name whose lookup failed because the volume was damaged or
  the device refused a read staged the new entry over what the image had
  there. It is now refused with the lookup's status, and nothing is staged
  (#84).

- **A corrupt GPT no longer overflows the partition parser.** An entry array
  past the last addressable byte is an error naming its LBA, where a release
  build could accept a table elsewhere on the disk.
- **`xfs service` fails in a build without the `service` feature.** It printed
  a hint and exited 0 with nothing mounted.

- The winget manifests point at the published v0.1.0 installers, carrying their real SHA-256 hashes and release date instead of hashes for a release that never existed (#31).

### Security

- **The launcher control DACL, WinFsp load path and mounted-volume security
  descriptor are hardened.** Only SYSTEM and Administrators can start, stop or
  list `xfs-mount` launcher instances; the mount helper loads WinFsp from its
  registered `InstallDir` by full path before initialization; and entries on a
  mounted volume report a descriptor granting full control to SYSTEM and
  Administrators and read/traverse to Builtin Users.

## [0.1.0] — 2026-12-24

### Added

- Windows x64 and arm64 installers carry verifiable GitHub build provenance and are Authenticode-signed when the release signing secrets are configured.
- After the first winget submission, tagged releases can submit later versions from a synced winget fork.

- **The matrix reads a volume whose reverse-mapping tree is two levels deep.** `scripts/build-fixtures.sh` builds `xfs-rmap-deep.img` with rmapbt on and a file of 1024 one-block extents, refuses the image unless `xfs_db` reports a two-level rmap tree, and two scenarios read that file by hash, from the host and through the mount.

### Changed

- Tagged Windows installer releases are marked as pre-releases.

- **The winget manifest declares GPL-3.0-or-later**, the licence
  `Cargo.toml` and the README already state, instead of GPL-3.0 only.

- The XFS port, and what porting a win-driver actually costs.
- Real XFS filesystems, and the EROFS leftovers deleted ([#3](https://github.com/antimatter-studios/xfs-win-driver/pull/3)).
- The hooks live outside the working tree now ([#5](https://github.com/antimatter-studios/xfs-win-driver/pull/5)).
- The Windows matrix runs in CI, on the current harness, against images this repository builds ([#8](https://github.com/antimatter-studios/xfs-win-driver/pull/8)).
- A release is tested installed before it is published, and winget follows ([#9](https://github.com/antimatter-studios/xfs-win-driver/pull/9)).
- The release builds from the sibling checkouts CI uses ([#11](https://github.com/antimatter-studios/xfs-win-driver/pull/11)).
- The driver builds on rust-fs-xfs 0.12 and rust-fs-core 0.3 ([#12](https://github.com/antimatter-studios/xfs-win-driver/pull/12)).
- Wip.
- **The driver builds on rust-fs-xfs 0.12.1 and rust-fs-core 0.3.7.** Both pins are current again, and the floor of executed matrix scenarios rises from 11 to 13.

### Fixed

- **A `--scratch-sidecar` path that becomes a link to the image during the
  mount no longer costs the image.** The dismount wrote through the link. It
  now writes a new file and renames it into place, so a link is replaced, and
  a save that fails leaves an earlier sidecar whole. The sidecar's directory
  must allow new files (#53).

- **A `--scratch-sidecar` whose directory becomes a link to the image's
  directory during the mount no longer costs the image.** With the image's file
  name, the path then named the image itself, and the dismount replaced it. The
  dismount now compares the file it is about to replace with the image by
  identity, leaves the image alone, and reports that the changes were not saved
  (#59).

- **The files of a deleted directory stay gone.** After a directory of the
  image was deleted, its files could still be opened by path, and creating the
  directory again brought them all back. A `--scratch-sidecar` now records it:
  the entry of a directory that took a deleted one's place has
  `"opaque": true`. Older sidecars still parse, and every other entry is
  written as before (#69).

- **A renamed directory keeps its files.** Renaming a directory in the mount
  reported success and left the new directory empty. Its files and
  subdirectories now move with it, those of the image and those created or
  changed in the mount. A directory that holds something the mount cannot
  move, such as a symbolic link, is not renamed, and neither is one moved into
  itself (#70).

- **A directory that is not empty is not deleted.** Asking Windows to remove
  one, as `rmdir` without `/s` does, succeeded and took everything in it out
  of the mount. It now fails with "The directory is not empty". What counts
  is what the mount shows, so a directory whose files were all deleted first
  can still be deleted (#72).

- **A rename no longer replaces a directory.** Renaming a file or a directory
  onto an existing directory, with permission to replace it, succeeded and
  dropped everything in that directory. It is now refused with "access
  denied", as NTFS refuses it, and nothing changes (#75).

- **`xfs --help` says the driver mounts volumes.** It said the driver would
  "(eventually)" mount them, and `xfs info --help` promised a root NID, which
  is an EROFS field; it prints the root inode (#65).

- **A mounted volume has its own serial number.** It is the first eight digits
  of the XFS UUID, as `vol X:` prints it. The mount gave none, so Windows had
  nothing to tell two mounted volumes apart by.

- **`mount` fails in a build that has no WinFsp mount.** Without the `mount`
  feature, or off Windows, it printed a message and exited 0 with nothing
  mounted. It now returns an error naming what the build lacks (#40).

- **The installer has its own UpgradeCodes.** The bundle and the MSI carried
  erofs-win-driver's, so Windows took the two drivers for one product and
  installing one could remove the other (#36).

- **The released driver writes the `--scratch-sidecar` file.** It was built
  without the feature, so the option was accepted and the changes were lost at
  dismount. A build without the feature now refuses the option before anything
  is mounted (#44).

- **A `--scratch-sidecar` that is the mounted image is refused.** The dismount
  replaced the image with the sidecar's JSON. The path is now compared with the
  disk by file identity before anything is mounted, so another spelling or a
  link to the image is refused too, and so is any raw device (#50).

- **A `--scratch-sidecar` that cannot be written fails `xfs mount`.** A path
  that cannot be written is refused before anything is mounted, and a write
  that fails at dismount makes the command exit non-zero. It printed a warning
  and exited 0, with the changes lost (#47).

- **Explorer no longer lists a directory for ever.** winfsp-rs 0.13.2 stops
  `set_name` writing a NUL into directory entries, which kept WinFSP from
  finding where a listing had got to.

- The winget manifests link to `github.com/antimatter-studios/xfs-win-driver`, where the installers and issues are, instead of an owner that answers 404.

- **The WinFsp install fails its own step when nothing was installed (#20).**
  `choco install winfsp` exits 0 when the Chocolatey feed cannot serve the
  package, and the job then failed much later in `winfsp-sys`'s build script.
  `scripts/install-winfsp.ps1` retries a feed error and refuses to finish unless
  WinFsp's headers are on disk; every workflow installs WinFsp through it.

- **A transient HTTP 5xx from the chore release download no longer fails a CI job.** Every chore download in the workflows retries up to five times on any error.
- **A directory the reader cannot list is an I/O error, never an empty folder.** A directory whose contents, or one of whose children, could not be read was shown to Windows as empty or short; the listing now fails with `STATUS_IO_DEVICE_ERROR`, or `STATUS_FILE_CORRUPT_ERROR` for corrupt metadata.
- Make the XFS port build, and gate what it cannot yet test ([#1](https://github.com/antimatter-studios/xfs-win-driver/pull/1)).
- Use the ranged read, which exists ([#2](https://github.com/antimatter-studios/xfs-win-driver/pull/2)).


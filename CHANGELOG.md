# Changelog

Notable changes to `xfs-win-driver`, newest first. Sections for releases before this
file existed were drawn from the commits between their tags; from here on each
release's section is written before it is tagged, and the GitHub release's
notes are that section (rust-fs-core's `release-notes`).

Changes not yet released are fragments in [`changelog.d/`](changelog.d/), one per
pull request; a release gathers them into a section here.

## [Unreleased]

## [0.1.0] — 2026-12-18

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


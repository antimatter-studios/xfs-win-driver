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

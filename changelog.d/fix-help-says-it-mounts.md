### Fixed

- **`xfs --help` says the driver mounts volumes.** It said the driver would
  "(eventually)" mount them, and `xfs info --help` promised a root NID, which
  is an EROFS field; it prints the root inode (#65).

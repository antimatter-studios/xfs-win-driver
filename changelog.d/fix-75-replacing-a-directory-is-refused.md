### Fixed

- **A rename no longer replaces a directory.** Renaming a file or a directory
  onto an existing directory, with permission to replace it, succeeded and
  dropped everything in that directory. It is now refused with "access
  denied", as NTFS refuses it, and nothing changes (#75).

### Fixed

- **A directory that is not empty is not deleted.** Asking Windows to remove
  one, as `rmdir` without `/s` does, succeeded and took everything in it out
  of the mount. It now fails with "The directory is not empty". What counts
  is what the mount shows, so a directory whose files were all deleted first
  can still be deleted (#72).

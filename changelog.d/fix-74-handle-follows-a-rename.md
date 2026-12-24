### Fixed

- **A handle that is open across a rename keeps working.** After a rename,
  every handle open on the file, or on anything below a renamed directory,
  still used the old path: reads and queries failed with "file not found", and
  a delete through the handle left the file at its new path (#74).

### Fixed

- **The files of a deleted directory stay gone.** After a directory of the
  image was deleted, its files could still be opened by path, and creating the
  directory again brought them all back. A `--scratch-sidecar` now records it:
  the entry of a directory that took a deleted one's place has
  `"opaque": true`. Older sidecars still parse, and every other entry is
  written as before (#69).

### Fixed

- **A renamed directory keeps its files.** Renaming a directory in the mount
  reported success and left the new directory empty. Its files and
  subdirectories now move with it, those of the image and those created or
  changed in the mount. A directory that holds something the mount cannot
  move, such as a symbolic link, is not renamed, and neither is one moved into
  itself (#70).

### Fixed

- **A rename no longer hides a file it cannot read.** Renaming onto a name
  whose file or directory could not be read, because the volume is damaged or
  the device failed, succeeded and hid what was there. It is now refused, and
  nothing changes (#77).

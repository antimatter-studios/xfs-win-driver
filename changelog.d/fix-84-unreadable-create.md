### Fixed

- **Creating a file no longer hides one it cannot read.** Creating a file or
  directory at a name whose lookup failed because the volume was damaged or
  the device refused a read staged the new entry over what the image had
  there. It is now refused with the lookup's status, and nothing is staged
  (#84).

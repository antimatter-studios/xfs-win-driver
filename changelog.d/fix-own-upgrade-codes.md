### Fixed

- **The installer has its own UpgradeCodes.** The bundle and the MSI carried
  erofs-win-driver's, so Windows took the two drivers for one product and
  installing one could remove the other (#36).

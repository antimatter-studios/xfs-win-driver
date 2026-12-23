### Fixed

- **The released driver writes the `--scratch-sidecar` file.** It was built
  without the feature, so the option was accepted and the changes were lost at
  dismount. A build without the feature now refuses the option before anything
  is mounted (#44).

### Fixed

- **A `--scratch-sidecar` that cannot be written fails `xfs mount`.** A path
  that cannot be written is refused before anything is mounted, and a write
  that fails at dismount makes the command exit non-zero. It printed a warning
  and exited 0, with the changes lost (#47).

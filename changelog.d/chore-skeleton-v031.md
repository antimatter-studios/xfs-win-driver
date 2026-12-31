### Changed

- **The winfsp-fs-skeleton pin is v0.3.1.** The driver builds on the
  skeleton's 32-bit Windows watcher and service compile fix (#47), and keeps
  v0.3.0's md array and LVM detection, error-returning `watch`/`service` on a
  target that cannot run them, and hardened installer from the pin it replaces.

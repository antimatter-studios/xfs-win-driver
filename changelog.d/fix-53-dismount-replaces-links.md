### Fixed

- **A `--scratch-sidecar` path that becomes a link to the image during the
  mount no longer costs the image.** The dismount wrote through the link. It
  now writes a new file and renames it into place, so a link is replaced, and
  a save that fails leaves an earlier sidecar whole. The sidecar's directory
  must allow new files (#53).

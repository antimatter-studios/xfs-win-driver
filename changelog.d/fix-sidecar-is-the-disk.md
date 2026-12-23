### Fixed

- **A `--scratch-sidecar` that is the mounted image is refused.** The dismount
  replaced the image with the sidecar's JSON. The path is now compared with the
  disk by file identity before anything is mounted, so another spelling or a
  link to the image is refused too, and so is any raw device (#50).

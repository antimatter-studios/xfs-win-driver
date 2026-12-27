### Security

- **The launcher control DACL, WinFsp load path and mounted-volume security
  descriptor are hardened.** Only SYSTEM and Administrators can start, stop or
  list `xfs-mount` launcher instances; the mount helper loads WinFsp from its
  registered `InstallDir` by full path before initialization; and entries on a
  mounted volume report a descriptor granting full control to SYSTEM and
  Administrators and read/traverse to Builtin Users.

### Added

- **Mounted entries map POSIX ownership to Windows SIDs when configured.**
  `--uid-map UID=SID` / `--gid-map GID=SID` and `--wsl-sid-map` add owner,
  group, and named-user/named-group ACL allow ACEs for mapped IDs while
  SYSTEM and Administrators keep full control. With no mapping configured
  the descriptor remains fail-closed, treating every local user as POSIX
  `other`; unmapped IDs grant nothing beyond that.

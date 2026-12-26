### Added

- **Windows x86 (i686) installers.** The release workflow builds an x86 leg
  for `i686-pc-windows-gnullvm`, resolving the newest LLVM-MinGW UCRT i686
  archive at run time; the installer accepts PE Machine `0x14C` and uses
  `ProgramFilesFolder`, and the installed matrix runs against the x86
  installer under `Program Files (x86)` (#90).
- Winget manifests and submission include the x86 Setup.exe, and the
  installed-driver verification scripts know `Program Files (x86)`.

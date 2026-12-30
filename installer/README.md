# xfs-win-driver installer

WiX 7 source for the xfs-win-driver Windows installer. Two artefacts:

> **Upstream:** these wxs files are an xfs-customised copy of the
> templates shipped in
> [winfsp-fs-skeleton/templates/installer/](https://github.com/antimatter-studios/winfsp-fs-skeleton/tree/main/templates/installer).
> Future filesystem drivers (qcow2 / ntfs / ...) start from the same
> templates with their own product name + GUIDs substituted in. If
> you fix a structural bug here, propagate it back to the skeleton's
> templates so other consumers benefit.

| File                                          | Audience                | What it does                                              |
|-----------------------------------------------|-------------------------|-----------------------------------------------------------|
| `xfs-win-driver-<ver>-<arch>-Setup.exe`      | **end users (default)** | Burn bootstrapper: installs WinFsp first, then the MSI.   |
| `xfs-win-driver-<ver>-<arch>.msi`            | IT admins (SCCM/Intune) | Plain MSI; assumes WinFsp is already deployed separately. |

`<arch>` is `x64`, `x86` or `arm64` — must match the `xfs.exe` you embed.
`x86` installs under `Program Files (x86)` (`ProgramFilesFolder`); `x64`
and `arm64` install under `Program Files` (`ProgramFiles64Folder`).

Both ship `xfs.exe`, `Mount-Xfs.ps1`, an Explorer right-click "Mount as
xfs" verb on `.img` files, and Start Menu shortcuts.

## Prerequisites

1. **Rust** + the `mount` feature build chain (see top-level `README.md`).
2. **WiX 4+ toolset:**
   ```powershell
   dotnet tool install --global wix
   wix extension add WixToolset.Util.wixext
   wix extension add WixToolset.BootstrapperApplications.wixext   # bundle UI (WiX 7+; was WixToolset.Bal.wixext in WiX 4)
   ```
   Or via winget: `winget install WiXToolset.WiX`.
3. **The WinFsp MSI** — `bash scripts/fetch-winfsp-msi.sh` puts the newest
   release in `installer\redist\` (see below). It needs `gh`, logged in.

## Build

From the repo root:

```powershell
# 1. Build the binary with WinFsp support.
cargo build --release --features mount

# 2a. x64 host: build x64 MSI + Setup.exe (default).
installer\build.ps1 -ExePath target\release\xfs.exe

# 2b. arm64 host: build arm64 MSI + Setup.exe.
installer\build.ps1 -ExePath target\release\xfs.exe -Arch arm64

# 2c. 32-bit Windows (i686): build x86 MSI + Setup.exe.
installer\build.ps1 -ExePath target\release\xfs.exe -Arch x86
```

Outputs in `dist\`:

- `xfs-win-driver-<ver>-<arch>-Setup.exe` — ship this.
- `xfs-win-driver-<ver>-<arch>.msi`        — admin channel only.

`build.ps1` parameters:

| Param         | Default                                                      |
|---------------|--------------------------------------------------------------|
| `-ExePath`    | *(required)* — path to the release `xfs.exe`                |
| `-Version`    | parsed from `Cargo.toml`                                     |
| `-OutputDir`  | `<repo>\dist`                                                |
| `-MsiOnly`    | switch — skip the bundle stage                               |
| `-Arch`       | `x64` (default), `x86` or `arm64` — must match `xfs.exe`    |

`-Arch` must match the embedded `xfs.exe`'s Rust target:

| `-Arch` | Rust target                          | PE Machine |
|---------|--------------------------------------|------------|
| `x64`   | `x86_64-pc-windows-gnullvm`          | `0x8664`   |
| `x86`   | `i686-pc-windows-gnullvm`            | `0x14C`    |
| `arm64` | `aarch64-pc-windows-gnullvm`         | `0xAA64`   |

The script PE-sniffs `$ExePath` at startup and rejects a binary whose
`IMAGE_FILE_HEADER.Machine` disagrees with `-Arch`, before WiX builds.

## The bundled WinFsp

```sh
bash scripts/fetch-winfsp-msi.sh
```

No WinFsp version is written in this repository. The script asks GitHub for
the newest full release, checks the MSI against the SHA256 published for it,
and writes the version and checksum to `installer/redist/winfsp.record`.
[`build.ps1`](build.ps1) checks the MSI against that record again, and that
Windows accepts its signature as Navimatics', before bundling it. With GitHub
down, the script uses the last MSI it verified and warns which version it is.

The version feeds `Bundle.wxs`'s `DetectCondition` so end users already
running a newer WinFsp don't get downgraded.

## What the MSI does

- Installs `xfs.exe`, `Mount-Xfs.ps1`, and `LICENSE.txt` into
  `%ProgramFiles%\xfs-win-driver\`.
- Appends the install dir to the **system** `PATH`.
- Registers the `xfs-mount` WinFsp.Launcher service class with a DACL that
  allows only SYSTEM and Administrators to start, stop or list its mounts.
- Adds Explorer right-click "Mount as xfs" on `.img` files (via
  `HKCR\SystemFileAssociations\.img\shell\MountAsXfs` — non-destructive;
  the built-in Disk Management "Mount" verb keeps working for VHD/ISO).
- Adds two Start Menu shortcuts under "xfs-win-driver":
  - **Mount xfs image...** — file picker → `xfs mount`.
  - **xfs watch service** — runs `xfs watch` in a console.
- Cleans up everything on uninstall.

## What the bundle does

`Setup.exe` runs the WinFsp MSI first (skipped if a WinFsp ≥
`$WinFspVersion` is already installed — detected via
`HKLM\SOFTWARE\WOW6432Node\WinFsp\Version`), then chains the
xfs-win-driver MSI. WinFsp is left in place on uninstall
(`Permanent="yes"`) because other apps (sshfs-win, rclone, …) may rely
on it.

## Uninstall

Standard "Apps & features" / Add-Remove-Programs entry, or:

```powershell
# Bundle install, with the Setup.exe it was installed from:
.\xfs-win-driver-<ver>-<arch>-Setup.exe /uninstall

# MSI-only install:
msiexec /x dist\xfs-win-driver-<ver>.msi
```

## Troubleshooting

### `wix extension list -g` reports `WixToolset.Bal.wixext 7.0.0 (damaged)`

The Bal extension was renamed in WiX 7 to `WixToolset.BootstrapperApplications.wixext`.
The old `WixToolset.Bal.wixext` package on NuGet is now an empty shim
that always reports `(damaged)`. The fix is to install the **new** name
instead:

```powershell
wix extension remove -g WixToolset.Bal.wixext            # may error; ignore
Remove-Item -Recurse -Force "$env:USERPROFILE\.wix\extensions\WixToolset.Bal.wixext" -ErrorAction SilentlyContinue
wix extension add -g WixToolset.BootstrapperApplications.wixext
wix extension list -g                                     # should show "WixToolset.BootstrapperApplications.wixext 7.0.0" with no "(damaged)"
```

`build.ps1` already passes `-ext WixToolset.BootstrapperApplications.wixext`
to the bundle stage, so once the extension is installed under the new
name the build picks it up automatically.

The `bal:` xmlns + element names in `Bundle.wxs` are unchanged — the
schema namespace URL is the same; only the NuGet package + DLL name
moved.

### Generic `(damaged)` on any extension

If a different WiX extension goes corrupt, the standard repair is:

```powershell
wix extension remove -g <name>
Remove-Item -Recurse -Force "$env:USERPROFILE\.wix\extensions\<name>"
wix extension add -g <name>
```

If global re-add still produces `(damaged)`, do a per-project install
from inside `installer\`:

```powershell
Push-Location installer
wix extension add <name>      # no -g — drops a .wix folder next to the WXS sources
Pop-Location
```

`build.ps1` already runs `wix build` from `installer\` (`Push-Location
$scriptDir`), so a per-project extension is picked up without code
changes.

### `build.ps1` complains about a string literal / `'` mismatch

PowerShell 5.1 reads `.ps1` files as Windows-1252 unless they have a
UTF-8 BOM. The script contains em-dashes in comments, which mojibake
without the BOM and turn into broken string literals. Save the file as
UTF-8 with BOM (or use PowerShell 7+, which defaults to UTF-8).

## Notes

- The `UpgradeCode` GUIDs in `Product.wxs` and `Bundle.wxs` are **stable**
  across versions — do not regenerate them.
- The MSI is per-arch (`-Arch x64`, `-Arch x86` or `-Arch arm64`). Build
  each arch separately if you need to ship more than one — they install
  side-by-side via the arch suffix in the artefact name. x86 goes under
  `Program Files (x86)`; x64 and arm64 go under `Program Files`.
- `Mount-Xfs.ps1` is also usable stand-alone — copy it next to a dev
  `xfs.exe` and run it.

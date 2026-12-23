# scripts/vm/win-replace-directory-via-mount.ps1 -- the matrix's replacing
# rename onto a directory (#75).
#
# Mounts the volume writable, renames -From onto the directory -To with
# MOVEFILE_REPLACE_EXISTING, and unmounts. The rename has to be refused, with
# everything at both paths as it was: same names, same bytes.
#
# Two things keep a refusal from meaning less than it says:
#
#   NTFS     the same rename is made first in a temporary directory on this
#            machine's own disk, so what is asked of the mount is what
#            Windows' own file system does. Both error codes are printed.
#   control  the same call then replaces the file -ControlTo with the file
#            -ControlFrom, and has to work. On a mount that refuses every
#            rename, a read-only one for example, it fails.
#
# This repository's op rather than the harness's: the harness's win-rename.ps1
# uses Move-Item, which moves a source INTO a directory instead of asking to
# replace it. The mount lifecycle is still the harness's Invoke-WithMount,
# from -HarnessRoot.

param(
    [Parameter(Mandatory=$true)] [string]$HarnessRoot,
    [Parameter(Mandatory=$true)] [string]$BinaryCmd,
    [Parameter(Mandatory=$true)] [string]$ReadyLine,
    [Parameter(Mandatory=$true)] [string]$Drive,
    [Parameter(Mandatory=$true)] [string]$From,
    [Parameter(Mandatory=$true)] [string]$To,
    [Parameter(Mandatory=$true)] [string]$ControlFrom,
    [Parameter(Mandatory=$true)] [string]$ControlTo
)

. (Join-Path $HarnessRoot 'scripts\vm\_lib.ps1')

Add-Type -Namespace XfsMatrix -Name Native -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
private static extern bool MoveFileExW(string from, string to, uint flags);

// 0 when the rename worked, and otherwise the Win32 error. The error is read
// here because PowerShell can make calls of its own before a script could.
public static int Replace(string from, string to) {
    const uint MOVEFILE_REPLACE_EXISTING = 1;
    return MoveFileExW(from, to, MOVEFILE_REPLACE_EXISTING)
        ? 0 : Marshal.GetLastWin32Error();
}
'@

# What is at a path, as text to compare: one line for each file or directory,
# with a hash of each file's bytes.
function Get-Contents {
    param([string]$Root)
    if (Test-Path -LiteralPath $Root -PathType Leaf) {
        return "file $((Get-FileHash -LiteralPath $Root -Algorithm SHA256).Hash)"
    }
    if (-not (Test-Path -LiteralPath $Root -PathType Container)) { return 'nothing' }
    $lines = @('directory')
    foreach ($item in (Get-ChildItem -LiteralPath $Root -Recurse -Force | Sort-Object FullName)) {
        $below = $item.FullName.Substring($Root.Length)
        if ($item.PSIsContainer) {
            $lines += "$below directory"
        } else {
            $lines += "$below file $((Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash)"
        }
    }
    return ($lines -join "`n")
}

function Get-Summary {
    param([string]$Contents)
    $lines = @($Contents -split "`n")
    if ($lines[0] -eq 'directory') { return "a directory with $($lines.Count - 1) entries below it" }
    return $lines[0]
}

$op = {
    param($DriveLetter)
    $source = Resolve-MountedPath -DriveLetter $DriveLetter -Path $From
    $target = Resolve-MountedPath -DriveLetter $DriveLetter -Path $To

    $sourceBefore = Get-Contents $source
    $targetBefore = Get-Contents $target
    if ($sourceBefore -eq 'nothing') { throw "$source is not on the mount" }
    if ($targetBefore -notmatch '(?m) file [0-9A-F]{64}$') {
        throw "$target is not a directory that holds a file: $(Get-Summary $targetBefore)"
    }

    # The same rename on NTFS.
    $scratch = Join-Path $env:TEMP "xfs-replace-$([Guid]::NewGuid())"
    New-Item -ItemType Directory -Path "$scratch\target" -Force | Out-Null
    try {
        [IO.File]::WriteAllText("$scratch\target\kept.txt", 'kept')
        if (Test-Path -LiteralPath $source -PathType Container) {
            New-Item -ItemType Directory -Path "$scratch\source" | Out-Null
            [IO.File]::WriteAllText("$scratch\source\moved.txt", 'moved')
        } else {
            [IO.File]::WriteAllText("$scratch\source", 'moved')
        }
        $ntfs = [XfsMatrix.Native]::Replace("$scratch\source", "$scratch\target")
        if ($ntfs -eq 0) { throw 'NTFS replaced a directory that holds a file: this test expects the wrong thing' }
    } finally {
        Remove-Item -LiteralPath $scratch -Recurse -Force
    }

    $code = [XfsMatrix.Native]::Replace($source, $target)
    $sourceAfter = Get-Contents $source
    $targetAfter = Get-Contents $target
    $seen = "$source -> ${target}: error $code (NTFS: $ntfs)"
    $seen += "; the source was $(Get-Summary $sourceBefore), and is $(Get-Summary $sourceAfter)"
    $seen += "; the destination was $(Get-Summary $targetBefore), and is $(Get-Summary $targetAfter)"
    Write-Output $seen
    if ($code -eq 0) { throw "the rename replaced a directory that holds files: $seen" }
    if ($sourceAfter -cne $sourceBefore) { throw "the refused rename changed its source: $seen" }
    if ($targetAfter -cne $targetBefore) { throw "the refused rename changed its destination: $seen" }

    # The control.
    $source = Resolve-MountedPath -DriveLetter $DriveLetter -Path $ControlFrom
    $target = Resolve-MountedPath -DriveLetter $DriveLetter -Path $ControlTo
    $expected = Get-Contents $source
    if ($expected -notlike 'file *') { throw "$source is not a file on the mount" }
    if ((Get-Contents $target) -notlike 'file *') { throw "$target is not a file on the mount" }
    $code = [XfsMatrix.Native]::Replace($source, $target)
    if ($code -ne 0) { throw "control: replacing the file $target with $source failed with error $code" }
    if ((Get-Contents $target) -cne $expected) { throw "control: $target does not hold what $source held" }
    Write-Output "control: $source replaced the file $target"
}.GetNewClosure()
Invoke-WithMount -BinaryCmd $BinaryCmd -ReadyLine $ReadyLine -Drive $Drive -ScriptBlock $op

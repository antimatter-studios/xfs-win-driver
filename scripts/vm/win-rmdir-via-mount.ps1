# scripts/vm/win-rmdir-via-mount.ps1 -- the matrix's rmdir of a directory
# that is not empty (#72).
#
# Mounts the volume writable, runs cmd's `rmdir`, without /s, on -Path, which
# holds files, and unmounts. It has to be refused, in the words NTFS refuses
# it in, with everything in the directory as it was: same names, same bytes.
#
# Two things keep a refusal from meaning less than it says:
#
#   NTFS     the same is done first in a temporary directory on this
#            machine's own disk, so what is asked of the mount is what
#            Windows' own file system does. Both answers are printed.
#   control  in the same mount, and before the refusal, the files in
#            -ControlPath are deleted and `rmdir` then has to remove it. On a
#            mount that refuses every deletion, a read-only one for example,
#            it fails.
#
# `rmdir` prints Windows' message for the error it got, and that is compared
# rather than its exit status, which cmd does not document. The message is
# compared with NTFS's, not spelled here, so the language does not matter.
#
# This repository's op rather than the harness's: the harness's win-rmdir.ps1
# removes recursively. The mount lifecycle is still the harness's
# Invoke-WithMount, from -HarnessRoot.

param(
    [Parameter(Mandatory=$true)] [string]$HarnessRoot,
    [Parameter(Mandatory=$true)] [string]$BinaryCmd,
    [Parameter(Mandatory=$true)] [string]$ReadyLine,
    [Parameter(Mandatory=$true)] [string]$Drive,
    [Parameter(Mandatory=$true)] [string]$Path,
    [Parameter(Mandatory=$true)] [string]$ControlPath
)

. (Join-Path $HarnessRoot 'scripts\vm\_lib.ps1')

# Runs `rmdir` on a directory and returns what it printed, on one line.
function Invoke-Rmdir {
    param([string]$Directory)
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = 'cmd.exe'
    $start.Arguments = "/d /s /c `"rmdir `"$Directory`" 2>&1`""
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $process = [System.Diagnostics.Process]::Start($start)
    $printed = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    return ($printed -replace '\s+', ' ').Trim()
}

# What is at a path, as text to compare: one line for each file or directory,
# with a hash of each file's bytes.
function Get-Contents {
    param([string]$Root)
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

# Deletes the files in a directory, then runs `rmdir` on it. Throws unless
# both worked.
function Remove-Emptied {
    param([string]$Directory, [string]$Who)
    $files = @(Get-ChildItem -LiteralPath $Directory -Force)
    if ($files.Count -eq 0) { throw "${Who}: $Directory holds nothing to delete first" }
    foreach ($file in $files) { Remove-Item -LiteralPath $file.FullName -Force }
    $printed = Invoke-Rmdir $Directory
    if (Test-Path -LiteralPath $Directory) {
        throw "${Who}: rmdir did not remove the emptied directory ${Directory}: '$printed'"
    }
    Write-Output "${Who}: rmdir removed $Directory once its $($files.Count) file(s) were deleted"
}

$op = {
    param($DriveLetter)

    # The same on NTFS.
    $scratch = Join-Path $env:TEMP "xfs-rmdir-$([Guid]::NewGuid())"
    New-Item -ItemType Directory -Path "$scratch\full" -Force | Out-Null
    try {
        [IO.File]::WriteAllText("$scratch\full\kept.txt", 'kept')
        $before = Get-Contents "$scratch\full"
        $ntfs = Invoke-Rmdir "$scratch\full"
        if ((Get-Contents "$scratch\full") -cne $before) {
            throw 'NTFS: rmdir changed a directory that holds a file: this test expects the wrong thing'
        }
        if (-not $ntfs) { throw 'NTFS: rmdir left a directory that holds a file, and printed nothing' }
        Remove-Emptied "$scratch\full" 'NTFS'
    } finally {
        Remove-Item -LiteralPath $scratch -Recurse -Force
    }

    # The control.
    Remove-Emptied (Resolve-MountedPath -DriveLetter $DriveLetter -Path $ControlPath) 'control'

    $target = Resolve-MountedPath -DriveLetter $DriveLetter -Path $Path
    $before = Get-Contents $target
    if ($before -notmatch '(?m) file [0-9A-F]{64}$') {
        throw "$target is not a directory that holds a file: $(Get-Summary $before)"
    }
    $printed = Invoke-Rmdir $target
    $after = Get-Contents $target
    $seen = "rmdir ${target}: '$printed' (NTFS: '$ntfs')"
    $seen += "; it was $(Get-Summary $before), and is $(Get-Summary $after)"
    Write-Output $seen
    if ($after -eq 'nothing') { throw "rmdir removed a directory that is not empty: $seen" }
    if ($after -cne $before) { throw "the refused rmdir changed the directory: $seen" }
    if ($printed -cne $ntfs) { throw "rmdir was refused, but not as NTFS refuses it: $seen" }
}.GetNewClosure()
Invoke-WithMount -BinaryCmd $BinaryCmd -ReadyLine $ReadyLine -Drive $Drive -ScriptBlock $op

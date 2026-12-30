#requires -Version 5.1
<#
.SYNOPSIS
  Add, remove or check one driver with winfsp-fs-skeleton's side-by-side script.

.DESCRIPTION
  The skeleton's side-by-side script looks for the driver's executable under
  $env:ProgramFiles. An x86 xfs installs under Program Files (x86), while the
  erofs installer the matrix uses beside it is x64 and installs under Program
  Files. This wrapper points ProgramFiles at the root the named driver
  actually installs into, so the check tests the right file.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)] [ValidateSet('Add', 'Remove', 'Check')] [string]$Action,
    [string]$Setup = '',
    [Parameter(Mandatory = $true)] [string]$Driver,
    [string]$Arch = 'x64'
)
$ErrorActionPreference = 'Stop'
$check = Join-Path $PSScriptRoot '..\..\winfsp-fs-skeleton\scripts\side-by-side.ps1'
$saved = $env:ProgramFiles
if ($Arch -eq 'x86' -and $Driver -eq 'xfs-win-driver') {
    $env:ProgramFiles = ${env:ProgramFiles(x86)}
}
try {
    if ($Setup) {
        & $check -Action $Action -Setup $Setup -StillWorks $Driver
    } else {
        & $check -Action $Action -StillWorks $Driver
    }
} finally {
    $env:ProgramFiles = $saved
}

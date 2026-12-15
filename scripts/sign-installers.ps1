# Authenticode-sign release files using a base64-encoded PFX and its password.
param(
    [Parameter(Mandatory = $true)]
    [string[]]$Path
)

$ErrorActionPreference = 'Stop'

if (-not $env:SIGNING_CERTIFICATE_BASE64 -or -not $env:SIGNING_CERTIFICATE_PASSWORD) {
    Write-Host "::notice::Signing secrets are incomplete or absent. Set SIGNING_CERTIFICATE_BASE64 and SIGNING_CERTIFICATE_PASSWORD to Authenticode-sign the installers. This build is unsigned."
    exit 0
}

$files = foreach ($pattern in $Path) {
    $matchedFiles = Get-ChildItem -Path $pattern -File
    if (-not $matchedFiles) { throw "No files to sign match '$pattern'" }
    $matchedFiles
}

$signtool = Get-ChildItem (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin\*\x64\signtool.exe') |
    Sort-Object FullName -Descending |
    Select-Object -First 1
if (-not $signtool) { throw 'signtool.exe was not found in the Windows SDK' }

$pfx = Join-Path $env:RUNNER_TEMP ('codesign-' + [guid]::NewGuid() + '.pfx')
try {
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:SIGNING_CERTIFICATE_BASE64))
    foreach ($file in $files) {
        & $signtool.FullName sign /fd sha256 /td sha256 /tr 'http://timestamp.digicert.com' `
            /f $pfx /p $env:SIGNING_CERTIFICATE_PASSWORD $file.FullName
        if ($LASTEXITCODE -ne 0) { throw "signtool failed for $($file.FullName)" }

        $signature = Get-AuthenticodeSignature -LiteralPath $file.FullName
        if ($signature.Status -ne 'Valid') {
            throw "$($file.Name) is not Authenticode-signed ($($signature.Status))"
        }
        Write-Host "$($file.Name): $($signature.Status)"
    }
} finally {
    if (Test-Path -LiteralPath $pfx) { Remove-Item -LiteralPath $pfx -Force }
}

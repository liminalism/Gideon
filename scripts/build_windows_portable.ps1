# Stages and zips a Portable Windows build of Gideon.
#
# A portable build carries a `.portable` marker beside the executables, so
# Gideon keeps its databases in `data\` and its managed originals in
# `gideon-files\` right next to the program: nothing is written to AppData or
# the Registry. It runs from a USB drive or a plain office folder with no
# administrator rights and no installation step.
#
# Usage:
#   .\scripts\build_windows_portable.ps1
#   .\scripts\build_windows_portable.ps1 -Version 0.3.5 -OutputDirectory D:\dist
#   .\scripts\build_windows_portable.ps1 -SkipBuild   # reuse target\release

[CmdletBinding()]
param(
    # Defaults to the [package] version in the workspace Cargo.toml.
    [string]$Version = '',
    # Defaults to <workspace>\dist.
    [string]$OutputDirectory = '',
    # Reuse already-built binaries in target\release instead of running cargo.
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$workspaceRoot = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $workspaceRoot 'Cargo.toml'

function Get-WorkspaceVersion {
    param([string]$Path)
    $inPackage = $false
    foreach ($line in Get-Content -LiteralPath $Path) {
        $trimmed = $line.Trim()
        if ($trimmed.StartsWith('[')) {
            $inPackage = ($trimmed -eq '[package]')
            continue
        }
        if ($inPackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not find the [package] version in $Path"
}

if (-not $Version) {
    $Version = Get-WorkspaceVersion -Path $cargoToml
}
$Version = $Version.Trim().TrimStart('v')

if (-not $OutputDirectory) {
    $OutputDirectory = Join-Path $workspaceRoot 'dist'
}
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$OutputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path

# The programs a portable copy needs. `gideon-desktop` is the windowed app;
# the rest are the CLI and the intake adapters it launches.
$binaries = @(
    'gideon-desktop',
    'gideon',
    'evidence-document',
    'evidence-audio',
    'evidence-video'
)

if (-not $SkipBuild) {
    Write-Host "Building Gideon $Version (release)..."
    Push-Location $workspaceRoot
    try {
        & cargo build --release `
            -p gideon -p evidence-document -p evidence-audio -p evidence-video `
            --bin gideon-desktop --bin gideon `
            --bin evidence-document --bin evidence-audio --bin evidence-video
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }
    finally {
        Pop-Location
    }
}

$releaseDir = Join-Path $workspaceRoot 'target\release'
foreach ($name in $binaries) {
    $exe = Join-Path $releaseDir "$name.exe"
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "Missing $exe. Build it first (drop -SkipBuild) or check the target directory."
    }
}

$portableName = "gideon-$Version-windows-portable"
$stageDir = Join-Path $OutputDirectory $portableName
$zipPath = Join-Path $OutputDirectory "$portableName.zip"

Write-Host "Staging $portableName..."
if (Test-Path -LiteralPath $stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null

foreach ($name in $binaries) {
    Copy-Item -LiteralPath (Join-Path $releaseDir "$name.exe") -Destination (Join-Path $stageDir "$name.exe") -Force
}

# The marker that switches Gideon into portable mode: databases in `data\` and
# managed originals in `gideon-files\`, both beside these executables.
Set-Content -LiteralPath (Join-Path $stageDir '.portable') -Value '' -NoNewline -Encoding ASCII

$license = Join-Path $workspaceRoot 'LICENSE'
if (-not (Test-Path -LiteralPath $license -PathType Leaf)) {
    throw "Missing LICENSE at $license"
}
Copy-Item -LiteralPath $license -Destination (Join-Path $stageDir 'LICENSE') -Force

$quickStart = Join-Path $workspaceRoot 'docs\quick-start.md'
$privacy = Join-Path $workspaceRoot 'docs\privacy-and-storage.md'
foreach ($doc in @($quickStart, $privacy)) {
    if (-not (Test-Path -LiteralPath $doc -PathType Leaf)) {
        throw "Missing documentation file: $doc"
    }
}
Copy-Item -LiteralPath $quickStart -Destination (Join-Path $stageDir 'QUICK-START.md') -Force
Copy-Item -LiteralPath $privacy -Destination (Join-Path $stageDir 'PRIVACY-AND-STORAGE.md') -Force

Get-ChildItem -LiteralPath $workspaceRoot -Filter 'THIRD_PARTY_NOTICES*' -File -ErrorAction SilentlyContinue |
    ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $stageDir -Force }

$readme = @'
Gideon - Portable Windows Edition
=================================

Gideon is local case and evidence management for public defenders. This
portable copy needs no installation and no administrator rights.

HOW TO RUN
----------
1. Unzip this folder anywhere you can write: a USB drive, a desktop folder, or
   an office network share you have access to.
2. Double-click gideon-desktop.exe.

That is it. The first launch creates:

  data\          Case databases (evidence.sqlite and office.sqlite).
  gideon-files\  A managed copy of the discovery files you import.

Both folders sit right beside the executables, so nothing is written to
AppData, Program Files, or the Windows Registry. Moving or backing up the whole
folder moves your cases with it. Copy the folder while Gideon is closed.

WHY WINDOWS MAY WARN
-------------------
These programs are not code-signed with a commercial certificate, so Windows
SmartScreen may show "Windows protected your PC" the first time you run them.
Choose "More info" and then "Run anyway". The publisher name is not a sign
that something is wrong: an unsigned local-first tool simply has no paid
certificate attached. If your office requires a signed build, your
administrator can check the SHA-256 hashes in SHA256SUMS.txt and whitelist it.

KEEPING YOUR DATA SAFE
---------------------
Gideon does not encrypt its databases itself yet. Use a password-protected
Windows account and full-disk encryption (BitLocker) on any computer that holds
case data, and keep the USB drive physically secure. See
PRIVACY-AND-STORAGE.md for the full details.

NO NETWORK NEEDED
-----------------
Gideon runs fully offline: no account, no telemetry, no crash uploads. OCR and
search run on this computer. Optional model packs, if your build includes
them, are downloaded once by the installer edition, not by this portable copy.

LICENSE
-------
Gideon is licensed under the GNU Affero General Public License v3.0 or later.
See LICENSE. Third-party notices accompany this folder when present.
'@
Set-Content -LiteralPath (Join-Path $stageDir 'README-PORTABLE.txt') -Value $readme -Encoding UTF8

# Per-file checksums, kept inside the portable folder and therefore in the zip.
$sums = foreach ($name in $binaries) {
    $hash = (Get-FileHash -LiteralPath (Join-Path $stageDir "$name.exe") -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $name.exe"
}
Set-Content -LiteralPath (Join-Path $stageDir 'SHA256SUMS.txt') -Value $sums -Encoding ASCII

Write-Host "Compressing $portableName.zip..."
if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}
Compress-Archive -Path $stageDir -DestinationPath $zipPath -CompressionLevel Optimal

$zipHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
"$zipHash  $portableName.zip" | Set-Content -LiteralPath "$zipPath.sha256" -Encoding ASCII

Write-Host "Portable build ready: $zipPath"
Write-Host "SHA-256: $zipHash"

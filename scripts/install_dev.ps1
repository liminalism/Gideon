<#
.SYNOPSIS
Builds and installs a complete, self-contained developer copy of Gideon into a
dedicated dev folder, completely isolated from the end-user Windows install.

.DESCRIPTION
Stages binaries (compiled with `--features gui-liminal,dev`), adapters, broker,
FFmpeg/FFprobe, and all bundled model packs into `<DevDir>\app\`, writes the
`.gideon-dev` marker at `<DevDir>\.gideon-dev`, initializes isolated databases
in `<DevDir>\data\` (preserving existing dev data across rebuilds unless
`-CleanData` is passed), and records verified GPU OCR status in `<DevDir>\data\`
for NVIDIA builds.

Nothing is written to `%LOCALAPPDATA%\Programs\Gideon`, `%LOCALAPPDATA%\Gideon`,
the Start Menu, the Desktop, or the Windows Uninstall registry. Double-clicking
`<DevDir>\app\bin\gideon-desktop.exe` (or `<DevDir>\run-gideon-dev.cmd`)
automatically uses `<DevDir>\data\` and the isolated `evidence-trt-dev` broker
endpoint, and tags the window title `Gideon [DEV]`.

.EXAMPLE
# Full NVIDIA dev install into <repo>\.dev-install (auto-detects NVIDIA SDK):
.\scripts\install_dev.ps1

.EXAMPLE
# Full CPU dev install into a custom folder, wiping previous dev databases:
.\scripts\install_dev.ps1 -Flavor cpu -DevDir C:\dev\gideon -CleanData

.EXAMPLE
# Fast restage after changing Rust code (skips doctor re-probe):
.\scripts\install_dev.ps1 -SkipDoctor
#>
[CmdletBinding()]
param(
    # Target developer install folder. Defaults to <repo>\.dev-install (gitignored).
    [string]$DevDir,

    # Package flavor: 'auto' chooses 'nvidia' when .sdk\windows-nvidia.json exists, else 'cpu'.
    [ValidateSet('auto', 'nvidia', 'cpu')]
    [string]$Flavor = 'auto',

    # Optional path to prepared NVIDIA SDKs (defaults to $env:GIDEON_SDK_DIR or <repo>\.sdk).
    [string]$SdkRoot,

    # Clear <DevDir>\data before initializing fresh dev databases.
    [switch]$CleanData,

    # Skip rebuilding Cargo binaries (restage existing target\release artifacts only).
    [switch]$SkipBuild,

    # Skip running the packaged broker / OCR doctor during staging.
    [switch]$SkipDoctor,

    # Launch gideon-desktop.exe from the dev install once installation finishes.
    [switch]$Launch
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$workspaceRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'windows_nvidia_common.ps1')

$resolvedSdkRoot = Resolve-GideonSdkRoot $SdkRoot $workspaceRoot
if ($Flavor -eq 'auto') {
    $sdkCfg = Read-GideonNvidiaSdkConfig $resolvedSdkRoot
    $Flavor = if ($sdkCfg) { 'nvidia' } else { 'cpu' }
}

if (-not $DevDir) {
    $DevDir = Join-Path $workspaceRoot '.dev-install'
}
New-Item -ItemType Directory -Path $DevDir -Force | Out-Null
$DevDir = (Resolve-Path -LiteralPath $DevDir).Path

$appDir = Join-Path $DevDir 'app'
$dataDir = Join-Path $DevDir 'data'
$markerPath = Join-Path $DevDir '.gideon-dev'

Write-Host "Installing Gideon DEV ($Flavor) into: $DevDir"
Write-Host "  App root:  $appDir"
Write-Host "  Data root: $dataDir"

# Stop any running processes from a previous dev install in $appDir so binaries
# and DLLs can be replaced cleanly.
$appPrefix = $appDir.TrimEnd('\') + '\'
$runningDevProcs = Get-Process -ErrorAction SilentlyContinue | Where-Object {
    try {
        $_.Path -and $_.Path.StartsWith($appPrefix, [System.StringComparison]::OrdinalIgnoreCase)
    } catch {
        $false
    }
}
foreach ($proc in $runningDevProcs) {
    Write-Host "Stopping running dev process: $($proc.ProcessName) (PID $($proc.Id))"
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
}
if ($runningDevProcs) {
    Start-Sleep -Milliseconds 500
}

$stageArgs = @{
    Flavor = $Flavor
    OutputDirectory = $appDir
    ReplaceOutput = $true
    Dev = $true
    TensorRTRuntime = 'bundle'
    SpeechRuntime = 'bundle'
    VisualRuntime = 'bundle'
    DiarizationRuntime = 'bundle'
    AcousticRuntime = 'bundle'
    CaptionRuntime = 'bundle'
}
if ($SdkRoot) { $stageArgs.SdkRoot = $SdkRoot }
if ($SkipBuild) { $stageArgs.SkipBuild = $true }
if ($SkipDoctor) { $stageArgs.SkipDoctor = $true }

& (Join-Path $PSScriptRoot 'package_windows_tensorrt.ps1') @stageArgs

# Write the dev-install marker so launching <DevDir>\app\bin\gideon*.exe
# directly resolves <DevDir>\data and the evidence-trt-dev broker endpoint.
$gitHead = try {
    (& git -C $workspaceRoot rev-parse --short HEAD 2>$null | Select-Object -First 1).Trim()
} catch {
    'unknown'
}
$gideonExe = Join-Path $appDir 'bin\gideon.exe'
$versionLine = try {
    (& $gideonExe --version 2>$null | Select-Object -First 1).Trim()
} catch {
    'gideon dev'
}
$markerBody = @(
    "Gideon Dev Install"
    "version=$versionLine"
    "commit=$gitHead"
    "flavor=$Flavor"
    "installed_at=$(Get-Date -Format 'o')"
) -join "`r`n"
[IO.File]::WriteAllText($markerPath, "$markerBody`r`n", [Text.UTF8Encoding]::new($false))

if ($CleanData -and (Test-Path -LiteralPath $dataDir)) {
    Write-Host "Clearing previous dev data directory: $dataDir"
    Remove-Item -LiteralPath $dataDir -Recurse -Force
}
New-Item -ItemType Directory -Path $dataDir -Force | Out-Null

# Copy the staged runtime-config.json into dev data (and record verified OCR
# setup status when NVIDIA doctor passed) so GPU OCR is ready immediately on
# first launch without manual Setup clicks.
$stagedRuntimeConfig = Join-Path $appDir 'runtime-config.json'
if (Test-Path -LiteralPath $stagedRuntimeConfig -PathType Leaf) {
    $runtimeCfg = Get-Content -Raw -LiteralPath $stagedRuntimeConfig | ConvertFrom-Json
    Copy-Item -LiteralPath $stagedRuntimeConfig -Destination (Join-Path $dataDir 'runtime-config.json') -Force

    if ($Flavor -eq 'nvidia' -and -not $SkipDoctor) {
        $gpu = @(Get-NvidiaGpu) | Select-Object -First 1
        $driverVersion = ''
        $nvidiaSmi = Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue
        if ($nvidiaSmi) {
            try {
                $driverVersion = (& $nvidiaSmi.Source --query-gpu=driver_version --format=csv,noheader 2>$null | Select-Object -First 1).Trim()
            } catch {
                $driverVersion = ''
            }
        }
        $ocrStatus = [ordered]@{
            verified = $true
            ocr_model = $runtimeCfg.ocr_model
            ocr_revision = $runtimeCfg.ocr_revision
            gpu_name = if ($gpu) { $gpu.Name } else { $runtimeCfg.gpu }
            driver_version = $driverVersion
            install_root = "\\?\$appDir"
            updated_at_epoch_secs = [int64][DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
            last_error = $null
        }
        Write-GideonJson $ocrStatus (Join-Path $dataDir 'ocr-setup-status.json') 4
    }
}

# Initialize dev SQLite databases via the installed dev CLI with GIDEON_DATA_DIR
# unset so we also verify automatic .gideon-dev -> <DevDir>\data discovery.
$prevDataEnv = $env:GIDEON_DATA_DIR
$prevInstallEnv = $env:GIDEON_INSTALL_DIR
try {
    $env:GIDEON_DATA_DIR = $null
    $env:GIDEON_INSTALL_DIR = $null
    Invoke-Native $gideonExe @('init') 'Dev evidence database initialization'
    Invoke-Native $gideonExe @('office', 'init') 'Dev office database initialization'
    foreach ($db in @('evidence.sqlite', 'office.sqlite')) {
        $dbPath = Join-Path $dataDir $db
        if (-not (Test-Path -LiteralPath $dbPath -PathType Leaf)) {
            throw "Dev install isolation check failed: expected $dbPath to be created via .gideon-dev"
        }
    }
}
finally {
    $env:GIDEON_DATA_DIR = $prevDataEnv
    $env:GIDEON_INSTALL_DIR = $prevInstallEnv
}

# Write a convenient launcher at <DevDir>\run-gideon-dev.cmd.
$launcherPath = Join-Path $DevDir 'run-gideon-dev.cmd'
$launcherBody = @(
    '@echo off'
    'setlocal'
    'start "" "%~dp0app\bin\gideon-desktop.exe" %*'
) -join "`r`n"
[IO.File]::WriteAllText($launcherPath, "$launcherBody`r`n", [Text.UTF8Encoding]::new($false))

Write-Host ""
Write-Host "Gideon DEV install ready ($versionLine @ $gitHead, flavor=$Flavor)"
Write-Host "  Desktop:  $(Join-Path $appDir 'bin\gideon-desktop.exe')"
Write-Host "  CLI:      $gideonExe"
Write-Host "  Launcher: $launcherPath"
Write-Host "  Data dir: $dataDir"

if ($Launch) {
    Start-Process -FilePath (Join-Path $appDir 'bin\gideon-desktop.exe')
}

[CmdletBinding()]
param(
    [ValidateSet('cpu', 'nvidia')]
    [string]$Flavor = 'cpu',

    # -Flavor nvidia: leave -TurboOcrPayload out to build the OCR payload from
    # GitHub against the SDKs scripts\setup_windows_nvidia_sdk.ps1 recorded;
    # the paths below override them (see package_windows_tensorrt.ps1).
    [string]$TurboOcrPayload,
    [string]$SdkRoot,
    [string]$TensorRTDir,
    [string]$CudaDir,
    [string]$OpenCVDir,
    [string]$OpenCVBin,
    [string]$VCRuntimeDir,
    # TurboOCR's own CUDA kernels. An installer goes to other people's PCs, so
    # the default is native code for every generation from Turing to Blackwell
    # (no driver-side PTX compile, which would need a driver as new as this
    # CUDA toolkit), plus Blackwell PTX for GPUs newer still.
    [string]$CudaArchitectures = '75-real;86-real;89-real;120-real;120-virtual',

    # -Flavor nvidia: how users get NVIDIA's TensorRT runtime.
    #   download  (default) the installer fetches it from NVIDIA's public
    #             package index, pypi.nvidia.com, for the user's GPU only and
    #             checks it against a lock: a small installer that needs the
    #             internet once. Gideon-NVIDIA-Setup-x64.exe.
    #   bundle    it ships inside the installer: no internet needed, but large.
    #             Gideon-NVIDIA-Offline-Setup-x64.exe.
    [ValidateSet('download', 'bundle')]
    [string]$TensorRTRuntime = 'download',

    # Both editions: how users get the ~640 MB parakeet-tdt-0.6b-v3 speech weights.
    #   download  (default) installer downloads & SHA-256 checks them once on Setup.
    #   bundle    embeds them in the installer for air-gapped offices.
    [ValidateSet('download', 'bundle')]
    [string]$SpeechRuntime = 'download',
    # Both editions: how users get the ~414 MB siglip2-base-patch16-384 visual finder weights.
    #   download  (default) installer downloads & SHA-256 checks them once on Setup (checked by default).
    #   bundle    embeds them in the installer for air-gapped offices.
    [ValidateSet('download', 'bundle')]
    [string]$VisualRuntime = 'download',
    # Both editions: how users get the ~33 MB speaker-turns diarization weights.
    #   download  (default) installer downloads & SHA-256 checks them once on Setup (checked by default).
    #   bundle    embeds them in the installer for air-gapped offices.
    [ValidateSet('download', 'bundle')]
    [string]$DiarizationRuntime = 'download',
    # Both editions: how users get the ~22 MB acoustic-events ONNX weights (CED-Small).
    #   download  (default) installer downloads & SHA-256 checks them once on Setup (checked by default).
    #   bundle    embeds them in the installer for air-gapped offices.
    [ValidateSet('download', 'bundle')]
    [string]$AcousticRuntime = 'download',
    # Both editions: how users get the ~3.3 GB vlm-scene GGUF + mmproj weights (Qwen2.5-VL-3B).
    #   download  (default) installer downloads & SHA-256 checks them once on Setup (checked by default);
    #             llama-server itself stays bundled.
    #   bundle    embeds them in the installer for air-gapped offices.
    # The packaging script fetches every pinned model into .sdk\ itself on first use.
    [ValidateSet('download', 'bundle')]
    [string]$CaptionRuntime = 'download',
    [string]$SherpaOnnxDir,
    [string]$SpeechModelDir,
    [string]$VisualModelDir,
    [string]$DiarizationModelDir,
    [string]$AcousticModelDir,
    [string]$CaptionModelDir,
    [string]$LlamaServerDir,
    [string]$FfmpegDir,
    [string]$MpcHcDir,
    [switch]$IncludeVideoPlayer,

    # bundle only: TensorRT's engine builders to ship, one per GPU generation.
    # The default covers every GeForce and RTX workstation generation from
    # Turing (TurboOCR's floor) to Blackwell: 75 Turing, 86 Ampere, 89 Ada,
    # 120 Blackwell. 'host' builds a smaller installer for this PC's GPU only.
    # (download pins every builder NVIDIA publishes, and fetches one.)
    [string[]]$TensorRTBuilderArchitectures = @('75', '86', '89', '120'),
    [string[]]$ModelPacks = @(),
    [string]$PayloadDirectory,
    [string]$OutputDirectory,
    [string]$WorkingDirectory,
    [string]$ArchivePath,
    [string]$SevenZip = 'C:\Program Files\7-Zip\7z.exe',
    [switch]$SkipPayloadBuild,
    [switch]$SkipDoctor,
    [switch]$SkipSmokeInstall,
    [switch]$KeepArchive
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'windows_nvidia_common.ps1')

$workspaceRoot = Split-Path -Parent $PSScriptRoot
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'

if (-not $WorkingDirectory) {
    $WorkingDirectory = Join-Path $workspaceRoot ".agent\scratch\gideon-installer-$Flavor\build-$stamp"
}
New-Item -ItemType Directory -Path $WorkingDirectory -Force | Out-Null
$WorkingDirectory = (Resolve-Path -LiteralPath $WorkingDirectory).Path

if (-not $OutputDirectory) {
    $OutputDirectory = Join-Path $WorkingDirectory 'dist'
}
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$OutputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path

if (-not $PayloadDirectory) {
    $PayloadDirectory = Join-Path $WorkingDirectory 'payload'
    if ($SkipPayloadBuild) {
        throw '-SkipPayloadBuild requires -PayloadDirectory.'
    }
    $stageArgs = @{
        Flavor = $Flavor
        OutputDirectory = $PayloadDirectory
    }
    foreach ($name in 'TurboOcrPayload', 'SdkRoot', 'TensorRTDir', 'CudaDir', 'OpenCVDir', 'OpenCVBin',
        'VCRuntimeDir', 'CudaArchitectures', 'SherpaOnnxDir', 'SpeechModelDir', 'VisualModelDir',
        'DiarizationModelDir', 'AcousticModelDir', 'CaptionModelDir', 'LlamaServerDir', 'FfmpegDir', 'MpcHcDir') {
        $value = Get-Variable -Name $name -ValueOnly
        if ($value) { $stageArgs[$name] = $value }
    }
    if ($IncludeVideoPlayer) { $stageArgs.IncludeVideoPlayer = $true }
    $stageArgs.TensorRTRuntime = $TensorRTRuntime
    $stageArgs.SpeechRuntime = $SpeechRuntime
    $stageArgs.VisualRuntime = $VisualRuntime
    $stageArgs.DiarizationRuntime = $DiarizationRuntime
    $stageArgs.AcousticRuntime = $AcousticRuntime
    $stageArgs.CaptionRuntime = $CaptionRuntime
    # In download mode the staged builder only feeds the doctor; the lock pins
    # them all for the installer.
    $stageArgs.TensorRTBuilderArchitectures = if ($TensorRTRuntime -eq 'download') { @('host') } else { $TensorRTBuilderArchitectures }
    if ($ModelPacks.Count -gt 0) { $stageArgs.ModelPacks = $ModelPacks }
    if ($SkipDoctor) { $stageArgs.SkipDoctor = $true }

    # The staging script throws on failure; its last native command's exit
    # code is not a verdict on it.
    & (Join-Path $PSScriptRoot 'package_windows_tensorrt.ps1') @stageArgs
}

if (-not (Test-Path -LiteralPath $PayloadDirectory -PathType Container)) {
    throw "Payload directory does not exist: $PayloadDirectory"
}
$PayloadDirectory = (Resolve-Path -LiteralPath $PayloadDirectory).Path

$required = @(
    'bin\gideon.exe',
    'bin\gideon-desktop.exe',
    'bin\evidence-document.exe',
    'bin\evidence-audio.exe',
    'bin\evidence-video.exe',
    'bin\evidence-trt-broker.exe',
    'bin\ffmpeg.exe',
    'bin\ffprobe.exe',
    'models\parakeet-tdt-0.6b-v3\manifest.json',
    'models\siglip2-base-patch16-384\manifest.json',
    'models\speaker-turns\manifest.json',
    'models\acoustic-events\manifest.json',
    'models\vlm-scene\manifest.json',
    'models\vlm-scene\bin\llama-server.exe',
    'package-manifest.json'
)
if ($SpeechRuntime -eq 'download') { $required += 'speech-runtime-lock.json' }
if ($VisualRuntime -eq 'download') { $required += 'visual-runtime-lock.json' }
if ($DiarizationRuntime -eq 'download') { $required += 'diarization-runtime-lock.json' }
if ($AcousticRuntime -eq 'download') { $required += 'acoustic-runtime-lock.json' }
if ($CaptionRuntime -eq 'download') { $required += 'caption-runtime-lock.json' }
# A download-mode pack must not also carry the weights it leaves to Setup.
$mustBeAbsent = @()
if ($SpeechRuntime -eq 'download') { $mustBeAbsent += 'models\parakeet-tdt-0.6b-v3\models\encoder.int8.onnx' }
if ($VisualRuntime -eq 'download') { $mustBeAbsent += 'models\siglip2-base-patch16-384\model\vision_model_int8.onnx' }
if ($DiarizationRuntime -eq 'download') { $mustBeAbsent += 'models\speaker-turns\models\embedding.onnx' }
if ($AcousticRuntime -eq 'download') { $mustBeAbsent += 'models\acoustic-events\model\ced_small_int8.onnx' }
if ($CaptionRuntime -eq 'download') {
    $mustBeAbsent += 'models\vlm-scene\model\qwen2.5-vl-3b-instruct-q4_k_m.gguf', 'models\vlm-scene\model\mmproj-f16.gguf'
}
if ($IncludeVideoPlayer) { $required += 'bin\mpc-hc\mpc-hc64.exe' }
if ($Flavor -eq 'nvidia') {
    $required += @(
        'bin\evidence-trt-lege-ocr-bridge.exe',
        'bin\lege-ocr.exe',
        'models\turbo-ocr\manifest.json',
        'runtime-config.json'
    )
    if ($TensorRTRuntime -eq 'download') { $required += 'tensorrt-runtime-lock.json' }
}
foreach ($rel in $required) {
    if (-not (Test-Path -LiteralPath (Join-Path $PayloadDirectory $rel) -PathType Leaf)) {
        throw "Installer payload is incomplete; missing $rel"
    }
}
foreach ($rel in $mustBeAbsent) {
    if (Test-Path -LiteralPath (Join-Path $PayloadDirectory $rel)) {
        throw "Installer payload bundles $rel, which its runtime lock leaves to Setup to download"
    }
}

if (-not (Test-Path -LiteralPath $SevenZip -PathType Leaf)) {
    $cmd = Get-Command 7z.exe -ErrorAction SilentlyContinue
    if (-not $cmd) {
        throw "7-Zip was not found at $SevenZip or on PATH."
    }
    $SevenZip = $cmd.Source
}
$SevenZip = (Resolve-Path -LiteralPath $SevenZip).Path

$archiveWasExplicit = [bool]$ArchivePath
if (-not $ArchivePath) {
    $ArchivePath = Join-Path $WorkingDirectory "gideon-$Flavor-payload.7z"
}
$archiveParent = Split-Path -Parent $ArchivePath
if ($archiveParent) {
    New-Item -ItemType Directory -Path $archiveParent -Force | Out-Null
}
if (Test-Path -LiteralPath $ArchivePath -PathType Leaf) {
    Remove-Item -LiteralPath $ArchivePath -Force
}
$ArchivePath = [IO.Path]::GetFullPath($ArchivePath)

Write-Host "Compressing Gideon ($Flavor) payload with LZMA2..."
Push-Location $PayloadDirectory
try {
    Invoke-Native $SevenZip @('a', '-t7z', $ArchivePath, '.\*', '-m0=LZMA2', '-mx=9', '-md=64m', '-mfb=273', '-ms=on', '-mmt=on') '7-Zip compression'
}
finally {
    Pop-Location
}
Invoke-Native $SevenZip @('t', $ArchivePath) '7-Zip verification'

Push-Location $workspaceRoot
try {
    Invoke-Native cargo @('build', '-p', 'gideon-installer', '--release', '--bin', 'gideon-uninstaller') 'Uninstaller build'

    $uninstallerPath = Join-Path $workspaceRoot 'target\release\gideon-uninstaller.exe'
    $prevPayload = $env:GIDEON_INSTALLER_PAYLOAD
    $prevUninstaller = $env:GIDEON_UNINSTALLER_PATH
    $prevFlavor = $env:GIDEON_INSTALLER_FLAVOR
    $prevOfficial = $env:GIDEON_BUILD_INSTALLER
    $prevLock = $env:GIDEON_TRT_LOCK
    $prevSpeechLock = $env:GIDEON_SPEECH_LOCK
    $prevVisualLock = $env:GIDEON_VISUAL_LOCK
    $prevDiarizeLock = $env:GIDEON_DIARIZATION_LOCK
    $prevAcousticLock = $env:GIDEON_ACOUSTIC_LOCK
    $prevCaptionLock = $env:GIDEON_CAPTION_LOCK
    try {
        # Embedded so the installer can show downloads before extracting.
        $lockPath = Join-Path $PayloadDirectory 'tensorrt-runtime-lock.json'
        $speechLockPath = Join-Path $PayloadDirectory 'speech-runtime-lock.json'
        $visualLockPath = Join-Path $PayloadDirectory 'visual-runtime-lock.json'
        $diarizeLockPath = Join-Path $PayloadDirectory 'diarization-runtime-lock.json'
        $acousticLockPath = Join-Path $PayloadDirectory 'acoustic-runtime-lock.json'
        $captionLockPath = Join-Path $PayloadDirectory 'caption-runtime-lock.json'
        $env:GIDEON_TRT_LOCK = if (Test-Path -LiteralPath $lockPath -PathType Leaf) { $lockPath } else { $null }
        $env:GIDEON_SPEECH_LOCK = if (Test-Path -LiteralPath $speechLockPath -PathType Leaf) { $speechLockPath } else { $null }
        $env:GIDEON_VISUAL_LOCK = if (Test-Path -LiteralPath $visualLockPath -PathType Leaf) { $visualLockPath } else { $null }
        $env:GIDEON_DIARIZATION_LOCK = if (Test-Path -LiteralPath $diarizeLockPath -PathType Leaf) { $diarizeLockPath } else { $null }
        $env:GIDEON_ACOUSTIC_LOCK = if (Test-Path -LiteralPath $acousticLockPath -PathType Leaf) { $acousticLockPath } else { $null }
        $env:GIDEON_CAPTION_LOCK = if (Test-Path -LiteralPath $captionLockPath -PathType Leaf) { $captionLockPath } else { $null }
        $env:GIDEON_INSTALLER_PAYLOAD = $ArchivePath
        $env:GIDEON_UNINSTALLER_PATH = $uninstallerPath
        $env:GIDEON_INSTALLER_FLAVOR = $Flavor
        $env:GIDEON_BUILD_INSTALLER = '1'
        $staleInstaller = Join-Path $workspaceRoot 'target\release\gideon-installer.exe'
        if (Test-Path -LiteralPath $staleInstaller -PathType Leaf) {
            Remove-Item -LiteralPath $staleInstaller -Force
        }
        Invoke-Native cargo @('build', '-p', 'gideon-installer', '--release', '--bin', 'gideon-installer') 'Installer build'
    }
    finally {
        $env:GIDEON_INSTALLER_PAYLOAD = $prevPayload
        $env:GIDEON_UNINSTALLER_PATH = $prevUninstaller
        $env:GIDEON_INSTALLER_FLAVOR = $prevFlavor
        $env:GIDEON_BUILD_INSTALLER = $prevOfficial
        $env:GIDEON_TRT_LOCK = $prevLock
        $env:GIDEON_SPEECH_LOCK = $prevSpeechLock
        $env:GIDEON_VISUAL_LOCK = $prevVisualLock
        $env:GIDEON_DIARIZATION_LOCK = $prevDiarizeLock
        $env:GIDEON_ACOUSTIC_LOCK = $prevAcousticLock
        $env:GIDEON_CAPTION_LOCK = $prevCaptionLock
    }
}
finally {
    Pop-Location
}

$anyBundled = ($SpeechRuntime -eq 'bundle' -or $VisualRuntime -eq 'bundle' -or $DiarizationRuntime -eq 'bundle' -or $AcousticRuntime -eq 'bundle' -or $CaptionRuntime -eq 'bundle')
$installerName = if ($Flavor -ne 'nvidia') {
    if ($anyBundled) { 'Gideon-Offline-Setup-x64.exe' } else { 'Gideon-Setup-x64.exe' }
} elseif ($TensorRTRuntime -eq 'bundle' -or $anyBundled) {
    'Gideon-NVIDIA-Offline-Setup-x64.exe'
} else {
    'Gideon-NVIDIA-Setup-x64.exe'
}
$builtInstaller = Join-Path $workspaceRoot 'target\release\gideon-installer.exe'
$installerPath = Join-Path $OutputDirectory $installerName
Copy-Item -LiteralPath $builtInstaller -Destination $installerPath -Force

if (-not $SkipSmokeInstall) {
    $smokeInstall = Join-Path $WorkingDirectory 'smoke-install'
    $smokeData = Join-Path $WorkingDirectory 'smoke-data'
    $installArgs = @(
        '--quiet',
        '--install-dir', ('"{0}"' -f $smokeInstall),
        '--data-dir', ('"{0}"' -f $smokeData),
        '--no-shortcuts',
        '--no-register',
        '--skip-trt-compile',
        '--skip-trt-download',
        '--skip-speech-download',
        '--skip-visual-download',
        '--skip-diarization-download',
        '--skip-acoustic-download',
        '--skip-caption-download'
    )
    $proc = Start-Process -FilePath $installerPath -ArgumentList $installArgs -Wait -PassThru -WindowStyle Hidden
    if ($proc.ExitCode -ne 0) {
        throw "Installer smoke run failed with exit code $($proc.ExitCode)"
    }

    foreach ($db in @('evidence.sqlite', 'office.sqlite')) {
        if (-not (Test-Path -LiteralPath (Join-Path $smokeData $db) -PathType Leaf)) {
            throw "Smoke install did not initialize $db in data directory"
        }
    }
    $manifest = Get-Content -Raw -LiteralPath (Join-Path $smokeInstall 'package-manifest.json') | ConvertFrom-Json
    foreach ($file in $manifest.files) {
        $installedFile = Join-Path $smokeInstall ($file.path.Replace('/', '\'))
        if (-not (Test-Path -LiteralPath $installedFile -PathType Leaf)) {
            throw "Installed manifest file missing: $($file.path)"
        }
        $actualHash = (Get-FileHash -LiteralPath $installedFile -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualHash -ne $file.sha256) {
            throw "Installed manifest hash mismatch: $($file.path)"
        }
    }

    $uninstaller = Join-Path $smokeInstall 'gideon-uninstaller.exe'
    $uproc = Start-Process -FilePath $uninstaller -ArgumentList @('--quiet', '--install-dir', ('"{0}"' -f $smokeInstall)) -Wait -PassThru -WindowStyle Hidden
    if ($uproc.ExitCode -ne 0) {
        throw "Uninstaller smoke run failed with exit code $($uproc.ExitCode)"
    }
    for ($i = 0; $i -lt 150 -and (Test-Path -LiteralPath $smokeInstall); $i++) {
        Start-Sleep -Milliseconds 200
    }
    if (Test-Path -LiteralPath $smokeInstall) {
        throw "Safe uninstaller did not remove $smokeInstall"
    }
    foreach ($db in @('evidence.sqlite', 'office.sqlite')) {
        if (-not (Test-Path -LiteralPath (Join-Path $smokeData $db) -PathType Leaf)) {
            throw "Uninstaller unexpectedly removed user database $db!"
        }
    }
}

$installerHash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
"$installerHash  $installerName" | Set-Content -LiteralPath (Join-Path $OutputDirectory 'SHA256SUMS.txt') -Encoding ASCII
if (-not $KeepArchive -and -not $archiveWasExplicit) {
    Remove-Item -LiteralPath $ArchivePath -Force
}

Write-Host "Built installer: $installerPath"
Write-Host "SHA-256: $installerHash"

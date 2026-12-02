<#
.SYNOPSIS
Stages a runnable Gideon package: the CPU edition, or the NVIDIA edition with
the GPU OCR (TurboOCR on TensorRT) behind the inference broker.

.DESCRIPTION
The staged directory is a working install: run bin\gideon-desktop.exe from it
and it finds the broker, lege-ocr and models\ beside it. build_windows_installer.ps1
compresses the same directory into the installer.

-Flavor nvidia builds the OCR payload from GitHub: TurboOCR from the Lege
commit Cargo.toml pins (its submodule, liminalism/TurboOCR), compiled here
against the TensorRT, CUDA and OpenCV that setup_windows_nvidia_sdk.ps1
prepared and recorded; and lege-ocr with cargo install from the same commit.
Run that setup script once first. The payload is cached under target\turboocr
per Lege commit, SDK and GPU-architecture choice, and reused while complete.

The package needs nothing on the user's PC but the NVIDIA display driver:
every DLL turboocr-text.exe imports is copied beside it, found by walking its
import table, and the doctor runs with the CUDA toolkit, TensorRT and OpenCV
removed from PATH so a forgotten DLL fails here rather than there.

.EXAMPLE
# The local test loop: stage into one fixed directory and run from it.
.\scripts\package_windows_tensorrt.ps1 -Flavor nvidia -OutputDirectory target\gideon-nvidia -ReplaceOutput
target\gideon-nvidia\bin\gideon-desktop.exe
#>
[CmdletBinding()]
param(
    [ValidateSet('cpu', 'nvidia')]
    [string]$Flavor = 'nvidia',

    # Optional, -Flavor nvidia only: a prebuilt TurboOCR TensorRT bundle
    # (bin\turboocr-text.exe, models\, runtime\) or a payload root holding it as
    # tensorrt\ (with licenses\ beside it), used instead of building TurboOCR.
    [string]$TurboOcrPayload,

    # Where setup_windows_nvidia_sdk.ps1 recorded the SDKs; default
    # $env:GIDEON_SDK_DIR, else <repo>\.sdk. The four paths below override
    # what it recorded.
    [string]$SdkRoot,
    [string]$TensorRTDir,
    [string]$CudaDir,
    # The directory holding OpenCVConfig.cmake. A shared OpenCV build (vcpkg's,
    # say) also needs -OpenCVBin unless its DLLs are found beneath it.
    [string]$OpenCVDir,
    [string]$OpenCVBin,
    [string]$VCRuntimeDir,

    # GPU code TurboOCR's CUDA kernels are compiled for. The default is native
    # Ada (RTX 40) code plus Turing PTX, which the driver compiles once for any
    # newer GPU.
    [string]$CudaArchitectures = '89-real;75-virtual',
    # Which of TensorRT's per-architecture engine builders to ship (TensorRT 11
    # has one DLL of 120-460 MB per GPU generation): 'host' for this PC's GPU,
    # 'all', or a list such as 75,86,89,120,ptx. A GPU with none cannot build
    # its first engine. TensorRT 10 has a single builder; this is ignored.
    [string[]]$TensorRTBuilderArchitectures = @('host'),

    # How a user's PC gets NVIDIA's TensorRT runtime DLLs (-Flavor nvidia):
    #   bundle    ship them in the package, as built (an offline installer).
    #   download  ship a lock instead (tensorrt-runtime-lock.json): the installer
    #             fetches the runtime plus the one engine builder the user's GPU
    #             needs from NVIDIA's public package index, pypi.nvidia.com,
    #             checking every byte against the lock. The doctor here runs on
    #             those very files, taken from NVIDIA's wheel, not the SDK zip:
    #             the two are different signed builds of the same version.
    [ValidateSet('bundle', 'download')]
    [string]$TensorRTRuntime = 'bundle',

    # How a user's PC gets the ~640 MB parakeet-tdt-0.6b-v3 int8 speech weights
    # (applies to BOTH cpu and nvidia flavors):
    #   bundle    ship them inside the package (local test loop / offline installer).
    #   download  ship speech-runtime-lock.json instead; the installer downloads and
    #             SHA-256 verifies encoder/decoder/joiner at install time.
    [ValidateSet('bundle', 'download')]
    [string]$SpeechRuntime = 'bundle',

    # How a user's PC gets the ~414 MB siglip2-base-patch16-384 int8 visual finder
    # weights (applies to BOTH cpu and nvidia flavors):
    #   bundle    ship them inside the package (local test loop / offline installer).
    #   download  ship visual-runtime-lock.json instead; the installer downloads and
    #             SHA-256 verifies vision/text/tokenizer at install time.
    [ValidateSet('bundle', 'download')]
    [string]$VisualRuntime = 'bundle',

    # How a user's PC gets the ~33 MB speaker-turns diarization weights
    # (PyAnnote Segmentation 3.0 + WeSpeaker ResNet34-LM, BOTH cpu and nvidia flavors):
    #   bundle    ship them inside the package (local test loop / offline installer).
    #   download  ship diarization-runtime-lock.json instead; the installer downloads and
    #             SHA-256 verifies segmentation/embedding at install time.
    [ValidateSet('bundle', 'download')]
    [string]$DiarizationRuntime = 'bundle',

    # How a user's PC gets the ~50 MB acoustic-events ONNX weights (CED-Small AudioSet,
    # BOTH cpu and nvidia flavors):
    #   bundle    ship them inside the package (offline installer).
    #   download  ship acoustic-runtime-lock.json instead; installer downloads & SHA-256 verifies.
    [ValidateSet('bundle', 'download')]
    [string]$AcousticRuntime = 'bundle',

    # How a user's PC gets the ~2.8 GB vlm-scene GGUF + mmproj weights (Qwen2.5-VL-3B-Instruct,
    # BOTH cpu and nvidia flavors):
    #   bundle    ship them inside the package (offline installer).
    #   download  ship caption-runtime-lock.json instead; installer downloads & SHA-256 verifies.
    [ValidateSet('bundle', 'download')]
    [string]$CaptionRuntime = 'bundle',

    # Optional overrides for cached native speech, visual, diarization, acoustic, VLM & media tools (default under .sdk\).
    [string]$SherpaOnnxDir,
    [string]$SpeechModelDir,
    [string]$VisualModelDir,
    [string]$DiarizationModelDir,
    [string]$AcousticModelDir,
    [string]$CaptionModelDir,
    [string]$LlamaServerDir,
    [string]$FfmpegDir,
    # Optional directory holding portable clsid2/mpc-hc (mpc-hc64.exe + built-in LAV Filters, GPLv3).
    # When absent and -IncludeVideoPlayer is set (or .sdk\mpc-hc exists), stages into bin\mpc-hc\.
    [string]$MpcHcDir,
    [string]$MpcHcArchiveUrl = 'https://github.com/clsid2/mpc-hc/releases/download/2.3.9/MPC-HC.2.3.9.x64.zip',
    [switch]$IncludeVideoPlayer,

    [string[]]$ModelPacks = @(),

    [string]$OutputDirectory,
    # Clear -OutputDirectory first when it holds an earlier staged package,
    # finished or failed; for a fixed local test directory.
    [switch]$ReplaceOutput,
    [UInt64]$VramBudget = 6442450944,
    # Defaults to this PC's GPU name.
    [string]$Gpu,
    # Defaults to the version of the TensorRT bundled.
    [string]$TensorRTVersion,
    [string]$TensorRTLLMVersion,
    [switch]$SkipBuild,
    [switch]$SkipDoctor,
    # Compile gideon with `--features gui-liminal,dev` so defaults isolate data
    # and broker endpoints from any end-user installation.
    [switch]$Dev
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$ProgressPreference = 'SilentlyContinue'

$workspaceRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'windows_nvidia_common.ps1')
$SdkRoot = Resolve-GideonSdkRoot $SdkRoot $workspaceRoot

if (-not $OutputDirectory) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $OutputDirectory = Join-Path $workspaceRoot ".agent\scratch\gideon-package-$Flavor\$stamp"
}
$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)

function Resolve-RequiredDirectory {
    param([string]$Path, [string]$Label)
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        throw "$Label directory does not exist: $Path"
    }
    return (Resolve-Path -LiteralPath $Path).Path
}

function Copy-RequiredFile {
    param([string]$Source, [string]$Destination)
    if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) {
        throw "Required package file does not exist: $Source"
    }
    Copy-Item -LiteralPath $Source -Destination $Destination
}

# The Lege commit Gideon is pinned to: the `rfd` git dependency in Cargo.toml.
# TurboOCR and lege-ocr are built from that same commit, so the desktop and the
# packaged OCR can never come from different Lege revisions.
function Get-LegePin {
    $manifest = Get-Content -Raw -LiteralPath (Join-Path $workspaceRoot 'Cargo.toml')
    $match = [regex]::Match($manifest,
        '(?m)^rfd = \{ git = "(?<url>[^"]+)", rev = "(?<rev>[0-9a-f]{40})"')
    if (-not $match.Success) {
        throw 'Cargo.toml has no rfd git dependency pinned by a full rev; cannot tell which Lege to build.'
    }
    return [pscustomobject]@{ Url = $match.Groups['url'].Value; Rev = $match.Groups['rev'].Value }
}

# Builds the lege-ocr CLI (package lege-document-ocr-cli) straight from Lege's
# GitHub repository at the pinned rev, with Lege's own Cargo.lock. It needs no
# CUDA, TensorRT or OpenCV: the CLI reaches TensorRT only through the broker.
# `cargo install` skips the build when that rev is already installed.
$legeOcrRoot = Join-Path $workspaceRoot 'target\lege-ocr'
$legeOcrExe = Join-Path $legeOcrRoot 'bin\lege-ocr.exe'
function Build-LegeOcr {
    $pin = Get-LegePin
    Write-Host "Building lege-ocr from $($pin.Url) at $($pin.Rev)..."
    Invoke-Native cargo @('install', '--git', $pin.Url, '--rev', $pin.Rev, '--locked', '--root', $legeOcrRoot, 'lege-document-ocr-cli') "lege-ocr build from $($pin.Url)"
}

# Fetches Lege at the pinned rev with only the submodule the OCR payload needs
# (TurboOCR, from the liminalism fork Lege's .gitmodules names). A blobless
# clone keeps Lege's history cheap; the checkout reads only the pinned tree.
function Get-LegeSource {
    param($Pin)
    $source = Join-Path $workspaceRoot "target\lege-src\$($Pin.Rev)"
    if (-not (Test-Path -LiteralPath (Join-Path $source '.git'))) {
        New-Item -ItemType Directory -Path (Split-Path -Parent $source) -Force | Out-Null
        Invoke-Native git @('clone', '--quiet', '--filter=blob:none', '--no-checkout', $Pin.Url, $source) "Cloning $($Pin.Url)"
    }
    Invoke-Native git @('-C', $source, '-c', 'advice.detachedHead=false', 'checkout', '--quiet', $Pin.Rev) "Checking out Lege $($Pin.Rev)"
    Invoke-Native git @('-C', $source, 'submodule', '--quiet', 'update', '--init', '--depth', '1', 'lege-document-ocr/turboocr') 'Fetching the TurboOCR submodule'
    return $source
}

# Explicit parameters win; the rest come from what the setup script recorded.
function Resolve-NvidiaSdk {
    $config = Read-GideonNvidiaSdkConfig $SdkRoot
    $resolved = [ordered]@{
        TensorRTDir = $TensorRTDir
        CudaDir = $CudaDir
        OpenCVDir = $OpenCVDir
        OpenCVRoot = $null
        VsRoot = $null
    }
    if ($config) {
        if (-not $resolved.TensorRTDir) { $resolved.TensorRTDir = $config.tensorrt.dir }
        if (-not $resolved.CudaDir) { $resolved.CudaDir = $config.cuda.dir }
        if (-not $resolved.OpenCVDir) { $resolved.OpenCVDir = $config.opencv.dir }
        $resolved.VsRoot = $config.visual_studio
    }
    if (-not $resolved.CudaDir) { $resolved.CudaDir = $env:CUDA_PATH }
    if (-not $resolved.VsRoot) { $resolved.VsRoot = Find-VisualStudioCpp }
    $absent = @('TensorRTDir', 'CudaDir', 'OpenCVDir') | Where-Object {
        -not $resolved[$_] -or -not (Test-Path -LiteralPath $resolved[$_] -PathType Container)
    }
    if ($absent -or -not $resolved.VsRoot) {
        throw ("Building TurboOCR needs TensorRT, the CUDA toolkit, OpenCV and Visual Studio C++. " +
            "Run .\scripts\setup_windows_nvidia_sdk.ps1 first: it finds or prepares them, says what is missing, " +
            "and records the paths in $(Join-Path $SdkRoot $GideonNvidiaSdkConfigName). " +
            "Not found: $((@($absent) + @(if (-not $resolved.VsRoot) { 'Visual Studio' })) -join ', ').")
    }
    foreach ($name in 'TensorRTDir', 'CudaDir', 'OpenCVDir') {
        $resolved[$name] = (Resolve-Path -LiteralPath $resolved[$name]).Path
    }
    # OpenCVDir may name an install root; CMake is given the real config
    # directory, and licenses are read from the root.
    $resolved.OpenCVDir = Resolve-OpenCVConfigDirectory $resolved.OpenCVDir
    $resolved.OpenCVRoot = Find-OpenCVInstallRoot $resolved.OpenCVDir
    return [pscustomobject]$resolved
}

function Get-ShortHash {
    param([string]$Text)
    $hasher = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $hasher.ComputeHash([Text.Encoding]::UTF8.GetBytes($Text))
        return ([BitConverter]::ToString($bytes)).Replace('-', '').Substring(0, 12).ToLowerInvariant()
    } finally {
        $hasher.Dispose()
    }
}

# The OCR payload: TurboOCR's native worker, its release models, and every DLL
# it needs at run time, laid out as <payload>\tensorrt\{bin,models,runtime}
# with <payload>\licenses beside it. Built with CMake and Ninja directly rather
# than through Lege's packaging script, which names TensorRT 10's DLLs.
$bundledTensorRtVersion = $null
function Build-TurboOcrPayload {
    $pin = Get-LegePin
    $sdk = Resolve-NvidiaSdk
    $trt = Get-TensorRTLayout $sdk.TensorRTDir
    $script:bundledTensorRtVersion = $trt.Version
    $builders = @(Select-TensorRTBuilderResources $trt $TensorRTBuilderArchitectures)
    $cudaVersion = Get-CudaToolkitVersion $sdk.CudaDir
    if (-not $cudaVersion) { throw "The CUDA toolkit at $($sdk.CudaDir) has no bin\nvcc.exe" }

    $identity = @($pin.Rev, $trt.Root, $trt.Version, $sdk.CudaDir, $cudaVersion, $sdk.OpenCVDir,
        $CudaArchitectures, (($builders | ForEach-Object { $_.Name }) -join ',')) -join '|'
    $root = Join-Path $workspaceRoot ("target\turboocr\{0}-trt{1}-{2}" -f
        $pin.Rev.Substring(0, 12), $trt.Version, (Get-ShortHash $identity))
    $payload = Join-Path $root 'payload'
    $record = Join-Path $payload 'turboocr-build.json'
    if (Test-Path -LiteralPath $record -PathType Leaf) {
        Write-Host "Reusing the TurboOCR payload: $payload"
        return $payload
    }
    if ($SkipBuild) {
        throw "-SkipBuild without -TurboOcrPayload needs a finished TurboOCR payload at $payload"
    }
    if (Test-Path -LiteralPath $payload) {
        # Our own cache directory, left incomplete by an earlier failed run.
        Remove-Item -LiteralPath $payload -Recurse -Force
    }

    $source = Get-LegeSource $pin
    $turbo = Join-Path $source 'lege-document-ocr\turboocr'
    Import-VsDevEnvironment $sdk.VsRoot
    Add-GideonSdkToolsToPath $SdkRoot
    foreach ($tool in 'cmake', 'ninja', 'dumpbin') {
        if (-not (Get-Command "$tool.exe" -ErrorAction SilentlyContinue)) {
            throw "$tool.exe is not available; run .\scripts\setup_windows_nvidia_sdk.ps1"
        }
    }

    # TurboOCR's CMake searches for nvinfer_10/nvinfer by name, so the libraries
    # are handed over explicitly; that also makes the build indifferent to the
    # TensorRT major version. Forward slashes: CMake reads backslashes as escapes.
    function ConvertTo-CMakePath([string]$Path) { return $Path.Replace('\', '/') }
    $build = Join-Path $root 'build'
    $configure = @(
        '-S', $turbo, '-B', $build, '-G', 'Ninja',
        '-DCMAKE_BUILD_TYPE=Release',
        '-DTURBO_TRT_RUNTIME_ONLY=ON',
        '-DTURBO_TRT_TEXT_PIPELINE=ON',
        "-DTENSORRT_DIR=$(ConvertTo-CMakePath $trt.Root)",
        "-DTENSORRT_INCLUDE_DIR=$(ConvertTo-CMakePath $trt.IncludeDirectory)",
        "-DTENSORRT_NVINFER_LIBRARY=$(ConvertTo-CMakePath $trt.NvInferLibrary)",
        "-DTENSORRT_PLUGIN_LIBRARY=$(ConvertTo-CMakePath $trt.PluginLibrary)",
        "-DTENSORRT_ONNX_PARSER_LIBRARY=$(ConvertTo-CMakePath $trt.OnnxParserLibrary)",
        "-DCUDAToolkit_ROOT=$(ConvertTo-CMakePath $sdk.CudaDir)",
        "-DCMAKE_CUDA_COMPILER=$(ConvertTo-CMakePath (Join-Path $sdk.CudaDir 'bin\nvcc.exe'))",
        "-DCMAKE_CUDA_ARCHITECTURES=$CudaArchitectures",
        # CUDA 13's CCCL headers stop with error C1189 unless cl.exe, as nvcc's
        # host compiler, uses the conforming preprocessor. _INIT keeps CMake's
        # own default flags, which a plain CMAKE_CUDA_FLAGS would replace.
        '-DCMAKE_CUDA_FLAGS_INIT=-Xcompiler=/Zc:preprocessor',
        "-DOpenCV_DIR=$(ConvertTo-CMakePath $sdk.OpenCVDir)"
    )
    Write-Host "Building TurboOCR ($($pin.Rev.Substring(0, 12))) against TensorRT $($trt.Version), CUDA $cudaVersion"
    Invoke-Native cmake $configure 'TurboOCR configure'
    Invoke-Native cmake @('--build', $build, '--target', 'turboocr-text', '--parallel') 'TurboOCR build'
    $exe = Join-Path $build 'turboocr-text.exe'

    # The PP-OCRv6 tiny models are TurboOCR release assets, SHA-256 checked by
    # TurboOCR's own fetch script, which skips files already verified.
    $modelCache = Join-Path $workspaceRoot 'target\turboocr\models-tiny'
    & (Join-Path $turbo 'scripts\fetch_text_models_windows.ps1') -Tier tiny -OutDir $modelCache

    $bundle = Join-Path $payload 'tensorrt'
    $bin = Join-Path $bundle 'bin'
    $models = Join-Path $bundle 'models'
    $runtime = Join-Path $bundle 'runtime'
    $licenses = Join-Path $payload 'licenses'
    New-Item -ItemType Directory -Path $bin, $models, $runtime, $licenses -Force | Out-Null
    Copy-RequiredFile $exe $bin
    foreach ($model in 'det_tiny.onnx', 'rec_tiny.onnx', 'keys_tiny.txt') {
        Copy-RequiredFile (Join-Path $modelCache $model) $models
    }

    $vcRuntime = Find-VCRuntimeDirectory $VCRuntimeDir $sdk.VsRoot
    Get-ChildItem -LiteralPath $vcRuntime -Filter '*.dll' -File |
        Copy-Item -Destination $runtime
    $openCvBins = @()
    if ($OpenCVBin) { $openCvBins += (Resolve-RequiredDirectory $OpenCVBin 'OpenCV binary') }
    $openCvBins += @(Get-ChildItem -LiteralPath $sdk.OpenCVRoot -Recurse -Filter 'opencv_core*.dll' -File -ErrorAction SilentlyContinue |
        ForEach-Object { $_.DirectoryName })
    $vcpkgBin = Join-Path $sdk.OpenCVDir '..\..\bin'   # vcpkg: share\opencv4 -> bin
    if (Test-Path -LiteralPath $vcpkgBin -PathType Container) { $openCvBins += (Resolve-Path -LiteralPath $vcpkgBin).Path }
    $search = @($trt.DllDirectory, (Join-Path $sdk.CudaDir 'bin\x64'), (Join-Path $sdk.CudaDir 'bin')) +
        @($openCvBins | Select-Object -Unique) + @($vcRuntime)
    $closure = @(Copy-RuntimeClosure $exe $search $runtime)
    # Loaded at run time to compile engines, so no import table names them.
    foreach ($builder in $builders) { Copy-Item -LiteralPath $builder.FullName -Destination $runtime }

    Copy-RequiredFile (Join-Path $turbo 'LICENSE') (Join-Path $licenses 'TurboOCR-LICENSE.txt')
    $acknowledgements = Join-Path $trt.Root 'doc\Acknowledgements.txt'
    if (Test-Path -LiteralPath $acknowledgements -PathType Leaf) {
        Copy-Item -LiteralPath $acknowledgements -Destination (Join-Path $licenses 'TensorRT-Acknowledgements.txt')
    }
    [IO.File]::WriteAllText((Join-Path $licenses 'TensorRT-NOTICE.txt'), (
        "runtime\nvinfer*.dll and runtime\nvonnxparser*.dll are NVIDIA TensorRT $($trt.Version) runtime files, " +
        "redistributed under the NVIDIA TensorRT Software License Agreement: " +
        "https://docs.nvidia.com/deeplearning/tensorrt/latest/reference/sla.html`r`n"), [Text.UTF8Encoding]::new($false))
    if ($closure | Where-Object { $_ -like 'cudart*' }) {
        $eula = Join-Path $sdk.CudaDir 'EULA.txt'
        if (Test-Path -LiteralPath $eula -PathType Leaf) {
            Copy-Item -LiteralPath $eula -Destination (Join-Path $licenses 'CUDA-EULA.txt')
        }
    }
    $openCvLicense = Join-Path $sdk.OpenCVRoot 'LICENSE'
    if (Test-Path -LiteralPath $openCvLicense -PathType Leaf) {
        Copy-Item -LiteralPath $openCvLicense -Destination (Join-Path $licenses 'OpenCV-LICENSE.txt')
    }
    $openCvThirdParty = Join-Path $sdk.OpenCVRoot 'etc\licenses'
    if (Test-Path -LiteralPath $openCvThirdParty -PathType Container) {
        Copy-Item -LiteralPath $openCvThirdParty -Destination (Join-Path $licenses 'OpenCV-3rdparty') -Recurse
    }
    foreach ($package in 'opencv4', 'libjpeg-turbo', 'libpng', 'zlib') {
        $copyright = Join-Path $sdk.OpenCVDir "..\$package\copyright"   # vcpkg layout
        if (Test-Path -LiteralPath $copyright -PathType Leaf) {
            Copy-Item -LiteralPath $copyright -Destination (Join-Path $licenses "$package.txt") -Force
        }
    }

    $size = (Get-ChildItem -LiteralPath $runtime -File | Measure-Object -Property Length -Sum).Sum
    Write-GideonJson ([ordered]@{
        lege_rev = $pin.Rev
        tensorrt = $trt.Version
        cuda = $cudaVersion
        opencv = $sdk.OpenCVDir
        cuda_architectures = $CudaArchitectures
        builder_resources = @($builders | ForEach-Object { $_.Name })
        imported_dlls = $closure
        runtime_bytes = $size
    }) $record
    Write-Host ("TurboOCR payload ready: {0} ({1:N0} MB of runtime DLLs)" -f $payload, ($size / 1MB))
    return $payload
}

# NVIDIA publishes the TensorRT runtime per CUDA major version as a wheel on
# its public package index, with no login, and the index page carries each
# file's SHA-256. The wheel (about 2 GB, every GPU generation's builder) is
# cached in <sdk root>\downloads and checked against that hash.
function Get-TensorRTWheel {
    param([string]$Version, [int]$CudaMajor)
    $package = "tensorrt-cu$CudaMajor-libs"
    $name = "tensorrt_cu${CudaMajor}_libs-$Version-py3-none-win_amd64.whl"
    $index = "https://pypi.nvidia.com/$package/"
    $page = (Invoke-WebRequest -UseBasicParsing -Uri $index).Content
    $match = [regex]::Match($page, [regex]::Escape($name) + '#sha256=([0-9a-f]{64})')
    if (-not $match.Success) {
        throw "NVIDIA's index $index lists no ${name}: is TensorRT $Version published for CUDA $CudaMajor?"
    }
    $sha256 = $match.Groups[1].Value
    $path = Join-Path $SdkRoot "downloads\$name"
    $verified = (Test-Path -LiteralPath $path -PathType Leaf) -and
        ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() -eq $sha256)
    if (-not $verified) {
        New-Item -ItemType Directory -Path (Split-Path -Parent $path) -Force | Out-Null
        Write-Host "Downloading $name from NVIDIA (about 2 GB, once)..."
        # -C - resumes an interrupted download of the .part file.
        Invoke-Native (Join-Path $env:SystemRoot 'System32\curl.exe') @(
            '-L', '-sS', '--fail', '--retry', '3', '-C', '-', '--output', "$path.part", "$index$name"
        ) "Downloading $name"
        $actual = (Get-FileHash -LiteralPath "$path.part" -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $sha256) {
            Remove-Item -LiteralPath "$path.part" -Force
            throw "$name does not match the SHA-256 NVIDIA's index publishes ($actual, expected $sha256)"
        }
        Move-Item -LiteralPath "$path.part" -Destination $path -Force
    }
    return [pscustomobject]@{
        Url = "$index$name"
        Path = $path
        Sha256 = $sha256
        Size = (Get-Item -LiteralPath $path).Length
    }
}

# CUDA 13 needs the R580 display-driver branch or newer, CUDA 12 R525.
$minimumDriverForCuda = @{ 12 = 525; 13 = 580 }

# Puts the wheel's own TensorRT DLLs into the pack's runtime\ in place of the
# SDK's (so the doctor tests what users will run), and returns the lock that
# pins them and every engine builder the wheel has, by size and SHA-256.
function Use-TensorRTWheelRuntime {
    param([string]$PackDirectory, [string]$PackRelative, [string]$Version, [int]$CudaMajor)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $wheel = Get-TensorRTWheel $Version $CudaMajor
    $runtime = Join-Path $PackDirectory 'runtime'
    $archive = [IO.Compression.ZipFile]::OpenRead($wheel.Path)
    try {
        $members = @{}
        foreach ($entry in $archive.Entries) {
            if ($entry.FullName -match '^tensorrt_libs/([^/]+\.dll)$') { $members[$Matches[1]] = $entry }
        }
        $runtimeNames = @(Get-ChildItem -LiteralPath $runtime -File | Where-Object { $members.ContainsKey($_.Name) } |
            ForEach-Object { $_.Name })
        if (-not ($runtimeNames | Where-Object { $_ -match '^nvinfer_\d+\.dll$' })) {
            throw "The TurboOCR payload's runtime\ has no nvinfer DLL that $($wheel.Url) also carries"
        }
        $builderNames = @($members.Keys | Where-Object { $_ -match '^nvinfer_builder_resource_(sm\d+|ptx)_\d+\.dll$' } | Sort-Object)
        $files = foreach ($name in @($runtimeNames | Where-Object { $_ -notmatch '^nvinfer_builder_resource' }) + $builderNames) {
            $entry = $members[$name]
            $architecture = $null
            if ($name -match '^nvinfer_builder_resource_(sm\d+|ptx)_\d+\.dll$') { $architecture = $Matches[1] }
            $hasher = [Security.Cryptography.SHA256]::Create()
            $stream = $entry.Open()
            try {
                $sha256 = ([BitConverter]::ToString($hasher.ComputeHash($stream))).Replace('-', '').ToLowerInvariant()
            } finally {
                $stream.Dispose()
                $hasher.Dispose()
            }
            if ($runtimeNames -contains $name) {
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $runtime $name), $true)
            }
            [ordered]@{
                member = $entry.FullName
                path = "$PackRelative/runtime/$name"
                size = [UInt64]$entry.Length
                compressed_size = [UInt64]$entry.CompressedLength
                sha256 = $sha256
                architecture = $architecture
            }
        }
    } finally {
        $archive.Dispose()
    }
    Write-Host "Using TensorRT $Version from $($wheel.Url) (runtime replaced with the wheel's DLLs)"
    return [ordered]@{
        schema_version = 1
        tensorrt_version = $Version
        cuda_major = $CudaMajor
        minimum_driver_major = $minimumDriverForCuda[$CudaMajor]
        source = [ordered]@{ url = $wheel.Url; size = [UInt64]$wheel.Size; sha256 = $wheel.Sha256 }
        pack = $PackRelative
        license_url = 'https://docs.nvidia.com/deeplearning/tensorrt/latest/reference/sla.html'
        files = @($files)
    }
}

# --- Output directory -----------------------------------------------------------
# A directory being staged carries this marker until it is finished, so
# -ReplaceOutput can also clear one a failed run left behind, and nothing else.
$stagingMarker = '.gideon-staging'
if (Test-Path -LiteralPath $OutputDirectory) {
    if (Get-ChildItem -LiteralPath $OutputDirectory -Force | Select-Object -First 1) {
        if (-not $ReplaceOutput) {
            throw "Output directory must be empty: $OutputDirectory (pass -ReplaceOutput to restage an earlier package there)"
        }
        $earlier = @('package-manifest.json', $stagingMarker) | Where-Object {
            Test-Path -LiteralPath (Join-Path $OutputDirectory $_) -PathType Leaf
        }
        if (-not $earlier) {
            throw "-ReplaceOutput clears only an earlier staged package, and $OutputDirectory does not look like one"
        }
        Remove-Item -LiteralPath $OutputDirectory -Recurse -Force
        New-Item -ItemType Directory -Path $OutputDirectory | Out-Null
    }
} else {
    New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
}
$OutputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path
New-Item -ItemType File -Path (Join-Path $OutputDirectory $stagingMarker) | Out-Null

# --- OCR payload (nvidia) ---------------------------------------------------------
$resolvedPacks = @($ModelPacks | ForEach-Object {
    Resolve-RequiredDirectory $_ 'Evidence TensorRT model pack'
})
$turboTensorRt = $null
$turboLicenses = $null
if ($Flavor -eq 'nvidia') {
    if (-not $TurboOcrPayload) {
        $TurboOcrPayload = Build-TurboOcrPayload
    }
    $TurboOcrPayload = Resolve-RequiredDirectory $TurboOcrPayload 'TurboOCR TensorRT payload'
    $nested = Join-Path $TurboOcrPayload 'tensorrt'
    $turboTensorRt = if (Test-Path -LiteralPath $nested -PathType Container) { $nested } else { $TurboOcrPayload }
    if (-not (Test-Path -LiteralPath (Join-Path $turboTensorRt 'bin\turboocr-text.exe') -PathType Leaf)) {
        throw "TurboOCR TensorRT payload has no bin\turboocr-text.exe: $turboTensorRt"
    }
    foreach ($candidate in @(
        (Join-Path $TurboOcrPayload 'licenses'),
        (Join-Path (Split-Path -Parent $turboTensorRt) 'licenses')
    )) {
        if (-not $turboLicenses -and (Test-Path -LiteralPath $candidate -PathType Container)) {
            $turboLicenses = $candidate
        }
    }
    if (-not $bundledTensorRtVersion) {
        $record = Join-Path $TurboOcrPayload 'turboocr-build.json'
        if (Test-Path -LiteralPath $record -PathType Leaf) {
            $bundledTensorRtVersion = (Get-Content -Raw -LiteralPath $record | ConvertFrom-Json).tensorrt
        } else {
            $nvinfer = Get-ChildItem -LiteralPath (Join-Path $turboTensorRt 'runtime') -Filter 'nvinfer_*.dll' -File |
                Where-Object { $_.Name -match '^nvinfer_(\d+)\.dll$' } | Select-Object -First 1
            if ($nvinfer -and $nvinfer.Name -match '^nvinfer_(\d+)\.dll$') { $bundledTensorRtVersion = $Matches[1] }
        }
    }
}
if (-not $TensorRTVersion) {
    $TensorRTVersion = if ($bundledTensorRtVersion) { $bundledTensorRtVersion } else { '10' }
}
if (-not $Gpu) {
    $detected = @(Get-NvidiaGpu) | Select-Object -First 1
    $Gpu = if ($detected) { $detected.Name } else { 'NVIDIA GPU' }
}

# --- Gideon's own binaries ----------------------------------------------------------
if (-not $SkipBuild) {
    Push-Location $workspaceRoot
    try {
        $gideonFeatures = if ($Dev) { 'gui-liminal,dev' } else { 'gui-liminal' }
        Invoke-Native cargo @('build', '--release', '-p', 'gideon', '--features', $gideonFeatures, '--bin', 'gideon', '--bin', 'gideon-desktop') 'Gideon release build'
        Invoke-Native cargo @('build', '--release', '-p', 'evidence-document', '-p', 'evidence-audio', '-p', 'evidence-video') 'Adapter release build'
        Invoke-Native cargo @('build', '--release', '-p', 'evidence-trt') 'Broker & worker release build'
        if ($Flavor -eq 'nvidia') {
            Build-LegeOcr
        }
    }
    finally {
        Pop-Location
    }
}

# --- Native sherpa-onnx, parakeet-tdt-0.6b-v3 weights, and LGPL ffmpeg/ffprobe ------
$script:SherpaVersion = 'v2.0.3'
$script:SherpaArchiveUrl = "https://github.com/k2-fsa/sherpa-onnx/releases/download/$($script:SherpaVersion)/sherpa-onnx-$($script:SherpaVersion)-win-x64-shared-MD-Release-no-tts.tar.bz2"
$script:SherpaArchiveSha256 = '88adaac47d3b3fe5b341634fd17f8287340d1b99e23ba1b5a57ffc0a2a38d0bc'
$script:ParakeetHfRev = 'ed5d745623472f97cfc2e6c2916ee248798fc5a8'
$script:ParakeetHfBase = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/$($script:ParakeetHfRev)"
$script:Siglip2HfRev = '99f5d40afb5331b81eecee4bb02c360fbb9cdf8a'
$script:Siglip2HfBase = "https://huggingface.co/onnx-community/siglip2-base-patch16-384-ONNX/resolve/$($script:Siglip2HfRev)"
$script:DiarizeSegHfRev = '9403a6902bb58e3d5ae8c7e77c3422de279db2e0'
$script:DiarizeSegHfUrl = "https://huggingface.co/csukuangfj/sherpa-onnx-pyannote-segmentation-3-0/resolve/$($script:DiarizeSegHfRev)/model.onnx"
$script:DiarizeSegTarUrl = 'https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2'
$script:DiarizeEmbUrl = 'https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx'
$script:FfmpegArchiveUrl = 'https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip'

function Resolve-SherpaOnnxBinDir {
    if ($SherpaOnnxDir) {
        $dir = Resolve-RequiredDirectory $SherpaOnnxDir 'sherpa-onnx'
        $nested = Join-Path $dir 'bin'
        if (Test-Path -LiteralPath (Join-Path $nested 'sherpa-onnx-offline.exe') -PathType Leaf) { return $nested }
        if (Test-Path -LiteralPath (Join-Path $dir 'sherpa-onnx-offline.exe') -PathType Leaf) { return $dir }
        throw "sherpa-onnx-offline.exe not found in $dir"
    }
    $targetDir = Join-Path $SdkRoot "sherpa-onnx-$($script:SherpaVersion)"
    $binDir = Join-Path $targetDir 'bin'
    if (Test-Path -LiteralPath (Join-Path $binDir 'sherpa-onnx-offline.exe') -PathType Leaf) {
        return $binDir
    }
    $downloads = Join-Path $SdkRoot 'downloads'
    New-Item -ItemType Directory -Path $downloads, $targetDir -Force | Out-Null
    $archive = Join-Path $downloads "sherpa-onnx-$($script:SherpaVersion)-win-x64-shared-MD-Release-no-tts.tar.bz2"
    if (-not (Test-Path -LiteralPath $archive -PathType Leaf)) {
        Write-Host "Downloading sherpa-onnx $($script:SherpaVersion) Windows binaries..."
        Invoke-Native curl.exe @('-fsSL', '-o', $archive, $script:SherpaArchiveUrl) 'sherpa-onnx download'
    }
    $actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $script:SherpaArchiveSha256) {
        throw "sherpa-onnx archive SHA-256 mismatch: got $actual, expected $($script:SherpaArchiveSha256)"
    }
    Invoke-Native tar @('-xjf', $archive, '-C', $targetDir, '--strip-components=1') 'sherpa-onnx extract'
    return $binDir
}

function Resolve-SpeechModelDir {
    if ($SpeechModelDir) {
        return (Resolve-RequiredDirectory $SpeechModelDir 'Parakeet speech model')
    }
    $dir = Join-Path $SdkRoot 'models\sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8'
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    foreach ($name in 'encoder.int8.onnx', 'decoder.int8.onnx', 'joiner.int8.onnx', 'tokens.txt') {
        $dest = Join-Path $dir $name
        if (-not (Test-Path -LiteralPath $dest -PathType Leaf)) {
            Write-Host "Downloading $name from Hugging Face ($($script:ParakeetHfRev))..."
            Invoke-Native curl.exe @('-fsSL', '-o', $dest, "$($script:ParakeetHfBase)/$name") "Parakeet $name download"
        }
    }
    return $dir
}

function Resolve-VisualModelDir {
    if ($VisualModelDir) {
        return (Resolve-RequiredDirectory $VisualModelDir 'SigLIP 2 visual model')
    }
    $dir = Join-Path $SdkRoot 'models\siglip2-base-patch16-384-onnx'
    $onnxDir = Join-Path $dir 'onnx'
    New-Item -ItemType Directory -Path $onnxDir -Force | Out-Null
    foreach ($rel in 'onnx/vision_model_int8.onnx', 'onnx/text_model_int8.onnx', 'tokenizer.json') {
        $dest = Join-Path $dir ($rel.Replace('/', '\'))
        if (-not (Test-Path -LiteralPath $dest -PathType Leaf)) {
            Write-Host "Downloading $rel from Hugging Face ($($script:Siglip2HfRev))..."
            Invoke-Native curl.exe @('-fsSL', '-o', $dest, "$($script:Siglip2HfBase)/$rel") "SigLIP 2 $rel download"
        }
    }
    return $dir
}

function Resolve-DiarizationModelDir {
    if ($DiarizationModelDir) {
        return (Resolve-RequiredDirectory $DiarizationModelDir 'Speaker diarization models')
    }
    $dir = Join-Path $SdkRoot 'models\speaker-turns'
    $downloads = Join-Path $SdkRoot 'downloads'
    New-Item -ItemType Directory -Path $dir, $downloads -Force | Out-Null
    $segPath = Join-Path $dir 'segmentation.onnx'
    if (-not (Test-Path -LiteralPath $segPath -PathType Leaf)) {
        $segTar = Join-Path $downloads 'sherpa-onnx-pyannote-segmentation-3-0.tar.bz2'
        if (-not (Test-Path -LiteralPath $segTar -PathType Leaf)) {
            Write-Host 'Downloading PyAnnote Segmentation 3.0 ONNX...'
            Invoke-Native curl.exe @('-fsSL', '-o', $segTar, $script:DiarizeSegTarUrl) 'PyAnnote segmentation download'
        }
        $tmp = Join-Path $dir 'pyannote-seg-tmp'
        New-Item -ItemType Directory -Path $tmp -Force | Out-Null
        Invoke-Native tar @('-xjf', $segTar, '-C', $tmp, '--strip-components=1') 'PyAnnote segmentation extract'
        Copy-Item -LiteralPath (Join-Path $tmp 'model.onnx') -Destination $segPath -Force
        Remove-Item -LiteralPath $tmp -Recurse -Force
    }
    $embPath = Join-Path $dir 'embedding.onnx'
    if (-not (Test-Path -LiteralPath $embPath -PathType Leaf)) {
        Write-Host 'Downloading WeSpeaker ResNet34-LM ONNX...'
        Invoke-Native curl.exe @('-fsSL', '-o', $embPath, $script:DiarizeEmbUrl) 'WeSpeaker embedding download'
    }
    return $dir
}

function Resolve-FfmpegBinDir {
    if ($FfmpegDir) {
        $dir = Resolve-RequiredDirectory $FfmpegDir 'LGPL FFmpeg'
        $nested = Join-Path $dir 'bin'
        if (Test-Path -LiteralPath (Join-Path $nested 'ffmpeg.exe') -PathType Leaf) { return $nested }
        if (Test-Path -LiteralPath (Join-Path $dir 'ffmpeg.exe') -PathType Leaf) { return $dir }
        throw "ffmpeg.exe not found in $dir"
    }
    $targetDir = Join-Path $SdkRoot 'ffmpeg-lgpl-shared'
    $binDir = Join-Path $targetDir 'bin'
    if (Test-Path -LiteralPath (Join-Path $binDir 'ffmpeg.exe') -PathType Leaf) {
        return $binDir
    }
    $downloads = Join-Path $SdkRoot 'downloads'
    New-Item -ItemType Directory -Path $downloads, $targetDir -Force | Out-Null
    $archive = Join-Path $downloads 'ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip'
    if (-not (Test-Path -LiteralPath $archive -PathType Leaf)) {
        Write-Host 'Downloading LGPL shared FFmpeg for Windows...'
        Invoke-Native curl.exe @('-fsSL', '-o', $archive, $script:FfmpegArchiveUrl) 'LGPL FFmpeg download'
    }
    Invoke-Native tar @('-xf', $archive, '-C', $targetDir, '--strip-components=1') 'LGPL FFmpeg extract'
    return $binDir
}

function Resolve-MpcHcDir {
    if ($MpcHcDir) {
        $dir = Resolve-RequiredDirectory $MpcHcDir 'Portable MPC-HC'
        if (-not (Test-Path -LiteralPath (Join-Path $dir 'mpc-hc64.exe') -PathType Leaf)) {
            throw "mpc-hc64.exe not found in $dir"
        }
        return $dir
    }
    $targetDir = Join-Path $SdkRoot 'mpc-hc'
    if (Test-Path -LiteralPath (Join-Path $targetDir 'mpc-hc64.exe') -PathType Leaf) {
        return $targetDir
    }
    if (-not $IncludeVideoPlayer) {
        return $null
    }
    $downloads = Join-Path $SdkRoot 'downloads'
    New-Item -ItemType Directory -Path $downloads, $targetDir -Force | Out-Null
    $archive = Join-Path $downloads 'mpc-hc-x64-portable.zip'
    if (-not (Test-Path -LiteralPath $archive -PathType Leaf)) {
        Write-Host 'Downloading portable clsid2/mpc-hc (with built-in LAV Filters, GPLv3)...'
        Invoke-Native curl.exe @('-fsSL', '-o', $archive, $MpcHcArchiveUrl) 'Portable MPC-HC download'
    }
    Invoke-Native tar @('-xf', $archive, '-C', $targetDir) 'Portable MPC-HC extract'
    if (-not (Test-Path -LiteralPath (Join-Path $targetDir 'mpc-hc64.exe') -PathType Leaf)) {
        throw "Extracted MPC-HC archive did not contain mpc-hc64.exe in $targetDir"
    }
    return $targetDir
}

$sherpaBinDir = Resolve-SherpaOnnxBinDir
$speechModelDir = Resolve-SpeechModelDir
$visualModelDir = Resolve-VisualModelDir
$diarizeModelDir = Resolve-DiarizationModelDir
$ffmpegBinDir = Resolve-FfmpegBinDir
$mpcHcStageSource = Resolve-MpcHcDir

# Rust's MSVC target links the C runtime dynamically, so every one of our .exe
# files imports VCRUNTIME140.dll. A PC that never installed the Visual C++
# Redistributable has none, and nothing would start: ship it app-locally,
# beside each directory of executables.
$vcRuntimeFiles = @(Get-ChildItem -LiteralPath (Find-VCRuntimeDirectory $VCRuntimeDir (Find-VisualStudioCpp)) -Filter '*.dll' -File)
function Add-VCRuntimeBeside {
    param([string]$Directory)
    foreach ($file in $vcRuntimeFiles) {
        if (-not (Test-Path -LiteralPath (Join-Path $Directory $file.Name))) {
            Copy-Item -LiteralPath $file.FullName -Destination $Directory
        }
    }
}

$binaryDirectory = Join-Path $OutputDirectory 'bin'
$modelDirectory = Join-Path $OutputDirectory 'models'
$licensesDirectory = Join-Path $OutputDirectory 'licenses'
New-Item -ItemType Directory -Path $binaryDirectory, $modelDirectory, $licensesDirectory | Out-Null

foreach ($binary in @(
    'gideon.exe',
    'gideon-desktop.exe',
    'evidence-document.exe',
    'evidence-audio.exe',
    'evidence-video.exe',
    'evidence-trt-broker.exe'
)) {
    Copy-RequiredFile (Join-Path $workspaceRoot "target\release\$binary") $binaryDirectory
}
# Bundle LGPL ffmpeg + ffprobe + their shared libraries (omitting ffplay.exe).
Copy-RequiredFile (Join-Path $ffmpegBinDir 'ffmpeg.exe') $binaryDirectory
Copy-RequiredFile (Join-Path $ffmpegBinDir 'ffprobe.exe') $binaryDirectory
Get-ChildItem -LiteralPath $ffmpegBinDir -Filter '*.dll' -File |
    Copy-Item -Destination $binaryDirectory
$ffmpegLicense = Join-Path (Split-Path -Parent $ffmpegBinDir) 'LICENSE.txt'
if (Test-Path -LiteralPath $ffmpegLicense -PathType Leaf) {
    Copy-Item -LiteralPath $ffmpegLicense -Destination (Join-Path $licensesDirectory 'FFmpeg-LGPL-LICENSE.txt')
}

# Optionally bundle standalone portable clsid2/mpc-hc (includes built-in LAV Filters,
# GPLv3; zero system DirectShow/registry pollution, zero admin rights needed).
if ($mpcHcStageSource) {
    $mpcDest = Join-Path $binaryDirectory 'mpc-hc'
    New-Item -ItemType Directory -Path $mpcDest -Force | Out-Null
    Copy-Item -Path (Join-Path $mpcHcStageSource '*') -Destination $mpcDest -Recurse -Force
    $mpcLicense = Join-Path $mpcHcStageSource 'COPYING.txt'
    if (Test-Path -LiteralPath $mpcLicense -PathType Leaf) {
        Copy-Item -LiteralPath $mpcLicense -Destination (Join-Path $licensesDirectory 'MPC-HC-GPL-LICENSE.txt')
    }
}

Add-VCRuntimeBeside $binaryDirectory
Copy-RequiredFile (Join-Path $workspaceRoot 'LICENSE') $OutputDirectory
Copy-RequiredFile (Join-Path $workspaceRoot 'README.md') $OutputDirectory

$seenIds = @{}

# --- Native CPU speech pack (both CPU and NVIDIA editions) --------------------------
$speechPackId = 'parakeet-tdt-0.6b-v3'
$speechPack = Join-Path $modelDirectory $speechPackId
$speechBin = Join-Path $speechPack 'bin'
$speechModelsDir = Join-Path $speechPack 'models'
New-Item -ItemType Directory -Path $speechBin, $speechModelsDir -Force | Out-Null

Copy-RequiredFile (Join-Path $workspaceRoot 'target\release\evidence-trt-speech-worker.exe') $speechBin
Copy-RequiredFile (Join-Path $sherpaBinDir 'sherpa-onnx-offline.exe') $speechBin
# Ship onnxruntime.dll directly beside sherpa-onnx-offline.exe in bin\ so Windows
# always loads our bundled ORT before C:\Windows\System32\onnxruntime.dll.
Get-ChildItem -LiteralPath $sherpaBinDir -Filter '*.dll' -File |
    Copy-Item -Destination $speechBin
Add-VCRuntimeBeside $speechBin

$speechWeightFiles = @(
    @{ Name = 'encoder.int8.onnx'; Role = 'encoder' },
    @{ Name = 'decoder.int8.onnx'; Role = 'decoder' },
    @{ Name = 'joiner.int8.onnx';  Role = 'joiner'  }
)
foreach ($f in @('encoder.int8.onnx', 'decoder.int8.onnx', 'joiner.int8.onnx', 'tokens.txt')) {
    Copy-RequiredFile (Join-Path $speechModelDir $f) $speechModelsDir
}
$speechHashes = @('encoder.int8.onnx', 'decoder.int8.onnx', 'joiner.int8.onnx', 'tokens.txt') | ForEach-Object {
    (Get-FileHash -LiteralPath (Join-Path $speechModelsDir $_) -Algorithm SHA256).Hash.ToLowerInvariant()
}
$speechRevHasher = [System.Security.Cryptography.SHA256]::Create()
try {
    $speechRevision = ([System.BitConverter]::ToString(
        $speechRevHasher.ComputeHash([Text.Encoding]::UTF8.GetBytes(($speechHashes -join ':')))
    )).Replace('-', '').ToLowerInvariant()
} finally {
    $speechRevHasher.Dispose()
}

function Write-SpeechPackManifest {
    $selfPath = Join-Path $speechPack 'manifest.json'
    $artifacts = Get-ChildItem -LiteralPath $speechPack -File -Recurse |
        Where-Object { $_.FullName -ne $selfPath } | Sort-Object FullName | ForEach-Object {
        $relative = $_.FullName.Substring($speechPack.Length + 1).Replace('\', '/')
        $role = switch ($relative) {
            'bin/evidence-trt-speech-worker.exe' { 'worker'; break }
            'bin/sherpa-onnx-offline.exe' { 'native_worker'; break }
            'models/encoder.int8.onnx' { 'encoder'; break }
            'models/decoder.int8.onnx' { 'decoder'; break }
            'models/joiner.int8.onnx' { 'joiner'; break }
            'models/tokens.txt' { 'tokens'; break }
            default { 'runtime' }
        }
        [ordered]@{
            role = $role
            path = $relative
            sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        }
    }
    $manifest = [ordered]@{
        schema_version = 1
        id = $speechPackId
        revision = $speechRevision
        provider = 'NVIDIA/sherpa-onnx'
        license = 'CC-BY-4.0 / Apache-2.0'
        runtime = 'native_cpu'
        worker = 'bin/evidence-trt-speech-worker.exe'
        worker_args = @(
            'serve',
            '--engine', 'bin/sherpa-onnx-offline.exe',
            '--encoder', 'models/encoder.int8.onnx',
            '--decoder', 'models/decoder.int8.onnx',
            '--joiner', 'models/joiner.int8.onnx',
            '--tokens', 'models/tokens.txt',
            '--runtime-dir', 'bin'
        )
        operations = @('transcribe_audio')
        estimated_vram_bytes = [UInt64]2147483648
        artifacts = @($artifacts)
    }
    Write-GideonJson $manifest $selfPath 6
}
Write-SpeechPackManifest
$seenIds[$speechPackId] = $true

[IO.File]::WriteAllText((Join-Path $licensesDirectory 'Speech-Models-NOTICE.txt'), (
    "Gideon uses sherpa-onnx (Apache-2.0) and NVIDIA parakeet-tdt-0.6b-v3 int8 ONNX weights (CC-BY-4.0, " +
    "https://creativecommons.org/licenses/by/4.0/) exported by the sherpa-onnx project " +
    "($($script:ParakeetHfBase)).`r`n"), [Text.UTF8Encoding]::new($false))

if (-not $SkipDoctor) {
    $savedPathSpeech = $env:PATH
    $env:PATH = @(
        (Join-Path $env:SystemRoot 'System32'),
        $env:SystemRoot,
        (Join-Path $env:SystemRoot 'System32\Wbem'),
        (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0')
    ) -join ';'
    try {
        Invoke-Native (Join-Path $binaryDirectory 'evidence-trt-broker.exe') @(
            'doctor', '--models', $modelDirectory,
            '--vram-budget', '0',
            '--gpu', 'none',
            '--tensorrt-version', 'none',
            '--model', $speechPackId
        ) 'Packaged native CPU speech doctor'
    }
    finally {
        $env:PATH = $savedPathSpeech
    }
}

if ($SpeechRuntime -eq 'download') {
    $lockFiles = @()
    foreach ($entry in $speechWeightFiles) {
        $localPath = Join-Path $speechModelsDir $entry.Name
        $item = Get-Item -LiteralPath $localPath
        $hash = (Get-FileHash -LiteralPath $localPath -Algorithm SHA256).Hash.ToLowerInvariant()
        $lockFiles += [ordered]@{
            role = $entry.Role
            url = "$($script:ParakeetHfBase)/$($entry.Name)"
            path = "models/$speechPackId/models/$($entry.Name)"
            size = [UInt64]$item.Length
            sha256 = $hash
        }
        Remove-Item -LiteralPath $localPath -Force
    }
    Write-SpeechPackManifest
    $speechLock = [ordered]@{
        schema_version = 1
        model_id = $speechPackId
        revision = $speechRevision
        pack = "models/$speechPackId"
        license = 'CC-BY-4.0'
        license_url = 'https://creativecommons.org/licenses/by/4.0/'
        files = @($lockFiles)
    }
    Write-GideonJson $speechLock (Join-Path $OutputDirectory 'speech-runtime-lock.json') 6
}

# --- Native CPU visual finder pack (both CPU and NVIDIA editions) -------------------
$visualPackId = 'siglip2-base-patch16-384'
$visualPack = Join-Path $modelDirectory $visualPackId
$visualBin = Join-Path $visualPack 'bin'
$visualModelSubdir = Join-Path $visualPack 'model'
New-Item -ItemType Directory -Path $visualBin, $visualModelSubdir -Force | Out-Null

Copy-RequiredFile (Join-Path $workspaceRoot 'target\release\evidence-trt-embed-worker.exe') $visualBin
# Ship onnxruntime.dll directly beside evidence-trt-embed-worker.exe in bin\ so
# ort::init_from loads our bundled ORT and never touches System32\onnxruntime.dll.
Copy-RequiredFile (Join-Path $sherpaBinDir 'onnxruntime.dll') $visualBin
$ortProvidersShared = Join-Path $sherpaBinDir 'onnxruntime_providers_shared.dll'
if (Test-Path -LiteralPath $ortProvidersShared -PathType Leaf) {
    Copy-Item -LiteralPath $ortProvidersShared -Destination $visualBin
}
Add-VCRuntimeBeside $visualBin

$visualWeightFiles = @(
    @{ Source = 'onnx\vision_model_int8.onnx'; HfPath = 'onnx/vision_model_int8.onnx'; Name = 'vision_model_int8.onnx'; Role = 'vision_encoder' },
    @{ Source = 'onnx\text_model_int8.onnx';   HfPath = 'onnx/text_model_int8.onnx';   Name = 'text_model_int8.onnx';   Role = 'text_encoder' },
    @{ Source = 'tokenizer.json';              HfPath = 'tokenizer.json';              Name = 'tokenizer.json';         Role = 'tokenizer' }
)
foreach ($entry in $visualWeightFiles) {
    Copy-RequiredFile (Join-Path $visualModelDir $entry.Source) (Join-Path $visualModelSubdir $entry.Name)
}
$visualHashes = $visualWeightFiles | ForEach-Object {
    (Get-FileHash -LiteralPath (Join-Path $visualModelSubdir $_.Name) -Algorithm SHA256).Hash.ToLowerInvariant()
}
$visualRevHasher = [System.Security.Cryptography.SHA256]::Create()
try {
    $visualRevision = ([System.BitConverter]::ToString(
        $visualRevHasher.ComputeHash([Text.Encoding]::UTF8.GetBytes(($visualHashes -join ':')))
    )).Replace('-', '').ToLowerInvariant()
} finally {
    $visualRevHasher.Dispose()
}

function Write-VisualPackManifest {
    $selfPath = Join-Path $visualPack 'manifest.json'
    $artifacts = Get-ChildItem -LiteralPath $visualPack -File -Recurse |
        Where-Object { $_.FullName -ne $selfPath } | Sort-Object FullName | ForEach-Object {
        $relative = $_.FullName.Substring($visualPack.Length + 1).Replace('\', '/')
        $role = switch ($relative) {
            'bin/evidence-trt-embed-worker.exe' { 'worker'; break }
            'model/vision_model_int8.onnx' { 'vision_encoder'; break }
            'model/text_model_int8.onnx' { 'text_encoder'; break }
            'model/tokenizer.json' { 'tokenizer'; break }
            default { 'runtime' }
        }
        [ordered]@{
            role = $role
            path = $relative
            sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        }
    }
    $manifest = [ordered]@{
        schema_version = 1
        id = $visualPackId
        revision = $visualRevision
        provider = 'Google/onnx-community'
        license = 'Apache-2.0'
        runtime = 'native_cpu'
        worker = 'bin/evidence-trt-embed-worker.exe'
        worker_args = @(
            'serve',
            '--vision', 'model/vision_model_int8.onnx',
            '--text', 'model/text_model_int8.onnx',
            '--tokenizer', 'model/tokenizer.json',
            '--ort-dll', 'bin/onnxruntime.dll'
        )
        operations = @('embed_image', 'embed_text')
        estimated_vram_bytes = [UInt64]1610612736
        artifacts = @($artifacts)
    }
    Write-GideonJson $manifest $selfPath 6
}
Write-VisualPackManifest
$seenIds[$visualPackId] = $true

[IO.File]::WriteAllText((Join-Path $licensesDirectory 'Visual-Finder-NOTICE.txt'), (
    "Gideon uses Google SigLIP 2 (siglip2-base-patch16-384) int8 ONNX weights (Apache-2.0, " +
    "https://www.apache.org/licenses/LICENSE-2.0) exported by onnx-community " +
    "($($script:Siglip2HfBase)) and ONNX Runtime (MIT).`r`n"), [Text.UTF8Encoding]::new($false))

if (-not $SkipDoctor) {
    $savedPathVisual = $env:PATH
    $env:PATH = @(
        (Join-Path $env:SystemRoot 'System32'),
        $env:SystemRoot,
        (Join-Path $env:SystemRoot 'System32\Wbem'),
        (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0')
    ) -join ';'
    try {
        Invoke-Native (Join-Path $binaryDirectory 'evidence-trt-broker.exe') @(
            'doctor', '--models', $modelDirectory,
            '--vram-budget', '0',
            '--gpu', 'none',
            '--tensorrt-version', 'none',
            '--model', $visualPackId
        ) 'Packaged native CPU visual finder doctor'
    }
    finally {
        $env:PATH = $savedPathVisual
    }
}

if ($VisualRuntime -eq 'download') {
    $visualLockFiles = @()
    foreach ($entry in $visualWeightFiles) {
        $localPath = Join-Path $visualModelSubdir $entry.Name
        $item = Get-Item -LiteralPath $localPath
        $hash = (Get-FileHash -LiteralPath $localPath -Algorithm SHA256).Hash.ToLowerInvariant()
        $visualLockFiles += [ordered]@{
            role = $entry.Role
            url = "$($script:Siglip2HfBase)/$($entry.HfPath)"
            path = "models/$visualPackId/model/$($entry.Name)"
            size = [UInt64]$item.Length
            sha256 = $hash
        }
        Remove-Item -LiteralPath $localPath -Force
    }
    Write-VisualPackManifest
    $visualLock = [ordered]@{
        schema_version = 1
        model_id = $visualPackId
        revision = $visualRevision
        pack = "models/$visualPackId"
        license = 'Apache-2.0'
        license_url = 'https://www.apache.org/licenses/LICENSE-2.0'
        files = @($visualLockFiles)
    }
    Write-GideonJson $visualLock (Join-Path $OutputDirectory 'visual-runtime-lock.json') 6
}

# --- Native CPU speaker diarization pack (both CPU and NVIDIA editions) -------------
$diarizePackId = 'speaker-turns'
$diarizePack = Join-Path $modelDirectory $diarizePackId
$diarizeBin = Join-Path $diarizePack 'bin'
$diarizeModelsSubdir = Join-Path $diarizePack 'models'
New-Item -ItemType Directory -Path $diarizeBin, $diarizeModelsSubdir -Force | Out-Null

Copy-RequiredFile (Join-Path $workspaceRoot 'target\release\evidence-trt-diarize-worker.exe') $diarizeBin
Copy-RequiredFile (Join-Path $sherpaBinDir 'sherpa-onnx-offline-speaker-diarization.exe') $diarizeBin
Copy-RequiredFile (Join-Path $sherpaBinDir 'onnxruntime.dll') $diarizeBin
if (Test-Path -LiteralPath $ortProvidersShared -PathType Leaf) {
    Copy-Item -LiteralPath $ortProvidersShared -Destination $diarizeBin
}
Add-VCRuntimeBeside $diarizeBin

$diarizeClusterThreshold = '0.50'
$diarizeMinDurationOn = '0.30'
$diarizeMinDurationOff = '0.50'
$diarizeWeightFiles = @(
    @{ Name = 'segmentation.onnx'; Role = 'segmentation'; Url = $script:DiarizeSegHfUrl },
    @{ Name = 'embedding.onnx';    Role = 'embedding';    Url = $script:DiarizeEmbUrl }
)
foreach ($entry in $diarizeWeightFiles) {
    Copy-RequiredFile (Join-Path $diarizeModelDir $entry.Name) (Join-Path $diarizeModelsSubdir $entry.Name)
}
$diarizeHashes = $diarizeWeightFiles | ForEach-Object {
    (Get-FileHash -LiteralPath (Join-Path $diarizeModelsSubdir $_.Name) -Algorithm SHA256).Hash.ToLowerInvariant()
}
$diarizeRevHasher = [System.Security.Cryptography.SHA256]::Create()
try {
    $revSeed = ($diarizeHashes -join ':') + ":$diarizeClusterThreshold`:$diarizeMinDurationOn`:$diarizeMinDurationOff"
    $diarizeRevision = ([System.BitConverter]::ToString(
        $diarizeRevHasher.ComputeHash([Text.Encoding]::UTF8.GetBytes($revSeed))
    )).Replace('-', '').ToLowerInvariant()
} finally {
    $diarizeRevHasher.Dispose()
}

function Write-DiarizePackManifest {
    $selfPath = Join-Path $diarizePack 'manifest.json'
    $artifacts = Get-ChildItem -LiteralPath $diarizePack -File -Recurse |
        Where-Object { $_.FullName -ne $selfPath } | Sort-Object FullName | ForEach-Object {
        $relative = $_.FullName.Substring($diarizePack.Length + 1).Replace('\', '/')
        $role = switch ($relative) {
            'bin/evidence-trt-diarize-worker.exe' { 'worker'; break }
            'bin/sherpa-onnx-offline-speaker-diarization.exe' { 'native_worker'; break }
            'models/segmentation.onnx' { 'segmentation'; break }
            'models/embedding.onnx' { 'embedding'; break }
            default { 'runtime' }
        }
        [ordered]@{
            role = $role
            path = $relative
            sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        }
    }
    $manifest = [ordered]@{
        schema_version = 1
        id = $diarizePackId
        revision = $diarizeRevision
        provider = 'sherpa-onnx/pyannote+wespeaker'
        license = 'MIT / Apache-2.0 / CC-BY-4.0'
        runtime = 'native_cpu'
        worker = 'bin/evidence-trt-diarize-worker.exe'
        worker_args = @(
            'serve',
            '--engine', 'bin/sherpa-onnx-offline-speaker-diarization.exe',
            '--segmentation', 'models/segmentation.onnx',
            '--embedding', 'models/embedding.onnx',
            '--runtime-dir', 'bin',
            '--cluster-threshold', $diarizeClusterThreshold,
            '--min-duration-on', $diarizeMinDurationOn,
            '--min-duration-off', $diarizeMinDurationOff
        )
        operations = @('diarize_audio')
        estimated_vram_bytes = [UInt64]1073741824
        artifacts = @($artifacts)
    }
    Write-GideonJson $manifest $selfPath 6
}
Write-DiarizePackManifest
$seenIds[$diarizePackId] = $true

[IO.File]::WriteAllText((Join-Path $licensesDirectory 'Diarization-Models-NOTICE.txt'), (
    "Gideon uses sherpa-onnx (Apache-2.0), pyannote/segmentation-3.0 ONNX (MIT), and WeSpeaker " +
    "wespeaker_en_voxceleb_resnet34_LM ONNX (Apache-2.0 code; VoxCeleb weights CC-BY-4.0, " +
    "https://creativecommons.org/licenses/by/4.0/).`r`n"), [Text.UTF8Encoding]::new($false))

if (-not $SkipDoctor) {
    $savedPathDiarize = $env:PATH
    $env:PATH = @(
        (Join-Path $env:SystemRoot 'System32'),
        $env:SystemRoot,
        (Join-Path $env:SystemRoot 'System32\Wbem'),
        (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0')
    ) -join ';'
    try {
        Invoke-Native (Join-Path $binaryDirectory 'evidence-trt-broker.exe') @(
            'doctor', '--models', $modelDirectory,
            '--vram-budget', '0',
            '--gpu', 'none',
            '--tensorrt-version', 'none',
            '--model', $diarizePackId
        ) 'Packaged native CPU speaker diarization doctor'
    }
    finally {
        $env:PATH = $savedPathDiarize
    }
}

if ($DiarizationRuntime -eq 'download') {
    $diarizeLockFiles = @()
    foreach ($entry in $diarizeWeightFiles) {
        $localPath = Join-Path $diarizeModelsSubdir $entry.Name
        $item = Get-Item -LiteralPath $localPath
        $hash = (Get-FileHash -LiteralPath $localPath -Algorithm SHA256).Hash.ToLowerInvariant()
        $diarizeLockFiles += [ordered]@{
            role = $entry.Role
            url = $entry.Url
            path = "models/$diarizePackId/models/$($entry.Name)"
            size = [UInt64]$item.Length
            sha256 = $hash
        }
        Remove-Item -LiteralPath $localPath -Force
    }
    Write-DiarizePackManifest
    $diarizeLock = [ordered]@{
        schema_version = 1
        model_id = $diarizePackId
        revision = $diarizeRevision
        pack = "models/$diarizePackId"
        license = 'MIT / Apache-2.0 / CC-BY-4.0'
        license_url = 'https://creativecommons.org/licenses/by/4.0/'
        files = @($diarizeLockFiles)
    }
    Write-GideonJson $diarizeLock (Join-Path $OutputDirectory 'diarization-runtime-lock.json') 6
}

# --- Native CPU non-speech acoustic event pack (optional when .sdk cache is present) ---
$resolvedAcousticModelDir = if ($AcousticModelDir) { $AcousticModelDir } else { Join-Path $SdkRoot 'models\acoustic-events' }
$acousticModelFile = Join-Path $resolvedAcousticModelDir 'ced_small_int8.onnx'
$acousticLabelsFile = Join-Path $resolvedAcousticModelDir 'labels.json'
if ((Test-Path -LiteralPath $acousticModelFile -PathType Leaf) -and (Test-Path -LiteralPath $acousticLabelsFile -PathType Leaf)) {
    $acousticPackId = 'acoustic-events'
    $acousticPack = Join-Path $modelDirectory $acousticPackId
    $acousticBin = Join-Path $acousticPack 'bin'
    $acousticModelSubdir = Join-Path $acousticPack 'model'
    New-Item -ItemType Directory -Path $acousticBin, $acousticModelSubdir -Force | Out-Null

    Copy-RequiredFile (Join-Path $workspaceRoot 'target\release\evidence-trt-acoustic-worker.exe') $acousticBin
    Copy-RequiredFile (Join-Path $sherpaBinDir 'onnxruntime.dll') $acousticBin
    if (Test-Path -LiteralPath $ortProvidersShared -PathType Leaf) {
        Copy-Item -LiteralPath $ortProvidersShared -Destination $acousticBin
    }
    Add-VCRuntimeBeside $acousticBin

    Copy-RequiredFile $acousticModelFile (Join-Path $acousticModelSubdir 'ced_small_int8.onnx')
    Copy-RequiredFile $acousticLabelsFile (Join-Path $acousticModelSubdir 'labels.json')

    $acousticModelHash = (Get-FileHash -LiteralPath (Join-Path $acousticModelSubdir 'ced_small_int8.onnx') -Algorithm SHA256).Hash.ToLowerInvariant()
    $acousticLabelsHash = (Get-FileHash -LiteralPath (Join-Path $acousticModelSubdir 'labels.json') -Algorithm SHA256).Hash.ToLowerInvariant()
    $acousticRevHasher = [System.Security.Cryptography.SHA256]::Create()
    try {
        $acousticRevision = ([System.BitConverter]::ToString(
            $acousticRevHasher.ComputeHash([Text.Encoding]::UTF8.GetBytes("$acousticModelHash`:$acousticLabelsHash"))
        )).Replace('-', '').ToLowerInvariant()
    } finally {
        $acousticRevHasher.Dispose()
    }

    function Write-AcousticPackManifest {
        $selfPath = Join-Path $acousticPack 'manifest.json'
        $artifacts = Get-ChildItem -LiteralPath $acousticPack -File -Recurse |
            Where-Object { $_.FullName -ne $selfPath } | Sort-Object FullName | ForEach-Object {
            $relative = $_.FullName.Substring($acousticPack.Length + 1).Replace('\', '/')
            $role = switch ($relative) {
                'bin/evidence-trt-acoustic-worker.exe' { 'worker'; break }
                'model/ced_small_int8.onnx' { 'model'; break }
                'model/labels.json' { 'labels'; break }
                default { 'runtime' }
            }
            [ordered]@{
                role = $role
                path = $relative
                sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        }
        $manifest = [ordered]@{
            schema_version = 1
            id = $acousticPackId
            revision = $acousticRevision
            provider = 'onnxruntime/ced-small-audioset'
            license = 'Apache-2.0'
            runtime = 'native_cpu'
            worker = 'bin/evidence-trt-acoustic-worker.exe'
            worker_args = @(
                'serve',
                '--model', 'model/ced_small_int8.onnx',
                '--labels', 'model/labels.json',
                '--ort-dll', 'bin/onnxruntime.dll'
            )
            operations = @('tag_audio_events')
            estimated_vram_bytes = [UInt64]536870912
            artifacts = @($artifacts)
        }
        Write-GideonJson $manifest $selfPath 6
    }
    Write-AcousticPackManifest
    $seenIds[$acousticPackId] = $true

    [IO.File]::WriteAllText((Join-Path $licensesDirectory 'Acoustic-Models-NOTICE.txt'), (
        "Gideon uses CED-Small AudioSet ONNX (Apache-2.0) via ONNX Runtime for non-speech " +
        "acoustic event triage (sirens, gunshots, shouting, glass breaking, alarms, crying).`r`n"), [Text.UTF8Encoding]::new($false))

    if ($AcousticRuntime -eq 'download') {
        $prebuiltLock = Join-Path $resolvedAcousticModelDir 'acoustic-runtime-lock.json'
        if (Test-Path -LiteralPath $prebuiltLock -PathType Leaf) {
            Remove-Item -LiteralPath (Join-Path $acousticModelSubdir 'ced_small_int8.onnx') -Force
            Write-AcousticPackManifest
            Copy-Item -LiteralPath $prebuiltLock -Destination (Join-Path $OutputDirectory 'acoustic-runtime-lock.json') -Force
        }
    }
} else {
    Write-Host "Skipping acoustic-events pack (cache not found at $resolvedAcousticModelDir)."
}

# --- Bounded VLM scene skim pack (optional when .sdk cache is present) --------------
$resolvedCaptionModelDir = if ($CaptionModelDir) { $CaptionModelDir } else { Join-Path $SdkRoot 'models\vlm-scene' }
$resolvedLlamaDir = if ($LlamaServerDir) { $LlamaServerDir } else { Join-Path $SdkRoot 'llama-cpp' }
$llamaServerExe = Join-Path $resolvedLlamaDir 'llama-server.exe'
$captionGguf = Join-Path $resolvedCaptionModelDir 'qwen2.5-vl-3b-instruct-q4_k_m.gguf'
$captionMmproj = Join-Path $resolvedCaptionModelDir 'mmproj-f16.gguf'
if ((Test-Path -LiteralPath $llamaServerExe -PathType Leaf) -and (Test-Path -LiteralPath $captionGguf -PathType Leaf) -and (Test-Path -LiteralPath $captionMmproj -PathType Leaf)) {
    $captionPackId = 'vlm-scene'
    $captionPack = Join-Path $modelDirectory $captionPackId
    $captionBin = Join-Path $captionPack 'bin'
    $captionModelSubdir = Join-Path $captionPack 'model'
    New-Item -ItemType Directory -Path $captionBin, $captionModelSubdir -Force | Out-Null

    Copy-RequiredFile (Join-Path $workspaceRoot 'target\release\evidence-trt-caption-worker.exe') $captionBin
    Copy-RequiredFile $llamaServerExe $captionBin
    Get-ChildItem -LiteralPath $resolvedLlamaDir -Filter '*.dll' -File -ErrorAction SilentlyContinue | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination $captionBin -Force
    }
    Add-VCRuntimeBeside $captionBin

    Copy-RequiredFile $captionGguf (Join-Path $captionModelSubdir 'qwen2.5-vl-3b-instruct-q4_k_m.gguf')
    Copy-RequiredFile $captionMmproj (Join-Path $captionModelSubdir 'mmproj-f16.gguf')

    $capModelHash = (Get-FileHash -LiteralPath (Join-Path $captionModelSubdir 'qwen2.5-vl-3b-instruct-q4_k_m.gguf') -Algorithm SHA256).Hash.ToLowerInvariant()
    $capMmprojHash = (Get-FileHash -LiteralPath (Join-Path $captionModelSubdir 'mmproj-f16.gguf') -Algorithm SHA256).Hash.ToLowerInvariant()
    $capRevHasher = [System.Security.Cryptography.SHA256]::Create()
    try {
        $captionRevision = ([System.BitConverter]::ToString(
            $capRevHasher.ComputeHash([Text.Encoding]::UTF8.GetBytes("$capModelHash`:$capMmprojHash"))
        )).Replace('-', '').ToLowerInvariant()
    } finally {
        $capRevHasher.Dispose()
    }

    function Write-CaptionPackManifest {
        $selfPath = Join-Path $captionPack 'manifest.json'
        $artifacts = Get-ChildItem -LiteralPath $captionPack -File -Recurse |
            Where-Object { $_.FullName -ne $selfPath } | Sort-Object FullName | ForEach-Object {
            $relative = $_.FullName.Substring($captionPack.Length + 1).Replace('\', '/')
            $role = switch ($relative) {
                'bin/evidence-trt-caption-worker.exe' { 'worker'; break }
                'bin/llama-server.exe' { 'server'; break }
                'model/qwen2.5-vl-3b-instruct-q4_k_m.gguf' { 'model'; break }
                'model/mmproj-f16.gguf' { 'mmproj'; break }
                default { 'runtime' }
            }
            [ordered]@{
                role = $role
                path = $relative
                sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        }
        $manifest = [ordered]@{
            schema_version = 1
            id = $captionPackId
            revision = $captionRevision
            provider = 'llama.cpp/qwen2.5-vl-3b-instruct'
            license = 'Apache-2.0 / MIT'
            runtime = 'native_cpu'
            worker = 'bin/evidence-trt-caption-worker.exe'
            worker_args = @(
                'serve',
                '--server', 'bin/llama-server.exe',
                '--model', 'model/qwen2.5-vl-3b-instruct-q4_k_m.gguf',
                '--mmproj', 'model/mmproj-f16.gguf',
                '--runtime-dir', 'bin',
                '--gpu-layers', '99',
                '--ctx-size', '2048'
            )
            operations = @('caption_image')
            estimated_vram_bytes = [UInt64]4509715660
            artifacts = @($artifacts)
        }
        Write-GideonJson $manifest $selfPath 6
    }
    Write-CaptionPackManifest
    $seenIds[$captionPackId] = $true

    [IO.File]::WriteAllText((Join-Path $licensesDirectory 'VLM-Models-NOTICE.txt'), (
        "Gideon uses llama.cpp (MIT) and Qwen2.5-VL-3B-Instruct quantized GGUF weights (Apache-2.0) " +
        "for bounded visible-feature scene skim indexing.`r`n"), [Text.UTF8Encoding]::new($false))

    if ($CaptionRuntime -eq 'download') {
        $prebuiltCapLock = Join-Path $resolvedCaptionModelDir 'caption-runtime-lock.json'
        if (Test-Path -LiteralPath $prebuiltCapLock -PathType Leaf) {
            Remove-Item -LiteralPath (Join-Path $captionModelSubdir 'qwen2.5-vl-3b-instruct-q4_k_m.gguf') -Force
            Remove-Item -LiteralPath (Join-Path $captionModelSubdir 'mmproj-f16.gguf') -Force
            Write-CaptionPackManifest
            Copy-Item -LiteralPath $prebuiltCapLock -Destination (Join-Path $OutputDirectory 'caption-runtime-lock.json') -Force
        }
    }
} else {
    Write-Host "Skipping vlm-scene pack (cache not found at $resolvedCaptionModelDir / $resolvedLlamaDir)."
}

if ($Flavor -eq 'nvidia') {
    if (-not (Test-Path -LiteralPath $legeOcrExe -PathType Leaf)) {
        throw "lege-ocr was not built: $legeOcrExe (run without -SkipBuild once)"
    }
    $ocrDirectory = Join-Path $OutputDirectory 'lege-ocr'
    New-Item -ItemType Directory -Path $ocrDirectory -Force | Out-Null

    Copy-RequiredFile (Join-Path $workspaceRoot 'target\release\evidence-trt-lege-ocr-bridge.exe') $binaryDirectory
    Copy-RequiredFile (Join-Path $PSScriptRoot 'run_windows_tensorrt.ps1') $OutputDirectory
    Copy-RequiredFile (Join-Path $PSScriptRoot 'run_windows_document.ps1') $OutputDirectory
    Copy-RequiredFile $legeOcrExe $ocrDirectory
    Copy-RequiredFile $legeOcrExe $binaryDirectory
    Add-VCRuntimeBeside $ocrDirectory
    if ($turboLicenses) {
        Copy-Item -LiteralPath $turboLicenses -Destination $ocrDirectory -Recurse
    }

    # Turn the already self-contained TurboOCR TensorRT payload into the first broker
    # pack. Evidence-document reaches it exclusively through the broker, so the
    # package carries only one copy of the native runtime and OCR graphs.
    $ocrPackId = 'turbo-ocr'
    $ocrPack = Join-Path $modelDirectory $ocrPackId
    New-Item -ItemType Directory -Path $ocrPack | Out-Null
    Get-ChildItem -LiteralPath $turboTensorRt -Force |
        Copy-Item -Destination $ocrPack -Recurse
    $ocrPackBin = Join-Path $ocrPack 'bin'
    New-Item -ItemType Directory -Path $ocrPackBin -Force | Out-Null
    Copy-RequiredFile `
        (Join-Path $workspaceRoot 'target\release\evidence-trt-ocr-worker.exe') `
        $ocrPackBin
    Add-VCRuntimeBeside $ocrPackBin

    $runtimeLock = $null
    if ($TensorRTRuntime -eq 'download') {
        $sdkConfig = Read-GideonNvidiaSdkConfig $SdkRoot
        $cudaVersion = $null
        if ($sdkConfig -and $sdkConfig.tensorrt.cuda) { $cudaVersion = $sdkConfig.tensorrt.cuda }
        $payloadRecord = Join-Path $TurboOcrPayload 'turboocr-build.json'
        if (-not $cudaVersion -and (Test-Path -LiteralPath $payloadRecord -PathType Leaf)) {
            $cudaVersion = (Get-Content -Raw -LiteralPath $payloadRecord | ConvertFrom-Json).cuda
        }
        if (-not $cudaVersion -or -not $bundledTensorRtVersion -or $bundledTensorRtVersion -notmatch '^\d+\.\d+\.\d+\.\d+$') {
            throw '-TensorRTRuntime download needs the full TensorRT version and its CUDA major; build TurboOCR here (setup_windows_nvidia_sdk.ps1) rather than passing a prebuilt -TurboOcrPayload.'
        }
        $runtimeLock = Use-TensorRTWheelRuntime $ocrPack "models/$ocrPackId" $bundledTensorRtVersion ([int]$cudaVersion.Split('.')[0])
    }

    $modelHashes = @(
        'models\det_tiny.onnx',
        'models\rec_tiny.onnx',
        'models\keys_tiny.txt'
    ) | ForEach-Object {
        $path = Join-Path $ocrPack $_
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "Lege TensorRT payload is missing required OCR artifact: $path"
        }
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $revisionHasher = [System.Security.Cryptography.SHA256]::Create()
    try {
        $revisionBytes = [System.Text.Encoding]::UTF8.GetBytes(($modelHashes -join ':'))
        $ocrRevision = ([System.BitConverter]::ToString(
            $revisionHasher.ComputeHash($revisionBytes)
        )).Replace('-', '').ToLowerInvariant()
    }
    finally {
        $revisionHasher.Dispose()
    }

    # Every file in the pack is a checksummed artifact. Written again after the
    # doctor when the TensorRT runtime is left for the installer to download.
    function Write-OcrPackManifest {
    # Never the manifest itself: on the second write it would pin its own
    # previous contents, and the broker rightly refuses the pack.
    $selfPath = Join-Path $ocrPack 'manifest.json'
    $ocrArtifacts = Get-ChildItem -LiteralPath $ocrPack -File -Recurse |
        Where-Object { $_.FullName -ne $selfPath } | Sort-Object FullName | ForEach-Object {
        $relative = $_.FullName.Substring($ocrPack.Length + 1).Replace('\', '/')
        $role = switch ($relative) {
            'bin/evidence-trt-ocr-worker.exe' { 'worker'; break }
            'bin/turboocr-text.exe' { 'native_worker'; break }
            'models/det_tiny.onnx' { 'detector'; break }
            'models/rec_tiny.onnx' { 'recognizer'; break }
            'models/keys_tiny.txt' { 'dictionary'; break }
            default { 'runtime' }
        }
        [ordered]@{
            role = $role
            path = $relative
            sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        }
    }
    $ocrManifest = [ordered]@{
        schema_version = 1
        id = $ocrPackId
        revision = $ocrRevision
        provider = 'Lege/TurboOCR'
        license = 'MIT'
        runtime = 'tensor_rt'
        worker = 'bin/evidence-trt-ocr-worker.exe'
        worker_args = @(
            'serve',
            '--turbo-worker', 'bin/turboocr-text.exe',
            '--detector', 'models/det_tiny.onnx',
            '--recognizer', 'models/rec_tiny.onnx',
            '--dictionary', 'models/keys_tiny.txt',
            '--runtime-dir', 'runtime'
        )
        operations = @('page_ocr')
        estimated_vram_bytes = [UInt64]2147483648
        artifacts = @($ocrArtifacts)
    }
    Write-GideonJson $ocrManifest (Join-Path $ocrPack 'manifest.json') 6
    }
    Write-OcrPackManifest

    $seenIds[$ocrPackId] = $true
    foreach ($pack in $resolvedPacks) {
        $manifestPath = Join-Path $pack 'manifest.json'
        if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
            throw "Model pack has no manifest.json: $pack"
        }
        $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
        if (-not $manifest.id -or $manifest.schema_version -ne 1) {
            throw "Model pack manifest has no schema-1 id: $manifestPath"
        }
        if ($seenIds.ContainsKey($manifest.id)) {
            throw "Duplicate model id in package: $($manifest.id)"
        }
        $seenIds[$manifest.id] = $true
        Copy-Item -LiteralPath $pack -Destination (Join-Path $modelDirectory $manifest.id) -Recurse
    }

    $runtimeConfig = [ordered]@{
        schema_version = 1
        vram_budget = $VramBudget
        gpu = $Gpu
        tensorrt_version = $TensorRTVersion
        tensorrt_llm_version = $TensorRTLLMVersion
        ocr_model = $ocrPackId
        ocr_revision = $ocrRevision
    }
    Write-GideonJson $runtimeConfig (Join-Path $OutputDirectory 'runtime-config.json') 3

    $broker = Join-Path $binaryDirectory 'evidence-trt-broker.exe'
    if (-not $SkipDoctor) {
        # Run the doctors as an end user's PC would: no CUDA toolkit, TensorRT
        # or OpenCV on PATH, so a DLL the package lacks fails here, not there.
        $savedPath = $env:PATH
        $savedVariables = @{}
        foreach ($variable in @(Get-ChildItem Env: | Where-Object {
            $_.Name -like 'CUDA_PATH*' -or $_.Name -in @('TENSORRT_DIR', 'OpenCV_DIR')
        })) {
            $savedVariables[$variable.Name] = $variable.Value
            Remove-Item -LiteralPath "Env:$($variable.Name)"
        }
        $env:PATH = @(
            (Join-Path $env:SystemRoot 'System32'),
            $env:SystemRoot,
            (Join-Path $env:SystemRoot 'System32\Wbem'),
            (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0')
        ) -join ';'
        try {
            $doctorArguments = @(
                'doctor', '--models', $modelDirectory,
                '--vram-budget', $VramBudget,
                '--gpu', $Gpu,
                '--tensorrt-version', $TensorRTVersion,
                '--model', $ocrPackId
            )
            if ($TensorRTLLMVersion) {
                $doctorArguments += @('--tensorrt-llm-version', $TensorRTLLMVersion)
            }
            Invoke-Native $broker $doctorArguments 'Packaged Evidence TensorRT doctor'

            $doctorEndpoint = "evidence-trt-package-doctor-$PID"
            $serveArguments = @(
                'serve', '--endpoint', $doctorEndpoint,
                # Start-Process joins arguments with spaces and quotes none.
                '--models', ('"{0}"' -f $modelDirectory),
                '--vram-budget', $VramBudget,
                '--gpu', ('"{0}"' -f $Gpu),
                '--tensorrt-version', $TensorRTVersion
            )
            if ($TensorRTLLMVersion) {
                $serveArguments += @('--tensorrt-llm-version', $TensorRTLLMVersion)
            }
            # Beside the package, not in it: a record of this run, which would
            # otherwise be hashed into the manifest and shipped.
            $brokerLog = "$OutputDirectory.broker-doctor.log"
            $brokerError = "$OutputDirectory.broker-doctor-error.log"
            $brokerProcess = Start-Process -FilePath $broker -ArgumentList $serveArguments `
                -PassThru -WindowStyle Hidden -RedirectStandardOutput $brokerLog `
                -RedirectStandardError $brokerError
            try {
                $legeSucceeded = $false
                # The broker may still be starting, so a failure is retried
                # rather than thrown (Invoke-Native would throw on the first).
                Write-Host 'Running lege-ocr through the broker; "connect to broker" errors while it starts are expected and retried.'
                for ($attempt = 0; $attempt -lt 40 -and -not $legeSucceeded; $attempt++) {
                    try {
                        Invoke-Native (Join-Path $ocrDirectory 'lege-ocr.exe') @(
                            'doctor',
                            '--backend', 'brokered-tensorrt',
                            '--broker-bridge', (Join-Path $binaryDirectory 'evidence-trt-lege-ocr-bridge.exe'),
                            '--broker-endpoint', $doctorEndpoint,
                            '--broker-model', $ocrPackId,
                            '--broker-revision', $ocrRevision,
                            '--json'
                        ) 'Packaged Lege brokered OCR doctor'
                        $legeSucceeded = $true
                    } catch {
                        Start-Sleep -Milliseconds 500
                    }
                }
                if (-not $legeSucceeded) {
                    throw "Packaged Lege brokered OCR doctor failed; see $brokerError"
                }
            }
            finally {
                # The whole tree: Stop-Process would end the broker alone and
                # leave its OCR workers holding the GPU and the log files.
                if (-not $brokerProcess.HasExited) {
                    & (Join-Path $env:SystemRoot 'System32\taskkill.exe') /PID $brokerProcess.Id /T /F | Out-Null
                }
                $brokerProcess.WaitForExit()
            }
        }
        finally {
            $env:PATH = $savedPath
            foreach ($name in $savedVariables.Keys) { Set-Item -LiteralPath "Env:$name" -Value $savedVariables[$name] }
        }
    }

    if ($runtimeLock) {
        # The doctor ran on NVIDIA's DLLs; now leave them to the installer.
        # The pack manifest is rewritten without them (the installer adds back
        # the ones it fetches, once their hashes match this lock).
        # taskkill /F returns before its processes are gone, and a worker that
        # still has nvinfer loaded keeps the file locked: wait them out.
        $packagePrefix = "$OutputDirectory\"
        for ($wait = 0; $wait -lt 60; $wait++) {
            $running = @(Get-CimInstance Win32_Process | Where-Object {
                $_.ExecutablePath -and $_.ExecutablePath.StartsWith($packagePrefix, [StringComparison]::OrdinalIgnoreCase)
            })
            if ($running.Count -eq 0) { break }
            Start-Sleep -Milliseconds 250
        }
        $runtimeDirectory = Join-Path $ocrPack 'runtime'
        foreach ($file in $runtimeLock.files) {
            $local = Join-Path $runtimeDirectory (Split-Path -Leaf $file.path)
            for ($attempt = 1; Test-Path -LiteralPath $local; $attempt++) {
                try {
                    Remove-Item -LiteralPath $local -Force
                } catch {
                    if ($attempt -ge 20) { throw }
                    Start-Sleep -Milliseconds 500
                }
            }
        }
        Write-OcrPackManifest
        Write-GideonJson $runtimeLock (Join-Path $OutputDirectory 'tensorrt-runtime-lock.json') 6
        $ocrLicenses = Join-Path $ocrDirectory 'licenses'
        New-Item -ItemType Directory -Path $ocrLicenses -Force | Out-Null
        [IO.File]::WriteAllText((Join-Path $ocrLicenses 'TensorRT-NOTICE.txt'), (
            "Gideon does not ship NVIDIA TensorRT. With your consent, Gideon Setup downloads the TensorRT " +
            "$($runtimeLock.tensorrt_version) runtime from NVIDIA's package index ($($runtimeLock.source.url)) into " +
            "models\turbo-ocr\runtime, under NVIDIA's TensorRT Software License Agreement: " +
            "$($runtimeLock.license_url)`r`n"), [Text.UTF8Encoding]::new($false))
        $onWire = ($runtimeLock.files | Where-Object { -not $_.architecture } |
            ForEach-Object { $_.compressed_size } | Measure-Object -Sum).Sum
        $builders = @($runtimeLock.files | Where-Object { $_.architecture }).Count
        Write-Host ("TensorRT runtime left to the installer: {0:N0} MB, plus the one of {1} engine builders a GPU needs, from {2}" -f
            ($onWire / 1MB), $builders, $runtimeLock.source.url)
    }
}

Remove-Item -LiteralPath (Join-Path $OutputDirectory $stagingMarker) -Force
$files = Get-ChildItem -LiteralPath $OutputDirectory -File -Recurse | Sort-Object FullName | ForEach-Object {
    [ordered]@{
        path = $_.FullName.Substring($OutputDirectory.Length + 1).Replace('\', '/')
        bytes = $_.Length
        sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
}
$packageManifest = [ordered]@{
    schema_version = 1
    product = if ($Flavor -eq 'nvidia') { 'Gideon (NVIDIA TensorRT OCR)' } else { 'Gideon (CPU)' }
    flavor = $Flavor
    target = 'windows-x86_64'
    model_ids = @($seenIds.Keys | Sort-Object)
    python_runtime = $false
    files = @($files)
}
Write-GideonJson $packageManifest (Join-Path $OutputDirectory 'package-manifest.json') 6

$totalBytes = ($files | ForEach-Object { $_.bytes } | Measure-Object -Sum).Sum
Write-Host ("Staged Gideon ($Flavor) package: {0}" -f $OutputDirectory)
Write-Host ("Models: {0}; files: {1}; {2:N0} MB" -f $seenIds.Count, $files.Count, ($totalBytes / 1MB))
Write-Host "Run it: $(Join-Path $binaryDirectory 'gideon-desktop.exe')"

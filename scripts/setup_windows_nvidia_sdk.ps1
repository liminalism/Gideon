<#
.SYNOPSIS
Finds or prepares everything the NVIDIA (GPU OCR) build of Gideon needs, and
records where it is, so packaging needs no SDK paths.

.DESCRIPTION
Only the NVIDIA edition needs this. The CPU edition, the desktop, the CLI and
every adapter build with Rust and Visual Studio alone.

The GPU OCR worker (TurboOCR's turboocr-text.exe) is C++ and CUDA. Building it
takes three SDKs, none of which Gideon's users need at run time (the installer
carries the DLLs; only the NVIDIA display driver is required on their PCs):

  TensorRT  NVIDIA's inference SDK. Needs a free NVIDIA developer login to
            download, so this script cannot fetch it on its own: it finds the
            zip you downloaded (in Downloads or the repository root) and
            extracts it. -TensorRTUrl downloads a link you copied instead.
  CUDA      The toolkit, for nvcc (TurboOCR's own .cu kernels). Public, but a
            system-wide install, so the script tells you the command and does
            not run it.
  OpenCV    core, imgproc and imgcodecs. No suitable prebuilt exists for MSVC
            (the official one is a 60 MB opencv_world DLL), so the script
            builds a pinned release from source as static libraries: a few
            minutes, once, and nothing to ship.

Everything lands in the SDK root (-SdkRoot, else $env:GIDEON_SDK_DIR, else
<repo>\.sdk), and the paths are written to <sdk root>\windows-nvidia.json,
which package_windows_tensorrt.ps1 and build_windows_installer.ps1 read.

Exit code 0 when every required piece is ready, 1 when something is missing;
the report says what and where to get it. Re-running is cheap: finished
pieces are reused.

.EXAMPLE
.\scripts\setup_windows_nvidia_sdk.ps1 -CheckOnly
.\scripts\setup_windows_nvidia_sdk.ps1
.\scripts\setup_windows_nvidia_sdk.ps1 -TensorRTZip D:\Downloads\TensorRT-11.5.0.63-Windows-amd64-cuda-13.5.zip
#>
[CmdletBinding()]
param(
    [string]$SdkRoot,

    # The TensorRT zip downloaded from https://developer.nvidia.com/tensorrt.
    # Left out, the newest TensorRT*Windows*.zip in the repository root, your
    # Downloads folder or <sdk root>\downloads is used.
    [string]$TensorRTZip,
    # An already-extracted TensorRT SDK (the folder holding include\ and lib\).
    [string]$TensorRTDir,
    # A direct download link to the TensorRT zip (for example one copied from
    # NVIDIA's download page while logged in), and optionally its SHA-256.
    [string]$TensorRTUrl,
    [string]$TensorRTSha256,

    [string]$CudaDir = $env:CUDA_PATH,

    # OpenCV to build from source (pinned below), or an existing OpenCV
    # (the directory holding OpenCVConfig.cmake) to use as is.
    [string]$OpenCVVersion = '4.14.0',
    [string]$OpenCVSha256,
    [string]$OpenCVDir,

    # Report only: download, extract and build nothing.
    [switch]$CheckOnly
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$ProgressPreference = 'SilentlyContinue'

$workspaceRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'windows_nvidia_common.ps1')
$SdkRoot = Resolve-GideonSdkRoot $SdkRoot $workspaceRoot
$previous = Read-GideonNvidiaSdkConfig $SdkRoot

# SHA-256 of https://github.com/opencv/opencv/archive/refs/tags/<version>.zip.
$openCvPins = @{
    '4.14.0' = '831375584ff7a680cbb4efbb242cf949d14a37a3c37cb029c503672fe035abb6'
}
# Ninja's Windows release asset, ninja-win.zip.
$ninjaVersion = '1.13.2'
$ninjaSha256 = '07fc8261b42b20e71d1720b39068c2e14ffcee6396b76fb7a795fb460b78dc65'

$rows = New-Object System.Collections.Generic.List[object]
$todo = New-Object System.Collections.Generic.List[string]
function Add-Row {
    param([string]$Component, [string]$State, [string]$Detail)
    $rows.Add([pscustomobject]@{ Component = $Component; State = $State; Detail = $Detail })
}
function Add-Missing {
    param([string]$Component, [string]$Detail, [string]$Instruction)
    Add-Row $Component 'MISSING' $Detail
    $todo.Add("${Component}: $Instruction")
}

$tar = Join-Path $env:SystemRoot 'System32\tar.exe'   # bsdtar: reads zip, fast
$curl = Join-Path $env:SystemRoot 'System32\curl.exe'

function Get-Download {
    param([string]$Url, [string]$Destination, [string]$Sha256)
    if (-not (Test-Path -LiteralPath $Destination -PathType Leaf)) {
        New-Item -ItemType Directory -Path (Split-Path -Parent $Destination) -Force | Out-Null
        $partial = "$Destination.part"
        Write-Host "Downloading $Url"
        Invoke-Native $curl @('-L', '-sS', '--fail', '--retry', '3', '--output', $partial, $Url) "Downloading $Url"
        Move-Item -LiteralPath $partial -Destination $Destination -Force
    }
    $actual = (Get-FileHash -LiteralPath $Destination -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Sha256 -and $actual -ne $Sha256.ToLowerInvariant()) {
        Remove-Item -LiteralPath $Destination -Force
        throw "SHA-256 mismatch for $Destination (expected $Sha256, got $actual); the file was deleted."
    }
    return $actual
}

# Extracts $Archive so that it ends up as $Destination, atomically: a half
# extraction from an interrupted run is never mistaken for a finished one.
function Expand-Into {
    param([string]$Archive, [string]$Destination, [string[]]$Exclude = @())
    $partial = "$Destination.partial"
    if (Test-Path -LiteralPath $partial) { Remove-Item -LiteralPath $partial -Recurse -Force }
    New-Item -ItemType Directory -Path $partial -Force | Out-Null
    $arguments = @('-xf', $Archive, '-C', $partial)
    foreach ($pattern in $Exclude) { $arguments += @('--exclude', $pattern) }
    Write-Host "Extracting $(Split-Path -Leaf $Archive) to $Destination"
    Invoke-Native $tar $arguments "Extracting $Archive"
    Move-Item -LiteralPath $partial -Destination $Destination
}

# --- GPU and driver -----------------------------------------------------------
$gpus = @(Get-NvidiaGpu)
if ($gpus.Count -gt 0) {
    foreach ($gpu in $gpus) {
        Add-Row 'NVIDIA GPU' 'ok' ("{0}, sm_{1}, {2} MiB; driver {3} (CUDA {4})" -f
            $gpu.Name, $gpu.Sm, $gpu.VramMiB, $gpu.Driver, $gpu.DriverCuda)
    }
} else {
    Add-Row 'NVIDIA GPU' 'warn' 'none found: building works, but the packaging doctor (real OCR on the GPU) needs one; package with -SkipDoctor'
}

# --- Visual Studio C++, CMake, Ninja ------------------------------------------
$vsRoot = Find-VisualStudioCpp
if ($vsRoot) {
    Add-Row 'Visual Studio C++' 'ok' $vsRoot
    Import-VsDevEnvironment $vsRoot
    Add-GideonSdkToolsToPath $SdkRoot
    $cmake = Get-Command cmake.exe -ErrorAction SilentlyContinue
    if ($cmake) {
        Add-Row 'cmake' 'ok' $cmake.Source
    } else {
        Add-Missing 'cmake' 'not in Visual Studio or on PATH' `
            "winget install Kitware.CMake, or add 'C++ CMake tools for Windows' in the Visual Studio Installer"
    }
    # Ninja is one small exe (Visual Studio's C++ CMake tools include it, but
    # that component is optional), so fetch a pinned copy rather than ask.
    $ninja = Get-Command ninja.exe -ErrorAction SilentlyContinue
    if ($ninja) {
        Add-Row 'ninja' 'ok' $ninja.Source
    } elseif ($CheckOnly) {
        Add-Row 'ninja' 'pending' "will fetch $ninjaVersion into $(Join-Path $SdkRoot 'tools')"
    } else {
        $zip = Join-Path $SdkRoot "downloads\ninja-$ninjaVersion-win.zip"
        Get-Download "https://github.com/ninja-build/ninja/releases/download/v$ninjaVersion/ninja-win.zip" $zip $ninjaSha256 | Out-Null
        $tools = Join-Path $SdkRoot 'tools'
        New-Item -ItemType Directory -Path $tools -Force | Out-Null
        Invoke-Native $tar @('-xf', $zip, '-C', $tools, 'ninja.exe') 'Extracting ninja.exe'
        Add-GideonSdkToolsToPath $SdkRoot
        Add-Row 'ninja' 'fetched' "$ninjaVersion at $(Join-Path $tools 'ninja.exe')"
    }
} else {
    Add-Missing 'Visual Studio C++' 'no Visual Studio with the x64 C++ toolset' `
        'winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --add Microsoft.VisualStudio.Component.VC.CMake.Project --includeRecommended"'
}

# --- CUDA toolkit ---------------------------------------------------------------
$cudaVersion = Get-CudaToolkitVersion $CudaDir
if ($cudaVersion) {
    $CudaDir = (Resolve-Path -LiteralPath $CudaDir).Path
    Add-Row 'CUDA toolkit' 'ok' "$cudaVersion at $CudaDir"
} else {
    Add-Missing 'CUDA toolkit' 'no nvcc (CUDA_PATH is unset or has no bin\nvcc.exe)' `
        'install the CUDA toolkit whose major version matches your TensorRT zip (its name says cuda-<major>.<minor>): https://developer.nvidia.com/cuda-downloads, or winget install Nvidia.CUDA. Only nvcc and the runtime are needed.'
}

# --- TensorRT ---------------------------------------------------------------------
$trt = $null
$trtCuda = $null
function Get-ZipCudaVersion([string]$Name) {
    $m = [regex]::Match($Name, 'cuda-?(\d+\.\d+)', 'IgnoreCase')
    if ($m.Success) { return $m.Groups[1].Value }
    return $null
}
function Use-TensorRTZip([string]$Zip) {
    $Zip = (Resolve-Path -LiteralPath $Zip).Path
    $script:trtCuda = Get-ZipCudaVersion (Split-Path -Leaf $Zip)
    # Extracted beside its provenance: <sdk>\<zip name>\TensorRT-<version>, so
    # two CUDA builds of one TensorRT version can sit side by side.
    $target = Join-Path $SdkRoot ([IO.Path]::GetFileNameWithoutExtension($Zip))
    if (-not (Test-Path -LiteralPath $target -PathType Container)) {
        if ($CheckOnly) { return "would extract $Zip" }
        # The Python wheels are a third of the archive and Gideon has no Python.
        Expand-Into $Zip $target @('*/python/*')
    }
    $inner = Get-ChildItem -LiteralPath $target -Directory | Where-Object {
        Test-Path -LiteralPath (Join-Path $_.FullName 'include\NvInferVersion.h')
    } | Select-Object -First 1
    if (-not $inner) { throw "$Zip did not contain a TensorRT SDK (include\NvInferVersion.h)" }
    return $inner.FullName
}

try {
    $trtSource = $null
    if ($TensorRTDir) {
        $trtSource = $TensorRTDir
        $trtCuda = Get-ZipCudaVersion $TensorRTDir
    } elseif ($TensorRTZip) {
        $trtSource = Use-TensorRTZip $TensorRTZip
    } elseif ($TensorRTUrl) {
        $name = [IO.Path]::GetFileName(([uri]$TensorRTUrl).AbsolutePath)
        if ($name -notlike '*.zip') { $name = 'TensorRT-download.zip' }
        $zip = Join-Path $SdkRoot "downloads\$name"
        if ($CheckOnly) {
            $trtSource = "would download $TensorRTUrl"
        } else {
            $hash = Get-Download $TensorRTUrl $zip $TensorRTSha256
            Write-Host "TensorRT zip SHA-256: $hash"
            $trtSource = Use-TensorRTZip $zip
        }
    } elseif ($previous -and $previous.tensorrt -and (Test-Path -LiteralPath $previous.tensorrt.dir)) {
        $trtSource = $previous.tensorrt.dir
        $trtCuda = $previous.tensorrt.cuda
    } else {
        $searchRoots = @($workspaceRoot, (Join-Path $HOME 'Downloads'), (Join-Path $SdkRoot 'downloads'))
        $zips = @($searchRoots | Where-Object { Test-Path -LiteralPath $_ } | ForEach-Object {
            Get-ChildItem -LiteralPath $_ -File -Filter 'TensorRT*.zip' |
                Where-Object { $_.Name -match 'Windows' }
        })
        if ($cudaVersion) {
            $major = $cudaVersion.Split('.')[0]
            $matching = @($zips | Where-Object { (Get-ZipCudaVersion $_.Name) -like "$major.*" })
            if ($matching.Count -gt 0) { $zips = $matching }
        }
        $newest = $zips | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if ($newest) { $trtSource = Use-TensorRTZip $newest.FullName }
    }

    if ($trtSource -and $trtSource -like 'would *') {
        Add-Row 'TensorRT' 'pending' $trtSource
    } elseif ($trtSource) {
        $trt = Get-TensorRTLayout $trtSource
        $detail = "$($trt.Version) at $($trt.Root)"
        if ($trtCuda) { $detail += " (built for CUDA $trtCuda)" }
        Add-Row 'TensorRT' 'ok' $detail
        if ($trtCuda -and $cudaVersion -and $trtCuda.Split('.')[0] -ne $cudaVersion.Split('.')[0]) {
            Add-Missing 'TensorRT/CUDA match' "TensorRT is built for CUDA $trtCuda but the toolkit is $cudaVersion" `
                "download the TensorRT zip for CUDA $($cudaVersion.Split('.')[0]).x, or install CUDA $($trtCuda.Split('.')[0]).x"
        }
        foreach ($gpu in $gpus) {
            if ($trtCuda -and $gpu.DriverCuda -and [version]$gpu.DriverCuda -lt [version]$trtCuda) {
                Add-Row 'Driver' 'warn' "driver $($gpu.Driver) supports CUDA $($gpu.DriverCuda); TensorRT wants $trtCuda. Update the NVIDIA driver if the doctor fails."
            }
        }
    } else {
        $wantCuda = if ($cudaVersion) { "CUDA $($cudaVersion.Split('.')[0]).x" } else { 'your CUDA version' }
        Add-Missing 'TensorRT' 'no TensorRT zip or SDK found' (
            "log in at https://developer.nvidia.com/tensorrt (free), choose Download, and take the Windows ZIP for $wantCuda. " +
            "Save it to Downloads or $workspaceRoot and re-run this script, or pass -TensorRTZip <file>, or -TensorRTUrl <link copied from the download page>.")
    }
} catch {
    Add-Missing 'TensorRT' $_.Exception.Message 'see the error above'
}

# --- OpenCV -------------------------------------------------------------------------
$openCvPrefix = $null
$openCvLinkage = $null
try {
    if ($OpenCVDir) {
        if (-not (Test-Path -LiteralPath (Join-Path $OpenCVDir 'OpenCVConfig.cmake') -PathType Leaf)) {
            throw "-OpenCVDir has no OpenCVConfig.cmake: $OpenCVDir"
        }
        $openCvPrefix = (Resolve-Path -LiteralPath $OpenCVDir).Path
        $openCvLinkage = 'existing'
        Add-Row 'OpenCV' 'ok' "existing install at $openCvPrefix"
    } else {
        $openCvPrefix = Join-Path $SdkRoot "opencv-$OpenCVVersion-static"
        $openCvLinkage = 'static'
        if (Test-Path -LiteralPath (Join-Path $openCvPrefix 'OpenCVConfig.cmake') -PathType Leaf) {
            Add-Row 'OpenCV' 'ok' "$OpenCVVersion (static) at $openCvPrefix"
        } elseif ($CheckOnly) {
            Add-Row 'OpenCV' 'pending' "will build $OpenCVVersion from source into $openCvPrefix (a few minutes)"
        } elseif (-not $vsRoot) {
            Add-Row 'OpenCV' 'blocked' 'building it needs Visual Studio C++ (above)'
            $openCvPrefix = $null
        } else {
            $sha = $OpenCVSha256
            if (-not $sha) { $sha = $openCvPins[$OpenCVVersion] }
            if (-not $sha) {
                throw "OpenCV $OpenCVVersion has no pinned SHA-256 here; pass -OpenCVSha256 after checking the archive."
            }
            $zip = Join-Path $SdkRoot "downloads\opencv-$OpenCVVersion.zip"
            Get-Download "https://github.com/opencv/opencv/archive/refs/tags/$OpenCVVersion.zip" $zip $sha | Out-Null
            $source = Join-Path $SdkRoot "src\opencv-$OpenCVVersion"
            if (-not (Test-Path -LiteralPath $source -PathType Container)) {
                $unpacked = Join-Path $SdkRoot "src\opencv-$OpenCVVersion-archive"
                if (-not (Test-Path -LiteralPath $unpacked)) { Expand-Into $zip $unpacked }
                Move-Item -LiteralPath (Join-Path $unpacked "opencv-$OpenCVVersion") -Destination $source
                Remove-Item -LiteralPath $unpacked -Recurse -Force
            }
            $build = Join-Path $SdkRoot "build\opencv-$OpenCVVersion"
            # Only what TurboOCR uses: core, imgproc, imgcodecs with the bundled
            # libjpeg-turbo, libpng and zlib, linked statically into
            # turboocr-text.exe. Dynamic CRT (/MD) to match TurboOCR. No IPP,
            # OpenCL, TIFF, WebP, JPEG 2000 or OpenEXR: nothing to download at
            # configure time and nothing extra to license.
            $configure = @(
                '-S', $source, '-B', $build, '-G', 'Ninja',
                '-DCMAKE_BUILD_TYPE=Release',
                "-DCMAKE_INSTALL_PREFIX=$openCvPrefix",
                '-DCMAKE_POLICY_VERSION_MINIMUM=3.5',
                '-DBUILD_SHARED_LIBS=OFF', '-DBUILD_WITH_STATIC_CRT=OFF',
                '-DBUILD_LIST=core,imgproc,imgcodecs',
                '-DBUILD_ZLIB=ON', '-DBUILD_JPEG=ON', '-DBUILD_PNG=ON',
                '-DWITH_JPEG=ON', '-DWITH_PNG=ON',
                '-DWITH_TIFF=OFF', '-DWITH_WEBP=OFF', '-DWITH_OPENJPEG=OFF', '-DWITH_JASPER=OFF',
                '-DWITH_OPENEXR=OFF', '-DWITH_AVIF=OFF', '-DWITH_JPEGXL=OFF', '-DWITH_SPNG=OFF',
                '-DWITH_IPP=OFF', '-DWITH_ITT=OFF', '-DWITH_OPENCL=OFF', '-DWITH_CUDA=OFF',
                '-DWITH_EIGEN=OFF', '-DWITH_LAPACK=OFF', '-DWITH_PROTOBUF=OFF', '-DWITH_ADE=OFF',
                '-DWITH_FFMPEG=OFF', '-DWITH_MSMF=OFF', '-DWITH_DSHOW=OFF', '-DWITH_IMGCODEC_HDR=OFF',
                '-DWITH_DIRECTX=OFF',
                '-DBUILD_TESTS=OFF', '-DBUILD_PERF_TESTS=OFF', '-DBUILD_EXAMPLES=OFF',
                '-DBUILD_DOCS=OFF', '-DBUILD_opencv_apps=OFF', '-DBUILD_JAVA=OFF',
                '-DBUILD_opencv_python3=OFF', '-DOPENCV_GENERATE_PKGCONFIG=OFF'
            )
            Write-Host "Building OpenCV $OpenCVVersion (core, imgproc, imgcodecs; static) into $openCvPrefix"
            Invoke-Native cmake $configure 'OpenCV configure'
            Invoke-Native cmake @('--build', $build, '--target', 'install', '--parallel') 'OpenCV build'
            if (-not (Test-Path -LiteralPath (Join-Path $openCvPrefix 'OpenCVConfig.cmake') -PathType Leaf)) {
                throw "OpenCV installed no OpenCVConfig.cmake into $openCvPrefix"
            }
            # The pinned zip in downloads\ can recreate both.
            Remove-Item -LiteralPath $build, $source -Recurse -Force
            Add-Row 'OpenCV' 'built' "$OpenCVVersion (static) at $openCvPrefix"
        }
    }
} catch {
    $openCvPrefix = $null
    Add-Missing 'OpenCV' $_.Exception.Message 'see the error above'
}

# --- The rest of the toolchain ------------------------------------------------------
foreach ($tool in @(
    @{ Name = 'git'; Hint = 'winget install Git.Git' },
    @{ Name = 'cargo'; Hint = 'install Rust from https://rustup.rs' }
)) {
    $command = Get-Command "$($tool.Name).exe" -ErrorAction SilentlyContinue
    if ($command) { Add-Row $tool.Name 'ok' $command.Source }
    else { Add-Missing $tool.Name 'not on PATH' $tool.Hint }
}
$sevenZip = Get-Command 7z.exe -ErrorAction SilentlyContinue
if ((Test-Path -LiteralPath 'C:\Program Files\7-Zip\7z.exe') -or $sevenZip) {
    Add-Row '7-Zip' 'ok' 'for build_windows_installer.ps1'
} else {
    Add-Row '7-Zip' 'warn' 'only build_windows_installer.ps1 needs it: winget install 7zip.7zip'
}

# --- Record and report ----------------------------------------------------------------
$ready = $todo.Count -eq 0 -and $trt -and $cudaVersion -and $openCvPrefix -and $vsRoot -and -not $CheckOnly
if ($ready) {
    New-Item -ItemType Directory -Path $SdkRoot -Force | Out-Null
    $config = [ordered]@{
        schema_version = 1
        tensorrt = [ordered]@{ dir = $trt.Root; version = $trt.Version; cuda = $trtCuda }
        cuda = [ordered]@{ dir = $CudaDir; version = $cudaVersion }
        opencv = [ordered]@{ dir = $openCvPrefix; linkage = $openCvLinkage }
        visual_studio = $vsRoot
    }
    Write-GideonJson $config (Join-Path $SdkRoot $GideonNvidiaSdkConfigName)
}

Write-Host ''
$rows | Format-Table -AutoSize -Wrap | Out-String -Width 220 | Write-Host
if ($todo.Count -gt 0) {
    Write-Host 'To do before the NVIDIA build:' -ForegroundColor Yellow
    foreach ($item in $todo) { Write-Host "  - $item" }
    exit 1
}
if ($CheckOnly) {
    if ($rows | Where-Object { $_.State -eq 'pending' }) {
        Write-Host 'Check only: nothing was downloaded, extracted or built. Re-run without -CheckOnly to prepare the pending items.'
    } else {
        Write-Host "Everything is ready (recorded in $(Join-Path $SdkRoot $GideonNvidiaSdkConfigName))." -ForegroundColor Green
    }
    exit 0
}
Write-Host "Ready. Recorded in $(Join-Path $SdkRoot $GideonNvidiaSdkConfigName)." -ForegroundColor Green
Write-Host 'Next:'
Write-Host '  .\scripts\package_windows_tensorrt.ps1 -Flavor nvidia -OutputDirectory target\gideon-nvidia -ReplaceOutput'
Write-Host '  target\gideon-nvidia\bin\gideon-desktop.exe'
exit 0

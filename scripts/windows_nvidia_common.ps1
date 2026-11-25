# Helpers shared by setup_windows_nvidia_sdk.ps1 (finds or prepares the
# TensorRT, CUDA and OpenCV SDKs and records where they are) and
# package_windows_tensorrt.ps1 (builds TurboOCR against them and stages
# Gideon). Dot-source it: it defines functions and changes nothing.

# The file setup_windows_nvidia_sdk.ps1 writes into the SDK root.
$GideonNvidiaSdkConfigName = 'windows-nvidia.json'

# Where prepared SDKs live: -SdkRoot, else $env:GIDEON_SDK_DIR, else
# <repo>\.sdk (gitignored). Not under target\: `cargo clean` must not throw
# away a multi-gigabyte TensorRT extraction and an OpenCV build.
function Resolve-GideonSdkRoot {
    param([string]$Requested, [string]$WorkspaceRoot)
    $root = $Requested
    if (-not $root) { $root = $env:GIDEON_SDK_DIR }
    if (-not $root) { $root = Join-Path $WorkspaceRoot '.sdk' }
    return [IO.Path]::GetFullPath($root)
}

function Read-GideonNvidiaSdkConfig {
    param([string]$SdkRoot)
    $path = Join-Path $SdkRoot $GideonNvidiaSdkConfigName
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return $null }
    return Get-Content -Raw -LiteralPath $path | ConvertFrom-Json
}

function Write-GideonJson {
    param([object]$Value, [string]$Path, [int]$Depth = 6)
    $json = $Value | ConvertTo-Json -Depth $Depth
    [IO.File]::WriteAllText($Path, "$json`r`n", [Text.UTF8Encoding]::new($false))
}

# Runs a native program, shows its output, and throws on a non-zero exit code.
# Two traps it avoids: when a script's output is redirected, Windows PowerShell
# 5.1 turns each stderr line of a native program into an error record, which
# ErrorActionPreference 'Stop' makes fatal (the first CMake warning would end
# the script); and inside a function, a program's stdout would otherwise become
# part of the function's return value.
function Invoke-Native {
    param([string]$File, [string[]]$Arguments, [string]$What)
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        # Write-Host, not Out-Host: it lands in the information stream, so a
        # caller's `*> build.log` captures it. A stderr line arrives as an
        # ErrorRecord whose TargetObject is the line itself.
        & $File @Arguments 2>&1 | ForEach-Object {
            if ($_ -is [System.Management.Automation.ErrorRecord]) {
                if ($null -ne $_.TargetObject) { Write-Host ([string]$_.TargetObject) }
                else { Write-Host $_.Exception.Message }
            } else {
                Write-Host ([string]$_)
            }
        }
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
    }
    if ($code -ne 0) {
        if (-not $What) { $What = Split-Path -Leaf $File }
        throw "$What failed with exit code $code"
    }
}

# The newest Visual Studio (any edition, Build Tools included) with the x64 C++
# toolset, or $null. Rust's MSVC target needs the same toolset, so a machine
# that builds Gideon at all already has it.
function Find-VisualStudioCpp {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere -PathType Leaf)) { return $null }
    $found = & $vswhere -latest -products '*' `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $found) { return $null }
    return ([string]($found | Select-Object -First 1)).Trim()
}

# Loads vcvars64 into this PowerShell process: cl, link, dumpbin, and the CMake
# and Ninja that ship with Visual Studio's C++ CMake tools.
function Import-VsDevEnvironment {
    param([string]$VsRoot)
    if ($env:VSCMD_ARG_TGT_ARCH -eq 'x64' -and $env:VCToolsInstallDir) { return }
    $vcvars = Join-Path $VsRoot 'VC\Auxiliary\Build\vcvars64.bat'
    if (-not (Test-Path -LiteralPath $vcvars -PathType Leaf)) {
        throw "Visual Studio at $VsRoot has no vcvars64.bat; install the 'Desktop development with C++' workload."
    }
    # vcvars calls vswhere by bare name; the installer directory is not on PATH
    # in every shell, and without it vcvars prints an error and skips steps.
    $installer = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer'
    if (($env:PATH -split ';') -notcontains $installer) { $env:PATH = "$installer;$env:PATH" }
    $variables = & cmd.exe /d /s /c "`"$vcvars`" >nul && set"
    if ($LASTEXITCODE -ne 0) { throw "vcvars64.bat exited with code $LASTEXITCODE" }
    foreach ($line in $variables) {
        $separator = $line.IndexOf('=')
        if ($separator -gt 0) {
            Set-Item -Path ("Env:" + $line.Substring(0, $separator)) -Value $line.Substring($separator + 1)
        }
    }
}

# Tools the setup script fetched (ninja.exe) live in <sdk root>\tools; put them
# on this process's PATH, after Visual Studio's own, so an installed copy wins.
function Add-GideonSdkToolsToPath {
    param([string]$SdkRoot)
    $tools = Join-Path $SdkRoot 'tools'
    if ((Test-Path -LiteralPath $tools -PathType Container) -and
        (($env:PATH -split ';') -notcontains $tools)) {
        $env:PATH = "$env:PATH;$tools"
    }
}

# The app-local Visual C++ runtime (vcruntime140.dll, msvcp140.dll, ...) that
# ships beside our binaries, so a PC without the VC++ Redistributable runs them.
# Microsoft supports this "app-local" deployment from VC\Redist.
function Find-VCRuntimeDirectory {
    param([string]$Requested, [string]$VsRoot)
    if ($Requested) {
        if (-not (Test-Path -LiteralPath $Requested -PathType Container)) {
            throw "Visual C++ runtime directory does not exist: $Requested"
        }
        return (Resolve-Path -LiteralPath $Requested).Path
    }
    $roots = @()
    if ($env:VCToolsRedistDir) { $roots += $env:VCToolsRedistDir }
    if ($VsRoot) {
        $redist = Join-Path $VsRoot 'VC\Redist\MSVC'
        if (Test-Path -LiteralPath $redist -PathType Container) {
            $roots += @(Get-ChildItem -LiteralPath $redist -Directory |
                Where-Object { $_.Name -match '^\d' } |
                Sort-Object { [version]($_.Name -replace '[^\d.].*$', '') } -Descending |
                ForEach-Object { $_.FullName })
        }
    }
    foreach ($root in $roots) {
        $x64 = Join-Path $root 'x64'
        if (-not (Test-Path -LiteralPath $x64 -PathType Container)) { continue }
        $crt = Get-ChildItem -LiteralPath $x64 -Directory -Filter 'Microsoft.VC*.CRT' |
            Sort-Object Name -Descending | Select-Object -First 1
        if ($crt) { return $crt.FullName }
    }
    throw 'The app-local Visual C++ x64 runtime (VC\Redist\MSVC\<version>\x64\Microsoft.VC14x.CRT) was not found; pass -VCRuntimeDir.'
}

# nvidia-smi ships with the display driver; the CUDA toolkit is not needed.
function Find-NvidiaSmi {
    $command = Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    foreach ($candidate in @(
        (Join-Path $env:SystemRoot 'System32\nvidia-smi.exe'),
        (Join-Path $env:ProgramFiles 'NVIDIA Corporation\NVSMI\nvidia-smi.exe')
    )) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return $null
}

# One object per NVIDIA GPU: Name, Driver, ComputeCapability ('8.9'), Sm ('89'),
# VramMiB, and the newest CUDA version the driver supports (DriverCuda).
function Get-NvidiaGpu {
    $smi = Find-NvidiaSmi
    if (-not $smi) { return @() }
    # No 2>$null here: under Windows PowerShell 5.1 with ErrorActionPreference
    # Stop, a redirected native stderr line becomes a terminating error.
    $lines = & $smi --query-gpu=name,driver_version,compute_cap,memory.total --format=csv,noheader,nounits
    if ($LASTEXITCODE -ne 0) { return @() }
    $driverCuda = $null
    $banner = (& $smi) -join "`n"
    $match = [regex]::Match($banner, 'CUDA (?:UMD )?Version:\s*([0-9]+\.[0-9]+)')
    if ($match.Success) { $driverCuda = $match.Groups[1].Value }
    return @($lines | Where-Object { $_ } | ForEach-Object {
        $parts = $_ -split ',\s*'
        [pscustomobject]@{
            Name = $parts[0].Trim()
            Driver = $parts[1].Trim()
            ComputeCapability = $parts[2].Trim()
            Sm = $parts[2].Trim().Replace('.', '')
            VramMiB = [int]$parts[3].Trim()
            DriverCuda = $driverCuda
        }
    })
}

# The CUDA toolkit's version ('13.4') from nvcc, or $null when $CudaDir has none.
function Get-CudaToolkitVersion {
    param([string]$CudaDir)
    if (-not $CudaDir) { return $null }
    $nvcc = Join-Path $CudaDir 'bin\nvcc.exe'
    if (-not (Test-Path -LiteralPath $nvcc -PathType Leaf)) { return $null }
    $match = [regex]::Match(((& $nvcc --version) -join "`n"), 'release ([0-9]+\.[0-9]+)')
    if ($match.Success) { return $match.Groups[1].Value }
    return $null
}

# What a TensorRT SDK directory holds, whatever its major version: the version
# from NvInferVersion.h, the import libraries, and the directory of the runtime
# DLLs (bin\ since TensorRT 10.x on Windows; lib\ before). TensorRT 11 names
# everything *_11 and splits the engine builder into one DLL per GPU
# architecture (nvinfer_builder_resource_sm89_11.dll, ..._ptx_11.dll).
function Get-TensorRTLayout {
    param([string]$TensorRTDir)
    $header = Join-Path $TensorRTDir 'include\NvInferVersion.h'
    if (-not (Test-Path -LiteralPath $header -PathType Leaf)) {
        throw "Not a TensorRT SDK (no include\NvInferVersion.h): $TensorRTDir"
    }
    $text = Get-Content -Raw -LiteralPath $header
    $version = foreach ($part in 'MAJOR', 'MINOR', 'PATCH', 'BUILD') {
        $m = [regex]::Match($text, "#define\s+(?:NV_TENSORRT|TRT)_${part}\w*\s+(\d+)")
        if (-not $m.Success) { throw "Cannot read the TensorRT $part version from $header" }
        $m.Groups[1].Value
    }
    $major = $version[0]

    function Find-Library([string]$Stem) {
        foreach ($name in @("${Stem}_$major.lib", "$Stem.lib")) {
            $path = Join-Path $TensorRTDir "lib\$name"
            if (Test-Path -LiteralPath $path -PathType Leaf) { return $path }
        }
        throw "TensorRT $($version -join '.') at $TensorRTDir has no lib\${Stem}_$major.lib"
    }

    $dllDirectory = $null
    foreach ($candidate in @('bin', 'lib')) {
        $dir = Join-Path $TensorRTDir $candidate
        if (Get-ChildItem -LiteralPath $dir -Filter 'nvinfer*.dll' -File -ErrorAction SilentlyContinue | Select-Object -First 1) {
            $dllDirectory = $dir
            break
        }
    }
    if (-not $dllDirectory) { throw "TensorRT at $TensorRTDir has no nvinfer DLLs in bin\ or lib\" }

    return [pscustomobject]@{
        Root = (Resolve-Path -LiteralPath $TensorRTDir).Path
        Version = ($version -join '.')
        Major = $major
        IncludeDirectory = Join-Path $TensorRTDir 'include'
        NvInferLibrary = Find-Library 'nvinfer'
        PluginLibrary = Find-Library 'nvinfer_plugin'
        OnnxParserLibrary = Find-Library 'nvonnxparser'
        DllDirectory = $dllDirectory
        BuilderResources = @(Get-ChildItem -LiteralPath $dllDirectory -Filter 'nvinfer_builder_resource*.dll' -File)
    }
}

# The engine-builder DLLs to ship. TensorRT loads them at run time (never via
# the import table) to compile engines on the user's machine, so a GPU whose
# architecture has none cannot build its first engine. 'host' takes this PC's
# GPUs, 'all' every architecture, or a list such as 75,86,89,120,ptx.
function Select-TensorRTBuilderResources {
    param($Layout, [string[]]$Architectures)
    $all = $Layout.BuilderResources
    $perArch = @($all | Where-Object { $_.Name -match '_(sm\d+|ptx)_\d+\.dll$' })
    if ($perArch.Count -eq 0 -or ($Architectures -contains 'all')) { return @($all) }

    $wanted = New-Object System.Collections.Generic.List[string]
    foreach ($arch in $Architectures) {
        if ($arch -eq 'host') {
            $gpus = @(Get-NvidiaGpu)
            if ($gpus.Count -eq 0) {
                throw "-TensorRTBuilderArchitectures host needs an NVIDIA GPU; name the architectures instead (for example 89 or all)."
            }
            foreach ($gpu in $gpus) { $wanted.Add("sm$($gpu.Sm)") }
        } elseif ($arch -eq 'ptx') {
            $wanted.Add('ptx')
        } else {
            $wanted.Add('sm' + ($arch -replace '^sm_?', '' -replace '\.', ''))
        }
    }
    $selected = foreach ($tag in ($wanted | Select-Object -Unique)) {
        $file = $perArch | Where-Object { $_.Name -match "_${tag}_\d+\.dll$" }
        if ($file) {
            $file
        } elseif ($tag -ne 'ptx') {
            # An architecture TensorRT has no prebuilt builder for (a newer or
            # embedded GPU) is served by the PTX builder.
            Write-Warning "TensorRT $($Layout.Version) has no builder resource for $tag; using the PTX builder for it."
            $perArch | Where-Object { $_.Name -match '_ptx_\d+\.dll$' }
        }
    }
    return @($selected | Sort-Object FullName -Unique)
}

# The directory find_package(OpenCV) should be pointed at. An OpenCV install
# prefix on Windows holds a dispatcher OpenCVConfig.cmake that picks
# x64\vc<N>\lib or \staticlib, and it assumes a shared build unless told
# otherwise; the directory holding OpenCVModules.cmake is the real config, and
# naming it directly works for static, shared and vcpkg (share\opencv4) alike.
function Resolve-OpenCVConfigDirectory {
    param([string]$OpenCVDir)
    if (Test-Path -LiteralPath (Join-Path $OpenCVDir 'OpenCVModules.cmake') -PathType Leaf) {
        return (Resolve-Path -LiteralPath $OpenCVDir).Path
    }
    $found = @(Get-ChildItem -LiteralPath $OpenCVDir -Recurse -Filter 'OpenCVModules.cmake' -File -ErrorAction SilentlyContinue |
        ForEach-Object { $_.DirectoryName } | Sort-Object -Unique)
    if ($found.Count -eq 1) { return $found[0] }
    if ($found.Count -gt 1) {
        throw "OpenCV at $OpenCVDir holds several builds; pass -OpenCVDir as one of: $($found -join '; ')"
    }
    throw "No OpenCVModules.cmake under $OpenCVDir; is it an OpenCV install?"
}

# The OpenCV install root (where LICENSE and etc\licenses are) for a config
# directory: the config directory itself or one of its first few parents.
function Find-OpenCVInstallRoot {
    param([string]$ConfigDirectory)
    $dir = $ConfigDirectory
    for ($i = 0; $i -lt 4 -and $dir; $i++) {
        if (Test-Path -LiteralPath (Join-Path $dir 'LICENSE') -PathType Leaf) { return $dir }
        $dir = Split-Path -Parent $dir
    }
    return $ConfigDirectory
}

# DLL names a PE file imports (static and delay-loaded), via dumpbin.
function Get-PeImports {
    param([string]$Path)
    $output = & dumpbin.exe /nologo /dependents $Path
    if ($LASTEXITCODE -ne 0) { throw "dumpbin /dependents failed for $Path" }
    return @($output | ForEach-Object {
        if ($_ -match '^\s+(\S+\.dll)\s*$') { $Matches[1] }
    } | Sort-Object -Unique)
}

# Copies into $Destination every DLL that $Executable needs, transitively, from
# $SearchDirectories. Windows' own DLLs and the NVIDIA display driver's
# (nvcuda.dll) stay behind; anything else that cannot be found is an error,
# because the end user's PC will not have it either.
function Copy-RuntimeClosure {
    param([string]$Executable, [string[]]$SearchDirectories, [string]$Destination)
    $driverDlls = @('nvcuda.dll', 'nvml.dll', 'nvapi64.dll')
    $system32 = Join-Path $env:SystemRoot 'System32'
    $seen = @{}
    $queue = New-Object System.Collections.Generic.Queue[string]
    $queue.Enqueue($Executable)
    $copied = New-Object System.Collections.Generic.List[string]
    while ($queue.Count -gt 0) {
        $current = $queue.Dequeue()
        foreach ($name in Get-PeImports $current) {
            $key = $name.ToLowerInvariant()
            if ($seen.ContainsKey($key)) { continue }
            $seen[$key] = $true
            if ($driverDlls -contains $key -or $key -like 'api-ms-win-*' -or $key -like 'ext-ms-*') { continue }
            $found = $null
            foreach ($dir in $SearchDirectories) {
                if (-not $dir) { continue }
                $candidate = Join-Path $dir $name
                if (Test-Path -LiteralPath $candidate -PathType Leaf) { $found = $candidate; break }
            }
            if ($found) {
                Copy-Item -LiteralPath $found -Destination $Destination -Force
                $copied.Add($name)
                $queue.Enqueue($found)
            } elseif (-not (Test-Path -LiteralPath (Join-Path $system32 $name) -PathType Leaf)) {
                throw "$(Split-Path -Leaf $current) needs $name, which is in none of: $($SearchDirectories -join '; ')"
            }
        }
    }
    return $copied
}

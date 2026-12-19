#requires -Version 5.1
<#
.SYNOPSIS
    Rebuilds the Rust `gpsl0-ffi` native libraries used by Android Traceveil.

.DESCRIPTION
    Produces:
      1. Host cdylib (JVM unit/integration tests):  gpsl0/target/release/gpsl0_ffi.dll (or .so/.dylib)
      2. Android arm64-v8a shared library:         android/app/src/main/jniLibs/arm64-v8a/libgpsl0_ffi.so
      3. Android x86_64 shared library (emulator): android/app/src/main/jniLibs/x86_64/libgpsl0_ffi.so
         (each copied only when its bytes changed)

    The Android build needs the `aarch64-linux-android` and `x86_64-linux-android`
    Rust targets (`rustup target add aarch64-linux-android x86_64-linux-android`)
    and an installed Android NDK.
    The NDK is located from -NdkHome, $env:ANDROID_NDK_HOME, android/local.properties
    (sdk.dir + ndk/<version>), or %LOCALAPPDATA%\Android\Sdk\ndk\<version>.

.PARAMETER SkipHost
    Do not build the host library.

.PARAMETER SkipAndroid
    Do not build/copy the Android arm64-v8a library.

.PARAMETER NdkHome
    Explicit NDK directory (e.g. C:\Users\me\AppData\Local\Android\Sdk\ndk\26.3.11579264).

.PARAMETER ApiLevel
    Android API level passed to clang (default 26, matching minSdk = 26).

.EXAMPLE
    pwsh -File scripts/build-android-rust.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipHost,
    [switch]$SkipAndroid,
    [string]$NdkHome,
    [int]$ApiLevel = 26
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$gpsl0Dir = Join-Path $repoRoot 'gpsl0'
$jniLibsRoot = Join-Path $repoRoot 'android\app\src\main\jniLibs'
$soTargetName = 'libgpsl0_ffi.so'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo was not found on PATH. Install Rust (https://rustup.rs) first."
}
if (-not (Test-Path (Join-Path $gpsl0Dir 'Cargo.toml'))) {
    throw "Cannot find gpsl0 workspace at $gpsl0Dir"
}

function Invoke-Cargo {
    param([string[]]$CargoArgs)
    Write-Host "> cargo $($CargoArgs -join ' ')"
    Push-Location $gpsl0Dir
    try {
        & cargo @CargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo $($CargoArgs -join ' ') failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

function Resolve-Ndk {
    if ($NdkHome) {
        if (-not (Test-Path $NdkHome)) { throw "NDK directory not found: $NdkHome" }
        return (Resolve-Path $NdkHome).Path
    }
    if ($env:ANDROID_NDK_HOME -and (Test-Path $env:ANDROID_NDK_HOME)) {
        return (Resolve-Path $env:ANDROID_NDK_HOME).Path
    }
    $sdkRoots = @()
    $localProps = Join-Path $repoRoot 'android\local.properties'
    if (Test-Path $localProps) {
        foreach ($line in Get-Content $localProps) {
            if ($line -match '^\s*sdk\.dir\s*=\s*(.+?)\s*$') {
                # properties files escape backslashes and ':' (C\:\\Users\\...)
                $sdkRoots += ($matches[1] -replace '\\(.)', '$1')
            }
        }
    }
    if ($env:LOCALAPPDATA) { $sdkRoots += (Join-Path $env:LOCALAPPDATA 'Android\Sdk') }
    if ($env:ANDROID_HOME) { $sdkRoots += $env:ANDROID_HOME }
    if ($env:ANDROID_SDK_ROOT) { $sdkRoots += $env:ANDROID_SDK_ROOT }

    foreach ($sdk in $sdkRoots) {
        $ndkRoot = Join-Path $sdk 'ndk'
        if (-not (Test-Path $ndkRoot)) { continue }
        $candidates = Get-ChildItem $ndkRoot -Directory | Sort-Object { try { [version]$_.Name } catch { [version]'0.0' } } -Descending
        foreach ($cand in $candidates) {
            if (Test-Path (Join-Path $cand.FullName 'toolchains\llvm\prebuilt\windows-x86_64\bin\clang.exe')) {
                return $cand.FullName
            }
        }
    }
    throw "Android NDK not found. Install it with Android Studio SDK Manager or pass -NdkHome <path>."
}

if (-not $SkipHost) {
    Write-Host '== Building host gpsl0-ffi cdylib (for JVM unit tests) =='
    Invoke-Cargo -CargoArgs @('build', '-p', 'gpsl0-ffi', '--release')
    $hostLib = Get-ChildItem (Join-Path $gpsl0Dir 'target\release') -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -in @('gpsl0_ffi.dll', 'libgpsl0_ffi.so', 'libgpsl0_ffi.dylib') } |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($hostLib) {
        Write-Host "Host library: $($hostLib.FullName) ($($hostLib.Length) bytes)"
    } else {
        Write-Warning 'Host library was not found under gpsl0\target\release after the build.'
    }
}

if (-not $SkipAndroid) {
    $targets = @(
        @{ Abi = 'arm64-v8a'; Target = 'aarch64-linux-android'; Linker = 'android-linker.cmd' },
        @{ Abi = 'x86_64'; Target = 'x86_64-linux-android'; Linker = 'android-linker-x86_64.cmd' }
    )
    $installed = (& rustup target list --installed 2>$null) -split "`r?`n"
    $missing = @($targets | Where-Object { $installed -notcontains $_.Target } | ForEach-Object { $_.Target })
    if ($missing.Count -gt 0) {
        throw "Rust Android target(s) not installed: $($missing -join ', '). Run: rustup target add $($missing -join ' ')"
    }

    $ndk = Resolve-Ndk
    Write-Host "Using NDK: $ndk"
    $env:ANDROID_NDK_HOME = $ndk

    # Never embed this machine's user/toolchain paths in the checked-in libraries:
    # remap Rust panic-location paths to stable virtual prefixes and drop debug info.
    $userHome = $env:USERPROFILE.TrimEnd('\')
    $canonicalRepo = (Resolve-Path $repoRoot).Path
    $remaps = @(
        "--remap-path-prefix=$userHome\.cargo=/cargo",
        "--remap-path-prefix=$userHome\.rustup=/rustup",
        "--remap-path-prefix=$canonicalRepo=/src"
    )
    $env:RUSTFLAGS = (($remaps -join ' ') + ' -C strip=debuginfo')

    foreach ($entry in $targets) {
        $abi = $entry.Abi
        $target = $entry.Target
        Write-Host "== Building Android $abi libgpsl0_ffi.so =="
        $linker = Join-Path $repoRoot "scripts\$($entry.Linker)"
        if (-not (Test-Path $linker)) {
            throw "Linker wrapper not found: $linker"
        }
        $envVar = 'CARGO_TARGET_' + ($target.ToUpperInvariant().Replace('-', '_')) + '_LINKER'
        Set-Item -Path "Env:$envVar" -Value $linker
        Invoke-Cargo -CargoArgs @('build', '-p', 'gpsl0-ffi', '--release', '--target', $target)

        $built = Join-Path $gpsl0Dir "target\$target\release\$soTargetName"
        if (-not (Test-Path $built)) { throw "Expected library was not produced: $built" }

        $strip = Join-Path $ndk 'toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-strip.exe'
        if (Test-Path $strip) {
            & $strip --strip-unneeded $built
            if ($LASTEXITCODE -ne 0) { throw "llvm-strip failed for $built (exit $LASTEXITCODE)" }
        } else {
            Write-Warning "llvm-strip not found under NDK: $strip (library keeps its symbol table)"
        }
        $builtText = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($built))
        if ($builtText.Contains($userHome) -or $builtText.Contains($canonicalRepo)) {
            throw "Built library still embeds a local build path: $built"
        }

        $destDir = Join-Path $jniLibsRoot $abi
        New-Item -ItemType Directory -Force -Path $destDir | Out-Null
        $dest = Join-Path $destDir $soTargetName
        $needsCopy = $true
        if (Test-Path $dest) {
            $oldHash = (Get-FileHash $dest -Algorithm SHA256).Hash
            $newHash = (Get-FileHash $built -Algorithm SHA256).Hash
            if ($oldHash -eq $newHash) { $needsCopy = $false }
        }
        if ($needsCopy) {
            Copy-Item -Path $built -Destination $dest -Force
            Write-Host "Copied $built -> $dest"
        } else {
            Write-Host "Unchanged: $dest"
        }
        Write-Host "Android library: $dest ($((Get-Item $dest).Length) bytes)"
    }
}

Write-Host 'Done.'

# Build a patched LabWired CLI
#
# The stock v0.26.0 release cannot host this firmware: two nRF52840 model bugs make
# the run stall (see README "Emulator patches"). This script clones the upstream
# source once, applies `patches/labwired-nrf52840-cpu-rtc-uart.patch`, and builds a
# CLI whose `target/debug/labwired` is the one the harness runs against.
#
#   pwsh tools/firmware_sim/labwired/build_patched_labwired.ps1
#
param(
    [string]$Work = "$env:TEMP\labwired-src",
    [switch]$Rebuild
)

$ErrorActionPreference = "Stop"
$patch = Join-Path $PSScriptRoot "patches/labwired-nrf52840-cpu-rtc-uart.patch"

if (-not (Test-Path (Join-Path $Work ".git"))) {
    git clone --depth 1 --filter=blob:none --no-checkout https://github.com/w1ne/labwired-core $Work
    Push-Location $Work
    git sparse-checkout init --cone
    git sparse-checkout set crates configs docs examples tools
    git checkout
    Pop-Location
} else {
    Push-Location $Work
    git sparse-checkout set crates configs docs examples tools | Out-Null
    git checkout | Out-Null
    Pop-Location
}

Push-Location $Work
try {
    $clean = (& git status --porcelain -- crates/core/src/peripherals/nrf52/rtc.rs) -join ""
    if ($clean -and -not $Rebuild) {
        Write-Host "patch already applied (pass -Rebuild only after 'git checkout -- .')"
    } else {
        & git checkout -- .
        & git apply --check $patch
        & git apply $patch
        Write-Host "applied $patch"
    }
    $env:CARGO_TARGET_DIR = Join-Path $Work "target"
    & cargo build -p labwired-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    $bin = Join-Path $Work "target/debug/labwired.exe"
    Write-Host ""
    Write-Host "patched CLI: $bin"
    Write-Host "run the harness with:"
    Write-Host "  `$lw = `"$bin`""
    Write-Host "  & `$lw test --script tools/firmware_sim/labwired/track-4s.yaml --rtt --output-dir tools/firmware_sim/labwired/out --no-uart-stdout"
} finally {
    Pop-Location
}


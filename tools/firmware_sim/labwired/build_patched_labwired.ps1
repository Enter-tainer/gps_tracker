# Build the patched LabWired CLI used by the emulator gates.
#
# The stock 0.26.0 release stalls in two places (see README "Known blocker:
# RTC1 alarms" and "Emulator patches"):
#   1. the nRF52 RTC model re-arms its alarm on every MMIO write, so the
#      scheduler stops delivering alarms after a few seconds;
#   2. the nRF52 UARTE model never pulses RXDRDY through PPI, so the buffered
#      driver stops reading bytes.
# Both are captured in `patches/labwired-nrf52840-rtc-uart.patch`.
#
# Usage:
#   powershell -File build_patched_labwired.ps1
#   powershell -File build_patched_labwired.ps1 -Source C:\path\to\labwired-src
#
# The source tree is looked up in $env:LABWIRED_SRC, then a few known locations.
# The result is copied to $env:LABWIRED_BIN (or ~/.local/bin/labwired-patched.exe)
# and printed.

param(
    [string]$Source = $env:LABWIRED_SRC,
    [string]$Out = $env:LABWIRED_BIN
)

$ErrorActionPreference = "Stop"

if (-not $Source) {
    $candidates = @(
        (Join-Path $env:TEMP "labwired-src"),
        (Join-Path $env:LOCALAPPDATA "Temp\labwired-src"),
        (Join-Path $HOME "labwired-src"),
        (Join-Path $HOME "code\labwired")
    )
    $Source = $candidates | Where-Object { Test-Path (Join-Path $_ "Cargo.toml") } | Select-Object -First 1
}

if (-not $Source -or -not (Test-Path (Join-Path $Source "Cargo.toml"))) {
    Write-Error "LabWired source tree not found. Pass -Source <path> or set LABWIRED_SRC."
    exit 1
}

if (-not $Out) {
    $Out = Join-Path $HOME ".local\bin\labwired-patched.exe"
}

Write-Host "Building $Source (release) ..."
Push-Location $Source
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        Write-Error "cargo build failed in $Source"
        exit 1
    }
} finally {
    Pop-Location
}

$built = Join-Path $Source "target\release\labwired.exe"
if (-not (Test-Path $built)) {
    $built = Join-Path $Source "target\release\labwired"
}
if (-not (Test-Path $built)) {
    Write-Error "Built binary not found under $Source\target\release"
    exit 1
}

New-Item -ItemType Directory -Force -Path (Split-Path $Out) | Out-Null
Copy-Item -Force $built $Out
Write-Host "Patched CLI: $Out"
Write-Host "Use it with: python tools/firmware_sim/labwired/tap_gate.py --labwired `"$Out`""
exit 0

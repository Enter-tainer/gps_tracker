# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Low-power nRF52840 GPS tracker & Traceveil spatial geo-archive ecosystem spanning two hardware revisions and multi-platform clients:
- **Hardware v1 (`board-v1`)**: 4-layer PCB (`GND` & `3V3` inner planes), ProMicro nRF52840, Quectel L76K (CASIC), 20×20×4 mm ceramic antenna, LIS3DHTR, BMP280, SSD1306 OLED, microSD (FAT32 over `SPI2`), USB MSC.
- **Hardware v2.1 (`board-v2`, `docs/design-v2.1-final.md`)**: 4-layer PCB (JLC04161H-7628, L2 & L3 solid `GND`), ProMicro nRF52840, Quectel LC76G (PA) (`$PAIR` / EASY / Flash EPO), 20×20×4 mm ceramic antenna, LIS2DW12TR (`U2A`, `U2B` LIS3DH DNP), W25Q128 16 MB NOR Flash (LittleFS over `SPI2`), SSD1306 OLED (`TWISPI1`), dual power domains (`3.3V_AON` + `P0.13`-gated `3.3V_SW`).
- **Workspace stack**: `firmware/` (Rust `no_std` Embassy), `gpsl0/` (Rust workspace: `gpsl0-core`, `traceveil-etl`, `gpsl0-wasm`, `gpsl0-ffi`), `frontend/` (React/Vite PWA + Cloudflare Worker/D1/R2), `cli/` (`traceveil` native Rust CLI), `ios/` (SwiftUI + `Gpsl0FFI.xcframework`), `android/` (Kotlin + Jetpack Compose), `tools/` (`gt` Python CLI + host/emulator test harnesses).

## Development Commands

### Rust Firmware (`firmware/`)

```bash
cd firmware

# Build v1 (default features: board-v1,gps-l76k,i2c-spi,findmy)
cargo build --release

# Build v2.1 (LC76G-PA + W25Q128 LittleFS + LIS2DW12 + Find My)
cargo build --release --no-default-features --features "board-v2,gps-lc76g-pa,i2c-spi,findmy"

# Flash and run via probe-rs (device connected via SWD, defmt RTT logging)
DEFMT_LOG=info cargo run --release
DEFMT_LOG=info cargo run --release --no-default-features --features "board-v2,gps-lc76g-pa,i2c-spi,findmy"
```

UF2 image builds (from `tools/`):

```bash
cd tools
uv run gt uf2 build               # v1 → firmware/target/thumbv7em-none-eabihf/release/gps-tracker.uf2
uv run gt uf2 build --board v2    # v2.1 → firmware/target/thumbv7em-none-eabihf/release/gps-tracker-v2.uf2
```

Key build notes:
- Target: `thumbv7em-none-eabihf` (Cortex-M4F); `edition = "2024"`
- Linker: `flip-link` (`cargo install flip-link`); Runner: `probe-rs` (`cargo install probe-rs-tools`)
- Both `dev` and `release` profiles use `opt-level = 'z'` and fat LTO — async state machines can stack-overflow without size optimization
- Logging uses `defmt` over RTT (`defmt-rtt` with `disable-blocking-mode`, so disconnected probes never deadlock WDT)
- Feature combinations: exactly one of `board-v1` / `board-v2` and one of `gps-l76k` / `gps-lc76g-pa` (`gps-lc76g-pa` requires `board-v2`). `findmy` implies `ble`.

### Host Tests, Simulators & Emulator Gate

```bash
# Dual-advertising & Mux v2 BLE host simulator
cargo test --locked --manifest-path tools/ble_sim/Cargo.toml

# Full firmware behavioural simulator (real firmware/src/** compiled for host)
cargo test --locked --manifest-path tools/firmware_sim/Cargo.toml

# Offline IANA timezone grid tests
cargo test --locked --manifest-path tools/timezone_tests/Cargo.toml

# GPSL0 Rust workspace tests (gpsl0-core, traceveil-etl, gpsl0-wasm, gpsl0-ffi)
cargo test --workspace --locked --manifest-path gpsl0/Cargo.toml

# LabWired ARM Cortex-M4 emulator gate & corner-case scenarios (builds v1 & v2 `sim` ELFs)
python3 tools/firmware_sim/labwired/gate.py
python3 tools/firmware_sim/labwired/scenarios.py
```

### Web Frontend (`frontend/`), Agent CLI (`cli/`), Mobile (`ios/`, `android/`)

```bash
# Web PWA & Cloudflare Worker
cd frontend
npm ci
npm run typecheck    # tsc --noEmit
npm run test:ble     # BLE Mux v2 & credit window tests
npm run test:epo     # EPOC v1 & LC76G EPO upload tests
npm run test:worker  # Worker API & frontend helper tests
npm run dev          # Vite dev server (localhost:3000)
npm run build        # Production build to dist/

# Native Rust CLI (`traceveil`: queries, Managed OAuth, zero-copy RAW/JPEG geotagging)
cd cli
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release
node tests/run_worker_e2e.mjs   # End-to-end test against real Cloudflare Worker

# Native Android (Kotlin + Jetpack Compose, minSdk 26 / targetSdk 37)
cd android
./gradlew :app:testDebugUnitTest --stacktrace
./gradlew :app:lintDebug --stacktrace
./gradlew :app:assembleDebug --stacktrace

# Native iOS (macOS + XcodeGen + Rust targets; see ios/README / scripts)
cd ios
./build_gpsl0_ios.sh   # Build Gpsl0FFI.xcframework from gpsl0/gpsl0-ffi
./build_and_sign.sh    # Generate Xcode project via project.yml & build/sign IPA
```

Frontend auto-deploys to GitHub Pages on push to `master` via `.github/workflows/deploy-frontend.yml`.

## Architecture

### Rust Firmware (`firmware/src/`)

Embassy-nrf async framework with spawned tasks. `#![no_std]`, no heap — all buffers are `StaticCell` or stack-allocated.

Key modules:
- **`board/`** (`mod.rs`, `caps.rs`, `v1.rs`, `v2.rs`) — Compile-time board pin maps (`Board`), capability descriptors (`BOARD_CAPS`), v2 cross-rail Hi-Z / OLED discharge / SPI sleep-pin helpers (`SCK`/`MOSI` Output LOW on v2) & `PIN_CNF` audits
- **`gnss/`** (`mod.rs`, `caps.rs`, `driver.rs`, `state_machine.rs`, `l76k.rs`, `lc76g_pa.rs`, `agnss.rs`, `agnss_core.rs`, `agnss_lc76g.rs`, `epo_codec.rs`, `epo_frame.rs`, `nmea_stream.rs`, `nmea_tap.rs`, `safe_uarte.rs`, `sim_uart.rs`) — 6-state GNSS power state machine, NMEA/PQTMEPE parsing, CASIC & `$PAIR` drivers, Flash EPO / EPOC v1 injection, track profiles (`Auto` / `Walk` / `Flight`), live NMEA tap
- **`storage/`** (`mod.rs`, `gpz.rs`, `gpsl0_compact.rs`, `internal_kv.rs`, `lfs_store.rs`, `nor_w25q128.rs`, `pending_buf.rs`, `sd_fat.rs`) — Unified storage over v1 microSD FAT32 (`SPI2` on hardware, `SPI3` in `sim`) and v2 W25Q128 NOR LittleFS (`SPI2`), GPZ V1/V2 delta logging, streaming GPSL0 v3 compaction for BLE downloads, and 40 KiB internal flash KV (`sequential-storage` over `nrf_mpsl::Flash`)
- **`imu/`** (`mod.rs`, `lis2dw12.rs`, `lis3dh.rs`, `filter.rs`) — Accelerometer drivers & motion/stillness filtering
- **`power/`** (`mod.rs`, `core.rs`) — Dual-rail `3.3V_SW` arbitration (`RailLease`, 1000 ms minimum off-time & 200 ms OLED discharge on v2)
- **`ble.rs`, `ble_mux.rs`, `ble_tx.rs`, `protocol.rs`, `nmea_tap_link.rs`** — `nrf-sdc` + `trouble-host` GATT NUS server, concurrent connectable + Find My extended advertising, BLE Mux v2 framing/arbitration & RPC/bulk handlers matching `docs/uart_file_proto.md`
- **`findmy.rs`** — Apple Find My P-224 ANSI X9.63 rolling key derivation (15-min slots) backed by internal flash KV (gated behind `findmy`)
- **`display.rs`, `display_brightness.rs`** — SSD1306 OLED UI (`embedded-graphics`), auto day/night brightness & pre-sleep fade
- **`battery.rs`, `button.rs`, `casic.rs`, `diag.rs`, `system_info.rs`, `timezone.rs`** — Battery SAADC, button gestures, CASIC codec, retained diagnostic RAM, V2 63 B `SystemInfo`, offline IANA timezone lookup
- **`bmp280.rs`, `usb_msc.rs`** — v1-only barometer and USB Mass Storage mode
- **`main.rs`** — `pre_init` VTOR relocation, IRQ binding/priorities, peripheral init & task spawning

### Flash & RAM Layout (`firmware/memory.x`)

`nosd` layout for Adafruit nRF52 UF2 Bootloader (no SoftDevice):
- `0x00000000..0x00001000` (4 KiB): Nordic MBR
- `0x00001000..0x000EA000` (932 KiB): Application firmware (`FLASH` in `memory.x`, `USER_FLASH_START..USER_FLASH_END`)
- `0x000EA000..0x000F4000` (40 KiB): Internal KV store (`DFU_APP_DATA_RESERVED`, preserved across UF2 updates) — stores Find My 68 B master keys, 36 B SK cache, track profile, and OLED brightness mode via `sequential-storage` (Find My keys are **not** stored on SD `/FINDMY.KEY`)
- `0x000F4000..0x00100000` (48 KiB): Adafruit UF2 Bootloader + MBR params/settings
- `RAM`: `0x20000500` (`256K - 0x500`) — reserves `0x20000000..0x20000400` (1 KiB) for MBR boot forwarding and `0x20000400..0x20000500` (256 B) for unzeroed retained diagnostic RAM (`diag.rs`); CI verifies ≥ 32 KiB `flip-link` stack headroom above `0x20000500`

Hardware & runtime constraints:
- MPSL / SDC own `RTC0` + `TIMER0` → firmware uses `RTC1` as Embassy time driver
- `main.rs` relocates `VTOR` in `#[cortex_m_rt::pre_init]` and keeps app IRQs at P2/P3 so they never preempt MPSL high-prio (P0) or low-prio (P4)
- DMA buffers must live in RAM (`StaticCell`), never flash
- ProMicro `VBUS` (`USB+`) connects to nRF52840 `AD2`, enabling `POWER.USBREGSTATUS.VBUSDETECT`
- On v2, `W25Q128` sits on `3.3V_AON` without pulls on `CLK`/`DI`: `SCK (P0.17)` and `MOSI (P0.20)` **must** be driven `Output LOW` during sleep (`release_v2_flash_pins_hi_z`), while `MISO`/`CS` and the 6 cross-rail `3.3V_SW` pins go Hi-Z

### GPS State Machine

Defined in `docs/state_spec.md` and `firmware/src/gnss/state_machine.rs`:
- **S0**: Initializing hardware
- **S1**: Acquiring fix (8 s `$xxGSV` sky-sniff early indoor reject, signal-aware timeout + hard cap, backoff `20 -> 40 -> 60 s`)
- **S2**: Sleep, GNSS powered off (v1) or Backup + `3.3V_SW` off (v2); wakes on motion, button/double-tap, or BLE
- **S3**: Tracking with fix (**1 Hz** logging to GPZ, HDOP/EPE & profile-aware speed gates, deferred ALP on LC76G-PA)
- **S4**: Analyzing stillness (60 s in `Auto`/`Walk`, 900 s in `Flight`)
- **S5**: A-GNSS / LC76G Flash EPO injection

### BLE Mux v2 Protocol (`docs/uart_file_proto.md`)

Single NUS GATT service (`6e400001-...`), fixed 3-byte packet header `[ch:4 | flags:4][op:u8][seq:u8][payload]` multiplexing 4 logical channels (strict TX priority `CH_RPC > CH_BULK_DOWN > SysInfo > NMEA`):
- **`CH_RPC (0)`**: `OP_HELLO (0x01)`, `OP_SET_TELEMETRY (0x02)`, `OP_GET_SYS_INFO (0x03, 63 B V2)`, `OP_LIST_DIR (0x04)`, `OP_DELETE_FILE (0x05)`, `OP_GPS_WAKEUP (0x06)`, `OP_GPS_KEEP_ALIVE (0x07)`, `OP_GET_AGNSS_INFO (0x08, 24 B V2)`, `OP_WRITE/READ_FINDMY_KEYS (0x09/0x0A)`, `OP_GET_FINDMY_STATUS (0x0B)`, `OP_GET/SET_PROFILE (0x0C/0x0D)`, `OP_GET/SET_BRIGHTNESS (0x0E/0x0F)`
- **`CH_BULK_DOWN (1)`**: Sliding-credit file download (`DOWN_OPEN`, `DOWN_CREDIT`, `DOWN_DATA`, `DOWN_ABORT`) with optional on-device GPSL0 v3 compressed download (`DOWN_FLAG_PREFER_COMPRESSED`)
- **`CH_BULK_UP (2)`**: Sliding-credit AGNSS / EPOC v1 upload (`UP_START`, `UP_DATA`, `UP_CREDIT`, `UP_FINISH`, `UP_ABORT`)
- **`CH_TELEM (3)`**: Unsolicited `TELEM_SYS_INFO (0x01)` and passive/active `TELEM_NMEA (0x02)` (frontend default mask `0x1F` = GSV + GGA + RMC + GSA + PQTMEPE)

Note: Legacy v1 UART protocol docs (`docs/protocol_parity_spec.md`, `docs/protocol_test_vectors.md`) are deprecated.

### GPSL0 Codec (`gpsl0/`) & Web Frontend (`frontend/`)

- **`gpsl0/`**: Pure-Rust workspace shared across firmware (`gpsl0-core` `no_std`), ETL (`traceveil-etl`), Web/CLI (`gpsl0-wasm`), and iOS (`gpsl0-ffi`). Supports GPSL0 v1/v2 archive formats and streaming v3.
- **`frontend/`**: React + TypeScript + Vite PWA + Cloudflare Worker (`src/worker/`) backed by D1 + R2. Key BLE services: `src/services/bleMux.ts`, `src/services/bleService.ts`, `src/services/fileService.ts`, `src/modules/agnss/` (CASIC + LC76G EPOC v1), `src/services/gpsl0/` (WASM bridge), `src/services/findmyKeyGen.ts`.

## Specifications

- `docs/design-v2.1-final.md` — Authoritative v2.1 hardware design, BOM, pinout, power budget & bring-up notes
- `docs/hardware/pinout.md` — v1 & v2.1 MCU pinout and peripheral resource mapping
- `docs/state_spec.md` — GPS 6-state machine spec
- `docs/uart_file_proto.md` — BLE Mux v2 protocol specification (current)
- `docs/casic_agnss.md` — CASIC binary protocol and A-GNSS injection
- `docs/delta_compress_gpx.md` — GPZ V1/V2 binary format and delta compression
- `docs/gpsl0_design.md` / `docs/gpsl0_format.md` / `docs/gpsl0_impl_report.md` — GPSL0 compression spec & benchmarks

## Find My Offline Finding

- **Master key material (68 B)**: P-224 private key (28 B) + initial symmetric key `SK₀` (32 B) + epoch timestamp (8 B).
- **Rolling keys**: 15-minute slots (`floor(now/900) - floor(epoch/900)`), ANSI X9.63 KDF over SHA-256; requires valid GPS time.
- **Provisioning**: Generate & provision from Web/iOS/Android via BLE Mux v2 `OP_WRITE_FINDMY_KEYS (0x09)`; stored in nRF52840 internal flash KV (`0xEA000..0xF4000`, preserved across UF2 flashes). Always export the JSON backup.
- **Querying reports** (requires `auth.json` + running `anisette-v3-server` on `localhost:6969`):

```bash
cd tools
uv sync
uv run gt findmy fetch -k keys.json --auth auth.json -H 24 -o results.json --gpx track.gpx
uv run gt findmy gpx results.json -o track.gpx
uv run gt findmy keys -k keys.json -H 24
```

## Utility Scripts

- `cd tools && uv run gt --help` — `gt uf2` (v1/v2 UF2 builds), `gt findmy` (Find My keys/reports), `gt casic` (CASIC capture parser), `gt gps` (GPZ encode/decode)
- `scripts/gen_tz_grid.py` — Generate offline IANA timezone grid
- `scripts/gen_logo.py` — Generate embedded OLED logo bitmaps

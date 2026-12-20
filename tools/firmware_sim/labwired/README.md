# LabWired emulator harness (TECH-111)

Run the **real firmware ELF** on a simulated nRF52840 — no board, no probe.

```
+--------------+     +----------------------+     +---------------------+
| cargo build  | --> | labwired test/run    | --> | rtt.log  (defmt)    |
| (sim feature)|     | traceveil-v*.yaml    |     | result.json         |
+--------------+     +----------------------+     +---------------------+
                                |
                     defmt-print -e <elf> < rtt.log
```

Status: **the image boots and runs; time-driven tasks do not yet wake.** See
"Known blocker: RTC1 alarms" below — that is the one thing standing between this
harness and the TECH-111 acceptance criteria.

## Why a separate "sim" build

The shipped image links Nordic's closed **SDC** (SoftDevice Controller) through
`nrf-mpsl`, whose init asserts on this simulator and calls
`NVIC_SystemReset()`. An emulator cannot host SDC anyway: it needs the radio's
625 µs time slots. So the emulator build drops the stack at compile time:

```powershell
cd firmware
$env:CARGO_TARGET_DIR = "target-sim"
cargo build --release --no-default-features --features board-v1,gps-l76k,i2c-spi,sim
```

`sim` is documented in `firmware/Cargo.toml`. It is the same source with:
* the `ble` feature off — MPSL / SDC / TrouBLE / bt-hci are not linked,
* `embassy-nrf/reset-pin-as-gpio`, so `embassy_nrf::init()` does not try to program
  `UICR.PSELRESET` (see "UICR reboot loop" below),
* `cortex-m/critical-section-single-core` instead of MPSL's critical-section impl.

The **production** build is unchanged: `cargo build --release` still links the
BLE stack.

## Running

`labwired` v0.26.0 lives in `~/.local/bin`. Everything below is relative to the
repository root.

```powershell
# 1. build the simulator image (see above)
# 2. boot gate: 2 virtual seconds, clean run
~/.local/bin/labwired.exe test --script tools/firmware_sim/labwired/boot.yaml `
    --rtt --output-dir tools/firmware_sim/labwired/out-gate --no-uart-stdout

# 3. read the firmware log
~/.cargo/bin/defmt-print.exe -e firmware/target-sim/thumbv7em-none-eabihf/release/gps-tracker-firmware `
    < tools/firmware_sim/labwired/out-gate/rtt.log
```

`boot.yaml` asserts `expected_stop_reason: max_cycles` and `fidelity_clean: true`
(no unmapped MMIO, no undecoded instruction). `rtt_contains` is **not** usable
here: defmt-rtt emits encoded frames, so the raw capture is not the log text —
decode offline, as above.

`v1-boot.yaml` is the board-v1 manifest with the GNSS receiver and the microSD
card attached:

```powershell
~/.local/bin/labwired.exe test --script tools/firmware_sim/labwired/v1-boot.yaml `
    --rtt --output-dir tools/firmware_sim/labwired/out-v1 --no-uart-stdout
```

## Files

| Path | What |
|---|---|
| `traceveil-v2.yaml` | board v2 (LC76G-PA / LIS2DW12 / W25Q128) — stock chip descriptor |
| `traceveil-v1.yaml` | board v1 (L76K / LIS3DH / microSD) with `external_devices` |
| `chips/nrf52840-traceveil.yaml` | copy of LabWired's nRF52840 descriptor whose **flash base is 0x1000**, the `nosd` app's link address |
| `boot.yaml` | boot gate (2 virtual seconds, fidelity-clean) |
| `v1-boot.yaml` | board-v1 boot with GNSS + SD devices attached |

### Why a copied chip descriptor

`firmware/memory.x` links the app at **0x1000** (`nosd` layout: 4 KiB Nordic MBR
at `0x0..0x1000`, app at `0x1000..0xEA000`, internal KV at `0xEA000..0xF4000`,
Adafruit UF2 bootloader at `0xF4000..0x100000`). The bundled `nrf52840` descriptor has flash base
`0x0`, and LabWired's fast-boot reads `(SP, PC)` from `flash.base`:

```
vector table @0x00001000: 200207d0 00001101 ...   <- real, in the ELF
vector table @0x00000000: FFFFFFFF FFFFFFFF ...   <- erased flash, what it read
-> "Memory access violation at 0xfffffffe"
```

`memory_overrides: {reset_vector_offset: "0x1000"}` does **not** help: the
relocation only runs when the flash-base vectors are *invalid*, and an erased
0xFFFFFFFF pair is accepted as valid. Hence the descriptor copy with
`flash.base: 0x00001000`. `debug_schema:` entries were stripped (they point into
the LabWired repository). `uart0` is declared as the generic `uart` model with
`profile: nrf52` because the external-device resolver can only attach a stream
device to that model, not to `nrf52840_uart`.

## Findings so far

1. **The image loads and boots.** `defmt` over SEGGER RTT works end to end
   (`--rtt` + `defmt-print`), and `fidelity_clean` passes for the boot phase.
2. **MPSL cannot run here.** Nordic's `mpsl_init` hits an internal assert and
   resets the core: an instruction trace shows `SYSRESETREQ` written from
   `mpsl_init`'s assert formatter (`0x726a4` → `0x725e0` → AIRCR). This is why the
   sim build drops `ble`.
3. **UICR reboot loop.** `embassy_nrf::init()` programs `UICR.PSELRESET` and calls
   `SCB::sys_reset()` when the write takes effect. Real boards have UICR burnt in
   production; the simulator resets its peripheral models on `SYSRESETREQ`, so the
   write succeeds on every boot and the firmware reboots forever before `main`
   (receipt: 340 boots inside 50M instructions). `sim` avoids it via
   `reset-pin-as-gpio` (writes all-ones, a no-op on erased UICR).

## Known blocker: RTC1 alarms

After boot the executor parks and never wakes again. Evidence:

* coverage over a 10 s virtual run: `gnss::__gnss_task_task` polled **once**,
  `RtcDriver::now` called 3244×, `RtcDriver::set_alarm` called 6×;
* `--breakpoint` on the `RTC1` vector (`0x3fe9c`) halts at cycle 3.43 M — the
  handler *does* run at least once;
* afterwards `idle_ff` skips 99.999 % of device cycles up to the `max_cycles`
  limit (1000 virtual seconds, and separately 3.7 virtual hours), with no further
  wake and no state-machine log line.

So the first alarm fires but later alarms never do: the embassy-time queue is
armed and then never re-triggered. Next steps, in order:

1. Reproduce with a 30-line `embassy-time` blink firmware to tell a LabWired RTC1
   regression apart from a traceveil-specific descriptor problem
   (`crates/firmware-nrf52840-rtt*` in the LabWired repo are candidates).
2. If it reproduces, file it upstream with the ELF and a trace; or patch the RTC
   model and build the CLI from source.
3. Fallback: Renode, whose `platforms/cpus/nrf52840.repl` has RTC/TIMER/PPI but
   lacks TEMP/NVMC/SAADC/SPIM3 — it only has to host the BLE-free build too.

## What still needs the acceptance criteria (TECH-111)

* feed a fixed GPX track as 1 Hz NMEA into `uart0`, watch the GNSS state machine
  move S1 → S3 → sleep, and check the storage image for GPZ / GPSL0;
* decode the GPZ with `gt gps` and compare against the source track;
* BLE (mock HCI: connect → NUS command → pull a file) belongs on the host, not in
  the emulator — `tools/ble_sim` is the place for it.

## Emulator patches (needed until upstream fixes landed)

The stock v0.26.0 release stalls in two places. Both are model bugs in
`crates/core/src/peripherals/nrf52/`, captured as
[patches/labwired-nrf52840-rtc-uart-rx.patch](patches/labwired-nrf52840-rtc-uart-rx.patch)
and rebuilt with [build_patched_labwired.ps1](build_patched_labwired.ps1):

1. **RTC1 re-arms pile up.** Every MMIO write to the RTC re-queued a wake with a
   fresh arming token at a slightly different deadline (the 24-bit OVRFLW compare
   drifts with the counter). The scheduler has no cancel, so `live_per_peripheral`
   climbed past its ceiling of 8 and the model stopped delivering alarms: the
   window "RTC1 alarms" above. Fix: only arm a wake that is not already queued
   within a few cycles, and keep at most one far-future wake in flight.
2. **nRF52 UARTE never pulses RXDRDY through PPI.** Embassy's `BufferedUarte`
   counts received bytes in `TIMER1` via the `EVENTS_RXDRDY -> TASKS_COUNT`
   channel, so an EasyDMA RX drain that only latches the event register consumes
   nothing as far as the driver is concerned. Fix: report one `fired_events`
   RXDRDY per byte copied, so the PPI chain advances the counter.

Verified with a minimal probe (`probe-rtc/`): with the RTC patch the probe prints
`rtc probe tick 1..N` every 100 ms; without it, only `rtc probe boot`.

## Current state after the patches

* boot, defmt/RTT, timer-driven tasks: **working**
* GNSS UART injection: bytes reach the firmware (`sim rx: 128 byte(s)` from the
  `sim`-gated log in `gnss/mod.rs`) and the state machine ticks
  (`sim tick: state=..., fix=...` every second)
* **open:** the first NMEA read is followed by a precise BusFault inside
  `compiler_builtins::mem::compare_bytes` (`BFAR=0x28C0F85F`), i.e. a `memcmp`
  over a bad pointer. Needs a bisect (GGA-only vs RMC-only vs GSV; with/without
  padding) to tell a firmware bug from a model artefact.
* SD card: still `SD idle clock preamble failed` — no FAT32 image is attached yet
  (`external_devices` in `traceveil-v1.yaml` shows where it goes).

## Files added after the first round

| Path | What |
|---|---|
| `probe-rtc/` | minimal embassy-time nRF52840 firmware (100 ms defmt tick) that separates model bugs from board config |
| `probe-rtc.yaml` | runner script for the probe |
| `gen_nmea_script.py` | GPX / synthetic track -> test script with `uart_injections` (1 Hz GGA+RMC(+GSV), schema 1.2) |
| `track-4s.yaml`, `track-20s.yaml` | generated replay scripts |

## Open issue: nmea::parse_bytes misbehaves on the simulated core

The BusFault after the first received line is now a **30-line repro**:
[probe-rtc/src/bin/nmea.rs](probe-rtc/src/bin/nmea.rs) builds one
`$GPTXT,hello*01` sentence and calls `nmea::parse_bytes`. On the same sentence:

* host (`tools/firmware_sim/tests/nmea_probe.rs`): parses fine, no panic;
* traceveil firmware in the emulator: precise BusFault in
  `compiler_builtins::mem::compare_bytes`, `r0=0x2003BFD3` (valid),
  `r1=0x28C0F85F` (wild), `r2=3` — the verdict in `result.json.fault_verdict`
  has the full register frame;
* the small probe binary: never reaches the next `defmt` line and burns the whole
  step budget instead of idling — a spin rather than a fault.

So the sentence, the parser and the firmware are all fine on the host, and the
behaviour differs inside the emulated Cortex-M4. Next steps: instruction trace of
the probe (`--trace`; the first attempt produced no `trace.json` — use `run`
rather than `test`), and if it is an emulator CPU bug, report it upstream with
this repro. `tools/firmware_sim/probe-rtc/` has both probes: `rtc-probe` (timer)
and `nmea` (this one).

## Fixed: Thumb-32 literal LDR decoded as indexed writeback (the post-RX crash)

Root cause of the crash/hang after the first NMEA line, found with the 30-line
probe and the instruction trace (`probe-rtc/src/bin/nmea.rs`, `--trace`):

`1111 1000 U 101 1111 Rt imm12` is `LDR.W Rt, [PC, #±imm12]` (the literal-pool
form, emitted by rustc for negative offsets in `nmea`/`nom`). The decoder's T4
pattern `(h1 & 0xFFF0) == 0xF850` also matches that encoding, so it decoded it as
a **pre-indexed writeback** load with `Rn = PC` — the address was written back
into PC, and the core either hung at that PC or executed garbage that faulted in
`memcmp` (`BFAR=0x28C0_F85F`).

Fix: decode `(h1 & 0xFF7F) == 0xF85F` as a new `Instruction::LdrLit32 { rt,
imm12, add }` (base `Align(PC+4,4)`, U bit selects +/-) before the T4 pattern.
Verified: the 30-line probe now returns from `nmea::parse_bytes` and keeps
ticking, and the traceveil firmware no longer faults on NMEA reception.

Remaining emulator gap: the EasyDMA RX path delivers host bytes in bursts; after
~5 s (about 1 KB) of replay the buffered driver stops reading. Next: pace bytes
into the DMA at the configured baud rate (one RXDRDY per byte, `frame_cycles`
apart) instead of draining the whole host queue in one event, so embassy's
double-buffer bookkeeping matches silicon.

## Working: polled legacy UART under `feature = "sim"`

`BufferedUarte` needs the UARTE EasyDMA + PPI + TIMER1 chain, and the model does
not reproduce its wake handshake (bytes trickle at ~35 B/s and whole sentences
never arrive). The simulator build now talks to the same peripheral in its
legacy UART personality (`firmware/src/gnss/sim_uart.rs`: `ENABLE = UART`,
poll `EVENTS_RXDRDY`, read `RXD`, write `TXD`). Only that module and the two
sim-gated branches in `gnss/mod.rs` differ; NMEA framing, the fix/GSV trackers,
the state machine and storage are the production code.

With the 1 Hz NMEA replay from `track-20s.yaml` the real ELF now walks the state
machine end to end:

```
sim tick: state=S1Sniffing  fix=false  <- sniffing, no fix yet
sim tick: state=S1Sniffing  fix=false  sats=2
sim tick: state=S3Tracking  fix=true   spd=28.9   <- GGA+RMC parsed, fix valid
```

Run: `labwired test --script tools/firmware_sim/labwired/track-20s.yaml --rtt`
then decode the RTT log with `defmt-print -e <sim elf>`; CI can grep for
`state="S3Tracking" fix=true`.

## microSD: where it stands

`traceveil-sim.yaml` attaches the `microsd` twin to SPI3 with a FAT32 image from
`make_fat32.py`. The stock nRF52840 chip descriptor is *correct* as shipped: P1
is a compact window at 0x50000800 whose offsets are P1 block offsets shifted by
0x500 (P0 keeps 0x50000000..0x500007FF visible). Do not "fix" that base to
0x50000300 - that was tried and it breaks every P1 output (and faults on
P1.DETECTMODE).

With the stock window the card model does see traffic: the firmware's first
ESTABLISH of CS/CMD0 shows up as `[sd] select` / `[sd] cmd 40` (enable with
`LABWIRED_SD_DEBUG=1`). Two problems remain:

1. Out of ~66k CS windows in the first virtual second only four assemble a
   six-byte command frame. embedded-sdmmc writes each command as one six-byte
   `Operation::Write` inside one `SpiDevice::transaction`, so the bytes are not
   reaching the device's `transfer()` on the EasyDMA SPI path. Symptom:
   `open_raw_volume` returns `DeviceError(CardNotFound)` because the card never
   leaves its idle state.
2. While that fails, the driver retries with blocking delays: the boot burns
   ~15 virtual seconds (and the power task reacts to the time jump).

Next: make the nRF52 SPIM model feed every byte of an EasyDMA TX buffer to the
selected `SpiDevice` (the per-byte `transfer()` path works, since CMD0 gets
through sometimes), then mount should complete and `sd_card`'s `written_lbas`
will hold the GPZ blocks.

## microSD writes work: GPZ lands on the emulated card

Two fixes were needed after the card was finally selectable:

1. The microSD twin cleared its queued response bytes on `cs_release`.
   embedded-sdmmc drives every byte as its own `SpiDevice` transaction, so it
   re-asserts CS to clock the response it did not shift out inline; clearing the
   queue there made every command response read back as 0xFF and the driver
   retried CMD0 forever (the 6e4 single-byte CS windows). Keeping the response
   queue across CS edges fixes card init: `CardNotFound` is gone.
2. `make_fat32.py` now sizes the volume to at least 65525 clusters (512-byte
   clusters, ~35 MiB), because embedded-sdmmc derives the FAT type from the
   cluster count and rejected the previous 16 MiB / 3828-cluster image as
   "FAT12 is unsupported".

With both, boot logs `SD logger initialized` in ~1 ms, the 1 Hz replay reaches
`S3Tracking`, and a 110 s track followed by silence (the GNSS task flushes the GPZ
cache when the session ends) writes real blocks:

    blocks_written: 18, written_lbas: [2049, 2080, 2627, 3174, 3175, 3176, 3177]

(`FSInfo`, both FATs, the root directory and three data clusters).
[extract_gpz.py](extract_gpz.py) rebuilds the card image from `result.json` +
the base image and pulls the file out through FAT32; decoding the GPZ with
`gt gps` and comparing it to the injected track is the remaining acceptance
check. Run with `--inspect-bytes-max 65536` so the artifact carries the blocks.

## End-to-end gate

[gate.py](gate.py) is the CI-shaped entry point:

    python tools/firmware_sim/labwired/gate.py --labwired <patched labwired>

Steps: build the simulator ELF, generate the FAT32 card, replay `track-sd-110.yaml`
(1 Hz GGA/RMC via uart_injections + silence so the GNSS session flushes the GPZ
cache), require `state="S3Tracking" fix=true` in the decoded defmt log, then
`extract_gpz.py` (result.json written blocks + base image -> FAT32 -> file) and
`verify_gpz.py` (decode with `gps_tracker_tools.gps_format`, compare every point
with the injected track; tolerance 3 m).

Measured on this machine: 108 points stored, worst offset **0.72 m** from the
injected track (GPZ V1 1e5 quantisation is ~1.1 m), wall time a few seconds with
the patched CLI already built.

## Corner-case scenarios

[scenarios.py](scenarios.py) runs the same real ELF through the paths the happy
path does not reach, each with its own assertion (scripts are generated on the
fly, so they cannot drift from `gen_nmea_script.py`):

| scenario | injection | what must happen |
|---|---|---|
| `midnight` | track starts 23:59:50 UTC, 40 samples, date advances with the clock | prior day compacts to `/2026/05/20260515.GL0` (valid GPSL0 v3 ending 23:59:59) alongside new `/2026/05/20260516.GPZ` (starting 00:00:00); no "timestamp jump" warning |
| `month` | same start on 31 May | `/2026/05/20260531.GL0` and `/2026/06/20260601.GPZ` (the month directory is created) |
| `leap` | same start on 28 Feb 2028 | `/2028/02/20280228.GL0` and `/2028/02/20280229.GPZ` |
| `indoor` | GGA quality 0, RMC `V`, GSV SNRs 8..15 (below the 22 dB threshold) | `S2Sleep(IndoorNoSky)` with the 20 s then 40 s sniff backoff; nothing written to the card |
| `jump` | NMEA time steps +2 h after sample 12 | `GPS log skipped: timestamp jump detected`; a single file holding only pre-jump points |
| `jump_back` | NMEA time steps -2 h after sample 12 | the same rejection; no post-jump point is stored |
| `battery` | emulator has no battery divider, so SAADC reads 0 | boot reports `bare/unpopulated divider -> VBAT=N/A` and tracking still starts |
| `vbat_normal` | **v2 build** + `vbat_sim` analog part driving 3900 mV on AIN7 | boot reads ~3899 mV through the 1:1 divider, no locks, tracking starts |
| `vbat_low` | same board, 2700 mV | boot enters low-battery mode (`low_batt=true`); nothing is powered and no tracking |
| `vbat_drop` | 3900 mV then 2700 mV after 5 s | EMA drops below 2800 mV, `low_batt=true`, GNSS releases lease and `3.3V_SW OFF` |
| `vbat_recover` | healthy, sag at 5 s, back to 3200 mV at 180 s | enters low-battery mode around 90 s, then `low_batt=false` and `3.3V_SW ON` once the filtered voltage clears 3050 mV |
| `indoor_exit` | 25 s indoor weak sky (SNR 10) -> 30 s outdoor strong sky + valid fix | sleeps with `IndoorNoSky` (20 s backoff), wakes outdoors into `S3Tracking` and logs monotonic GPZ points |
| `v2_pqtmepe` | **v2 build**, HDOP 2.8 + good `$PQTMEPE` (5 m) -> bad/empty `$PQTMEPE` | admits `S3Tracking` under `$PQTMEPE` then drops to `S4Reacquire` when accuracy degrades |
| `reacquire` | valid fix with 8 s tunnel dropout (`12..20`) then 35 s long loss (`30..65`) | enters `S4Reacquire` and recovers to `S3Tracking` without logging dropout points, then hits `ReacquireTimeout` |

The battery voltage is injected through `traceveil-v2-sim.yaml`: an inline
`labwired.part/v1` pack (`vbat_sim`, an `analog_source` with a `terminal_mv`
input) attached as `external_devices: {connection: saadc, channel: 7}` (P0.31 =
AIN7). The test script drives it with

    stimuli:
      - target: { component: "vbat", channel: "terminal_mv" }
        value: 2700

    trigger: !after_cycles { cycles: N }   # default at_start

    python tools/firmware_sim/labwired/scenarios.py --skip-build   # LABWIRED_BIN or PATH

The emulator's SAADC can take a millivolt level through
`Peripheral::set_adc_channel_input`, but no script/stimulus path reaches it yet,
so the battery *math* (ADC scale, LiPo table, EMA fast-step, low-battery
hysteresis, rail teardown) is covered by host tests instead:
`tools/firmware_sim/tests/corners.rs` (14 tests) plus the pre-existing
`sim_suite.rs`. Those tests also pin the UTC date rollover (day / month / year /
leap day / u32 max) that decides the daily GPZ file name.




## NMEA tap gate (`tap_gate.py`)

The opt-in NMEA passthrough (`CMD_NMEA_STREAM`, `0x12`) has its own gate:

    python tools/firmware_sim/labwired/tap_gate.py

It builds two simulator images and runs the same 20 s 1 Hz replay on each,
extended to 100 virtual seconds so a still receiver has time to sleep:

| build | what must happen |
|---|---|
| `...sim` (shipped) | **zero** `nmea tap:` lines, the device still reaches `S3Tracking`, and it sleeps after the track ends |
| `...sim-nmea-tap` | every injected `$GPGSV` and `$GPGGA` is forwarded intact with its C/N0, and the tap's 120 s window keeps the receiver awake past the point the off build sleeps |

`sim-nmea-tap` is an emulator-only stand-in for the host's BLE request (the
emulator has no BLE link); the tap filter, `NmeaLineBuffer` framing and the
state machine are the production code. Board v1 and v2 both run the same
`gnss_task`, so the gate covers both; the host suite
(`tools/firmware_sim/tests/nmea_tap_e2e.rs`) covers the per-constellation
sentence sets of the L76K and the LC76G-PA and the state-machine wake lease.

The gate uses `traceveil-tap.yaml` (board v1, nothing attached): the microSD is
irrelevant for the tap, and a missing card image makes `embedded-sdmmc` retry for
~15 virtual seconds before the GNSS task is even spawned.

**Prerequisite**: the patched LabWired build (see "Known blocker: RTC1 alarms"
and "Emulator patches"). With the stock 0.26.0 binary the executor parks after
boot and neither the RTC1 tick nor the UART RX wakes it, so the replay never
reaches the GNSS task. The patched source checkout lives at
`%TEMP%\labwired-src`; run `build_patched_labwired.ps1` to rebuild it and
install the result as `~/.local/bin/labwired-patched.exe` (the gate looks that
name up on `PATH`; `--labwired` or `LABWIRED_BIN` overrides it).

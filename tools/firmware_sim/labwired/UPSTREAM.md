# Upstream LabWired issues found while emulating Traceveil

Five model bugs in `w1ne/labwired-core` blocked running a real nRF52840 firmware
(`embassy` 0.10/0.11, `buffered_uarte`, `embedded-sdmmc`) in the emulator. All
are fixed in [patches/labwired-nrf52840-cpu-rtc-uart.patch](patches/labwired-nrf52840-cpu-rtc-uart.patch)
against commit `3bd3e6b35e965ccf4451dc632a12f29c4d0073a3`, and
[ci_build_labwired.sh](ci_build_labwired.sh) builds that patched CLI for the
emulator gate. Each entry below is issue-ready: symptom, reproduction, cause, fix.

## 1. Cortex-M: Thumb-32 literal LDR decoded as indexed writeback

**Symptom.** A firmware that parses NMEA faulted in
`compiler_builtins::mem::compare_bytes` with `BFAR=0x28C0_F85F`; a smaller build
with the same call just spun at one PC. Instruction trace showed
`PC=0x0008_be2` repeating with
`LdrImm32Idx { rt: 2, rn: 15, imm8: 4, pre_index: false, add: false, writeback: true }`.

**Cause.** `decode_ldst_single` decodes `1111 1000 0101 Rn | Rt 1 P U W imm8`
as an indexed load when `(h1 & 0xFFF0) == 0xF850`. That pattern also matches
`1111 1000 U 101 1111 Rt imm12` — the **literal-pool** form `LDR.W Rt, [PC,
#±imm12]`, which rustc emits for negative offsets in `nmea`/`nom`. Decoded as
the indexed form with `Rn = PC` the address is written back into PC, so the core
runs garbage.

**Fix.** Match `(h1 & 0xFF7F) == 0xF85F` first and decode `LdrLit32 { rt, imm12,
add }`, executing with base `Align(PC+4, 4)` and U selecting `+`/`-`.

**Reproduction.** 30-line probe (`probe-rtc/src/bin/nmea.rs`) builds one
`$GPTXT,hello*01` sentence and calls `nmea::parse_bytes`; before the fix it never
returns, after it logs the result and keeps ticking.

## 2. nRF52 RTC: re-arming piles up wake events until alarms stop

**Symptom.** `embassy-time` ticks fire once and then never again; a debug build
panics with `peripheral 8 holds 9 live events (ceiling 8)`.

**Cause.** `take_scheduled_events` queues a wake on every MMIO collect for the
same alarm source, and the 24-bit OVRFLW compare makes each new deadline differ
by a few counter ticks. The scheduler has no cancel, so entries accumulate.

**Fix.** Only arm a wake that is not already queued within a few cycles, and keep
at most one far-future wake in flight (near compare alarms re-arm themselves).

**Reproduction.** `probe-rtc` (minimal embassy-time firmware) prints `tick N`
every 100 ms after the fix; before it prints only `boot`.

## 3. nRF52 UARTE: EasyDMA RX never pulses RXDRDY through PPI

**Symptom.** `embassy_nrf::buffered_uarte` receives nothing at all; the DMA
buffer in RAM is filled but the driver's byte counter (TIMER1) never advances.

**Cause.** `do_easydma_rx` latches `EVENTS_RXDRDY` but never reports it as a
`fired_event`, so the `EVENTS_RXDRDY -> TIMER.TASKS_COUNT` PPI channel never
fires.

**Fix.** Emit one `EVENTS_RXDRDY` `fired_event` per byte copied (and `ENDRX`
when a full buffer completes).

## 4. microSD: response bytes cleared on chip-select release

**Symptom.** `embedded-sdmmc` mounts nothing: `DeviceError(CardNotFound)`, with
tens of thousands of single-byte CS windows after the first CMD0.

**Cause.** The twin clears its queued response on `cs_release`. The driver drives
every byte as its own `SpiDevice` transaction, so it re-asserts CS to clock the
response it did not shift out inline; the first byte (NCR 0xFF) consumes the
clear and the rest of the response is gone, so the driver retries CMD0 forever.

**Fix.** Keep the queued response across CS edges (a card whose response has not
been clocked out yet still has it).

## 5. microSD + embedded-sdmmc: FAT type by cluster count

Not a LabWired bug, a host-side requirement worth documenting: `embedded-sdmmc`
derives FAT12/16/32 from the cluster count (thresholds 4085 / 65525), so a
FAT32 image must have at least 65525 clusters. With 512-byte clusters that is
~35 MiB — `make_fat32.py` sizes the volume accordingly. A 16 MiB / 3828-cluster
image is rejected as `FormatError("FAT12 is unsupported")`.

## 6. Cortex-M: `UQADD8` (and the byte saturating/halving family) was not decoded

**Fixed** in this patch: the decoder only knew SADD8/UADD8/SSUB8/USUB8, so every
byte lane saturating/halving form fell through and the 4-byte instruction was
**skipped** -- the arithmetic simply did not happen. LLVM lowers
`u8::saturating_add` to `UQADD8` on `thumbv7em`, which made the v2 battery
debounce counter stay at 0 and the low-voltage lock never trip on a sagging
pack (no fault, no diagnostic).

**Original report.**

**Symptom.** The v2 battery debounce counter never rises: `low_streak` stays 0 no
matter how many low samples pass, so the low-voltage lock never trips while the
pack sags (the boot-time lock does work, because it does not use the counter).

**Reproduction.** `python tools/firmware_sim/labwired/scenarios.py --only
vbat_drop` (declared XFAIL for this reason). The same run with `low_streak`
widened to `u32` locks at 120 s and cuts `3.3V_SW`; with `u8` it stays at
`flash_lock=false` forever. Replacing `saturating_add(1)` with `wrapping_add(1)`
also makes the `u8` counter work.

**Cause (suspected).** LLVM lowers `u8::saturating_add` to a compare followed by
a conditional add (an IT block or a carry-flag sequence). The emulator executes
it as if the condition never holds, so the store of `value + 1` is skipped. The
byte load/store paths themselves look correct
(`exec_strb_imm`/`exec_ldrb_imm`), so the flags/IT-block path is the suspect.

**Next step.** Disassemble the `u8` and `u32` variants of `battery_task`, turn
the difference into a `probe-rtc`-style minimal binary, and fix the first
instruction the emulator gets wrong. Until then the `vbat_drop` / `vbat_recover`
scenarios are marked `known` in `scenarios.py` (XFAIL) and the recovery logic is
covered by `tools/firmware_sim/tests/corners.rs`.


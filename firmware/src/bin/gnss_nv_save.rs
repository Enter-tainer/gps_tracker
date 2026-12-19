#![no_std]
#![no_main]

//! Standalone LC76G(PA) NV-save acknowledgement probe (Traceveil v2.1).
//!
//! The main firmware logs `GPS NV save rejected (code=1)` before every sleep. Per
//! Quectel LC26G&LC76G&LC86G_Series_GNSS_Protocol_Specification V1.2 §2.4.1,
//! `<Result>` 1 means *"Command is being processed. Please wait for the result."*,
//! and §2.4.45 shows `$PAIR511` answering **twice**: `$PAIR001,511,1` (processing)
//! then `$PAIR001,511,0` (done). Treating the first answer as a failure is wrong,
//! and the main firmware then sends `$PAIR650,0` (enter Backup, which stops accepting
//! commands) while the flash write may still be in flight.
//!
//! This probe powers the GNSS rail, resets the module, and prints every
//! `$PAIR001,511,x` / `$PAIR001,513,x` / `$PAIR001,650,x` with a millisecond
//! timestamp, so the real 1 -> 0 gap is measurable in ~15 s instead of inside a
//! 300 s wake/search/sleep cycle.
//!
//! It reuses the firmware's proven `safe_uarte::GnssUart` driver (EasyDMA ring buffer,
//! partial reads) instead of the plain `embassy_nrf::uarte` API, which only completes a
//! read once the whole buffer is filled.
//!
//! Pins (docs/design-v2.1-final.md): UARTE0 TX = P0.06, RX = P0.08,
//! RESET_N = P0.02 (low >= 100 ms, then Hi-Z, never push-pull high),
//! GPS_EN pin 5 = P1.13 (RESERVED, must stay Hi-Z), 3.3V_SW enable = P0.13 (low = ON).

#[path = "../gnss/safe_uarte.rs"]
mod safe_uarte;

/// Minimal stand-in for the firmware's breadcrumb tracer, which `safe_uarte` uses to
/// mark its lifecycle in the `gpregret2` register. Not needed by this probe.
mod diag {
    pub const GNSS_NEW: u8 = 0x22;
    pub const GNSS_DROP: u8 = 0x23;

    pub struct DiagScope;

    impl DiagScope {
        pub fn enter(_code: u8) -> Self {
            Self
        }
    }
}

use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_nrf::gpio::{Flex, Level, Output, OutputDrive};
use embassy_nrf::{bind_interrupts, peripherals};
use embassy_time::{Duration, Instant, Timer};
use {defmt_rtt as _, panic_probe as _};

#[cortex_m_rt::pre_init]
unsafe fn relocate_vtor() {
    unsafe extern "C" {
        static __vector_table: u32;
    }
    unsafe {
        let scb = &*cortex_m::peripheral::SCB::PTR;
        scb.vtor.write(&__vector_table as *const u32 as u32);
        cortex_m::asm::dsb();
        cortex_m::asm::isb();
    }
}

bind_interrupts!(struct Irqs {
    UARTE0 => safe_uarte::InterruptHandler;
});

const CMD_POWER_ON: &[u8] = b"$PAIR002*38\r\n";
const CMD_VERNO: &[u8] = b"$PQTMVERNO*58\r\n";
const CMD_511: &[u8] = b"$PAIR511*3F\r\n";
const CMD_513: &[u8] = b"$PAIR513*3D\r\n";
const CMD_650: &[u8] = b"$PAIR650,0*25\r\n";

const WINDOW_MS: u64 = 3_000;
const SLEEP_WINDOW_MS: u64 = 1_500;
const BOOT_WINDOW_MS: u64 = 1_500;

/// Reload the hardware WDT if the main firmware left it running across SWD reset.
#[inline]
fn feed_wdt_if_running() {
    let wdt = nrf_pac::WDT;
    if wdt.runstatus().read().runstatus() {
        wdt.rr(0).write(|w| w.0 = 0x6E52_4635);
    }
}

fn parse_pair001(line: &[u8]) -> Option<(u16, u8)> {
    let s = core::str::from_utf8(line).ok()?;
    let mut it = s.split(',');
    if it.next()? != "$PAIR001" {
        return None;
    }
    let cmd = it.next()?.parse::<u16>().ok()?;
    let res = it.next()?.split('*').next()?.parse::<u8>().ok()?;
    Some((cmd, res))
}

/// Read one complete `$...\n` line, or `None` on timeout / line overflow.
async fn read_line(
    uart: &mut safe_uarte::GnssUart<'_>,
    out: &mut [u8],
    timeout_ms: u64,
) -> Option<usize> {
    let mut chunk = [0u8; 64];
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    let mut n = 0usize;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let wait = deadline - now;
        match select(uart.read(&mut chunk), Timer::after(wait)).await {
            Either::First(Ok(k)) if k > 0 => {
                for &b in &chunk[..k] {
                    if b == b'$' {
                        n = 0;
                    }
                    if n < out.len() {
                        out[n] = b;
                        n += 1;
                    }
                    if b == b'\n' {
                        return Some(n);
                    }
                }
            }
            Either::First(Ok(_)) => {}
            Either::First(Err(_)) => n = 0,
            Either::Second(()) => return None,
        }
    }
}

struct AckReport {
    count: u32,
    first: Option<(u8, u64)>,
    last: Option<(u8, u64)>,
}

/// Send one PAIR command and dump every matching `$PAIR001` with its ms offset.
async fn probe(
    uart: &mut safe_uarte::GnssUart<'_>,
    line: &mut [u8],
    label: &str,
    cmd: &[u8],
    cmd_id: u16,
    window_ms: u64,
) -> AckReport {
    let mut report = AckReport {
        count: 0,
        first: None,
        last: None,
    };
    let t0 = Instant::now();
    uart.write_all(cmd).await;
    loop {
        let elapsed = t0.elapsed().as_millis();
        if elapsed >= window_ms {
            break;
        }
        let Some(n) = read_line(uart, line, window_ms - elapsed).await else {
            break;
        };
        if let Some((cid, res)) = parse_pair001(&line[..n]) {
            if cid == cmd_id {
                report.count += 1;
                if report.first.is_none() {
                    report.first = Some((res, elapsed));
                }
                report.last = Some((res, elapsed));
                info!(
                    "{} ack#{}: code={} at {} ms",
                    label, report.count, res, elapsed
                );
            }
        }
    }
    report
}

/// Bring the module up (power on subsystem + version query) and print what it answers.
async fn bring_up(uart: &mut safe_uarte::GnssUart<'_>, line: &mut [u8], baud_tag: &str) -> bool {
    let mut answered = false;

    let t0 = Instant::now();
    uart.write_all(CMD_POWER_ON).await;
    while t0.elapsed().as_millis() < BOOT_WINDOW_MS {
        let left = BOOT_WINDOW_MS.saturating_sub(t0.elapsed().as_millis());
        let Some(n) = read_line(uart, line, left).await else {
            break;
        };
        if let Some((cid, res)) = parse_pair001(&line[..n]) {
            info!("BOOT({}) PAIR001,{},{}", baud_tag, cid, res);
            answered = true;
        } else if let Ok(s) = core::str::from_utf8(&line[..n]) {
            let s = s.trim_end();
            if s.starts_with("$PQTM") || s.starts_with("$GN") || s.starts_with("$GP") {
                answered = true;
            }
        }
    }

    let t1 = Instant::now();
    uart.write_all(CMD_VERNO).await;
    while t1.elapsed().as_millis() < BOOT_WINDOW_MS {
        let left = BOOT_WINDOW_MS.saturating_sub(t1.elapsed().as_millis());
        let Some(n) = read_line(uart, line, left).await else {
            break;
        };
        if let Ok(s) = core::str::from_utf8(&line[..n]) {
            let s = s.trim_end();
            if s.starts_with("$PQTMVERNO") {
                info!("VERNO({}): {}", baud_tag, s);
                answered = true;
            }
        }
    }
    answered
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut p = embassy_nrf::init(Default::default());
    feed_wdt_if_running();

    // GPS_EN (pin 5) is RESERVED on LC76G: permanently Hi-Z, never driven.
    let mut en_pin5 = Flex::new(p.P1_13.reborrow());
    en_pin5.set_as_disconnected();
    core::mem::forget(en_pin5);

    // 3.3V_SW is active HIGH (power/mod.rs drives `set_high()` to power on), then let
    // the rail settle.
    let mut sw_en = Output::new(p.P0_13.reborrow(), Level::High, OutputDrive::Standard);
    Timer::after(Duration::from_millis(300)).await;

    // Exiting Backup needs RESET_N low >= 100 ms, then release to Hi-Z.
    let mut rst = Flex::new(p.P0_02.reborrow());
    rst.set_low();
    rst.set_as_output(OutputDrive::Standard);
    Timer::after(Duration::from_millis(120)).await;
    rst.set_as_disconnected();
    core::mem::forget(rst);
    Timer::after(Duration::from_millis(400)).await;

    let mut line = [0u8; 128];
    info!("=== LC76G PAIR ack probe: NV save (511) / settings save (513) / backup (650) ===");

    // The firmware upgrades the module to 921600 and persists it, so try that first.
    let mut uart = safe_uarte::GnssUart::new(
        p.UARTE0.reborrow(),
        p.TIMER1.reborrow(),
        p.PPI_CH8.reborrow(),
        p.PPI_CH9.reborrow(),
        p.PPI_GROUP1.reborrow(),
        p.P0_08.reborrow(),
        p.P0_06.reborrow(),
        Irqs,
        921_600,
    );

    let mut alive = bring_up(&mut uart, &mut line, "921600").await;
    if !alive {
        warn!("no answer at 921600, retrying at 115200");
        uart.set_baudrate(115_200);
        alive = bring_up(&mut uart, &mut line, "115200").await;
    }
    if !alive {
        // Last resort: full power cycle (rail off >= 1 s per LC76G HW Design §3.5).
        warn!("still silent; power-cycling the rail");
        sw_en.set_low();
        Timer::after(Duration::from_millis(1_200)).await;
        sw_en.set_high();
        Timer::after(Duration::from_millis(400)).await;
        let mut rst = Flex::new(p.P0_02.reborrow());
        rst.set_low();
        rst.set_as_output(OutputDrive::Standard);
        Timer::after(Duration::from_millis(120)).await;
        rst.set_as_disconnected();
        core::mem::forget(rst);
        Timer::after(Duration::from_millis(400)).await;
        uart.set_baudrate(921_600);
        alive = bring_up(&mut uart, &mut line, "921600/pc").await;
        if !alive {
            uart.set_baudrate(115_200);
            alive = bring_up(&mut uart, &mut line, "115200/pc").await;
        }
        if !alive {
            warn!("module never answered; aborting");
            loop {
                feed_wdt_if_running();
                Timer::after(Duration::from_millis(500)).await;
            }
        }
    }

    // 1. Navigation data save. Per the spec the module answers `1` (processing) then
    //    `0` (done); measure that gap, then repeat immediately to see what a second
    //    save while the first is still running answers (e.g. 5 = MNL service busy).
    let r1 = probe(&mut uart, &mut line, "511 #1", CMD_511, 511, WINDOW_MS).await;
    info!(
        "511 #1 summary: acks={} first={:?} last={:?}",
        r1.count, r1.first, r1.last
    );
    let r2 = probe(&mut uart, &mut line, "511 #2", CMD_511, 511, WINDOW_MS).await;
    info!(
        "511 #2 summary: acks={} first={:?} last={:?}",
        r2.count, r2.first, r2.last
    );

    // 2. Settings save, for comparison with 511.
    let r3 = probe(&mut uart, &mut line, "513", CMD_513, 513, WINDOW_MS).await;
    info!(
        "513 summary: acks={} first={:?} last={:?}",
        r3.count, r3.first, r3.last
    );

    // 3. Backup entry, exactly what the firmware sends before cutting the rail.
    let r4 = probe(&mut uart, &mut line, "650", CMD_650, 650, SLEEP_WINDOW_MS).await;
    info!(
        "650 summary: acks={} first={:?} last={:?}",
        r4.count, r4.first, r4.last
    );

    info!("=== probe finished; module left in Backup, rail still ON ===");
    loop {
        feed_wdt_if_running();
        Timer::after(Duration::from_millis(500)).await;
    }
}

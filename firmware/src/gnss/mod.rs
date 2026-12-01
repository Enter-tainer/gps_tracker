pub mod agnss;
pub mod caps;
pub mod driver;
pub mod l76k;
pub mod lc76g_pa;
#[cfg(feature = "sim")]
pub mod sim_uart;
pub mod nmea_stream;
pub mod state_machine;

#[allow(unused_imports)]
pub use agnss::{
    set_agnss_message_queue, AgnssMessage, AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE,
};
#[allow(unused_imports)]
pub use caps::{AgnssProtocol, GnssCaps, GnssChip, GNSS_CAPS};

use core::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use embassy_futures::select::{select, select3, Either, Either3};
use embassy_nrf::buffered_uarte::{BufferedUarte, BufferedUarteRx, BufferedUarteTx};
use embassy_nrf::uarte;
#[cfg(feature = "board-v1")]
use embassy_nrf::{peripherals, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Ticker, Timer};

use crate::board::BOARD_CAPS;
#[cfg(feature = "gps-l76k")]
use crate::casic::{CasicParser, CasicParserState};
use crate::power::{self, RailLease};
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
use crate::power::RailAcquireOutcome;
use crate::storage;
use crate::system_info::{GpsState, SYSTEM_INFO};
use crate::Irqs;

#[cfg(feature = "gps-l76k")]
use agnss::AgnssOutcome;
use driver::{GnssProtocol, L76kProtocol, Lc76gPaProtocol};
use nmea_stream::{
    FixTracker, GsvSnrTracker, NmeaLineBuffer, PqtmEpe, PqtmepeParse, SpeedAverage,
};
use state_machine::{SmAction, SmCore, SmState};

const EPE_STALE_TIMEOUT_MS: u64 = 2_500;
const SLEEP_ACK_TIMEOUT_MS: u64 = 350;

#[derive(Clone, Copy, Debug)]
enum GnssCmd {
    Motion(bool),
    UserWake,
    BleWake,
    KeepAliveSecs(u32),
    LowBattLock(bool),
    #[cfg_attr(not(feature = "gps-l76k"), allow(dead_code))]
    AgnssPending,
}

static GNSS_CMD_CHANNEL: Channel<CriticalSectionRawMutex, GnssCmd, 8> = Channel::new();
static MOTION_FLAG: AtomicBool = AtomicBool::new(true);
static KEEP_ALIVE_REMAINING_S: AtomicU16 = AtomicU16::new(0);

/// Wake GNSS from BLE command (`CMD_GPS_WAKEUP`).
pub async fn trigger_gps_wakeup() {
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::BleWake);
}

/// Wake GNSS from physical user interaction (button press / LIS2DW12 double-tap).
/// Immediately clears indoor backoff timer and starts 8-second `$xxGSV` sky sniff.
pub async fn trigger_user_wake() {
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::UserWake);
}

/// Keep GNSS awake for `duration_minutes` (0 cancels).
pub async fn set_gps_keep_alive(duration_minutes: u16) {
    let secs = (duration_minutes as u32) * 60;
    KEEP_ALIVE_REMAINING_S.store(secs.min(u16::MAX as u32) as u16, Ordering::Relaxed);
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::KeepAliveSecs(secs));
}

pub async fn get_keep_alive_remaining_s() -> u16 {
    KEEP_ALIVE_REMAINING_S.load(Ordering::Relaxed)
}

/// Notify GNSS state machine of IMU motion classification (`true` = moving, `false` = still).
pub fn notify_motion_state(moving: bool) {
    if MOTION_FLAG.load(Ordering::Relaxed) != moving
        && GNSS_CMD_CHANNEL.try_send(GnssCmd::Motion(moving)).is_ok()
    {
        MOTION_FLAG.store(moving, Ordering::Relaxed);
    }
}

#[allow(dead_code)]
pub fn is_motion_active() -> bool {
    MOTION_FLAG.load(Ordering::Relaxed)
}

pub fn notify_low_batt_lock(locked: bool) {
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::LowBattLock(locked));
}

#[cfg(feature = "gps-l76k")]
pub(super) fn notify_agnss_pending() {
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::AgnssPending);
}

#[inline]
fn active_protocol() -> &'static dyn GnssProtocol {
    if GNSS_CAPS.uses_pair_cmds {
        &Lc76gPaProtocol
    } else {
        &L76kProtocol
    }
}

#[inline]
fn sm_to_wire_state(s: SmState) -> GpsState {
    match s {
        SmState::S0Boot => GpsState::S0Initializing,
        SmState::S1Sniffing | SmState::S1Acquiring | SmState::S4Reacquire => {
            GpsState::S1GpsSearchingFix
        }
        SmState::S2Sleep => GpsState::S2IdleGpsOff,
        SmState::S3Tracking | SmState::S5HighSpeed => GpsState::S3TrackingFixed,
    }
}

#[cfg(not(feature = "sim"))]
async fn write_all_uart(tx: &mut BufferedUarteTx<'_>, mut buf: &[u8]) {
    while !buf.is_empty() {
        match tx.write(buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf = &buf[n..],
        }
    }
    let _ = tx.flush().await;
}

#[cfg(feature = "sim")]
async fn write_all_uart(tx: &mut sim_uart::SimTx, buf: &[u8]) {
    let _ = tx.write(buf).await;
}

/// Hardware bundle passed to `gnss_task`.
#[cfg(feature = "board-v1")]
pub struct GnssHw {
    pub uarte: Peri<'static, peripherals::UARTE0>,
    pub rx: Peri<'static, peripherals::P0_22>,
    pub tx: Peri<'static, peripherals::P0_20>,
    pub en: Peri<'static, peripherals::P0_24>,
    pub timer1: Peri<'static, peripherals::TIMER1>,
    pub ppi_ch8: Peri<'static, peripherals::PPI_CH8>,
    pub ppi_ch9: Peri<'static, peripherals::PPI_CH9>,
    pub ppi_group1: Peri<'static, peripherals::PPI_GROUP1>,
}

#[cfg(feature = "board-v2")]
pub type GnssHw = crate::board::SwGpsPeripherals;

#[embassy_executor::task]
pub async fn gnss_task(mut hw: GnssHw) {
    let proto = active_protocol();
    let mut sm = SmCore::new(proto.caps());
    let mut speed_avg = SpeedAverage::new();
    #[cfg(feature = "gps-l76k")]
    let mut casic = CasicParser::new();

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    lc76g_pa::ensure_safe_idle_pins(&mut hw);

    let mut last_logged_ts: u32 = 0;
    let mut sent_backup_cmd_last_sleep = false;

    loop {
        if !sm.is_awake() {
            {
                let mut info = SYSTEM_INFO.lock().await;
                info.gps_state = GpsState::S2IdleGpsOff;
                info.location_valid = false;
                info.date_time_valid = false;
                info.satellites = 0;
                info.hdop = 99.9;
                info.speed = 0.0;
                info.course = 0.0;
                info.keep_alive_remaining_s = 0;
            }
            crate::imu::set_gps_sleeping(true);

            let mut sleep_deadline = sm
                .sleep_sniff_countdown_s
                .map(|s| Instant::now() + Duration::from_secs(s as u64));
            let mut last_tick = Instant::now();

            loop {
                match sleep_deadline {
                    Some(deadline) => {
                        match select(GNSS_CMD_CHANNEL.receive(), Timer::at(deadline)).await {
                            Either::First(cmd) => {
                                let now = Instant::now();
                                let elapsed_s = now.duration_since(last_tick).as_secs() as u32;
                                last_tick = now;
                                let _ = sm.advance_sleep_elapsed_s(elapsed_s);
                                apply_cmd(&mut sm, cmd).await;
                            }
                            Either::Second(_) => {
                                let now = Instant::now();
                                let elapsed_s = now.duration_since(last_tick).as_secs() as u32;
                                last_tick = now;
                                let _ = sm.advance_sleep_elapsed_s(elapsed_s.max(1));
                            }
                        }
                    }
                    None => {
                        let cmd = GNSS_CMD_CHANNEL.receive().await;
                        let now = Instant::now();
                        let elapsed_s = now.duration_since(last_tick).as_secs() as u32;
                        last_tick = now;
                        let _ = sm.advance_sleep_elapsed_s(elapsed_s);
                        apply_cmd(&mut sm, cmd).await;
                    }
                }
                KEEP_ALIVE_REMAINING_S
                    .store(sm.keep_alive_s.min(u16::MAX as u32) as u16, Ordering::Relaxed);
                if sm.is_awake() {
                    break;
                }
                sleep_deadline = sm
                    .sleep_sniff_countdown_s
                    .map(|s| Instant::now() + Duration::from_secs(s as u64));
            }
        }

        // Acquire 3.3V_SW (enforces LC76G >= 1s off-time on board-v2)
        let acquire_outcome = match power::acquire(RailLease::Gps).await {
            Ok(outcome) => outcome,
            Err(_) => {
                let _ = sm.on_low_battery_lock(true);
                continue;
            }
        };
        crate::imu::set_gps_sleeping(false);

        #[cfg(feature = "gps-l76k")]
        {
            l76k::set_wakeup_pin(&mut hw, true);
            Timer::after_millis(150).await;
        }
        #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
        {
            lc76g_pa::ensure_safe_idle_pins(&mut hw);
            if matches!(acquire_outcome, RailAcquireOutcome::AlreadyOn)
                && sent_backup_cmd_last_sleep
            {
                // OLED kept 3.3V_SW ON across GNSS sleep: UART RX cannot exit $PAIR650,0 Backup,
                // so pulse RESET_N (P0.02) LOW >= 100 ms -> Hi-Z per LC76G HW design §3.5.
                defmt::debug!("3.3V_SW stayed ON during GNSS sleep: pulsing GPS_RST to exit Backup");
                lc76g_pa::pulse_reset_n(&mut hw).await;
            }
        }
        #[cfg(all(feature = "board-v2", feature = "gps-l76k"))]
        let _ = (acquire_outcome, sent_backup_cmd_last_sleep);
        #[cfg(feature = "board-v1")]
        let _ = (acquire_outcome, sent_backup_cmd_last_sleep);

        sent_backup_cmd_last_sleep = false;
        speed_avg.clear();
        #[cfg(feature = "gps-l76k")]
        casic.reset(Instant::now().as_millis());
        let mut fix_tracker = FixTracker::new();
        let mut gsv_tracker = GsvSnrTracker::new();
        let mut line_buf = NmeaLineBuffer::new();
        let mut last_epe: Option<(PqtmEpe, Instant)> = None;
        let mut rx_dma = [0u8; 1024];
        let mut tx_dma = [0u8; 128];

        let mut config = uarte::Config::default();
        config.baudrate = baud_to_nrf(proto.caps().default_baud);

        // Upgrade L76K baud from 9600 -> 115200 before opening session UARTE.
        // The simulator build talks to the polled legacy UART at the target rate
        // directly (the emulated model ignores BAUDRATE for RX), so skip it.
        #[cfg(not(feature = "sim"))]
        if proto.caps().default_baud != proto.caps().target_baud {
            {
                let u = BufferedUarte::new(
                    hw.uarte.reborrow(),
                    hw.timer1.reborrow(),
                    hw.ppi_ch8.reborrow(),
                    hw.ppi_ch9.reborrow(),
                    hw.ppi_group1.reborrow(),
                    hw.rx.reborrow(),
                    hw.tx.reborrow(),
                    Irqs,
                    config.clone(),
                    &mut rx_dma,
                    &mut tx_dma,
                );
                let (mut rx, mut tx) = u.split();
                // Wait for L76K AT6558R cold/backup boot UART readiness (first byte or 1200 ms)
                // so $PCAS01,5 is never dropped before the receiver starts listening at 9600 baud.
                let mut boot_buf = [0u8; 32];
                let _ = select(rx.read(&mut boot_buf), Timer::after_millis(1200)).await;
                let mut cmd_buf = [0u8; 64];
                if let Some(len) = nmea_stream::format_nmea_command(b"PCAS01,5", &mut cmd_buf) {
                    write_all_uart(&mut tx, &cmd_buf[..len]).await;
                    Timer::after_millis(150).await;
                    write_all_uart(&mut tx, &cmd_buf[..len]).await;
                }
                Timer::after_millis(300).await;
            }
            config.baudrate = baud_to_nrf(proto.caps().target_baud);
        }

        {
            #[cfg(not(feature = "sim"))]
            let (mut uart_rx, mut uart_tx) = {
                let uarte = BufferedUarte::new(
                    hw.uarte.reborrow(),
                    hw.timer1.reborrow(),
                    hw.ppi_ch8.reborrow(),
                    hw.ppi_ch9.reborrow(),
                    hw.ppi_group1.reborrow(),
                    hw.rx.reborrow(),
                    hw.tx.reborrow(),
                    Irqs,
                    config,
                    &mut rx_dma,
                    &mut tx_dma,
                );
                uarte.split()
            };
            #[cfg(feature = "sim")]
            let (mut uart_rx, mut uart_tx) = {
                sim_uart::log_selected();
                let _ = config;
                sim_uart::SimUart::new().split()
            };
            let mut read_buf = [0u8; 128];

            // Wait for LC76G(PA) UART boot readiness (first NMEA/$PAIR010 byte or 450 ms)
            // so $PQTMCFGMSGRATE and $PAIR732,1 are never dropped during module power-up.
            if proto.caps().uses_pair_cmds {
                if let Either::First(Ok(n)) =
                    select(uart_rx.read(&mut read_buf), Timer::after_millis(450)).await
                {
                    let now_ms = Instant::now().as_millis();
                    for &b in &read_buf[..n] {
                        if let Some(line) = line_buf.push_byte(b) {
                            let _ = gsv_tracker.feed_sentence(line, now_ms);
                            fix_tracker.feed_line(line, now_ms);
                        }
                    }
                }
            }

            // Send chip-specific wake init commands ($PQTMCFGMSGRATE + $PAIR732 or $PCAS03/04)
            let mut init_cmds = [[0u8; 64]; 4];
            let mut init_lens = [0usize; 4];
            let count = proto.build_init_commands(&mut init_cmds, &mut init_lens);
            for i in 0..count {
                if init_lens[i] > 0 {
                    write_all_uart(&mut uart_tx, &init_cmds[i][..init_lens[i]]).await;
                    Timer::after_millis(40).await;
                }
            }

            let mut tick = Ticker::every(Duration::from_secs(1));
            let mut agnss_active = false;
            #[cfg(not(feature = "gps-l76k"))]
            let _ = &mut agnss_active;

            loop {
                match select3(
                    uart_rx.read(&mut read_buf),
                    tick.next(),
                    GNSS_CMD_CHANNEL.receive(),
                )
                .await
                {
                    Either3::First(res) => match res {
                        Ok(n) if n > 0 => {
                            let now = Instant::now();
                            let now_ms = now.as_millis();
                            #[cfg(feature = "sim")]
                            defmt::info!("sim rx: {} byte(s) at {}ms", n, now_ms);
                            for &b in &read_buf[..n] {
                                #[cfg(feature = "gps-l76k")]
                                if proto.caps().agnss_protocol == AgnssProtocol::Casic {
                                    let casic_completed = casic.encode(b, now_ms);
                                    if casic_completed {
                                        if agnss_active
                                            && (casic.has_new_ack() || casic.has_new_nack())
                                        {
                                            if casic.has_new_nack() {
                                                defmt::debug!("CASIC AGNSS packet NACKed -> advancing");
                                            }
                                            casic.clear_casic_data();
                                            match agnss::agnss_ack_next().await {
                                                AgnssOutcome::Send(msg) => {
                                                    write_all_uart(&mut uart_tx, msg.as_slice())
                                                        .await;
                                                    agnss::agnss_mark_message_sent(
                                                        Instant::now().as_millis(),
                                                    )
                                                    .await;
                                                }
                                                AgnssOutcome::Complete => {
                                                    let _ = agnss::agnss_finish_processing().await;
                                                    agnss_active = false;
                                                    defmt::info!("CASIC AGNSS complete");
                                                }
                                            }
                                        } else {
                                            casic.clear_casic_data();
                                        }
                                    }
                                    if casic_completed
                                        || casic.parser_state() != CasicParserState::Idle
                                    {
                                        continue;
                                    }
                                }

                                if let Some(line) = line_buf.push_byte(b) {
                                    #[cfg(feature = "sim")]
                                    defmt::info!(
                                        "sim line: len={} first={:02x}",
                                        line.len(),
                                        line.first().copied().unwrap_or(0)
                                    );
                                    if proto.caps().supports_pqtmepe {
                                        match nmea_stream::parse_pqtmepe_status(line) {
                                            PqtmepeParse::Valid(epe) => {
                                                last_epe = Some((epe, now));
                                            }
                                            PqtmepeParse::EmptyOrInvalid => {
                                                last_epe = None;
                                            }
                                            PqtmepeParse::NotPqtmepe => {}
                                        }
                                    }
                                    if !gsv_tracker.feed_sentence(line, now_ms) {
                                        fix_tracker.feed_line(line, now_ms);
                                    }
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(_) => {
                            line_buf.reset();
                        }
                    },

                    Either3::Second(_) => {
                        let now = Instant::now();
                        let now_ms = now.as_millis();

                        #[cfg(feature = "gps-l76k")]
                        if proto.caps().agnss_protocol == AgnssProtocol::Casic {
                            if !agnss_active {
                                let cur_wire = sm_to_wire_state(sm.state);
                                if agnss::agnss_should_trigger(now_ms, cur_wire).await {
                                    if let Some(first_msg) =
                                        agnss::agnss_start_processing(cur_wire, now_ms).await
                                    {
                                        agnss_active = true;
                                        defmt::info!("Starting CASIC AGNSS injection");
                                        write_all_uart(&mut uart_tx, first_msg.as_slice()).await;
                                        agnss::agnss_mark_message_sent(Instant::now().as_millis())
                                            .await;
                                    }
                                }
                            } else if agnss::agnss_total_timeout(now_ms).await {
                                let _ = agnss::agnss_finish_processing().await;
                                agnss_active = false;
                                defmt::warn!("CASIC AGNSS total timeout");
                            } else if agnss::agnss_message_timeout(now_ms).await {
                                match agnss::agnss_retry_or_fail().await {
                                    AgnssOutcome::Send(msg) => {
                                        write_all_uart(&mut uart_tx, msg.as_slice()).await;
                                        agnss::agnss_mark_message_sent(Instant::now().as_millis())
                                            .await;
                                    }
                                    AgnssOutcome::Complete => {
                                        let _ = agnss::agnss_finish_processing().await;
                                        agnss_active = false;
                                    }
                                }
                            }
                        }

                        let fresh_epe_2d = last_epe.and_then(|(epe, ts)| {
                            if now.duration_since(ts).as_millis() <= EPE_STALE_TIMEOUT_MS {
                                Some(epe.epe_2d_m)
                            } else {
                                None
                            }
                        });

                        let (fix_ok, avg_spd, fix_ts, lat, lon, alt) = compute_fix_metrics(
                            &fix_tracker,
                            &mut speed_avg,
                            fresh_epe_2d,
                            now_ms,
                        );

                        if fix_ok && fix_ts > 0 && fix_ts != last_logged_ts {
                            if storage::append_gpx_point(fix_ts, lat, lon, alt).await {
                                last_logged_ts = fix_ts;
                            }
                        }

                        let (strong_sats, max_snr) =
                            gsv_tracker.count_strong(proto.caps().gsv_min_snr_db, now_ms);
                        let saw_sky = strong_sats >= proto.caps().gsv_min_strong_sats as usize;

                        let action = sm.tick_1s_ex(fix_ok, avg_spd, saw_sky, agnss_active);
                        sync_system_info(&fix_tracker, &sm, agnss_active, fix_ok, avg_spd, now_ms)
                            .await;

                        // Simulator builds have no RTT decoder at run time and no BLE
                        // console, so the state machine's progress is otherwise invisible
                        // to an emulator run. One line per tick is cheap and makes the
                        // emulator gate assertable after `defmt-print`.
                        #[cfg(feature = "sim")]
                        defmt::info!(
                            "sim tick: state={:?} fix={} sats={} max_snr={} spd={}",
                            defmt::Debug2Format(&sm.state),
                            fix_ok,
                            strong_sats,
                            max_snr,
                            avg_spd
                        );
                        KEEP_ALIVE_REMAINING_S
                            .store(sm.keep_alive_s.min(u16::MAX as u32) as u16, Ordering::Relaxed);

                        match action {
                            SmAction::SetFixRateHz(hz) => {
                                let mut cmd = [0u8; 64];
                                if let Some(len) = proto.build_fix_rate_cmd(hz, &mut cmd) {
                                    write_all_uart(&mut uart_tx, &cmd[..len]).await;
                                }
                            }
                            SmAction::PowerOffGps {
                                reason,
                                next_sniff_in_s,
                            } => {
                                defmt::info!(
                                    "GPS sleeping: reason={:?}, next_sniff={:?}s, max_snr={}, strong_sats={}",
                                    defmt::Debug2Format(&reason),
                                    next_sniff_in_s,
                                    max_snr,
                                    strong_sats
                                );
                                if power::is_rail_on() {
                                    let mut sleep_cmd = [0u8; 64];
                                    if let Some(len) = proto.build_sleep_cmd(&mut sleep_cmd) {
                                        write_all_uart(&mut uart_tx, &sleep_cmd[..len]).await;
                                        wait_sleep_ack(&mut uart_rx, &mut line_buf, proto).await;
                                        sent_backup_cmd_last_sleep = true;
                                    }
                                }
                                break;
                            }
                            SmAction::PowerOnGps { .. } | SmAction::None => {}
                        }
                    }

                    Either3::Third(cmd) => {
                        apply_cmd(&mut sm, cmd).await;
                        if !sm.is_awake() {
                            if power::is_rail_on() {
                                let mut sleep_cmd = [0u8; 64];
                                if let Some(len) = proto.build_sleep_cmd(&mut sleep_cmd) {
                                    write_all_uart(&mut uart_tx, &sleep_cmd[..len]).await;
                                    wait_sleep_ack(&mut uart_rx, &mut line_buf, proto).await;
                                    sent_backup_cmd_last_sleep = true;
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }

        #[cfg(feature = "board-v2")]
        {
            crate::board::release_v2_gps_pins_hi_z(&mut hw);
        }
        #[cfg(all(feature = "board-v1", feature = "gps-l76k"))]
        {
            l76k::set_wakeup_pin(&mut hw, false);
        }

        if BOARD_CAPS.has_sw_rail_arbitration {
            power::release(RailLease::Gps).await;
        }
        let _ = storage::flush_sd_cache().await;
    }
}

/// Simulator build: no peer answers the L76K sleep ACK, so drain whatever NMEA
/// is already on the wire and continue instead of waiting out the timeout.
#[cfg(feature = "sim")]
async fn wait_sleep_ack(
    rx: &mut sim_uart::SimRx,
    line_buf: &mut NmeaLineBuffer,
    _proto: &'static dyn GnssProtocol,
) {
    let mut buf = [0u8; 64];
    let n = rx.try_read(&mut buf);
    for &b in &buf[..n] {
        let _ = line_buf.push_byte(b);
    }
}

#[cfg(not(feature = "sim"))]
async fn wait_sleep_ack(
    rx: &mut BufferedUarteRx<'_>,
    line_buf: &mut NmeaLineBuffer,
    proto: &'static dyn GnssProtocol,
) {
    let deadline = Instant::now() + Duration::from_millis(SLEEP_ACK_TIMEOUT_MS);
    let mut buf = [0u8; 64];
    loop {
        let now = Instant::now();
        if now >= deadline {
            defmt::warn!(
                "GPS sleep ACK timed out after {}ms, proceeding",
                SLEEP_ACK_TIMEOUT_MS
            );
            break;
        }
        let rem = deadline - now;
        match select(rx.read(&mut buf), Timer::after(rem)).await {
            Either::First(Ok(n)) if n > 0 => {
                for &b in &buf[..n] {
                    if let Some(line) = line_buf.push_byte(b) {
                        if proto.is_sleep_ack(line) {
                            defmt::debug!("GPS sleep ACK ($PAIR001,650,0) received");
                            return;
                        }
                    }
                }
            }
            Either::First(Ok(_)) => continue,
            Either::First(Err(_)) => {
                line_buf.reset();
                continue;
            }
            Either::Second(_) => {
                defmt::warn!(
                    "GPS sleep ACK timed out after {}ms, proceeding",
                    SLEEP_ACK_TIMEOUT_MS
                );
                break;
            }
        }
    }
}

async fn apply_cmd(sm: &mut SmCore, cmd: GnssCmd) {
    match cmd {
        GnssCmd::Motion(m) => {
            if m {
                agnss::agnss_note_motion().await;
            }
            let _ = sm.on_motion_change(m);
        }
        GnssCmd::UserWake | GnssCmd::BleWake => {
            agnss::agnss_note_motion().await;
            let _ = sm.on_user_wake();
        }
        GnssCmd::KeepAliveSecs(s) => {
            let _ = sm.set_keep_alive_secs(s);
        }
        GnssCmd::LowBattLock(l) => {
            let _ = sm.on_low_battery_lock(l);
        }
        GnssCmd::AgnssPending => {
            #[cfg(feature = "gps-l76k")]
            let _ = sm.on_agnss_wake();
        }
    }
}

fn compute_fix_metrics(
    fix: &FixTracker,
    speed_avg: &mut SpeedAverage,
    fresh_epe_2d_m: Option<f32>,
    now_ms: u64,
) -> (bool, f32, u32, f64, f64, f32) {
    let fix_valid = fix.is_fresh_fix_ok(now_ms, fresh_epe_2d_m);
    if fix_valid {
        if let Some(knots) = fix.speed_knots {
            speed_avg.push(knots * 1.852);
        }
    }

    let mut unix_ts: u32 = 0;
    if fix.rmc_active {
        if let (Some(date), Some(time)) = (fix.fix_date, fix.fix_time) {
            use chrono::{Datelike, Timelike};
            if date.year() >= 2025 {
                let y = date.year() as u16;
                let m = date.month() as u8;
                let d = date.day() as u8;
                let h = time.hour() as u8;
                let min = time.minute() as u8;
                let s = time.second() as u8;
                storage::set_gps_time(y, m, d, h, min, s);
                if let Some(dt) = date.and_hms_opt(h as u32, min as u32, s as u32) {
                    unix_ts = dt.and_utc().timestamp().max(0) as u32;
                }
            }
        }
    }

    (
        fix_valid,
        speed_avg.average_kmh(),
        unix_ts,
        fix.lat,
        fix.lon,
        fix.alt,
    )
}

async fn sync_system_info(
    fix: &FixTracker,
    sm: &SmCore,
    agnss_active: bool,
    fix_valid: bool,
    _avg_speed_kmh: f32,
    now_ms: u64,
) {
    let mut info = SYSTEM_INFO.lock().await;
    info.gps_state = if agnss_active {
        GpsState::S5AgnssProcessing
    } else {
        sm_to_wire_state(sm.state)
    };
    info.location_valid = fix_valid;
    info.satellites = fix.satellites as u32;
    info.hdop = fix.hdop;
    info.keep_alive_remaining_s = sm.keep_alive_s.min(u16::MAX as u32) as u16;
    if fix_valid {
        info.latitude = fix.lat;
        info.longitude = fix.lon;
        info.altitude = fix.alt;
        info.speed = fix.speed_knots.map(|k| k * 1.852).unwrap_or(0.0);
        info.course = fix.course_deg;
    }
    let rmc_fresh = fix
        .last_rmc_ms
        .map(|t| now_ms.saturating_sub(t) <= nmea_stream::FIX_STALE_TIMEOUT_MS)
        .unwrap_or(false);
    let mut valid_time = false;
    if fix.rmc_active && rmc_fresh {
        if let (Some(date), Some(time)) = (fix.fix_date, fix.fix_time) {
            use chrono::{Datelike, Timelike};
            if date.year() >= 2025 {
                info.year = date.year() as u16;
                info.month = date.month() as u8;
                info.day = date.day() as u8;
                info.hour = time.hour() as u8;
                info.minute = time.minute() as u8;
                info.second = time.second() as u8;
                valid_time = true;
            }
        }
    }
    info.date_time_valid = valid_time;
}

#[inline]
fn baud_to_nrf(baud: u32) -> uarte::Baudrate {
    match baud {
        115200 => uarte::Baudrate::Baud115200,
        _ => uarte::Baudrate::Baud9600,
    }
}




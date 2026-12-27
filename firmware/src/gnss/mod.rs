pub mod agnss;
pub mod agnss_core;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
pub mod agnss_lc76g;
pub mod caps;
pub mod driver;
#[cfg(any(
    feature = "host-test",
    all(feature = "board-v2", feature = "gps-lc76g-pa")
))]
pub mod epo_codec;
pub mod epo_frame;
pub mod l76k;
pub mod lc76g_pa;
pub mod nmea_stream;
pub mod nmea_tap;
#[cfg(not(feature = "sim"))]
pub mod safe_uarte;
#[cfg(feature = "sim")]
pub mod sim_uart;
pub mod state_machine;

#[cfg(not(feature = "sim"))]
pub type UartInterruptHandler = safe_uarte::InterruptHandler;
#[cfg(feature = "sim")]
pub type UartInterruptHandler = sim_uart::InterruptHandler;

#[allow(unused_imports)]
pub use agnss::{
    AGNSS_INFO_SERIALIZED_LEN, AgnssInfoSnapshot, AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE,
    set_agnss_message_queue,
};
#[cfg(feature = "gps-l76k")]
#[allow(unused_imports)]
pub use agnss::{
    AgnssMessage, abort_agnss_upload, begin_agnss_upload, finish_agnss_upload,
    push_agnss_upload_message,
};
#[allow(unused_imports)]
pub use caps::{AgnssProtocol, GNSS_CAPS, GnssCaps, GnssChip, TrackProfile};

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, Ordering};
use embassy_futures::select::{Either, Either3, select, select3};
#[cfg(feature = "board-v1")]
use embassy_nrf::{Peri, peripherals};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Ticker, Timer};

#[cfg(not(feature = "sim"))]
use crate::Irqs;
use crate::board::BOARD_CAPS;
#[cfg(feature = "gps-l76k")]
use crate::casic::{CasicParser, CasicParserState};
use crate::power::{self, RailLease};
use crate::storage;
use crate::system_info::{GpsState, SYSTEM_INFO};

#[cfg(feature = "gps-l76k")]
use agnss::AgnssOutcome;
use driver::{ActiveProtocol, GnssProtocol};
use nmea_stream::{
    FixGateContext, FixQuality, FixTracker, GsvSnrTracker, NmeaLineBuffer, PqtmEpe, PqtmepeParse,
    SpeedAverage, TrackLogGate,
};
use state_machine::{SmAction, SmCore, SmState};

const EPE_STALE_TIMEOUT_MS: u64 = 2_500;
#[cfg(not(feature = "sim"))]
const SLEEP_ACK_TIMEOUT_MS: u64 = 350;
#[cfg(not(feature = "sim"))]
const SLEEP_POST_ACK_SETTLE_MS: u64 = 50;
#[cfg(not(feature = "sim"))]
const SLEEP_RETRY_DELAY_MS: u64 = 100;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const LC76G_POST_RESET_QUIET_MS: u64 = 250;
const LC76G_BOOT_WAIT_TIMEOUT_MS: u64 = 1_200;

#[derive(Clone, Copy, Debug)]
enum GnssCmd {
    UserWake,
    BleWake,
    KeepAliveSecs(u32),
    LowBattLock(bool),
    AgnssPending,
    /// Configure NMEA tap forwarding (`mask == 0` disables; `wake_seconds == 0` is passive).
    TapConfig {
        mask: u8,
        wake_seconds: u16,
    },
    /// Switch active GNSS tracking/navigation profile (live `$PAIR080` + state-machine update).
    SetProfile(TrackProfile),
}

static GNSS_CMD_CHANNEL: Channel<CriticalSectionRawMutex, GnssCmd, 8> = Channel::new();
static ACTIVE_PROFILE: AtomicU8 = AtomicU8::new(TrackProfile::Auto as u8);
/// Level of the IMU motion classification (`true` = moving).
///
/// Motion is a *level*, not an event: the IMU task overwrites this on every
/// sample and the GNSS task re-samples it on every tick. A dropped notification
/// can therefore delay a transition by at most one tick instead of pinning the
/// state machine in `moving` until the next physical move.
static MOTION: AtomicBool = AtomicBool::new(true);
/// Rising-edge latch so motion can cut a `S2Sleep` wait short immediately.
static MOTION_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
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

/// Read the active GNSS tracking profile (lock-free, safe from BLE & OLED tasks).
pub fn get_track_profile() -> TrackProfile {
    TrackProfile::from_u8(ACTIVE_PROFILE.load(Ordering::Relaxed)).unwrap_or(TrackProfile::Auto)
}

/// Apply a new GNSS tracking profile immediately (updates atomic + notifies `gnss_task`).
pub async fn set_track_profile(profile: TrackProfile) {
    ACTIVE_PROFILE.store(profile.as_u8(), Ordering::Relaxed);
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::SetProfile(profile));
}

/// Configure the NMEA tap (`mask == 0` disables, `wake_seconds == 0` = passive,
/// `wake_seconds > 0` = active wake lease). Returns `false` if the GNSS command
/// queue is full.
pub async fn set_nmea_tap(mask: u8, wake_seconds: u16) -> bool {
    GNSS_CMD_CHANNEL
        .try_send(GnssCmd::TapConfig { mask, wake_seconds })
        .is_ok()
}

/// Disable NMEA tap forwarding and clear any active wake lease.
#[allow(dead_code)]
pub async fn clear_nmea_tap() {
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::TapConfig {
        mask: 0,
        wake_seconds: 0,
    });
}

/// Publish the IMU motion classification (`true` = moving, `false` = still).
///
/// Safe to call at the IMU sample rate: a same-value store is a no-op and the
/// wake signal is only raised on the still -> moving edge.
pub fn set_motion(moving: bool) {
    let was_moving = MOTION.swap(moving, Ordering::Relaxed);
    if !was_moving && moving {
        MOTION_WAKE.signal(());
    }
}

/// Latest motion level, sampled by the GNSS task once per tick.
pub fn motion_state() -> bool {
    MOTION.load(Ordering::Relaxed)
}

pub fn notify_low_batt_lock(locked: bool) {
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::LowBattLock(locked));
}

pub(super) fn notify_agnss_pending() {
    let _ = GNSS_CMD_CHANNEL.try_send(GnssCmd::AgnssPending);
}

#[allow(dead_code)]
pub async fn get_agnss_info_snapshot() -> AgnssInfoSnapshot {
    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    {
        agnss_lc76g::get_info_snapshot().await
    }
    #[cfg(feature = "gps-l76k")]
    {
        agnss::get_info_snapshot().await
    }
    #[cfg(all(
        not(feature = "gps-l76k"),
        not(all(feature = "board-v2", feature = "gps-lc76g-pa"))
    ))]
    {
        AgnssInfoSnapshot::new(agnss::AGNSS_PROTOCOL_CASIC)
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
        SmState::S3Tracking => GpsState::S3TrackingFixed,
    }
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
    let proto = ActiveProtocol::default();
    let mut sm = SmCore::new(proto.caps());
    if let Some(saved) = storage::read_track_profile()
        .await
        .and_then(TrackProfile::from_u8)
    {
        ACTIVE_PROFILE.store(saved.as_u8(), Ordering::Relaxed);
        sm.set_profile(saved);
        defmt::info!(
            "Loaded GNSS track profile: {:?}",
            defmt::Debug2Format(&saved)
        );
    }
    let mut speed_avg = SpeedAverage::new();
    #[cfg(feature = "gps-l76k")]
    let mut casic = CasicParser::new();

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    lc76g_pa::ensure_safe_idle_pins(&mut hw);

    let mut log_gate = TrackLogGate::new();
    let mut last_configured_profile: Option<TrackProfile> = None;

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
            MOTION_WAKE.reset();
            apply_motion_level(&mut sm).await;

            let mut sleep_deadline = sm
                .sleep_sniff_countdown_s
                .map(|s| Instant::now() + Duration::from_secs(s as u64));
            let mut last_tick = Instant::now();

            while !sm.is_awake() {
                let mut backoff_expired = false;
                let cmd = match sleep_deadline {
                    Some(deadline) => {
                        match select3(
                            GNSS_CMD_CHANNEL.receive(),
                            MOTION_WAKE.wait(),
                            Timer::at(deadline),
                        )
                        .await
                        {
                            Either3::First(cmd) => Some(cmd),
                            Either3::Second(()) => None,
                            Either3::Third(()) => {
                                backoff_expired = true;
                                None
                            }
                        }
                    }
                    None => match select(GNSS_CMD_CHANNEL.receive(), MOTION_WAKE.wait()).await {
                        Either::First(cmd) => Some(cmd),
                        Either::Second(()) => None,
                    },
                };

                let now = Instant::now();
                let elapsed_s = now.duration_since(last_tick).as_secs() as u32;
                last_tick = now;
                let elapsed_s = if backoff_expired {
                    elapsed_s.max(1)
                } else {
                    elapsed_s
                };
                // Sample the latest motion level BEFORE advancing the sleep backoff timer so a
                // device that became still during indoor backoff cancels the sniff instead of
                // spuriously powering on GPS for 8 s.
                apply_motion_level(&mut sm).await;
                let _ = sm.advance_sleep_elapsed_s(elapsed_s);
                if let Some(cmd) = cmd {
                    apply_cmd(&mut sm, cmd).await;
                }
                KEEP_ALIVE_REMAINING_S.store(
                    sm.keep_alive_s.min(u16::MAX as u32) as u16,
                    Ordering::Relaxed,
                );
                if sm.is_awake() {
                    break;
                }
                sleep_deadline = sm
                    .sleep_sniff_countdown_s
                    .map(|s| Instant::now() + Duration::from_secs(s as u64));
            }
        }

        // Acquire 3.3V_SW (enforces LC76G >= 1s off-time on board-v2)
        if power::acquire(RailLease::Gps).await.is_err() {
            let _ = sm.on_low_battery_lock(true);
            continue;
        }
        crate::imu::set_gps_sleeping(false);

        #[cfg(feature = "gps-l76k")]
        {
            l76k::set_wakeup_pin(&mut hw, true);
            Timer::after_millis(150).await;
        }
        #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
        {
            lc76g_pa::ensure_safe_idle_pins(&mut hw);
            // HW Design V1.2 §3.3.4 / Low Power App Note V1.0 §2.1.2:
            // Exiting Backup mode requires restoring VCC followed by pulling RESET_N LOW >= 100 ms.
            // Unconditional pulse handles both 3.3V_SW stayed-ON (OLED active) and MCU warm resets
            // where V_BCKP kept LC76G in Backup mode.
            lc76g_pa::pulse_reset_n(&mut hw).await;
            Timer::after_millis(LC76G_POST_RESET_QUIET_MS).await;
        }

        speed_avg.clear();
        log_gate.reset_session();
        #[cfg(feature = "gps-l76k")]
        casic.reset(Instant::now().as_millis());
        let mut fix_tracker = FixTracker::new();
        let mut gsv_tracker = GsvSnrTracker::new();
        let mut line_buf = NmeaLineBuffer::new();
        let mut last_epe: Option<(PqtmEpe, Instant)> = None;
        // Mirrors the module's ALP state; the init commands leave it OFF.
        let mut alp_on = false;
        let mut had_nav_update = false;

        {
            #[cfg(not(feature = "sim"))]
            let initial_baud = if proto.caps().uses_pair_cmds {
                proto.caps().target_baud
            } else {
                proto.caps().default_baud
            };
            #[cfg(not(feature = "sim"))]
            let mut uart = safe_uarte::GnssUart::new(
                hw.uarte.reborrow(),
                hw.timer1.reborrow(),
                hw.ppi_ch8.reborrow(),
                hw.ppi_ch9.reborrow(),
                hw.ppi_group1.reborrow(),
                hw.rx.reborrow(),
                hw.tx.reborrow(),
                Irqs,
                initial_baud,
            );
            #[cfg(feature = "sim")]
            let mut uart = {
                sim_uart::log_selected();
                sim_uart::SimUart::new()
            };

            // Upgrade L76K baud from 9600 -> 115200 in-place before running the session.
            // The simulator build talks to the polled legacy UART at the target rate
            // directly (the emulated model ignores BAUDRATE for RX), so skip it.
            #[cfg(not(feature = "sim"))]
            if !proto.caps().uses_pair_cmds && proto.caps().default_baud != proto.caps().target_baud
            {
                // Wait for L76K AT6558R cold/backup boot UART readiness (first byte or 1200 ms)
                // so $PCAS01,5 is never dropped before the receiver starts listening at 9600 baud.
                let mut boot_buf = [0u8; 32];
                let _ = select(uart.read(&mut boot_buf), Timer::after_millis(1200)).await;
                let mut cmd_buf = [0u8; 64];
                if let Some(len) = nmea_stream::format_nmea_command(b"PCAS01,5", &mut cmd_buf) {
                    uart.write_all(&cmd_buf[..len]).await;
                    Timer::after_millis(150).await;
                    uart.write_all(&cmd_buf[..len]).await;
                }
                Timer::after_millis(300).await;
                uart.set_baudrate(proto.caps().target_baud);
            }

            let mut read_buf = [0u8; 128];

            // LC76G(PA): probe target baud (921600) first with an active $PQTMVERNO ping and a
            // generous window (Flash EPO loads can delay the first 1 Hz NMEA tick past 600 ms).
            // Only perform the one-time 115200 -> 921600 upgrade if 115200 actually responds.
            #[cfg(all(not(feature = "sim"), feature = "board-v2", feature = "gps-lc76g-pa"))]
            if proto.caps().uses_pair_cmds && proto.caps().target_baud != proto.caps().default_baud
            {
                let mut probe_ok = wait_for_valid_nmea(
                    &mut uart,
                    &mut line_buf,
                    &mut gsv_tracker,
                    &mut fix_tracker,
                    450,
                )
                .await;
                if !probe_ok {
                    uart.write_all(b"$PQTMVERNO*58\r\n").await;
                    probe_ok = wait_for_valid_nmea(
                        &mut uart,
                        &mut line_buf,
                        &mut gsv_tracker,
                        &mut fix_tracker,
                        1_400,
                    )
                    .await;
                }
                if !probe_ok {
                    uart.set_baudrate(proto.caps().default_baud);
                    line_buf.reset();
                    uart.write_all(b"$PQTMVERNO*58\r\n").await;
                    let alive_115200 = wait_for_valid_nmea(
                        &mut uart,
                        &mut line_buf,
                        &mut gsv_tracker,
                        &mut fix_tracker,
                        LC76G_BOOT_WAIT_TIMEOUT_MS,
                    )
                    .await;
                    if alive_115200 {
                        let mut cmd_buf = [0u8; 32];
                        if let Some(len) =
                            epo_frame::format_pair864_baud(proto.caps().target_baud, &mut cmd_buf)
                        {
                            let ack = agnss_lc76g::send_pair_and_wait_ack(
                                &mut uart,
                                &mut line_buf,
                                &cmd_buf[..len],
                                864,
                                350,
                            )
                            .await;
                            defmt::info!(
                                "LC76G $PAIR864 baud={} ack={:?}",
                                proto.caps().target_baud,
                                ack
                            );
                        }
                        if let Some(len) = epo_frame::format_pair513_save_cfg(&mut cmd_buf) {
                            let ack = agnss_lc76g::send_pair_and_wait_ack(
                                &mut uart,
                                &mut line_buf,
                                &cmd_buf[..len],
                                513,
                                350,
                            )
                            .await;
                            defmt::info!("LC76G $PAIR513 save cfg ack={:?}", ack);
                        }
                        lc76g_pa::pulse_reset_pin(&mut hw.rst_n).await;
                        Timer::after_millis(LC76G_POST_RESET_QUIET_MS).await;
                        uart.set_baudrate(proto.caps().target_baud);
                        line_buf.reset();
                        let mut upgraded = wait_for_valid_nmea(
                            &mut uart,
                            &mut line_buf,
                            &mut gsv_tracker,
                            &mut fix_tracker,
                            600,
                        )
                        .await;
                        if !upgraded {
                            uart.write_all(b"$PQTMVERNO*58\r\n").await;
                            upgraded = wait_for_valid_nmea(
                                &mut uart,
                                &mut line_buf,
                                &mut gsv_tracker,
                                &mut fix_tracker,
                                LC76G_BOOT_WAIT_TIMEOUT_MS,
                            )
                            .await;
                        }
                        if !upgraded {
                            defmt::warn!(
                                "LC76G 921600 upgrade unconfirmed, falling back to 115200"
                            );
                            uart.set_baudrate(proto.caps().default_baud);
                            line_buf.reset();
                        }
                    } else {
                        // Neither baud responded yet; keep target_baud (921600) so an already-
                        // configured module with a slow boot isn't stranded at 115200.
                        defmt::warn!("LC76G silent during baud probe; staying at 921600");
                        uart.set_baudrate(proto.caps().target_baud);
                        line_buf.reset();
                    }
                }
                Timer::after_millis(50).await;
            }

            #[cfg(feature = "sim")]
            if proto.caps().uses_pair_cmds {
                if let Either::First(Ok(n)) = select(
                    uart.read(&mut read_buf),
                    Timer::after_millis(LC76G_BOOT_WAIT_TIMEOUT_MS),
                )
                .await
                {
                    let now_ms = Instant::now().as_millis();
                    for &b in &read_buf[..n] {
                        if let Some(line) = line_buf.push_byte(b) {
                            let _ = gsv_tracker.feed_sentence(line, now_ms);
                            fix_tracker.feed_line(line, now_ms);
                        }
                    }
                    Timer::after_millis(50).await;
                }
            }

            // Sync latest atomic profile in case a BLE switch occurred while waking/sleeping
            sm.set_profile(get_track_profile());

            // Send chip-specific wake init commands: full config + $PAIR513 + $PAIR066 only on
            // first wake after MCU boot or when TrackProfile changes; normal subsequent wakes on
            // LC76G only send volatile `$PAIR732,0`.
            let mut init_cmds = [[0u8; 64]; 8];
            let mut init_lens = [0usize; 8];
            let (count, reboots_module) = proto.build_wake_commands(
                last_configured_profile,
                sm.profile,
                &mut init_cmds,
                &mut init_lens,
            );
            for i in 0..count {
                if init_lens[i] > 0 {
                    uart.write_all(&init_cmds[i][..init_lens[i]]).await;
                    Timer::after_millis(50).await;
                }
            }
            last_configured_profile = Some(sm.profile);

            #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
            if reboots_module {
                // `$PAIR066` reboots LC76G (~400-800 ms). Wait for reboot to finish and NMEA
                // output to resume before sending `$PAIR590/$PAIR600` or `$PAIR470`.
                Timer::after_millis(500).await;
                line_buf.reset();
                #[cfg(not(feature = "sim"))]
                {
                    let mut reboot_ready = wait_for_valid_nmea(
                        &mut uart,
                        &mut line_buf,
                        &mut gsv_tracker,
                        &mut fix_tracker,
                        500,
                    )
                    .await;
                    if !reboot_ready {
                        uart.write_all(b"$PQTMVERNO*58\r\n").await;
                        reboot_ready = wait_for_valid_nmea(
                            &mut uart,
                            &mut line_buf,
                            &mut gsv_tracker,
                            &mut fix_tracker,
                            500,
                        )
                        .await;
                    }
                    if !reboot_ready {
                        defmt::warn!("LC76G post-$PAIR066 reboot NMEA wait timed out");
                    }
                }
            }
            #[cfg(not(all(feature = "board-v2", feature = "gps-lc76g-pa")))]
            let _ = reboots_module;

            #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
            agnss_lc76g::send_ref_aiding(&mut uart, &mut line_buf).await;

            #[cfg(all(not(feature = "sim"), feature = "board-v2", feature = "gps-lc76g-pa"))]
            agnss_lc76g::probe_once_after_boot(&mut uart, &mut line_buf).await;

            let mut tick = Ticker::every(Duration::from_secs(1));
            let mut agnss_active = false;
            let mut agnss_msg_deadline: Option<Instant> = None;
            #[cfg(not(feature = "gps-l76k"))]
            let _ = (&mut agnss_active, &mut agnss_msg_deadline);

            loop {
                let agnss_timer = async {
                    match agnss_msg_deadline {
                        Some(d) => Timer::at(d).await,
                        None => core::future::pending::<()>().await,
                    }
                };
                match select3(
                    uart.read(&mut read_buf),
                    select(tick.next(), agnss_timer),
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
                                                defmt::debug!(
                                                    "CASIC AGNSS packet NACKed -> advancing"
                                                );
                                            }
                                            casic.clear_casic_data();
                                            match agnss::agnss_ack_next().await {
                                                AgnssOutcome::Send(msg) => {
                                                    uart.write_all(msg.as_slice()).await;
                                                    let sent_at = Instant::now();
                                                    agnss::agnss_mark_message_sent(
                                                        sent_at.as_millis(),
                                                    )
                                                    .await;
                                                    agnss_msg_deadline = Some(
                                                        sent_at
                                                            + Duration::from_millis(
                                                                agnss::T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
                                                            ),
                                                    );
                                                }
                                                AgnssOutcome::Complete => {
                                                    let _ = agnss::agnss_finish_processing().await;
                                                    agnss_active = false;
                                                    agnss_msg_deadline = None;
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
                                    // Non-blocking NMEA tap: one branch when off, one
                                    // bounded copy when forwarding. Never awaits here.
                                    crate::nmea_tap_link::offer(line);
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

                    Either3::Second(Either::Second(())) => {
                        agnss_msg_deadline = None;
                        #[cfg(feature = "gps-l76k")]
                        if agnss_active && proto.caps().agnss_protocol == AgnssProtocol::Casic {
                            let now_ms = Instant::now().as_millis();
                            if agnss::agnss_total_timeout(now_ms).await {
                                let _ = agnss::agnss_finish_processing().await;
                                agnss_active = false;
                                defmt::warn!("CASIC AGNSS total timeout");
                            } else {
                                match agnss::agnss_timeout_advance().await {
                                    AgnssOutcome::Send(msg) => {
                                        uart.write_all(msg.as_slice()).await;
                                        let sent_at = Instant::now();
                                        agnss::agnss_mark_message_sent(sent_at.as_millis()).await;
                                        agnss_msg_deadline = Some(
                                            sent_at
                                                + Duration::from_millis(
                                                    agnss::T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
                                                ),
                                        );
                                    }
                                    AgnssOutcome::Complete => {
                                        let _ = agnss::agnss_finish_processing().await;
                                        agnss_active = false;
                                        defmt::info!("CASIC AGNSS complete (timeout stream)");
                                    }
                                }
                            }
                        }
                    }

                    Either3::Second(Either::First(_)) => {
                        let now = Instant::now();
                        let now_ms = now.as_millis();

                        #[cfg(feature = "gps-l76k")]
                        if proto.caps().agnss_protocol == AgnssProtocol::Casic {
                            if !agnss_active {
                                let cur_wire = sm_to_wire_state(sm.state);
                                if agnss::agnss_should_trigger(now_ms, cur_wire).await
                                    && let Some(first_msg) =
                                        agnss::agnss_start_processing(cur_wire, now_ms).await
                                {
                                    agnss_active = true;
                                    defmt::info!("Starting CASIC AGNSS injection");
                                    uart.write_all(first_msg.as_slice()).await;
                                    let sent_at = Instant::now();
                                    agnss::agnss_mark_message_sent(sent_at.as_millis()).await;
                                    agnss_msg_deadline = Some(
                                        sent_at
                                            + Duration::from_millis(
                                                agnss::T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
                                            ),
                                    );
                                }
                            } else if agnss::agnss_total_timeout(now_ms).await {
                                let _ = agnss::agnss_finish_processing().await;
                                agnss_active = false;
                                agnss_msg_deadline = None;
                                defmt::warn!("CASIC AGNSS total timeout");
                            }
                        }

                        #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
                        if agnss_lc76g::has_pending_injection().await {
                            run_lc76g_injection(
                                &mut uart,
                                &mut line_buf,
                                &mut fix_tracker,
                                &mut gsv_tracker,
                                &sm,
                            )
                            .await;
                            last_epe = None;
                            // Reset Ticker after the 10-30s injection so missed ticks don't
                            // burst immediately and trigger spurious `IndoorNoSky` sleep.
                            tick = Ticker::every(Duration::from_secs(1));
                            continue;
                        }

                        // Ignore `$PQTMEPE` when GGA has no active fix or 0 used satellites:
                        // LC76G can emit numeric/coasting EPE values before GGA locks, which
                        // would show an EPE figure next to `0` satellites on the OLED.
                        let gga_has_fix = fix_tracker.gga_fix_valid
                            && fix_tracker.satellites > 0
                            && fix_tracker
                                .last_gga_ms
                                .map(|t| {
                                    now_ms.saturating_sub(t) <= nmea_stream::FIX_STALE_TIMEOUT_MS
                                })
                                .unwrap_or(false);
                        let fresh_epe = if gga_has_fix {
                            last_epe.and_then(|(epe, ts)| {
                                if now.duration_since(ts).as_millis() <= EPE_STALE_TIMEOUT_MS {
                                    Some(epe)
                                } else {
                                    None
                                }
                            })
                        } else {
                            None
                        };
                        let fresh_epe_2d = fresh_epe.map(|e| e.epe_2d_m);

                        // Motion is a level: refresh it once per tick so a lost
                        // edge notification cannot keep `stillness_elapsed_s` at 0.
                        apply_motion_level(&mut sm).await;
                        // Re-read the active wake lease on every tick: passive tap
                        // leaves `tap_awake = false` so normal sleep is untouched.
                        sm.tap_awake = crate::nmea_tap_link::is_wake_active(now_ms);

                        let (fix_quality, avg_spd, fix_ts, lat, lon, alt) = compute_fix_metrics(
                            &fix_tracker,
                            &mut speed_avg,
                            fresh_epe_2d,
                            now_ms,
                            &sm,
                        );
                        let fix_ok = fix_quality.is_valid();
                        if fix_ok || fix_tracker.has_usable_fix(now_ms) {
                            had_nav_update = true;
                        }

                        #[cfg(not(feature = "sim"))]
                        if !fix_ok
                            && fix_tracker.satellites >= 4
                            && (now_ms / 1000).is_multiple_of(5)
                        {
                            defmt::debug!(
                                "GPS fix gate: sats={} hdop={} epe={:?} gga_ok={} rmc_ok={} dt_ok={}",
                                fix_tracker.satellites,
                                fix_tracker.hdop,
                                fresh_epe_2d,
                                fix_tracker.gga_fix_valid,
                                fix_tracker.rmc_active,
                                fix_tracker.has_fresh_datetime(now_ms)
                            );
                        }

                        if fix_ok && fix_ts > 0 {
                            #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
                            agnss_lc76g::update_ref_from_fix(fix_ts, lat, lon, alt, now_ms).await;
                            let moving_for_log = sm.is_moving()
                                || (speed_avg.sample_count()
                                    >= nmea_stream::MIN_SPEED_SAMPLES_FOR_RELAX
                                    && avg_spd > nmea_stream::COARSE_VEHICLE_SPEED_KMH);
                            if log_gate.should_log(
                                fix_quality,
                                fix_ts,
                                lat,
                                lon,
                                fresh_epe_2d,
                                moving_for_log,
                            ) && storage::append_gpx_point(fix_ts, lat, lon, alt).await
                            {
                                log_gate.record_logged(fix_ts, lat, lon);
                            }
                        }

                        let (strong_sats, max_snr) =
                            gsv_tracker.count_strong(proto.caps().gsv_min_snr_db, now_ms);
                        let saw_sky = strong_sats >= proto.caps().gsv_min_strong_sats as usize;
                        // Acquisition-window signal: the same GSV measurement with its own
                        // (independently tunable) bar, so "keep searching" can be relaxed
                        // without also relaxing the 8 s indoor sniff.
                        let (signal_sats, _) =
                            gsv_tracker.count_strong(proto.caps().acquire_min_snr_db, now_ms);
                        let saw_signal =
                            signal_sats >= proto.caps().acquire_min_strong_sats as usize;

                        let action = sm.tick_1s_quality(
                            fix_quality,
                            avg_spd,
                            fresh_epe_2d,
                            saw_sky,
                            saw_signal,
                            agnss_active,
                        );

                        // Adaptive Low Power stays off while acquiring and is switched on
                        // only after a stable fix (see `SmCore::alp_desired`). The
                        // setting is not kept in flash, so every wake starts from the
                        // `$PAIR732,0` sent with the init commands.
                        let want_alp = proto.caps().uses_pair_cmds && sm.alp_desired();
                        if want_alp != alp_on {
                            let mut alp_cmd = [0u8; 32];
                            let body: &[u8] = if want_alp { b"PAIR732,1" } else { b"PAIR732,0" };
                            if let Some(len) = nmea_stream::format_nmea_command(body, &mut alp_cmd)
                            {
                                uart.write_all(&alp_cmd[..len]).await;
                            }
                            alp_on = want_alp;
                            defmt::info!(
                                "GPS ALP={} (stable_track={}s)",
                                want_alp,
                                sm.stable_track_s
                            );
                        }

                        sync_system_info(&fix_tracker, &sm, agnss_active, fix_ok, avg_spd, now_ms)
                            .await;
                        {
                            let mut dt = crate::system_info::DISPLAY_TELEM.lock().await;
                            dt.epe_2d_m = fresh_epe.map(|e| e.epe_2d_m);
                            dt.epe_3d_m = fresh_epe.map(|e| e.epe_3d_m);
                            dt.fix_coarse = fix_quality == FixQuality::Coarse;
                            dt.sky = gsv_tracker.display_snapshot(now_ms);
                        }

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
                        KEEP_ALIVE_REMAINING_S.store(
                            sm.keep_alive_s.min(u16::MAX as u32) as u16,
                            Ordering::Relaxed,
                        );

                        match action {
                            SmAction::PowerOffGps {
                                reason,
                                next_sniff_in_s,
                            } => {
                                cleanup_before_sleep(&mut sm).await;
                                defmt::info!(
                                    "GPS sleeping: reason={:?}, next_sniff={:?}s, max_snr={}, strong_sats={}, save_nv={}",
                                    defmt::Debug2Format(&reason),
                                    next_sniff_in_s,
                                    max_snr,
                                    strong_sats,
                                    had_nav_update
                                );
                                send_sleep_and_wait_ack(
                                    &mut uart,
                                    &mut line_buf,
                                    &proto,
                                    had_nav_update,
                                )
                                .await;
                                break;
                            }
                            SmAction::PowerOnGps { .. } | SmAction::None => {}
                        }
                    }

                    Either3::Third(cmd) => {
                        let is_agnss_pending = matches!(cmd, GnssCmd::AgnssPending);
                        let new_profile = match cmd {
                            GnssCmd::SetProfile(p) => Some(p),
                            _ => None,
                        };
                        apply_cmd(&mut sm, cmd).await;
                        if let Some(p) = new_profile {
                            let mut cmd_buf = [0u8; 64];
                            if let Some(len) = proto.build_profile_cmd(p, &mut cmd_buf) {
                                uart.write_all(&cmd_buf[..len]).await;
                                defmt::info!(
                                    "GNSS live profile applied: {:?}",
                                    defmt::Debug2Format(&p)
                                );
                            }
                            if proto.caps().uses_pair_cmds && alp_on && !sm.alp_desired() {
                                let mut alp_cmd = [0u8; 32];
                                if let Some(len) =
                                    nmea_stream::format_nmea_command(b"PAIR732,0", &mut alp_cmd)
                                {
                                    uart.write_all(&alp_cmd[..len]).await;
                                }
                                alp_on = false;
                            }
                        }
                        if !sm.is_awake() {
                            cleanup_before_sleep(&mut sm).await;
                            send_sleep_and_wait_ack(
                                &mut uart,
                                &mut line_buf,
                                &proto,
                                had_nav_update,
                            )
                            .await;
                            break;
                        }
                        #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
                        if is_agnss_pending && agnss_lc76g::has_pending_injection().await {
                            run_lc76g_injection(
                                &mut uart,
                                &mut line_buf,
                                &mut fix_tracker,
                                &mut gsv_tracker,
                                &sm,
                            )
                            .await;
                            last_epe = None;
                            tick = Ticker::every(Duration::from_secs(1));
                        }
                        #[cfg(not(all(feature = "board-v2", feature = "gps-lc76g-pa")))]
                        let _ = is_agnss_pending;
                    }
                }
            }

            #[cfg(feature = "gps-l76k")]
            if agnss_active {
                let _ = agnss::agnss_finish_processing().await;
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

#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
async fn run_lc76g_injection<U: agnss_lc76g::EpoUart>(
    uart: &mut U,
    line_buf: &mut NmeaLineBuffer,
    fix_tracker: &mut FixTracker,
    gsv_tracker: &mut GsvSnrTracker,
    sm: &SmCore,
) {
    {
        let mut info = SYSTEM_INFO.lock().await;
        info.gps_state = GpsState::S5AgnssProcessing;
    }
    agnss_lc76g::run_flash_epo_injection(uart, line_buf).await;
    line_buf.reset();
    fix_tracker.reset();
    gsv_tracker.reset();
    {
        let mut info = SYSTEM_INFO.lock().await;
        info.gps_state = sm_to_wire_state(sm.state);
    }
}

#[cfg(all(not(feature = "sim"), feature = "board-v2", feature = "gps-lc76g-pa"))]
async fn wait_for_valid_nmea(
    uart: &mut safe_uarte::GnssUart<'_>,
    line_buf: &mut NmeaLineBuffer,
    gsv_tracker: &mut GsvSnrTracker,
    fix_tracker: &mut FixTracker,
    timeout_ms: u64,
) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut buf = [0u8; 128];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        match select(uart.read(&mut buf), Timer::after(deadline - now)).await {
            Either::First(Ok(n)) if n > 0 => {
                let now_ms = Instant::now().as_millis();
                for &b in &buf[..n] {
                    if let Some(line) = line_buf.push_byte(b)
                        && nmea_stream::verify_nmea_sentence(line)
                    {
                        let _ = gsv_tracker.feed_sentence(line, now_ms);
                        fix_tracker.feed_line(line, now_ms);
                        return true;
                    }
                }
            }
            Either::First(Ok(_)) => continue,
            Either::First(Err(_)) => {
                line_buf.reset();
                continue;
            }
            Either::Second(()) => return false,
        }
    }
}

/// Clear active NMEA tap wake lease and stale live GNSS display telemetry before sleep.
async fn cleanup_before_sleep(sm: &mut SmCore) {
    crate::nmea_tap_link::clear_wake_lease();
    sm.on_tap_off();
    let mut dt = crate::system_info::DISPLAY_TELEM.lock().await;
    dt.epe_2d_m = None;
    dt.epe_3d_m = None;
    dt.fix_coarse = false;
    dt.sky = nmea_stream::GnssDisplaySnapshot::empty();
}

/// Simulator build: no peer answers the sleep ACK, so drain whatever NMEA
/// is already on the wire and continue instead of waiting out the timeout.
#[cfg(feature = "sim")]
async fn send_sleep_and_wait_ack(
    uart: &mut sim_uart::SimUart,
    line_buf: &mut NmeaLineBuffer,
    proto: &impl GnssProtocol,
    save_nv: bool,
) {
    if save_nv {
        let mut nv_cmd = [0u8; 64];
        if let Some(len) = proto.build_nv_save_cmd(&mut nv_cmd) {
            uart.write_all(&nv_cmd[..len]).await;
        }
    }
    let mut sleep_cmd = [0u8; 64];
    if let Some(len) = proto.build_sleep_cmd(&mut sleep_cmd) {
        uart.write_all(&sleep_cmd[..len]).await;
        let mut buf = [0u8; 64];
        let n = uart.try_read(&mut buf);
        for &b in &buf[..n] {
            let _ = line_buf.push_byte(b);
        }
    }
}

#[cfg(not(feature = "sim"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SleepAckOutcome {
    Ok,
    Rejected(u8),
    Timeout,
}

#[cfg(not(feature = "sim"))]
const NV_SAVE_ACK_TIMEOUT_MS: u64 = 250;

#[cfg(not(feature = "sim"))]
async fn send_sleep_and_wait_ack(
    uart: &mut safe_uarte::GnssUart<'_>,
    line_buf: &mut NmeaLineBuffer,
    proto: &impl GnssProtocol,
    save_nv: bool,
) {
    let _diag = crate::diag::AsyncDiagScope::enter(crate::diag::GNSS_SLEEP);
    if save_nv {
        let mut nv_cmd = [0u8; 64];
        if let Some(nv_len) = proto.build_nv_save_cmd(&mut nv_cmd) {
            uart.write_all(&nv_cmd[..nv_len]).await;
            match wait_proto_ack(uart, line_buf, NV_SAVE_ACK_TIMEOUT_MS, |line| {
                proto.nv_save_ack_result(line)
            })
            .await
            {
                SleepAckOutcome::Ok => defmt::debug!("GPS NV save ACK ($PAIR001,511,0) received"),
                SleepAckOutcome::Rejected(code) => {
                    defmt::warn!("GPS NV save rejected (code={})", code);
                }
                SleepAckOutcome::Timeout => {
                    defmt::debug!("GPS NV save ACK timeout after {}ms", NV_SAVE_ACK_TIMEOUT_MS);
                }
            }
        }
    }

    let mut sleep_cmd = [0u8; 64];
    let Some(len) = proto.build_sleep_cmd(&mut sleep_cmd) else {
        return;
    };

    for attempt in 0..2 {
        uart.write_all(&sleep_cmd[..len]).await;
        match wait_proto_ack(uart, line_buf, SLEEP_ACK_TIMEOUT_MS, |line| {
            proto.sleep_ack_result(line)
        })
        .await
        {
            SleepAckOutcome::Ok => {
                defmt::debug!("GPS sleep ACK ($PAIR001,650,0) received");
                Timer::after_millis(SLEEP_POST_ACK_SETTLE_MS).await;
                break;
            }
            SleepAckOutcome::Rejected(code) => {
                defmt::warn!(
                    "GPS sleep cmd rejected (code={}), attempt={}",
                    code,
                    attempt + 1
                );
                if attempt == 0 {
                    Timer::after_millis(SLEEP_RETRY_DELAY_MS).await;
                }
            }
            SleepAckOutcome::Timeout => {
                defmt::debug!(
                    "GPS sleep ACK silent after {}ms (normal per LC76G Protocol V1.2 §2.4.47)",
                    SLEEP_ACK_TIMEOUT_MS
                );
                break;
            }
        }
    }
}

#[cfg(not(feature = "sim"))]
async fn wait_proto_ack(
    uart: &mut safe_uarte::GnssUart<'_>,
    line_buf: &mut NmeaLineBuffer,
    timeout_ms: u64,
    classify: impl Fn(&[u8]) -> Option<u8>,
) -> SleepAckOutcome {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut buf = [0u8; 64];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return SleepAckOutcome::Timeout;
        }
        let rem = deadline - now;
        match select(uart.read(&mut buf), Timer::after(rem)).await {
            Either::First(Ok(n)) if n > 0 => {
                for &b in &buf[..n] {
                    if let Some(line) = line_buf.push_byte(b)
                        && let Some(code) = classify(line)
                    {
                        // Spec V1.2 §2.4.1: 1 = "Command is being processed. Please
                        // wait for the result." — not a failure. `$PAIR511` answers
                        // 1 and then 0 a couple of milliseconds later (measured on
                        // LC76GPANR12A06S), so keep waiting inside this deadline
                        // for the terminal code instead of reporting "rejected".
                        if code != 1 {
                            return if code == 0 {
                                SleepAckOutcome::Ok
                            } else {
                                SleepAckOutcome::Rejected(code)
                            };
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
                return SleepAckOutcome::Timeout;
            }
        }
    }
}

/// Sample the IMU motion level and fold any change into the state machine.
///
/// Motion is a level, not an event: the IMU overwrites `MOTION` every sample and
/// both the awake tick and the sleep wait re-read it. A missed edge can delay a
/// transition by at most one tick instead of leaving `SmCore::moving` stuck at
/// `true` (which would disable stillness sleep indefinitely).
async fn apply_motion_level(sm: &mut SmCore) {
    let moving = motion_state();
    if moving != sm.is_moving() {
        if moving {
            agnss::agnss_note_motion().await;
        }
        let _ = sm.on_motion_change(moving);
    }
}

async fn apply_cmd(sm: &mut SmCore, cmd: GnssCmd) {
    match cmd {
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
            let _ = sm.on_agnss_wake();
        }
        GnssCmd::SetProfile(profile) => {
            sm.set_profile(profile);
        }
        GnssCmd::TapConfig { mask, wake_seconds } => {
            let now_ms = Instant::now().as_millis();
            let (eff_mask, wake_active) =
                crate::nmea_tap_link::configure(mask, wake_seconds, now_ms);
            if eff_mask == 0 {
                sm.on_tap_off();
                defmt::info!("NMEA tap OFF");
                return;
            }
            if wake_active {
                if sm.low_batt_locked {
                    crate::nmea_tap_link::clear_wake_lease();
                    sm.on_tap_off();
                    defmt::warn!("NMEA tap active wake refused: low battery lock");
                    return;
                }
                let _ = sm.on_tap_wake();
                defmt::info!(
                    "NMEA tap ACTIVE mask=0x{:02X} wake={}s",
                    eff_mask,
                    wake_seconds
                );
            } else {
                sm.on_tap_off();
                defmt::info!("NMEA tap PASSIVE mask=0x{:02X}", eff_mask);
            }
        }
    }
}

fn compute_fix_metrics(
    fix: &FixTracker,
    speed_avg: &mut SpeedAverage,
    fresh_epe_2d_m: Option<f32>,
    now_ms: u64,
    sm: &SmCore,
) -> (FixQuality, f32, u32, f64, f64, f32) {
    // Feed the rolling average from every usable RMC, *not* only when the fix already
    // passed the gate: the high-speed relaxation needs motion evidence precisely while
    // the gate is still rejecting, otherwise it could never engage. `speed_knots` is
    // only `Some` while RMC reports an active fix, so this cannot pick up garbage from
    // an invalid RMC; implausible magnitudes are dropped separately using the active
    // profile's speed ceiling (e.g. 60 km/h Walk, 1200 km/h Auto & Flight).
    let max_speed = sm.profile.max_plausible_speed_kmh();
    if let Some(knots) = fix.speed_knots {
        let kmh = knots * 1.852;
        if kmh.is_finite() && (0.0..=max_speed).contains(&kmh) {
            speed_avg.push(kmh);
        }
    }
    let avg_spd = speed_avg.average_kmh();
    // A half-empty window right after a wake must not relax the gate on one sample.
    let trusted_spd = if speed_avg.sample_count() >= nmea_stream::MIN_SPEED_SAMPLES_FOR_RELAX {
        avg_spd
    } else {
        0.0
    };

    let fix_quality = fix.classify_fix(FixGateContext {
        now_ms,
        epe_2d_m: fresh_epe_2d_m,
        avg_speed_kmh: trusted_spd,
        prev_quality: sm.hold_quality(),
        profile: sm.profile,
    });
    let fix_valid = fix_quality.is_valid();

    let mut unix_ts: u32 = 0;
    if fix.has_fresh_datetime(now_ms)
        && let (Some(date), Some(time)) = (fix.fix_date, fix.fix_time)
    {
        use chrono::{Datelike, Timelike};
        let y = date.year() as u16;
        let m = date.month() as u8;
        let d = date.day() as u8;
        let h = time.hour() as u8;
        let min = time.minute() as u8;
        let s = time.second() as u8;
        storage::set_gps_time(y, m, d, h, min, s);
        if fix_valid && let Some(dt) = date.and_hms_opt(h as u32, min as u32, s as u32) {
            unix_ts = dt.and_utc().timestamp().max(0) as u32;
        }
    }

    (
        fix_quality,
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
    info.keep_alive_remaining_s = sm.keep_alive_s.min(u16::MAX as u32) as u16;
    if !fix_valid && sm.state == SmState::S3Tracking && info.location_valid {
        return;
    }
    info.location_valid = fix_valid;
    info.satellites = fix.satellites as u32;
    info.hdop = fix.hdop;
    if fix_valid {
        info.latitude = fix.lat;
        info.longitude = fix.lon;
        info.altitude = fix.alt;
        info.speed = fix.speed_knots.map(|k| k * 1.852).unwrap_or(0.0);
        info.course = fix.course_deg;
    }
    let mut valid_time = false;
    let mut fresh_utc_secs: Option<u64> = None;
    if fix.has_fresh_datetime(now_ms)
        && let (Some(date), Some(time)) = (fix.fix_date, fix.fix_time)
    {
        use chrono::{Datelike, Timelike};
        info.year = date.year() as u16;
        info.month = date.month() as u8;
        info.day = date.day() as u8;
        info.hour = time.hour() as u8;
        info.minute = time.minute() as u8;
        info.second = time.second() as u8;
        let ts = date.and_time(time).and_utc().timestamp();
        if ts > 0 {
            fresh_utc_secs = Some(ts as u64);
        }
        valid_time = true;
    }
    if !valid_time {
        info.year = 0;
        info.month = 0;
        info.day = 0;
        info.hour = 0;
        info.minute = 0;
        info.second = 0;
    }
    info.date_time_valid = valid_time;
    drop(info);

    if fresh_utc_secs.is_some() || fix_valid {
        let mut dt = crate::system_info::DISPLAY_TELEM.lock().await;
        if let Some(ts) = fresh_utc_secs {
            dt.last_utc_anchor = Some((ts, now_ms));
        }
        if fix_valid {
            dt.last_coords = Some((fix.lat, fix.lon));
        }
    }
}

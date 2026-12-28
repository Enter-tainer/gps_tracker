#![allow(unknown_lints, clippy::unnecessary_box_pin)]

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::collections::HashMap;

use embedded_hal_async::i2c::{ErrorType, I2c, Operation};
use gpsl0_core::MODEL_ID_V3;
use gpsl0_core::stream::{
    QuantumScanner, StreamV3Options, StreamingEncoderV3, encode_v3_streaming_to_vec,
};

use firmware_sim::battery::calc::{LowBatteryGuard, adc_raw_to_mv, estimate_battery_level};
use firmware_sim::board_caps::{BoardRevision, LfclkMode, V1_CAPS, V2_CAPS};
use firmware_sim::casic::{CasicParser, CasicParserState};
use firmware_sim::gnss::agnss_core::{
    AGNSS_TRIGGER_DELAY_MS, AgnssCore, AgnssOutcome, T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
    T_AGNSS_TOTAL_TIMEOUT_MS,
};
use firmware_sim::gnss::caps::{AgnssProtocol, GnssChip, L76K_CAPS, LC76G_PA_CAPS, TrackProfile};
use firmware_sim::gnss::driver::{GnssProtocol, L76kProtocol, Lc76gPaProtocol};
use firmware_sim::gnss::epo_codec::{
    BLOCK_FLAG_RESET_PREV, EPOC_MAGIC, EPOC_MAX_BLOCK_RECORDS, EPOC_VERSION, EpocError,
    EpocV1Decoder, crc32_update, lz4_decompress_block,
};
use firmware_sim::gnss::epo_frame::{
    BinaryAck, BinaryAckParser, EPO_RECORD_BYTES, EpoConstellation, EpoRecordError, EpoRunFramer,
    FLASH_EPO_MAX_TOTAL_SECTORS, Pair470Status, aggregate_pair470_validity,
    build_sv_bitmask_header, encode_data_frame, encode_end_frame, encode_start_frame,
    flash_epo_sectors_for, format_pair002_power_on, format_pair003_power_off, format_pair470_query,
    format_pair472_erase, format_pair511_save_nav, format_pair513_save_cfg, format_pair590_utc,
    format_pair600_pos, format_pair864_baud, pair470_validity_utc, parse_pair470,
    plan_flash_epo_set_caps, svid_to_bitmask_prn, validate_epo_record, verify_pair470_against_sent,
};
use firmware_sim::gnss::nmea_stream::{
    FixGateContext, FixQuality, FixTracker, GsvSnrTracker, PqtmepeParse, SpeedAverage,
    TrackLogGate, approx_distance_m, format_nmea_command, is_fix_quality_good, parse_pair_ack,
    parse_pqtmepe, parse_pqtmepe_status, verify_nmea_sentence,
};
use firmware_sim::gnss::state_machine::{SleepReason, SmAction, SmCore, SmState};
use firmware_sim::imu::filter::{MotionEvent, MotionFilter};
use firmware_sim::imu::lis2dw12::{LIS2DW12_ADDR_HIGH, LIS2DW12_WHO_AM_I, Lis2dw12, bits, reg};
use firmware_sim::power_core::{AcquirePlan, RailCore, RailLease, ReleasePlan};
use firmware_sim::storage::gpsl0_compact::{
    COMP_DL_TMP, CompactFs, compact_gpz_file, compact_gpz_file_with_ext, compact_gpz_snapshot,
    compact_gpz_snapshot_to_tmp, required_free_bytes_for_snapshot, should_compact_on_demand,
};
use firmware_sim::storage::gpz::{
    FULL_BLOCK_INTERVAL, GpsDataEncoder, GpxPointInternal, GpzStreamDecoder, format_track_cpath,
    unix_to_date,
};
use firmware_sim::storage::lfs_store::LfsWorkspace;
use firmware_sim::storage::nor_w25q128::{
    FLASH_SECTOR_SIZE, FLASH_TOTAL_BYTES, NorError, NorFlashBus, W25Q128_JEDEC_ID,
};

/// Single-shot Pending future to exercise real async suspension at cooperative yield points.
struct HostYieldOnce(bool);
impl Future for HostYieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

// =========================================================================
// 1. BoardCaps, GnssCaps & Battery Calculations / Low-Voltage Protection
// =========================================================================

#[test]
fn test_board_and_gnss_caps_invariants() {
    assert_eq!(V1_CAPS.revision, BoardRevision::V1);
    assert_eq!(V1_CAPS.lfclk, LfclkMode::InternalRc);
    const {
        assert!(V1_CAPS.reg0_dcdc && V1_CAPS.reg1_dcdc);
    }
    const {
        assert!(!V1_CAPS.has_sw_rail_arbitration);
    }

    assert_eq!(V2_CAPS.revision, BoardRevision::V2);
    assert_eq!(V2_CAPS.lfclk, LfclkMode::ExternalXtal);
    const {
        assert!(V2_CAPS.reg0_dcdc && V2_CAPS.reg1_dcdc);
    }
    const {
        assert!(V2_CAPS.has_sw_rail_arbitration);
    }
    assert_eq!(V2_CAPS.sw_rail_min_off_ms, 1000);
    assert_eq!(V2_CAPS.low_batt_mv, 2800);
    assert_eq!(V2_CAPS.low_batt_recover_mv, 3050);

    assert_eq!(LC76G_PA_CAPS.chip, GnssChip::Lc76gPa);
    assert_eq!(LC76G_PA_CAPS.default_baud, 115200);
    assert_eq!(LC76G_PA_CAPS.target_baud, 921600);
    const {
        assert!(LC76G_PA_CAPS.reset_pulse_low_ms >= 110);
    }
    assert_eq!(LC76G_PA_CAPS.backoff_schedule_s, [20, 40, 60]);

    assert_eq!(L76K_CAPS.chip, GnssChip::L76k);
    assert_eq!(L76K_CAPS.default_baud, 9600);
    assert_eq!(L76K_CAPS.target_baud, 115200);
    assert_eq!(L76K_CAPS.agnss_protocol, AgnssProtocol::Casic);
}

#[test]
fn test_battery_adc_and_low_voltage_hysteresis() {
    let mv_v1 = adc_raw_to_mv(2400, V1_CAPS.bat_divider_num, V1_CAPS.bat_divider_den);
    assert!((mv_v1 - 3515.625).abs() < 0.01);

    let mv_v2 = adc_raw_to_mv(2389, V2_CAPS.bat_divider_num, V2_CAPS.bat_divider_den);
    assert!((mv_v2 - 4199.414).abs() < 0.1);
    assert!(estimate_battery_level(mv_v2) > 99.0);

    let mut guard = LowBatteryGuard::new(V2_CAPS.low_batt_mv, V2_CAPS.low_batt_recover_mv);
    assert!(!guard.update(3700.0));
    assert!(guard.update(2790.0));
    assert!(guard.update(2900.0));
    assert!(!guard.update(3050.0));

    // Boot-seeded guard preserves hysteresis across 2800..3050 mV until >= 3050 mV
    let mut boot_seeded = LowBatteryGuard::new(V2_CAPS.low_batt_mv, V2_CAPS.low_batt_recover_mv);
    boot_seeded.seed(true);
    assert!(boot_seeded.update(2850.0));
    assert!(!boot_seeded.update(3050.0));
}

// =========================================================================
// 2. NMEA GsvSnrTracker + FixTracker + $PAIR001 + $PQTMEPE Fix Quality
// =========================================================================

#[test]
fn test_nmea_pair_pqtmepe_gsv_tracker_and_fix_tracker() {
    let mut cmd = [0u8; 64];
    let n = format_nmea_command(b"PAIR650,0", &mut cmd).unwrap();
    assert_eq!(&cmd[..n], b"$PAIR650,0*25\r\n");
    assert!(verify_nmea_sentence(&cmd[..n]));
    // Missing checksum MUST fail verification now
    assert!(!verify_nmea_sentence(b"$PAIR650,0"));

    let n_alp = format_nmea_command(b"PAIR732,1", &mut cmd).unwrap();
    assert_eq!(&cmd[..n_alp], b"$PAIR732,1*21\r\n");

    let mut ack_buf = [0u8; 32];
    let ack_len = format_nmea_command(b"PAIR001,650,0", &mut ack_buf).unwrap();
    let ack = parse_pair_ack(&ack_buf[..ack_len]).unwrap();
    assert_eq!(ack.cmd_id, 650);
    assert_eq!(ack.result, 0);

    let mut epe_buf = [0u8; 64];
    let epe_len = format_nmea_command(b"PQTMEPE,2,1.50,1.20,2.80,1.92,3.39", &mut epe_buf).unwrap();
    let epe = parse_pqtmepe(&epe_buf[..epe_len]).unwrap();
    assert!((epe.epe_2d_m - 1.92).abs() < 0.01);
    assert!((epe.epe_3d_m - 3.39).abs() < 0.01);
    assert!(matches!(
        parse_pqtmepe_status(&epe_buf[..epe_len]),
        PqtmepeParse::Valid(_)
    ));

    let empty_epe_len = format_nmea_command(b"PQTMEPE,2,,,,,", &mut epe_buf).unwrap();
    assert_eq!(
        parse_pqtmepe_status(&epe_buf[..empty_epe_len]),
        PqtmepeParse::EmptyOrInvalid
    );
    assert_eq!(
        parse_pqtmepe_status(&ack_buf[..ack_len]),
        PqtmepeParse::NotPqtmepe
    );

    // Fine fix quality integrates $PQTMEPE: rejects multipath > 30m even when HDOP < 2.0
    assert!(is_fix_quality_good(true, 1.5, 6, Some(epe.epe_2d_m)));
    assert!(!is_fix_quality_good(true, 1.2, 6, Some(31.0)));
    assert!(is_fix_quality_good(true, 2.8, 8, Some(6.0)));
    assert!(is_fix_quality_good(true, 1.8, 6, None));
    assert!(!is_fix_quality_good(true, 2.5, 6, None));

    // Fixed-memory GsvSnrTracker: handles >58 sats without panic, deduplicates PRNs, expires stale
    let mut gsv = GsvSnrTracker::new();
    let mut line = [0u8; 128];
    let l1 = format_nmea_command(b"GPGSV,1,1,02,03,45,120,28,12,15,240,18", &mut line).unwrap();
    assert!(gsv.feed_sentence(&line[..l1], 1_000));
    let l1_rep = format_nmea_command(b"GPGSV,1,1,02,03,45,120,29,12,15,240,19", &mut line).unwrap();
    assert!(gsv.feed_sentence(&line[..l1_rep], 1_500));
    assert_eq!(gsv.count_strong(22, 1_500), (1, 29));

    let l2 = format_nmea_command(b"BDGSV,1,1,02,05,60,100,25,11,50,200,31", &mut line).unwrap();
    assert!(gsv.feed_sentence(&line[..l2], 1_600));
    // QZSS (GQ) talker support
    let l3 = format_nmea_command(b"GQGSV,1,1,01,193,70,180,26", &mut line).unwrap();
    assert!(gsv.feed_sentence(&line[..l3], 1_600));
    assert_eq!(gsv.count_strong(22, 1_600), (4, 31));

    // Feed >64 distinct PRNs -> zero panics and replaces weakest slots
    for prn in 100u16..170u16 {
        let body = format!("GLGSV,1,1,01,{},40,120,15", prn);
        let ln = format_nmea_command(body.as_bytes(), &mut line).unwrap();
        assert!(gsv.feed_sentence(&line[..ln], 1_700));
    }
    let (strong, max_snr) = gsv.count_strong(22, 2_000);
    assert_eq!(strong, 4);
    assert_eq!(max_snr, 31);

    // Staleness expiry (>3.5 s)
    assert_eq!(gsv.count_strong(22, 6_000), (0, 0));

    // FixTracker: parses GGA + RMC cleanly, ignores GSA HDOP clobber, enforces 5s freshness
    let mut fx = FixTracker::new();
    let gga_l = format_nmea_command(
        b"GNGGA,123519.00,3113.8240,N,12128.4220,E,1,08,1.10,15.2,M,8.0,M,,",
        &mut line,
    )
    .unwrap();
    fx.feed_line(&line[..gga_l], 2_000);
    let rmc_l = format_nmea_command(
        b"GNRMC,123519.00,A,3113.8240,N,12128.4220,E,3.20,45.0,291126,,,A",
        &mut line,
    )
    .unwrap();
    fx.feed_line(&line[..rmc_l], 2_050);
    // Subsequent GSA with inflated PDOP/HDOP must not clobber GGA HDOP=1.10
    let gsa_l =
        format_nmea_command(b"GNGSA,A,3,03,05,11,12,,,,,,,,,9.5,8.2,4.5", &mut line).unwrap();
    fx.feed_line(&line[..gsa_l], 2_100);
    assert!((fx.hdop - 1.10).abs() < 0.01);
    assert!(fx.is_fresh_fix_ok(2_200, Some(3.0), 0.0, false));
    assert!(fx.is_fresh_fix_ok(6_000, Some(3.0), 0.0, false));
    assert!(!fx.is_fresh_fix_ok(7_500, Some(3.0), 0.0, false));

    let mut spd = SpeedAverage::new();
    spd.push(24.0);
    spd.push(28.0);
    assert!((spd.average_kmh() - 26.0).abs() < 0.01);
}

#[test]
fn test_fix_tracker_datetime_valid_without_fix() {
    let mut fx = FixTracker::new();
    let mut line = [0u8; 128];

    // Unfixed RMC (`V`) carrying valid date (>= 2025) & time makes datetime valid, while fix stays invalid
    let rmc_v = format_nmea_command(b"GNRMC,123519.00,V,,,,,,,291126,,,N", &mut line).unwrap();
    fx.feed_line(&line[..rmc_v], 1_000);
    assert!(!fx.rmc_active);
    assert!(fx.has_fresh_datetime(1_500));
    assert!(!fx.is_fresh_fix_ok(1_500, None, 0.0, false));
    assert!(fx.has_fresh_datetime(5_500));

    // Stale (> 5000 ms) clears datetime validity
    assert!(!fx.has_fresh_datetime(6_500));

    // Pre-2025 default/cold-boot date stays invalid
    let rmc_old = format_nmea_command(b"GNRMC,123519.00,V,,,,,,,010122,,,N", &mut line).unwrap();
    fx.feed_line(&line[..rmc_old], 7_000);
    assert!(!fx.has_fresh_datetime(7_500));

    // LC76G cold-boot uninitialized RTC sentinel `060180` (parsed as 2080-01-06) MUST stay invalid
    let rmc_2080 = format_nmea_command(b"GNRMC,000005.00,V,,,,,,,060180,,,N", &mut line).unwrap();
    fx.feed_line(&line[..rmc_2080], 8_000);
    assert!(!fx.has_fresh_datetime(8_500));
}

// =========================================================================
// 3. RailCore Dynamic 3.3V_SW Arbitration
// =========================================================================

#[test]
fn test_rail_core_arbitration_and_off_time() {
    let mut rail = RailCore::new(true, 1000, false);
    assert!(!rail.is_rail_on());

    assert_eq!(
        rail.plan_acquire(RailLease::Gps, 0),
        AcquirePlan::PowerOnAfterWait { wait_ms: 0 }
    );
    rail.commit_acquire(RailLease::Gps);
    assert!(rail.is_rail_on());

    assert_eq!(
        rail.plan_acquire(RailLease::Oled, 500),
        AcquirePlan::AlreadyOn
    );
    rail.commit_acquire(RailLease::Oled);

    assert_eq!(rail.release(RailLease::Gps, 1000), ReleasePlan::KeepOn);
    assert!(rail.is_rail_on());

    assert_eq!(rail.release(RailLease::Oled, 2000), ReleasePlan::PowerOff);
    rail.record_off_timestamp(2200);
    assert!(!rail.is_rail_on());

    assert_eq!(
        rail.plan_acquire(RailLease::Gps, 2500),
        AcquirePlan::PowerOnAfterWait { wait_ms: 700 }
    );
    assert_eq!(
        rail.plan_acquire(RailLease::Gps, 3200),
        AcquirePlan::PowerOnAfterWait { wait_ms: 0 }
    );
}

// =========================================================================
// 4. SmCore 8s Sniffing, 20->40->60s Capped Backoff & GNSS Driver Parity
// =========================================================================

#[test]
fn test_gnss_state_machine_sniff_backoff_and_drivers() {
    let lc = Lc76gPaProtocol;
    let mut cmds = [[0u8; 64]; 8];
    let mut cmd_lens = [0usize; 8];
    let cmd_count = lc.build_init_commands(&mut cmds, &mut cmd_lens);
    assert_eq!(cmd_count, 8);
    // Config + `$PAIR080` + save first; `$PAIR066` (search mode) reboots the module and
    // has to be the last command (LC76G Protocol Spec V1.2 §2.4.15).
    assert_eq!(
        &cmds[0][..cmd_lens[0]],
        b"$PQTMCFGMSGRATE,W,PQTMEPE,1,2*1D\r\n"
    );
    assert_eq!(&cmds[1][..cmd_lens[1]], b"$PAIR062,1,0*3F\r\n");
    assert_eq!(&cmds[2][..cmd_lens[2]], b"$PAIR062,2,0*3C\r\n");
    assert_eq!(&cmds[3][..cmd_lens[3]], b"$PAIR062,5,0*3B\r\n");
    assert_eq!(&cmds[4][..cmd_lens[4]], b"$PAIR732,0*20\r\n");
    assert_eq!(&cmds[5][..cmd_lens[5]], b"$PAIR080,0*2E\r\n");
    assert_eq!(&cmds[6][..cmd_lens[6]], b"$PAIR513*3D\r\n");
    assert_eq!(&cmds[7][..cmd_lens[7]], b"$PAIR066,1,1,1,1,1,0*3B\r\n");

    // Profile-specific `$PAIR080` commands: Auto=0, Walk=1 (Fitness), Flight=5 (Drone/Aviation)
    let mut pbuf = [0u8; 64];
    let n_walk = lc.build_profile_cmd(TrackProfile::Walk, &mut pbuf).unwrap();
    assert_eq!(&pbuf[..n_walk], b"$PAIR080,1*2F\r\n");
    let n_flight = lc
        .build_profile_cmd(TrackProfile::Flight, &mut pbuf)
        .unwrap();
    assert_eq!(&pbuf[..n_flight], b"$PAIR080,5*2B\r\n");

    // Speed ceilings: Auto & Flight both accept commercial aviation speeds (<=1200 km/h)
    // so users do not have to switch profiles just to pass the firmware speed filter.
    assert_eq!(TrackProfile::Auto.max_plausible_speed_kmh(), 1200.0);
    assert_eq!(TrackProfile::Walk.max_plausible_speed_kmh(), 60.0);
    assert_eq!(TrackProfile::Flight.max_plausible_speed_kmh(), 1200.0);
    let mut flight_sm = SmCore::new(&LC76G_PA_CAPS);
    flight_sm.set_profile(TrackProfile::Flight);
    flight_sm.state = SmState::S3Tracking;
    flight_sm.moving = false;
    for _ in 0..100 {
        let act = flight_sm.tick_1s(true, 0.0, true);
        assert_eq!(
            act,
            SmAction::None,
            "Flight profile must not sleep at 60s stillness"
        );
        assert!(
            !flight_sm.alp_desired(),
            "Flight profile must keep ALP disabled"
        );
    }

    let mut fx_flight = FixTracker::new();
    let mut gga_buf = [0u8; 128];
    let gga_len = format_nmea_command(
        b"GNGGA,090001.000,3113.8000,N,12128.2000,E,1,06,3.8,10500.0,M,0.0,M,,",
        &mut gga_buf,
    )
    .unwrap();
    let mut rmc_buf = [0u8; 128];
    let rmc_len = format_nmea_command(
        b"GNRMC,090001.000,A,3113.8000,N,12128.2000,E,480.0,90.0,181226,,,A",
        &mut rmc_buf,
    )
    .unwrap();
    fx_flight.feed_line(&gga_buf[..gga_len], 1_000);
    fx_flight.feed_line(&rmc_buf[..rmc_len], 1_000);
    assert!(!fx_flight.is_fresh_fix_ok_for_profile(
        1_500,
        Some(55.0),
        0.0,
        false,
        TrackProfile::Auto
    ));
    assert!(fx_flight.is_fresh_fix_ok_for_profile(
        1_500,
        Some(55.0),
        0.0,
        false,
        TrackProfile::Flight
    ));

    let mut buf = [0u8; 64];
    let nv_len = lc.build_nv_save_cmd(&mut buf).unwrap();
    assert_eq!(&buf[..nv_len], b"$PAIR511*3F\r\n");
    let nv_ack_len = format_nmea_command(b"PAIR001,511,0", &mut buf).unwrap();
    assert_eq!(lc.nv_save_ack_result(&buf[..nv_ack_len]), Some(0));

    let sleep_len = lc.build_sleep_cmd(&mut buf).unwrap();
    assert_eq!(&buf[..sleep_len], b"$PAIR650,0*25\r\n");
    let mut ack_buf = [0u8; 32];
    let ack_len = format_nmea_command(b"PAIR001,650,0", &mut ack_buf).unwrap();
    assert!(lc.is_sleep_ack(&ack_buf[..ack_len]));
    assert_eq!(lc.sleep_ack_result(&ack_buf[..ack_len]), Some(0));

    let busy_len = format_nmea_command(b"PAIR001,650,5", &mut ack_buf).unwrap();
    assert!(!lc.is_sleep_ack(&ack_buf[..busy_len]));
    assert_eq!(lc.sleep_ack_result(&ack_buf[..busy_len]), Some(5));

    let other_len = format_nmea_command(b"PAIR001,732,0", &mut ack_buf).unwrap();
    assert_eq!(lc.sleep_ack_result(&ack_buf[..other_len]), None);

    // LC76G NMEA 0183 V4.10 sentence compatibility + BDS B1I/B1C GSV SNR retention
    let mut lc_fix = FixTracker::new();
    let mut lc_gsv = GsvSnrTracker::new();
    let rmc = b"$GNRMC,040143.000,A,3149.334166,N,11706.941670,E,0.01,0.00,010526,,,D,V*0A\r\n";
    let gga =
        b"$GNGGA,040143.000,3149.334166,N,11706.941670,E,2,36,0.48,61.496,M,-0.335,M,,*58\r\n";
    let epe = parse_pqtmepe(b"$PQTMEPE,2,1.000,1.000,1.000,1.414,1.732*52\r\n").unwrap();
    lc_fix.feed_line(rmc, 1_000);
    lc_fix.feed_line(gga, 1_000);
    assert!(lc_fix.is_fresh_fix_ok(1_500, Some(epe.epe_2d_m), 0.0, false));
    assert_eq!(lc_fix.satellites, 36);

    let mut gsv_line = [0u8; 96];
    let n_b1i = format_nmea_command(b"GBGSV,1,1,01,30,60,259,43,1", &mut gsv_line).unwrap();
    assert!(lc_gsv.feed_sentence(&gsv_line[..n_b1i], 1_000));
    let n_b1c = format_nmea_command(b"GBGSV,1,1,01,30,60,259,,3", &mut gsv_line).unwrap();
    assert!(lc_gsv.feed_sentence(&gsv_line[..n_b1c], 1_050));
    assert_eq!(lc_gsv.count_strong(22, 1_050), (1, 43));
    assert!(lc_gsv.feed_sentence(&gsv_line[..n_b1c], 2_050));
    assert_eq!(lc_gsv.count_strong(22, 2_050), (0, 0));

    let l76 = L76kProtocol;
    assert!(l76.build_sleep_cmd(&mut buf).is_none());
    let l76_count =
        l76.build_init_commands_for_profile(TrackProfile::Flight, &mut cmds, &mut cmd_lens);
    assert_eq!(l76_count, 4);
    assert_eq!(&cmds[3][..cmd_lens[3]], b"$PCAS11,6*1B\r\n");
    let n_l76_auto = l76
        .build_profile_cmd(TrackProfile::Auto, &mut pbuf)
        .unwrap();
    assert_eq!(&pbuf[..n_l76_auto], b"$PCAS11,0*1D\r\n");
    let n_l76_walk = l76
        .build_profile_cmd(TrackProfile::Walk, &mut pbuf)
        .unwrap();
    assert_eq!(&pbuf[..n_l76_walk], b"$PCAS11,2*1F\r\n");
    assert_eq!(L76K_CAPS.alp_after_track_s, 0);

    let mut sm = SmCore::new(&LC76G_PA_CAPS);
    assert_eq!(sm.tick_1s(false, 0.0, false), SmAction::None);
    assert_eq!(sm.state, SmState::S1Sniffing);

    // `SmCore` starts in S0Boot: the first tick only promotes to S1Sniffing and does
    // not count as a sniff second. The 8 s `gsv_sniff_window_s` therefore elapses on
    // the 8th tick *after* that promotion (7 more Nones, then the sleep).
    for _ in 0..7 {
        assert_eq!(sm.tick_1s(false, 0.0, false), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, false),
        SmAction::PowerOffGps {
            reason: SleepReason::IndoorNoSky,
            next_sniff_in_s: Some(20),
        }
    );
    assert_eq!(sm.state, SmState::S2Sleep);

    for _ in 0..19 {
        assert_eq!(sm.tick_1s(false, 0.0, false), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, false),
        SmAction::PowerOnGps {
            warm_restart: false
        }
    );
    for _ in 0..7 {
        sm.tick_1s(false, 0.0, false);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, false),
        SmAction::PowerOffGps {
            reason: SleepReason::IndoorNoSky,
            next_sniff_in_s: Some(40),
        }
    );

    for _ in 0..39 {
        sm.tick_1s(false, 0.0, false);
    }
    sm.tick_1s(false, 0.0, false);
    for _ in 0..7 {
        sm.tick_1s(false, 0.0, false);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, false),
        SmAction::PowerOffGps {
            reason: SleepReason::IndoorNoSky,
            next_sniff_in_s: Some(60),
        }
    );

    for _ in 0..59 {
        sm.tick_1s(false, 0.0, false);
    }
    sm.tick_1s(false, 0.0, false);
    for _ in 0..7 {
        sm.tick_1s(false, 0.0, false);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, false),
        SmAction::PowerOffGps {
            reason: SleepReason::IndoorNoSky,
            next_sniff_in_s: Some(60),
        }
    );

    assert_eq!(
        sm.on_user_wake(),
        SmAction::PowerOnGps {
            warm_restart: false
        }
    );
    assert_eq!(sm.backoff_stage, 0);
    assert_eq!(sm.state, SmState::S1Sniffing);

    sm.tick_1s(false, 0.0, false);
    sm.tick_1s(false, 0.0, false);
    sm.tick_1s(false, 0.0, true);
    assert_eq!(sm.state, SmState::S1Acquiring);

    for _ in 0..12 {
        sm.tick_1s(false, 0.0, true);
    }
    assert_eq!(sm.state, SmState::S1Acquiring);
    sm.tick_1s(true, 4.5, true);
    assert_eq!(sm.state, SmState::S3Tracking);
}

#[test]
fn test_gnss_alp_engages_after_stable_fine_tracking() {
    // Adaptive Low Power duty-cycles the fix engine (~5.5 mA instead of ~10 mA) during
    // active and still Fine tracking, but slows convergence and drops SBAS, so it must
    // stay off during acquisition, reacquisition, Coarse fallback, and degraded high-speed fixes.
    let mut sm = SmCore::new(&LC76G_PA_CAPS);
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    for _ in 0..LC76G_PA_CAPS.acquire_no_signal_s {
        assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
        assert!(!sm.alp_desired(), "ALP must stay off while acquiring");
    }

    // Active walking / hiking (`moving == true`, 5 km/h, Fine): ALP waits 30 s then engages!
    assert_eq!(sm.on_motion_change(true), SmAction::None);
    assert_eq!(
        sm.tick_1s_quality(FixQuality::Fine, 5.0, Some(10.0), true, true, false),
        SmAction::None
    );
    assert_eq!(sm.state, SmState::S3Tracking);
    for _ in 1..LC76G_PA_CAPS.alp_after_track_s {
        assert_eq!(
            sm.tick_1s_quality(FixQuality::Fine, 5.0, Some(10.0), true, true, false),
            SmAction::None
        );
        assert!(!sm.alp_desired());
    }
    assert_eq!(
        sm.tick_1s_quality(FixQuality::Fine, 5.0, Some(10.0), true, true, false),
        SmAction::None
    );
    assert!(sm.alp_desired());
    assert_eq!(sm.stable_track_s, LC76G_PA_CAPS.alp_after_track_s);

    // Degrading from Fine -> Coarse drops ALP immediately so the chip reconverges at full rate.
    assert_eq!(
        sm.tick_1s_quality(FixQuality::Coarse, 5.0, Some(38.0), true, true, false),
        SmAction::None
    );
    assert_eq!(sm.state, SmState::S3Tracking);
    assert!(!sm.alp_desired());

    // Losing the fix completely also keeps ALP off in S4Reacquire.
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S4Reacquire);
    assert!(!sm.alp_desired());

    // High-speed (> 20 km/h) without tight EPE (> 30 m) never engages ALP...
    let mut vehicle = SmCore::new(&LC76G_PA_CAPS);
    assert_eq!(vehicle.tick_1s(true, 60.0, true), SmAction::None);
    for _ in 0..(LC76G_PA_CAPS.alp_after_track_s * 2) {
        assert_eq!(
            vehicle.tick_1s_quality(FixQuality::Fine, 60.0, Some(45.0), true, true, false),
            SmAction::None
        );
        assert!(!vehicle.alp_desired());
    }
    assert_eq!(vehicle.state, SmState::S3Tracking);

    // ...while open-sky high-speed with tight EPE (<= 30 m) engages ALP after 30 s,
    // holds through 35 m hysteresis (<= 40 m), and drops immediately at 45 m.
    for _ in 0..LC76G_PA_CAPS.alp_after_track_s {
        let _ = vehicle.tick_1s_quality(FixQuality::Fine, 60.0, Some(25.0), true, true, false);
    }
    assert!(vehicle.alp_desired());
    let _ = vehicle.tick_1s_quality(FixQuality::Fine, 60.0, Some(35.0), true, true, false);
    assert!(vehicle.alp_desired());
    let _ = vehicle.tick_1s_quality(FixQuality::Fine, 60.0, Some(45.0), true, true, false);
    assert!(!vehicle.alp_desired());
}

#[test]
fn test_gnss_vehicle_speed_prevents_stillness_sleep() {
    let mut sm = SmCore::new(&L76K_CAPS);
    assert_eq!(sm.tick_1s(true, 60.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S3Tracking);

    // Smooth vehicle (car / train): IMU reports still, but valid fix has speed > 5 km/h
    assert_eq!(sm.on_motion_change(false), SmAction::None);
    for _ in 0..90 {
        assert_eq!(sm.tick_1s(true, 60.0, true), SmAction::None);
        assert_eq!(sm.state, SmState::S3Tracking);
        assert_eq!(sm.stillness_elapsed_s, 0);
    }

    // Vehicle stops (0 km/h with valid fix): stillness timer counts 60 s and sleeps
    for _ in 0..59 {
        assert_eq!(sm.tick_1s(true, 0.0, true), SmAction::None);
        assert_eq!(sm.state, SmState::S3Tracking);
    }
    assert_eq!(
        sm.tick_1s(true, 0.0, true),
        SmAction::PowerOffGps {
            reason: SleepReason::Stillness,
            next_sniff_in_s: None,
        }
    );
    assert_eq!(sm.state, SmState::S2Sleep);

    // Without a valid fix, `vehicle_moving` is false even if stale speed > 5 km/h;
    // a still device retires at `stillness_limit_s` (60 s) instead of waiting for the
    // full acquisition hard cap, sleeping until motion (no sniff backoff).
    assert_eq!(
        sm.on_user_wake(),
        SmAction::PowerOnGps {
            warm_restart: false
        }
    );
    assert_eq!(sm.tick_1s(false, 60.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S1Acquiring);
    // 1 second of stillness already elapsed during the S1Sniffing -> S1Acquiring promotion tick.
    for _ in 0..(firmware_sim::gnss::state_machine::STILLNESS_SLEEP_SECS - 2) {
        assert_eq!(sm.tick_1s(false, 60.0, true), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(false, 60.0, true),
        SmAction::PowerOffGps {
            reason: SleepReason::Stillness,
            next_sniff_in_s: None,
        }
    );
    assert_eq!(sm.state, SmState::S2Sleep);
}

#[test]
fn test_motion_level_is_resampled_every_tick() {
    // Regression: motion used to reach the state machine as a single `GnssCmd::Motion`
    // edge. If that one message was dropped, `SmCore::moving` stayed true for the rest
    // of the day and stillness sleep never fired. The GNSS task now re-samples the IMU
    // level every tick, so replaying the same level must be idempotent — and a still
    // device must still reach S2 60 s later.
    let mut sm = SmCore::new(&L76K_CAPS);
    assert_eq!(sm.tick_1s(true, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S3Tracking);

    assert_eq!(sm.on_motion_change(false), SmAction::None);
    assert!(!sm.is_moving());

    for _ in 0..59 {
        assert_eq!(sm.on_motion_change(false), SmAction::None);
        assert_eq!(sm.tick_1s(true, 0.0, true), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(true, 0.0, true),
        SmAction::PowerOffGps {
            reason: SleepReason::Stillness,
            next_sniff_in_s: None,
        }
    );
    assert_eq!(sm.state, SmState::S2Sleep);

    // Motion while asleep still has to wake immediately (level rising edge).
    assert_eq!(
        sm.on_motion_change(true),
        SmAction::PowerOnGps {
            warm_restart: false
        }
    );
    assert!(sm.is_awake());
}

#[test]
fn test_stillness_during_indoor_backoff_cancels_wakeup() {
    let mut sm = SmCore::new(&L76K_CAPS);
    assert_eq!(sm.tick_1s(false, 0.0, false), SmAction::None);
    assert_eq!(sm.state, SmState::S1Sniffing);

    for _ in 0..7 {
        assert_eq!(sm.tick_1s(false, 0.0, false), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, false),
        SmAction::PowerOffGps {
            reason: SleepReason::IndoorNoSky,
            next_sniff_in_s: Some(20),
        }
    );
    assert_eq!(sm.state, SmState::S2Sleep);
    assert_eq!(sm.sleep_sniff_countdown_s, Some(20));
    assert!(sm.is_moving());

    // Simulate `apply_motion_level` running before `advance_sleep_elapsed_s` when the
    // 20 s backoff expires after the device became still in a bag.
    assert_eq!(sm.on_motion_change(false), SmAction::None);
    assert_eq!(sm.advance_sleep_elapsed_s(20), SmAction::None);
    assert!(!sm.is_awake());
    assert_eq!(sm.state, SmState::S2Sleep);
    assert_eq!(sm.sleep_sniff_countdown_s, None);

    assert_eq!(
        sm.on_motion_change(true),
        SmAction::PowerOnGps {
            warm_restart: false
        }
    );
    assert!(sm.is_awake());
}

#[test]
fn test_gnss_tracking_debounces_single_second_fix_blip() {
    let mut sm = SmCore::new(&L76K_CAPS);
    assert_eq!(sm.tick_1s(true, 10.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S3Tracking);

    // Single-second blip is absorbed in S3Tracking and reset on recovery
    assert_eq!(sm.tick_1s(false, 10.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S3Tracking);
    assert_eq!(sm.fix_lost_elapsed_s, 1);

    assert_eq!(sm.tick_1s(true, 10.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S3Tracking);
    assert_eq!(sm.fix_lost_elapsed_s, 0);

    // Two consecutive invalid seconds enter S4Reacquire. With sky still visible the
    // reacquisition keeps running (a tunnel exit regains the fix) until the hard cap.
    assert_eq!(sm.tick_1s(false, 10.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S3Tracking);
    assert_eq!(sm.tick_1s(false, 10.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S4Reacquire);
    assert_eq!(sm.fix_lost_elapsed_s, 2);

    for _ in 0..(L76K_CAPS.reacquire_hard_cap_s - 1) {
        assert_eq!(sm.tick_1s(false, 10.0, true), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(false, 10.0, true),
        SmAction::PowerOffGps {
            reason: SleepReason::ReacquireTimeout,
            next_sniff_in_s: Some(20),
        }
    );

    // Empty sky after a lost fix still retires after the shorter no-signal budget.
    let mut dark = SmCore::new(&L76K_CAPS);
    assert_eq!(dark.tick_1s(true, 10.0, true), SmAction::None);
    assert_eq!(dark.state, SmState::S3Tracking);
    assert_eq!(dark.tick_1s(false, 10.0, false), SmAction::None);
    assert_eq!(dark.tick_1s(false, 10.0, false), SmAction::None);
    assert_eq!(dark.state, SmState::S4Reacquire);
    for _ in 0..(L76K_CAPS.reacquire_no_signal_s - 1) {
        assert_eq!(dark.tick_1s(false, 10.0, false), SmAction::None);
    }
    assert_eq!(
        dark.tick_1s(false, 10.0, false),
        SmAction::PowerOffGps {
            reason: SleepReason::ReacquireTimeout,
            next_sniff_in_s: Some(20),
        }
    );
}

#[test]
fn test_gnss_visible_sky_keeps_searching_until_fix() {
    // Regression: the acquisition window used to be wall-clock only, so a receiver
    // that was still converging (lots of satellites, HDOP fine, accuracy estimate
    // still short of the bar) got powered down mid-convergence and never reached
    // S3Tracking. Visible sky has to keep it awake up to the hard cap.
    let mut sm = SmCore::new(&LC76G_PA_CAPS);
    // S0Boot hands over to the sniff on the first tick; visible sky then promotes.
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S1Sniffing);
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S1Acquiring);

    for _ in 0..LC76G_PA_CAPS.acquire_no_signal_s {
        assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
        assert_eq!(sm.state, SmState::S1Acquiring);
    }
    assert_eq!(sm.tick_1s(true, 4.5, true), SmAction::None);
    assert_eq!(sm.state, SmState::S3Tracking);
}

#[test]
fn test_gnss_empty_sky_sleeps_after_no_signal_budget() {
    // The indoor / underground path is unchanged: seeing sky long enough to enter full
    // acquisition and then losing it gives up after the no-signal budget, not the cap.
    let mut sm = SmCore::new(&LC76G_PA_CAPS);
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S1Sniffing);
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S1Acquiring);

    for _ in 0..(LC76G_PA_CAPS.acquire_no_signal_s - 1) {
        assert_eq!(sm.tick_1s(false, 0.0, false), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, false),
        SmAction::PowerOffGps {
            reason: SleepReason::AcquireTimeout,
            next_sniff_in_s: Some(20),
        }
    );
}

#[test]
fn test_gnss_visible_sky_without_fix_hits_hard_cap() {
    // Three weak satellites that never converge while moving: the hard cap retires the
    // receiver into backoff sleep. (A stationary device retires earlier at stillness_limit_s,
    // covered by `test_gnss_stillness_timeout_in_s1_acquiring_and_s4_reacquire`.)
    let mut sm = SmCore::new(&LC76G_PA_CAPS);
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S1Sniffing);
    assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    assert_eq!(sm.state, SmState::S1Acquiring);

    for _ in 0..(LC76G_PA_CAPS.acquire_hard_cap_s - 1) {
        assert_eq!(sm.tick_1s(false, 0.0, true), SmAction::None);
    }
    assert_eq!(
        sm.tick_1s(false, 0.0, true),
        SmAction::PowerOffGps {
            reason: SleepReason::AcquireTimeout,
            next_sniff_in_s: Some(20),
        }
    );
}

#[test]
fn test_gnss_high_speed_relaxes_fix_quality() {
    // `GPS_HIGH_SPEED_THRESHOLD`: above 20 km/h only the satellite count matters.
    // A moving filter's lag error grows with speed, and tens of metres do not change
    // which road the device is on, so the stationary tightness bound must not apply.
    let mut fx = FixTracker::new();
    let mut buf = [0u8; 128];
    let n = format_nmea_command(
        b"GNRMC,040143.000,A,3149.334166,N,11706.941670,E,32.400,0.00,010526,,,D,V",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);
    let n = format_nmea_command(
        b"GNGGA,040143.000,3149.334166,N,11706.941670,E,1,06,5.0,61.496,M,-0.335,M,,",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);

    // HDOP 5.0 is far outside the stationary bar, but 60 km/h with 6 satellites passes.
    assert!(fx.is_fresh_fix_ok(1_500, None, 60.0, false));
    // The very same epoch at walking pace keeps the HDOP gate.
    assert!(!fx.is_fresh_fix_ok(1_500, None, 5.0, false));
    // A poor accuracy estimate is ignored at speed too.
    assert!(fx.is_fresh_fix_ok(1_500, Some(40.0), 60.0, false));
    assert!(!fx.is_fresh_fix_ok(1_500, Some(40.0), 5.0, false));

    // Three satellites are never a fix, even at speed.
    let n = format_nmea_command(
        b"GNGGA,040143.000,3149.334166,N,11706.941670,E,1,03,5.0,61.496,M,-0.335,M,,",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);
    assert!(!fx.is_fresh_fix_ok(1_500, None, 60.0, false));

    // The 4-sample rolling average needs >=3 samples on wake and recovers quickly after a stop.
    let mut avg = SpeedAverage::new();
    assert_eq!(avg.sample_count(), 0);
    for _ in 0..4 {
        avg.push(0.0);
    }
    assert_eq!(avg.sample_count(), 4);
    assert!((avg.average_kmh() - 0.0).abs() < 0.01);
    // Accelerating to 35 km/h from a full stop clears >20 km/h by the 3rd sample.
    avg.push(35.0);
    avg.push(35.0);
    avg.push(35.0);
    assert!(avg.average_kmh() > 20.0);
}

#[test]
fn test_gnss_fix_hysteresis_holds_a_wandering_estimate() {
    // Acquiring a Fine fix uses the strict budget (30 m), keeping one uses a looser budget (40 m).
    let mut fx = FixTracker::new();
    let mut buf = [0u8; 128];
    let n = format_nmea_command(
        b"GNRMC,040143.000,A,3149.334166,N,11706.941670,E,0.01,0.00,010526,,,D,V",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);
    let n = format_nmea_command(
        b"GNGGA,040143.000,3149.334166,N,11706.941670,E,1,12,1.0,10.0,M,0.0,M,,",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);

    // Fine acquire budget: 29 m is Fine, 31 m is not Fine.
    assert!(fx.is_fresh_fix_ok(1_500, Some(29.0), 0.0, false));
    assert!(!fx.is_fresh_fix_ok(1_500, Some(31.0), 0.0, false));
    // Fine hold budget: 31 m and 38 m stay Fine...
    assert!(fx.is_fresh_fix_ok(1_500, Some(31.0), 0.0, true));
    assert!(fx.is_fresh_fix_ok(1_500, Some(38.0), 0.0, true));
    // ...but degradation past 40 m drops out of Fine, and re-acquiring Fine requires <= 30 m again.
    assert!(!fx.is_fresh_fix_ok(1_500, Some(45.0), 0.0, true));
    assert!(!fx.is_fresh_fix_ok(1_500, Some(31.0), 0.0, false));

    // Same hysteresis on HDOP when the module stops reporting an estimate.
    let n = format_nmea_command(
        b"GNGGA,040143.000,3149.334166,N,11706.941670,E,1,12,2.5,10.0,M,0.0,M,,",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 2_000);
    assert!(!fx.is_fresh_fix_ok(2_500, None, 0.0, false));
    assert!(fx.is_fresh_fix_ok(2_500, None, 0.0, true));
}

#[test]
fn test_gnss_coarse_fix_v1_hdop_parity_and_red_light_retention() {
    let mut fx = FixTracker::new();
    let mut buf = [0u8; 128];
    let n = format_nmea_command(
        b"GNRMC,040143.000,A,3149.334166,N,11706.941670,E,0.00,0.00,010526,,,D,V",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);
    let n = format_nmea_command(
        b"GNGGA,040143.000,3149.334166,N,11706.941670,E,1,12,1.2,10.0,M,0.0,M,,",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);

    let ctx = |epe: f32, prev: FixQuality, spd: f32| FixGateContext {
        now_ms: 1_500,
        epe_2d_m: Some(epe),
        avg_speed_kmh: spd,
        prev_quality: prev,
        profile: TrackProfile::Auto,
    };

    // 1. Instant V1-parity Coarse lock at HDOP 1.2, EPE 45 m even at 0 km/h (red light / car cabin).
    assert_eq!(
        fx.classify_fix(ctx(45.0, FixQuality::None, 0.0)),
        FixQuality::Coarse
    );

    // 2. Coarse EPE sanity cap hysteresis (150 m acquire, 180 m hold):
    assert_eq!(
        fx.classify_fix(ctx(150.0, FixQuality::None, 0.0)),
        FixQuality::Coarse
    );
    assert_eq!(
        fx.classify_fix(ctx(155.0, FixQuality::None, 0.0)),
        FixQuality::None
    );
    assert_eq!(
        fx.classify_fix(ctx(175.0, FixQuality::Coarse, 0.0)),
        FixQuality::Coarse
    );
    assert_eq!(
        fx.classify_fix(ctx(185.0, FixQuality::Coarse, 0.0)),
        FixQuality::None
    );

    // 3. Smooth Fine -> Coarse degradation when car stops at red light with EPE 45 m,
    //    and strict Fine re-entry (<= 30 m) to climb back from Coarse to Fine.
    assert_eq!(
        fx.classify_fix(ctx(35.0, FixQuality::Fine, 0.0)),
        FixQuality::Fine
    );
    assert_eq!(
        fx.classify_fix(ctx(45.0, FixQuality::Fine, 0.0)),
        FixQuality::Coarse
    );
    assert_eq!(
        fx.classify_fix(ctx(35.0, FixQuality::Coarse, 0.0)),
        FixQuality::Coarse
    );
    assert_eq!(
        fx.classify_fix(ctx(29.0, FixQuality::Coarse, 0.0)),
        FixQuality::Fine
    );

    // 4. V1 parity: 4 satellites with HDOP <= 2.0 passes Coarse, while HDOP 2.5 only holds.
    let n = format_nmea_command(
        b"GNGGA,040143.000,3149.334166,N,11706.941670,E,1,04,1.8,10.0,M,0.0,M,,",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);
    assert_eq!(
        fx.classify_fix(ctx(60.0, FixQuality::None, 0.0)),
        FixQuality::Coarse
    );

    let n = format_nmea_command(
        b"GNGGA,040143.000,3149.334166,N,11706.941670,E,1,08,2.5,10.0,M,0.0,M,,",
        &mut buf,
    )
    .unwrap();
    fx.feed_line(&buf[..n], 1_000);
    assert_eq!(
        fx.classify_fix(ctx(60.0, FixQuality::None, 0.0)),
        FixQuality::None
    );
    assert_eq!(
        fx.classify_fix(ctx(60.0, FixQuality::Coarse, 0.0)),
        FixQuality::Coarse
    );
}

#[test]
fn test_gnss_track_log_gate_decimates_and_distance_gates_coarse() {
    let mut gate = TrackLogGate::new();
    let base_lat = 31.822_236;
    let base_lon = 117.115_694;

    // 1 deg lat ≈ 111_132 m -> 0.0001 deg ≈ 11.1 m, 0.0003 deg ≈ 33.3 m
    assert!(
        (approx_distance_m(base_lat, base_lon, base_lat + 0.0001, base_lon) - 11.1).abs() < 0.2
    );

    // Stationary Coarse (indoor desk / red light): NEVER logs drift points!
    assert!(!gate.should_log(
        FixQuality::Coarse,
        999,
        base_lat,
        base_lon,
        Some(45.0),
        false
    ));

    // Moving Coarse: first anchor logs immediately.
    assert!(gate.should_log(
        FixQuality::Coarse,
        1_000,
        base_lat,
        base_lon,
        Some(40.0),
        true
    ));
    gate.record_logged(1_000, base_lat, base_lon);

    // Duplicate timestamp is never logged.
    assert!(!gate.should_log(
        FixQuality::Fine,
        1_000,
        base_lat,
        base_lon,
        Some(5.0),
        false
    ));

    // Coarse: moved 50 m while moving, but < 5 s elapsed -> decimated.
    assert!(!gate.should_log(
        FixQuality::Coarse,
        1_004,
        base_lat + 0.0005,
        base_lon,
        Some(40.0),
        true
    ));

    // Coarse: >= 5 s elapsed, EPE=40 m -> min_dist = 28 m. Moving 11 m is suppressed (anti-jitter).
    assert!(!gate.should_log(
        FixQuality::Coarse,
        1_010,
        base_lat + 0.0001,
        base_lon,
        Some(40.0),
        true
    ));

    // Coarse: >= 5 s elapsed AND moved 33.3 m (>= 28 m), but stationary -> suppressed!
    assert!(!gate.should_log(
        FixQuality::Coarse,
        1_010,
        base_lat + 0.0003,
        base_lon,
        Some(40.0),
        false
    ));

    // Coarse: >= 5 s elapsed, moved 33.3 m (>= 28 m), AND moving -> logged!
    assert!(gate.should_log(
        FixQuality::Coarse,
        1_010,
        base_lat + 0.0003,
        base_lon,
        Some(40.0),
        true
    ));
    gate.record_logged(1_010, base_lat + 0.0003, base_lon);

    // Switching to Fine resumes full 1 Hz logging immediately even when stationary.
    assert!(gate.should_log(
        FixQuality::Fine,
        1_011,
        base_lat + 0.0003,
        base_lon,
        Some(10.0),
        false
    ));
    gate.record_logged(1_011, base_lat + 0.0003, base_lon);

    // Session reset (after GPS sleep) clears spatial anchor so next moving Coarse anchor logs
    // immediately, while still blocking the previous timestamp.
    gate.reset_session();
    assert!(!gate.should_log(
        FixQuality::Coarse,
        1_011,
        base_lat,
        base_lon,
        Some(40.0),
        true
    ));
    assert!(gate.should_log(
        FixQuality::Coarse,
        1_100,
        base_lat,
        base_lon,
        Some(40.0),
        true
    ));
}

#[test]
fn test_sm_coarse_fix_tracks_without_alp_and_debounce_preserves_hold_quality() {
    let mut sm = SmCore::new(&LC76G_PA_CAPS);
    assert_eq!(
        sm.tick_1s_quality(FixQuality::None, 0.0, None, true, true, false),
        SmAction::None
    );
    assert_eq!(sm.state, SmState::S1Sniffing);

    // Coarse fix promotes directly into S3Tracking, never enables ALP.
    assert_eq!(
        sm.tick_1s_quality(FixQuality::Coarse, 4.0, Some(38.0), true, true, false),
        SmAction::None
    );
    assert_eq!(sm.state, SmState::S3Tracking);
    assert_eq!(sm.hold_quality(), FixQuality::Coarse);

    // Even if stationary ticks happen with Coarse (defensive check), ALP stays OFF.
    sm.moving = false;
    for _ in 0..40 {
        let _ = sm.tick_1s_quality(FixQuality::Coarse, 0.0, Some(38.0), true, true, false);
        assert!(!sm.alp_desired(), "ALP must never enable on Coarse fix");
    }

    // Upgrade to Fine, then verify a 1s glitch preserves `hold_quality() == Fine` during debounce.
    let _ = sm.tick_1s_quality(FixQuality::Fine, 4.0, Some(10.0), true, true, false);
    assert_eq!(sm.hold_quality(), FixQuality::Fine);

    let _ = sm.tick_1s_quality(FixQuality::None, 4.0, None, true, true, false);
    assert_eq!(sm.state, SmState::S3Tracking);
    assert_eq!(sm.hold_quality(), FixQuality::Fine);

    // 2nd consecutive loss drops to S4Reacquire and clears hold_quality.
    let _ = sm.tick_1s_quality(FixQuality::None, 4.0, None, true, true, false);
    assert_eq!(sm.state, SmState::S4Reacquire);
    assert_eq!(sm.hold_quality(), FixQuality::None);
}

// =========================================================================
// 5. Mock I2C LIS2DW12 Driver & MotionFilter (`pollster::block_on`)
// =========================================================================

#[derive(Debug)]
struct MockI2cError;
impl embedded_hal_async::i2c::Error for MockI2cError {
    fn kind(&self) -> embedded_hal_async::i2c::ErrorKind {
        embedded_hal_async::i2c::ErrorKind::Other
    }
}

struct MockLis2dw12I2c {
    regs: HashMap<u8, u8>,
}

impl MockLis2dw12I2c {
    fn new() -> Self {
        let mut regs = HashMap::new();
        regs.insert(reg::WHO_AM_I, LIS2DW12_WHO_AM_I);
        regs.insert(reg::OUT_T_L, 0x80);
        regs.insert(reg::OUT_T_H, 0x01);
        regs.insert(reg::OUT_X_L, 0x00);
        regs.insert(reg::OUT_X_H, 0x00);
        regs.insert(reg::OUT_Y_L, 0x00);
        regs.insert(reg::OUT_Y_H, 0x00);
        regs.insert(reg::OUT_Z_L, 0x00);
        regs.insert(reg::OUT_Z_H, 0x40);
        regs.insert(reg::ALL_INT_SRC, bits::SRC_DOUBLE_TAP | bits::SRC_WU);
        regs.insert(reg::WAKE_UP_SRC, 0x08);
        regs.insert(reg::TAP_SRC, 0x10);
        Self { regs }
    }
}

impl ErrorType for MockLis2dw12I2c {
    type Error = MockI2cError;
}

impl I2c for MockLis2dw12I2c {
    async fn transaction(
        &mut self,
        address: u8,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Self::Error> {
        if address != LIS2DW12_ADDR_HIGH {
            return Err(MockI2cError);
        }
        let mut reg_ptr: Option<u8> = None;
        for op in operations {
            match op {
                Operation::Write(bytes) => {
                    if bytes.len() == 2 && reg_ptr.is_none() {
                        self.regs.insert(bytes[0], bytes[1]);
                    } else if let Some(&first) = bytes.first() {
                        reg_ptr = Some(first);
                    }
                }
                Operation::Read(out) => {
                    let start = reg_ptr.ok_or(MockI2cError)?;
                    for (i, slot) in out.iter_mut().enumerate() {
                        *slot = *self.regs.get(&(start.wrapping_add(i as u8))).unwrap_or(&0);
                    }
                }
            }
        }
        Ok(())
    }
}

#[test]
fn test_lis2dw12_mock_and_motion_filter() {
    let mut dev = Lis2dw12::new(MockLis2dw12I2c::new(), LIS2DW12_ADDR_HIGH);
    let who = pollster::block_on(dev.who_am_i()).unwrap();
    assert_eq!(who, LIS2DW12_WHO_AM_I);

    pollster::block_on(dev.configure_low_power_interrupts()).unwrap();
    let ctrl1 = pollster::block_on(dev.read_reg(reg::CTRL1)).unwrap();
    assert_eq!(ctrl1, bits::ODR_400HZ | bits::MODE_HP);
    let ctrl3 = pollster::block_on(dev.read_reg(reg::CTRL3)).unwrap();
    assert_eq!(ctrl3, bits::CTRL3_LIR);
    let ctrl4 = pollster::block_on(dev.read_reg(reg::CTRL4_INT1_PAD_CTRL)).unwrap();
    assert_eq!(ctrl4, bits::INT1_FF | bits::INT1_TAP);
    let int_dur = pollster::block_on(dev.read_reg(reg::INT_DUR)).unwrap();
    assert_eq!(int_dur, 0x7F);

    // Sleep mode must run at 50 Hz LP2 (14-bit), lock static gravity into X/Y/Z_OFS_USR
    // with CTRL7.USR_OFF_ON_WU + USR_OFF_W (zero HPF attenuation on car start), set WK_THS=2
    // (~62.5 mg), and keep INT1 masked until arm_sleep_int1().
    let used_ofs = pollster::block_on(dev.configure_sleep_interrupts()).unwrap();
    assert!(used_ofs);
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::CTRL1)).unwrap(),
        bits::ODR_50HZ | bits::MODE_LP | bits::LP_MODE_2_14BIT
    );
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::CTRL6)).unwrap(),
        bits::CTRL6_LOW_NOISE
    );
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::CTRL7)).unwrap(),
        bits::CTRL7_INTERRUPTS_ENABLE | bits::CTRL7_USR_OFF_ON_WU | bits::CTRL7_USR_OFF_W
    );
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::WAKE_UP_THS)).unwrap(),
        2
    );
    // Mock gravity is (0, 0, +1.0g) -> Z_OFS_USR = round(1.0 / 0.015625) = 64
    assert_eq!(pollster::block_on(dev.read_reg(reg::X_OFS_USR)).unwrap(), 0);
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::Z_OFS_USR)).unwrap() as i8,
        64
    );
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::CTRL4_INT1_PAD_CTRL)).unwrap(),
        0x00
    );
    let _ = pollster::block_on(dev.arm_sleep_int1()).unwrap();
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::CTRL4_INT1_PAD_CTRL)).unwrap(),
        bits::INT1_WU | bits::INT1_FF
    );
    // Fallback without baseline must select ODR/20 HPF path instead of USR_OFF_ON_WU.
    let used_ofs_none =
        pollster::block_on(dev.configure_sleep_interrupts_with_baseline(None)).unwrap();
    assert!(!used_ofs_none);
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::CTRL6)).unwrap(),
        bits::CTRL6_BW_FILT_ODR_20 | bits::CTRL6_FDS | bits::CTRL6_LOW_NOISE
    );
    assert_eq!(
        pollster::block_on(dev.read_reg(reg::CTRL7)).unwrap(),
        bits::CTRL7_INTERRUPTS_ENABLE
    );
    // Restore active mode for remaining mock assertions below
    pollster::block_on(dev.configure_low_power_interrupts()).unwrap();
    let ctrl5 = pollster::block_on(dev.read_reg(reg::CTRL5_INT2_PAD_CTRL)).unwrap();
    assert_eq!(ctrl5, 0x00);
    let ctrl7 = pollster::block_on(dev.read_reg(reg::CTRL7)).unwrap();
    assert_eq!(ctrl7, bits::CTRL7_INTERRUPTS_ENABLE);

    let sample = pollster::block_on(dev.read_accel_g()).unwrap();
    assert!(sample.x_g.abs() < 0.001);
    assert!((sample.z_g - 1.0).abs() < 0.01);

    let temp_c = pollster::block_on(dev.read_temperature_c()).unwrap();
    assert!((temp_c - 26.5).abs() < 0.05);

    let irq = pollster::block_on(dev.read_interrupt_sources()).unwrap();
    assert!(irq.double_tap && irq.wakeup && !irq.freefall);

    let mut filter = MotionFilter::new();
    assert!(filter.is_moving());
    // First sample initializes gravity LP filter cleanly
    assert_eq!(filter.update(0.0, 0.0, 1.0), MotionEvent::None);
    assert_eq!(filter.update(0.1, 0.1, 0.1), MotionEvent::None);
    assert_eq!(filter.update(0.1, 0.1, 0.1), MotionEvent::FreefallDetected);
    // Cooldown suppresses repeated freefall triggers during the same toss
    assert_eq!(filter.update(0.1, 0.1, 0.1), MotionEvent::None);
    assert_eq!(filter.update(0.1, 0.1, 0.1), MotionEvent::None);
    for _ in 0..MotionFilter::FREEFALL_COOLDOWN_SAMPLES {
        assert_ne!(filter.update(0.0, 0.0, 1.0), MotionEvent::FreefallDetected);
    }
    assert_eq!(filter.update(0.1, 0.1, 0.1), MotionEvent::None);
    assert_eq!(filter.update(0.1, 0.1, 0.1), MotionEvent::FreefallDetected);

    // Sitting completely stationary from boot emits StoppedMoving
    let mut stationary_filter = MotionFilter::new();
    assert!(stationary_filter.is_moving());
    let mut stopped = false;
    for _ in 0..=MotionFilter::STILL_COUNT_THRESHOLD + 2 {
        if stationary_filter.update(0.0, 0.0, 1.0) == MotionEvent::StoppedMoving {
            stopped = true;
            break;
        }
    }
    assert!(stopped);
    assert!(!stationary_filter.is_moving());
}

struct MockLis3dhI2c {
    regs: HashMap<u8, u8>,
    clear_click_ia_on_read: bool,
}

impl MockLis3dhI2c {
    fn new() -> Self {
        use firmware_sim::imu::lis3dh::{LIS3DH_WHO_AM_I, bits as l3_bits, reg as l3_reg};
        let mut regs = HashMap::new();
        regs.insert(l3_reg::WHO_AM_I, LIS3DH_WHO_AM_I);
        // +1.000 g on Z: 500 LSBs in 12-bit left-justified HR (±4 g, 2 mg/LSB) => 500 << 4 = 0x1F40
        let z_raw: i16 = 500 << 4;
        let [zl, zh] = z_raw.to_le_bytes();
        regs.insert(l3_reg::OUT_X_L, 0x00);
        regs.insert(l3_reg::OUT_X_L + 1, 0x00);
        regs.insert(l3_reg::OUT_X_L + 2, 0x00);
        regs.insert(l3_reg::OUT_X_L + 3, 0x00);
        regs.insert(l3_reg::OUT_X_L + 4, zl);
        regs.insert(l3_reg::OUT_X_L + 5, zh);
        // Simulate a stale latched click flag before boot/re-arm.
        regs.insert(
            l3_reg::CLICK_SRC,
            l3_bits::CLICK_SRC_IA | l3_bits::CLICK_SRC_SCLICK | 0x04,
        );
        Self {
            regs,
            clear_click_ia_on_read: true,
        }
    }
}

impl embedded_hal::i2c::ErrorType for MockLis3dhI2c {
    type Error = MockI2cError;
}

impl embedded_hal::i2c::I2c for MockLis3dhI2c {
    fn transaction(
        &mut self,
        address: u8,
        operations: &mut [embedded_hal::i2c::Operation<'_>],
    ) -> Result<(), Self::Error> {
        use embedded_hal::i2c::Operation as BlockingOp;
        use firmware_sim::imu::lis3dh::{LIS3DH_ADDR_HIGH, bits as l3_bits, reg as l3_reg};
        if address != LIS3DH_ADDR_HIGH {
            return Err(MockI2cError);
        }
        let mut reg_ptr: Option<(u8, bool)> = None;
        for op in operations {
            match op {
                BlockingOp::Write(bytes) => {
                    if bytes.len() == 2 && reg_ptr.is_none() {
                        self.regs.insert(bytes[0], bytes[1]);
                    } else if let Some(&first) = bytes.first() {
                        let auto_inc = (first & l3_bits::I2C_AUTO_INCREMENT) != 0;
                        reg_ptr = Some((first & !l3_bits::I2C_AUTO_INCREMENT, auto_inc));
                    }
                }
                BlockingOp::Read(out) => {
                    let (start, auto_inc) = reg_ptr.ok_or(MockI2cError)?;
                    for (i, slot) in out.iter_mut().enumerate() {
                        let addr = if auto_inc {
                            start.wrapping_add(i as u8)
                        } else {
                            start
                        };
                        let val = *self.regs.get(&addr).unwrap_or(&0);
                        *slot = val;
                        if addr == l3_reg::CLICK_SRC && self.clear_click_ia_on_read {
                            // Genuine LIS3DH clears IA on CLICK_SRC read, while SCLICK can
                            // still echo the CLICK_CFG enable bit.
                            let echo = if *self.regs.get(&l3_reg::CLICK_CFG).unwrap_or(&0)
                                == l3_bits::CLICK_SINGLE_XYZ
                            {
                                l3_bits::CLICK_SRC_SCLICK
                            } else {
                                0
                            };
                            self.regs.insert(l3_reg::CLICK_SRC, echo);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[test]
fn test_lis3dh_mock_double_tap_and_latch_guard() {
    use firmware_sim::imu::lis3dh::{
        ClickStatus, DoubleTapDetector, LIS3DH_ADDR_HIGH, LIS3DH_WHO_AM_I, Lis3dh, bits as l3_bits,
        reg as l3_reg,
    };

    let mut dev = Lis3dh::new(MockLis3dhI2c::new(), LIS3DH_ADDR_HIGH);
    assert_eq!(dev.who_am_i().unwrap(), LIS3DH_WHO_AM_I);

    // Stage 1: configure active 400 Hz tap mode (±4 g), keeping CLICK_CFG disarmed during settling.
    dev.configure_active_tap().unwrap();
    assert_eq!(
        dev.read_reg(l3_reg::CTRL_REG1).unwrap(),
        l3_bits::ODR_400HZ | l3_bits::XYZ_EN
    );
    assert_eq!(
        dev.read_reg(l3_reg::CTRL_REG2).unwrap(),
        l3_bits::CTRL2_HPCLICK
    );
    assert_eq!(
        dev.read_reg(l3_reg::CTRL_REG3).unwrap(),
        l3_bits::CTRL3_I1_CLICK
    );
    assert_eq!(
        dev.read_reg(l3_reg::CTRL_REG4).unwrap(),
        l3_bits::CTRL4_BDU | l3_bits::CTRL4_FS_4G | l3_bits::CTRL4_HR
    );
    assert_eq!(
        dev.read_reg(l3_reg::CLICK_THS).unwrap(),
        l3_bits::CLICK_THS_LIR | l3_bits::TAP_THS_625MG
    );
    assert_eq!(
        dev.read_reg(l3_reg::TIME_LIMIT).unwrap(),
        l3_bits::TAP_TIME_LIMIT_80MS
    );
    assert_eq!(
        dev.read_reg(l3_reg::TIME_LATENCY).unwrap(),
        l3_bits::TAP_TIME_LATENCY_30MS
    );
    assert_eq!(dev.read_reg(l3_reg::CLICK_CFG).unwrap(), 0x00);

    // Stage 2: arm single-click detection; stale latch must already be drained so IA=0.
    let post_arm = dev.arm_active_tap().unwrap();
    assert_eq!(
        dev.read_reg(l3_reg::CLICK_CFG).unwrap(),
        l3_bits::CLICK_SINGLE_XYZ
    );
    assert!(!post_arm.ia);

    // Multi-byte auto-increment accel read returns +1.0 g on Z (±4 g, 2 mg/LSB).
    let sample = dev.read_accel_g().unwrap();
    assert!(sample.x_g.abs() < 0.001);
    assert!(sample.y_g.abs() < 0.001);
    assert!((sample.z_g - 1.0).abs() < 0.003);

    // Idle poll where LIS3DH echoes SCLICK=1 with IA=0 MUST NOT register a tap.
    let mut det = DoubleTapDetector::new();
    det.seed_post_arm(post_arm);
    let idle = dev.read_click_status().unwrap();
    assert!(idle.single_click && !idle.ia);
    assert!(!idle.is_valid_single_tap());
    assert!(!det.observe(idle, 100));

    let single_click =
        ClickStatus::from_raw(l3_bits::CLICK_SRC_IA | l3_bits::CLICK_SRC_SCLICK | 0x04);
    let no_click = ClickStatus::from_raw(l3_bits::CLICK_SRC_SCLICK);

    // Tap 1 at 1000 ms, bounce at 1050 ms (< 80 ms, ignored without dropping tap 1),
    // idle polls in between, then Tap 2 at 1250 ms -> completes double-tap!
    assert!(!det.observe(single_click, 1000));
    assert!(!det.observe(no_click, 1025));
    assert!(!det.observe(single_click, 1050)); // bounce (< 80 ms) ignored
    assert!(!det.observe(no_click, 1100));
    assert!(!det.observe(no_click, 1150));
    assert!(!det.observe(no_click, 1200));
    assert!(det.observe(single_click, 1250)); // Tap 2 (dt = 250 ms) fires!

    // Stray 3rd tap within 700 ms cooldown is ignored and does not arm a new pair.
    assert!(!det.observe(no_click, 1300));
    assert!(!det.observe(single_click, 1450));
    assert!(!det.observe(no_click, 1500));
    assert!(!det.observe(single_click, 1650));

    // After cooldown expires (>= 1950 ms), two spaced taps (> 600 ms) do NOT pair,
    // while a valid follow-up pair (dt = 300 ms) fires cleanly.
    assert!(!det.observe(no_click, 1950));
    assert!(!det.observe(single_click, 2000));
    assert!(!det.observe(no_click, 2050));
    assert!(!det.observe(single_click, 2700)); // dt = 700 ms > 600 ms -> becomes new Tap 1
    assert!(!det.observe(no_click, 2750));
    assert!(det.observe(single_click, 3000)); // dt = 300 ms -> fires!

    // Stuck-high latch (simulating non-clearing silicon/bus quirk) MUST NOT loop-trigger.
    let mut bus = dev.release();
    bus.clear_click_ia_on_read = false;
    bus.regs.insert(
        l3_reg::CLICK_SRC,
        l3_bits::CLICK_SRC_IA | l3_bits::CLICK_SRC_SCLICK | 0x04,
    );
    let mut dev = Lis3dh::new(bus, LIS3DH_ADDR_HIGH);
    det.reset();
    for t in (4000..=5000).step_by(50) {
        assert!(!det.observe(dev.read_click_status().unwrap(), t));
    }

    // Floating/stuck-high 0xFF is rejected.
    det.reset();
    assert!(!det.observe(ClickStatus::from_raw(0xFF), 6000));
    assert!(!det.observe(ClickStatus::from_raw(0xFF), 6250));

    // Sleep mode drops back to 50 Hz HR and disables click + HPCLICK.
    dev.configure_sleep_50hz().unwrap();
    assert_eq!(
        dev.read_reg(l3_reg::CTRL_REG1).unwrap(),
        l3_bits::ODR_50HZ | l3_bits::XYZ_EN
    );
    assert_eq!(dev.read_reg(l3_reg::CTRL_REG2).unwrap(), 0x00);
    assert_eq!(dev.read_reg(l3_reg::CTRL_REG3).unwrap(), 0x00);
    assert_eq!(dev.read_reg(l3_reg::CLICK_CFG).unwrap(), 0x00);
    assert_eq!(dev.read_reg(l3_reg::CLICK_THS).unwrap(), 0x00);
}

#[test]
fn test_motion_filter_hysteresis_and_planar_wake_non_oscillation() {
    let mut filter = MotionFilter::new();
    assert_eq!(filter.update(0.0, 0.0, 1.0), MotionEvent::None);

    // Enter stationary state cleanly.
    let mut stopped = false;
    for _ in 0..=MotionFilter::STILL_COUNT_THRESHOLD + 2 {
        if filter.update(0.0, 0.0, 1.0) == MotionEvent::StoppedMoving {
            stopped = true;
            break;
        }
    }
    assert!(stopped);
    assert!(!filter.is_moving());

    // Vibration in the hysteresis deadband (~0.055g RMS, between 0.040g and 0.080g) must not wake.
    for i in 0..40 {
        let dz = if i % 2 == 0 { 0.058 } else { -0.058 };
        let ev = filter.update(0.0, 0.0, 1.0 + dz);
        assert_eq!(
            ev,
            MotionEvent::None,
            "deadband vibration woke at sample {i}"
        );
        assert!(!filter.is_moving());
    }

    // Clear motion (>0.080g) must emit StartedMoving.
    let mut woke = false;
    for i in 0..40 {
        let dz = if i % 2 == 0 { 0.18 } else { -0.18 };
        if filter.update(0.0, 0.0, 1.0 + dz) == MotionEvent::StartedMoving {
            woke = true;
            break;
        }
    }
    assert!(woke);
    assert!(filter.is_moving());

    // Settle back to stationary.
    let mut settled = false;
    for _ in 0..200 {
        if filter.update(0.0, 0.0, 1.0) == MotionEvent::StoppedMoving {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!(!filter.is_moving());

    // Wake via sustained planar motion (~0.06g perpendicular to gravity, so planar_ema > 0.032g
    // while e_ema stays <= 0.080g). Counters must reset on transition so the next sample does
    // not immediately emit StoppedMoving.
    let mut planar_woke = false;
    for i in 0..60 {
        let dx = if i % 2 == 0 { 0.055 } else { -0.055 };
        let ev = filter.update(dx, 0.0, 1.0);
        if ev == MotionEvent::StartedMoving {
            planar_woke = true;
            // Immediately feed a still sample and verify no oscillation back to StoppedMoving.
            let next_ev = filter.update(0.0, 0.0, 1.0);
            assert_eq!(next_ev, MotionEvent::None);
            assert!(filter.is_moving());
            break;
        }
    }
    assert!(planar_woke);
}

#[test]
fn test_sleep_wakeup_confirm_rejects_desk_tap_and_accepts_motion() {
    const CONFIRM_WINDOW: usize = 40; // 2.0 s @ 20 Hz, matches v2_imu SLEEP_CONFIRM_MAX_SAMPLES

    // Single desk tap: sharp spike decaying within ~150 ms must be rejected and end quiet.
    let mut tap_filter = MotionFilter::new_stationary_with_baseline(0.0, 0.0, 1.0);
    assert!(!tap_filter.is_moving());
    let tap_samples = [
        (0.15, -0.10, 1.35),
        (-0.12, 0.08, 0.78),
        (0.05, -0.04, 1.10),
    ];
    for i in 0..CONFIRM_WINDOW {
        let (x, y, z) = tap_samples.get(i).copied().unwrap_or((0.0, 0.0, 1.0));
        assert_eq!(
            tap_filter.update(x, y, z),
            MotionEvent::None,
            "desk tap falsely woke at sample {i}"
        );
    }
    assert!(!tap_filter.is_moving());
    assert!(tap_filter.is_quiet());

    // Sustained >0.080g motion must confirm within the 2.0 s window.
    let mut move_filter = MotionFilter::new_stationary_with_baseline(0.0, 0.0, 1.0);
    let mut move_woke = false;
    for i in 0..CONFIRM_WINDOW {
        let dz = if i % 2 == 0 { 0.10 } else { -0.10 };
        if move_filter.update(0.0, 0.0, 1.0 + dz) == MotionEvent::StartedMoving {
            move_woke = true;
            break;
        }
    }
    assert!(move_woke);
    assert!(move_filter.is_moving());

    // Smooth car pull-away (~0.075g constant planar step) must also confirm within the 2.0 s window.
    let mut planar_step_filter = MotionFilter::new_stationary_with_baseline(0.0, 0.0, 1.0);
    let mut planar_step_woke = false;
    for _ in 0..CONFIRM_WINDOW {
        if planar_step_filter.update(0.075, 0.0, 1.0) == MotionEvent::StartedMoving {
            planar_step_woke = true;
            break;
        }
    }
    assert!(planar_step_woke);
    assert!(planar_step_filter.is_moving());

    // Gentle alternating planar vibration (~0.045g) must also confirm within the 2.0 s window.
    let mut planar_filter = MotionFilter::new_stationary_with_baseline(0.0, 0.0, 1.0);
    let mut planar_woke = false;
    for i in 0..CONFIRM_WINDOW {
        let dx = if i % 2 == 0 { 0.045 } else { -0.045 };
        if planar_filter.update(dx, 0.0, 1.0) == MotionEvent::StartedMoving {
            planar_woke = true;
            break;
        }
    }
    assert!(planar_woke);
    assert!(planar_filter.is_moving());
}

// =========================================================================
// 6. Chrono Dates, GPZ Stream Decoder, LittleFS (>150 files), GPSL0 Compactor
// =========================================================================

#[test]
fn test_chrono_dates_and_gpz_stream_decoder_roundtrip() {
    // Non-leap 2100 check via chrono
    assert_eq!(unix_to_date(0), Some((1970, 1, 1)));
    // 2100-03-01 UTC = 4107542400 -> fits u32! (Feb 2100 has 28 days, not 29)
    assert_eq!(unix_to_date(4_107_542_400 - 86_400), Some((2100, 2, 28)));
    assert_eq!(unix_to_date(4_107_542_400), Some((2100, 3, 1)));

    let mut enc = GpsDataEncoder::new(10);
    let mut expected = Vec::new();
    let mut encoded = Vec::new();

    for i in 0..35i32 {
        let pt = if i % 7 == 0 {
            // Zero delta case -> emits single 0x00 header byte!
            expected.last().copied().unwrap_or(GpxPointInternal {
                timestamp: 1_764_384_000,
                latitude_scaled_1e5: 3_123_040,
                longitude_scaled_1e5: 12_147_370,
                altitude_m_scaled_1e1: 125,
            })
        } else {
            GpxPointInternal {
                timestamp: (1_764_384_000 + i * 3) as u32,
                latitude_scaled_1e5: 3_123_040 + i * 4 - (i % 5),
                longitude_scaled_1e5: 12_147_370 - i * 3,
                altitude_m_scaled_1e1: 125 - (i % 6),
            }
        };
        let n = enc.encode(pt);
        encoded.extend_from_slice(&enc.buffer()[..n]);
        expected.push(pt);
    }

    // Feed arbitrary odd-sized byte slices (7 bytes at a time) splitting inside headers & varints
    let mut dec = GpzStreamDecoder::new();
    let mut decoded = Vec::new();
    for chunk in encoded.chunks(7) {
        for &b in chunk {
            if let Some(pt) = dec.push_byte(b) {
                decoded.push(pt);
            }
        }
    }
    assert_eq!(decoded, expected);

    // Reject reserved header bits (e.g. 0x80) without emitting bogus points
    dec.reset();
    assert_eq!(dec.push_byte(0x80), None);
}

struct SimNorFlash {
    mem: Vec<u8>,
    in_dpd: bool,
    wel: bool,
    write_locked: bool,
    fail_next_prog: bool,
    dpd_transitions: u32,
    wake_transitions: u32,
}

impl SimNorFlash {
    fn new() -> Self {
        Self {
            mem: vec![0xFFu8; FLASH_TOTAL_BYTES as usize],
            in_dpd: true,
            wel: false,
            write_locked: false,
            fail_next_prog: false,
            dpd_transitions: 0,
            wake_transitions: 0,
        }
    }
}

impl NorFlashBus for SimNorFlash {
    fn is_write_locked(&self) -> bool {
        self.write_locked
    }

    fn wake_from_dpd(&mut self) -> Result<(), NorError> {
        self.in_dpd = false;
        self.wake_transitions += 1;
        Ok(())
    }

    fn enter_dpd(&mut self) -> Result<(), NorError> {
        self.in_dpd = true;
        self.wel = false;
        self.dpd_transitions += 1;
        Ok(())
    }

    fn read_jedec_id(&mut self) -> Result<[u8; 3], NorError> {
        if self.in_dpd {
            return Err(NorError::InvalidJedecId([0xFF, 0xFF, 0xFF]));
        }
        Ok(W25Q128_JEDEC_ID)
    }

    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), NorError> {
        if self.in_dpd {
            return Err(NorError::BusError);
        }
        let s = addr as usize;
        buf.copy_from_slice(&self.mem[s..s + buf.len()]);
        Ok(())
    }

    fn write_enable(&mut self) -> Result<(), NorError> {
        if self.in_dpd {
            return Err(NorError::BusError);
        }
        self.wel = true;
        Ok(())
    }

    fn page_program(&mut self, addr: u32, data: &[u8]) -> Result<(), NorError> {
        if self.in_dpd || !self.wel || data.is_empty() || data.len() > 256 {
            self.wel = false;
            return Err(NorError::BusError);
        }
        self.wel = false;
        if self.fail_next_prog {
            self.fail_next_prog = false;
            return Err(NorError::BusError);
        }
        let page_base = (addr as usize) & !0xFF;
        let page_off = (addr as usize) & 0xFF;
        for (i, &b) in data.iter().enumerate() {
            let dst = page_base + ((page_off + i) & 0xFF);
            self.mem[dst] &= b;
        }
        Ok(())
    }

    fn sector_erase_4k(&mut self, addr: u32) -> Result<(), NorError> {
        if self.in_dpd || !self.wel {
            self.wel = false;
            return Err(NorError::BusError);
        }
        self.wel = false;
        let base = (addr & !0xFFF) as usize;
        self.mem[base..base + 4096].fill(0xFF);
        Ok(())
    }

    fn block_erase_64k(&mut self, addr: u32) -> Result<(), NorError> {
        if self.in_dpd || !self.wel {
            self.wel = false;
            return Err(NorError::BusError);
        }
        self.wel = false;
        let base = (addr & !0xFFFF) as usize;
        self.mem[base..base + 65536].fill(0xFF);
        Ok(())
    }

    fn wait_ready(&mut self) -> Result<(), NorError> {
        Ok(())
    }
}

struct SimCompactEnv<'a> {
    lfs: Pin<&'a mut LfsWorkspace>,
    bus: &'a mut SimNorFlash,
    lock_after_reads: Option<u32>,
    abort_after_reads: Option<u32>,
    append_after_reads: Option<(u32, &'static [u8], Vec<u8>)>,
    aborted: bool,
    reads_seen: u32,
}

impl<'a> CompactFs for SimCompactEnv<'a> {
    async fn read_chunk(
        &mut self,
        path_cstr: &[u8],
        offset: u32,
        out: &mut [u8],
    ) -> Result<usize, NorError> {
        self.reads_seen += 1;
        if let Some(limit) = self.lock_after_reads
            && self.reads_seen >= limit
        {
            self.bus.write_locked = true;
        }
        if let Some(limit) = self.abort_after_reads
            && self.reads_seen >= limit
        {
            self.aborted = true;
        }
        if let Some((trigger_read, target_path, extra_bytes)) = self.append_after_reads.take() {
            if self.reads_seen >= trigger_read {
                self.lfs
                    .as_mut()
                    .append_bytes(self.bus, target_path, &extra_bytes)?;
            } else {
                self.append_after_reads = Some((trigger_read, target_path, extra_bytes));
            }
        }
        let res = self
            .lfs
            .as_mut()
            .read_file_chunk(self.bus, path_cstr, offset, out);
        assert!(self.bus.in_dpd);
        res
    }

    async fn with_append_session<R>(
        &mut self,
        path_cstr: &[u8],
        f: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<(), NorError>) -> R,
    ) -> Result<R, NorError> {
        if self.aborted {
            return Err(NorError::Aborted);
        }
        let bus = &mut *self.bus;
        let mut lfs = self.lfs.as_mut();
        let mut flush = |bytes: &[u8]| -> Result<(), NorError> {
            let res = lfs.as_mut().append_bytes(bus, path_cstr, bytes);
            assert!(bus.in_dpd);
            res
        };
        Ok(f(&mut flush))
    }

    async fn write_new_bytes(&mut self, path_cstr: &[u8], data: &[u8]) -> Result<(), NorError> {
        let res = self.lfs.as_mut().write_new_file(self.bus, path_cstr, data);
        assert!(self.bus.in_dpd);
        res
    }

    async fn remove(&mut self, path_cstr: &[u8]) -> Result<(), NorError> {
        let res = self.lfs.as_mut().remove_path(self.bus, path_cstr);
        assert!(self.bus.in_dpd);
        res
    }

    async fn file_size(&mut self, path_cstr: &[u8]) -> Option<u32> {
        let res = self.lfs.as_mut().file_size(self.bus, path_cstr);
        assert!(self.bus.in_dpd);
        res
    }

    async fn finalize_compaction(
        &mut self,
        src_cstr: &[u8],
        dst_cstr: &[u8],
        tmp_out_cstr: &[u8],
        tmp_pay_cstr: &[u8],
        _year: u16,
        _month: u8,
        _day: u8,
    ) -> Result<(), NorError> {
        if self.aborted {
            let _ = self.lfs.as_mut().remove_path(self.bus, tmp_out_cstr);
            if !tmp_pay_cstr.is_empty() {
                let _ = self.lfs.as_mut().remove_path(self.bus, tmp_pay_cstr);
            }
            return Err(NorError::Aborted);
        }
        if self.lfs.as_mut().exists(self.bus, dst_cstr) {
            let _ = self.lfs.as_mut().remove_path(self.bus, tmp_out_cstr);
            if !tmp_pay_cstr.is_empty() {
                let _ = self.lfs.as_mut().remove_path(self.bus, tmp_pay_cstr);
            }
            return Err(NorError::AlreadyExists);
        }
        self.lfs
            .as_mut()
            .rename_path(self.bus, tmp_out_cstr, dst_cstr)?;
        if !tmp_pay_cstr.is_empty() {
            let _ = self.lfs.as_mut().remove_path(self.bus, tmp_pay_cstr);
        }
        match self.lfs.as_mut().remove_path(self.bus, src_cstr) {
            Ok(()) | Err(NorError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn finalize_snapshot(
        &mut self,
        tmp_out_cstr: &[u8],
        dst_tmp_cstr: &[u8],
        tmp_pay_cstr: &[u8],
    ) -> Result<(), NorError> {
        if self.aborted {
            let _ = self.lfs.as_mut().remove_path(self.bus, tmp_out_cstr);
            if !tmp_pay_cstr.is_empty() {
                let _ = self.lfs.as_mut().remove_path(self.bus, tmp_pay_cstr);
            }
            return Err(NorError::Aborted);
        }
        if tmp_out_cstr != dst_tmp_cstr {
            let _ = self.lfs.as_mut().remove_path(self.bus, dst_tmp_cstr);
            self.lfs
                .as_mut()
                .rename_path(self.bus, tmp_out_cstr, dst_tmp_cstr)?;
        }
        if !tmp_pay_cstr.is_empty() {
            let _ = self.lfs.as_mut().remove_path(self.bus, tmp_pay_cstr);
        }
        Ok(())
    }

    async fn remove_empty_source(
        &mut self,
        src_cstr: &[u8],
        _year: u16,
        _month: u8,
        _day: u8,
    ) -> Result<(), NorError> {
        self.lfs.as_mut().remove_path(self.bus, src_cstr)
    }

    async fn yield_now(&mut self) {
        HostYieldOnce(false).await;
    }
}

#[test]
fn test_littlefs_unlimited_files_findmy_dpd_and_low_batt_lock() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();
    assert!(bus.in_dpd);

    // 1. Over 150 daily track files (>128 limit of old custom NOR store)
    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 1).unwrap();
    for idx in 1u16..=155 {
        let m = (((idx - 1) / 28) + 1) as u8;
        let d = (((idx - 1) % 28) + 1) as u8;
        lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, m).unwrap();
        let mut cpath = [0u8; 32];
        let clen = format_track_cpath(2026, m, d, b"gpsl0", &mut cpath);
        lfs_box
            .as_mut()
            .write_new_file(&mut bus, &cpath[..clen + 1], b"GPSL0\0\0\0test")
            .unwrap();
    }

    // Remount fresh workspace -> verify persistence & directory listing
    let mut lfs_reloaded = Box::pin(LfsWorkspace::new_zeroed());
    lfs_reloaded.as_mut().mount_or_format(&mut bus).unwrap();
    assert!(
        lfs_reloaded
            .as_mut()
            .exists(&mut bus, b"/2026/06/20260615.gpsl0\0")
    );

    // Atomic `_`-prefixed internal file persistence (`/_epo.bin`) + hidden from root listing
    let mut epo_blob = [0xA5u8; 68];
    epo_blob[0] = 0x12;
    epo_blob[67] = 0x99;
    lfs_reloaded
        .as_mut()
        .write_file_atomic(&mut bus, b"/_epo.bin\0", b"/_epo.tmp\0", &epo_blob)
        .unwrap();
    let mut rk = [0u8; 68];
    assert_eq!(
        lfs_reloaded
            .as_mut()
            .read_file_chunk(&mut bus, b"/_epo.bin\0", 0, &mut rk)
            .unwrap(),
        68
    );
    assert_eq!(rk, epo_blob);
    let root0 = lfs_reloaded
        .as_mut()
        .list_dir_at(&mut bus, b"/\0", 0)
        .unwrap()
        .unwrap();
    assert_eq!(&root0.1[..root0.2], b"2026");
    assert_eq!(
        lfs_reloaded
            .as_mut()
            .list_dir_at(&mut bus, b"/\0", 1)
            .unwrap(),
        None
    );

    // Low-battery write lock rejects writes/erases while reads still succeed!
    bus.write_locked = true;
    assert_eq!(
        lfs_reloaded
            .as_mut()
            .append_bytes(&mut bus, b"/2026/01/20260101.gpsl0\0", b"x"),
        Err(NorError::LowBatteryWriteLocked)
    );
    let mut rbuf = [0u8; 8];
    assert_eq!(
        lfs_reloaded
            .as_mut()
            .read_file_chunk(&mut bus, b"/2026/01/20260101.gpsl0\0", 0, &mut rbuf)
            .unwrap(),
        8
    );
    assert_eq!(&rbuf, b"GPSL0\0\0\0");
    bus.write_locked = false;

    // Verify close_file_a() error recovery does NOT leave file_a leaked in lfs.mlist
    bus.fail_next_prog = true;
    let err = lfs_reloaded
        .as_mut()
        .append_bytes(&mut bus, b"/2026/01/20260102.gpsl0\0", b"fail")
        .unwrap_err();
    assert_eq!(err, NorError::BusError);
    assert_eq!(
        lfs_reloaded
            .as_mut()
            .read_file_chunk(&mut bus, b"/2026/01/20260101.gpsl0\0", 0, &mut rbuf)
            .unwrap(),
        8
    );
    lfs_reloaded
        .as_mut()
        .write_new_file(&mut bus, b"/2026/01/20260103.gpsl0\0", b"recovered")
        .unwrap();
    assert_eq!(bus.dpd_transitions, bus.wake_transitions);

    // Verify mount_or_format refuses auto-format on non-blank corrupted metadata (preserves data)
    bus.mem[0] = 0xAA;
    bus.mem[1] = 0x55;
    bus.mem[FLASH_SECTOR_SIZE as usize] = 0xAA;
    let mut corrupt_ws = Box::pin(LfsWorkspace::new_zeroed());
    let mount_err = corrupt_ws.as_mut().mount_or_format(&mut bus).unwrap_err();
    assert!(matches!(mount_err, NorError::FsCorrupt(_)));
    assert_eq!(bus.mem[0], 0xAA);
}

#[test]
fn test_rollover_gpz_to_gpsl0_v3_compaction_and_yields() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    // Write yesterday's 2026-11-28 GPZ (600 points -> spans multi-page read/write & triggers yields)
    let mut enc = GpsDataEncoder::new(FULL_BLOCK_INTERVAL);
    let mut raw_t = Vec::new();
    let mut raw_lat = Vec::new();
    let mut raw_lon = Vec::new();
    let mut raw_alt = Vec::new();
    let mut gpz_bytes = Vec::new();

    for i in 0..600u32 {
        let t = 1_795_824_000u32 + i; // 1Hz track
        let lat = 31.23040 + (i as f64) * 0.00005;
        let lon = 121.47370 - (i as f64) * 0.00003;
        let alt = 15.0 + ((i % 20) as f32) * 0.3;
        let pt = GpxPointInternal::from_raw(t, lat, lon, alt);
        raw_t.push(pt.timestamp as i32);
        raw_lat.push(pt.latitude_scaled_1e5 * 100);
        raw_lon.push(pt.longitude_scaled_1e5 * 100);
        raw_alt.push(pt.altitude_m_scaled_1e1);
        let n = enc.encode(pt);
        gpz_bytes.extend_from_slice(&enc.buffer()[..n]);
    }

    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 11).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, b"/2026/11/20261128.gpz\0", &gpz_bytes)
        .unwrap();
    // Write today's 2026-11-29 GPZ -> MUST NOT be compacted when today == (2026, 11, 29)!
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, b"/2026/11/20261129.gpz\0", &gpz_bytes[..64])
        .unwrap();

    // Find oldest pending GPZ strictly before 2026-11-29 (and ascending skip semantics via after_ymd)
    let target = lfs_box
        .as_mut()
        .find_oldest_pending_gpz(&mut bus, (2026, 11, 29), None, None)
        .unwrap();
    assert_eq!(target, (2026, 11, 28));
    assert_eq!(
        lfs_box.as_mut().find_oldest_pending_gpz(
            &mut bus,
            (2026, 11, 29),
            None,
            Some((2026, 11, 28))
        ),
        None
    );

    // Compact with static `.bss`-compatible StreamingEncoderV3 and 4 KiB read/staging buffers
    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 4096];
    let stats = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: None,
            abort_after_reads: None,
            append_after_reads: None,
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_file(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            2026,
            11,
            28,
        ))
        .unwrap()
    };

    assert_eq!(stats.n_points, 600);
    assert!(
        stats.yields >= 20,
        "expected >=20 yields, got {}",
        stats.yields
    );
    assert!(
        stats.gpsl0_bytes < stats.gpz_bytes,
        "GPSL0 ({}) should be smaller than GPZ ({})",
        stats.gpsl0_bytes,
        stats.gpz_bytes
    );

    // Original yesterday .gpz deleted, temp files deleted, today's .gpz untouched!
    assert!(
        !lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261128.gpz\0")
    );
    assert!(!lfs_box.as_mut().exists(&mut bus, b"/_comp.pay\0"));
    assert!(!lfs_box.as_mut().exists(&mut bus, b"/_comp.out\0"));
    assert!(
        lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261129.gpz\0")
    );

    // Read compacted .gpsl0 back from LittleFS and verify bit-exact `gpsl0_core::decode`!
    let sz = lfs_box
        .as_mut()
        .file_size(&mut bus, b"/2026/11/20261128.gpsl0\0")
        .unwrap() as usize;
    assert_eq!(sz as u32, stats.gpsl0_bytes);
    let mut gpsl0_blob = vec![0u8; sz];
    let nread = lfs_box
        .as_mut()
        .read_file_chunk(&mut bus, b"/2026/11/20261128.gpsl0\0", 0, &mut gpsl0_blob)
        .unwrap();
    assert_eq!(nread, sz);

    let decoded = gpsl0_core::decode(&gpsl0_blob).unwrap();
    assert_eq!(decoded.meta.version, 2);
    assert_eq!(decoded.meta.model_id, MODEL_ID_V3);
    assert_eq!(decoded.meta.coord_quantum, 100);
    assert_eq!(decoded.meta.alt_quantum, 10);
    assert_eq!(decoded.t, raw_t);
    assert_eq!(decoded.lat, raw_lat);
    assert_eq!(decoded.lon, raw_lon);
    for (a_dec, a_raw) in decoded.alt.iter().zip(raw_alt.iter()) {
        assert!((a_dec - a_raw).abs() <= 5);
    }

    // No more pending prior-day .gpz before 2026-11-29!
    assert_eq!(
        lfs_box
            .as_mut()
            .find_oldest_pending_gpz(&mut bus, (2026, 11, 29), None, None),
        None
    );

    // Test low-battery abort mid-compaction leaves source .gpz intact!
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, b"/2026/11/20261127.gpz\0", &gpz_bytes)
        .unwrap();
    let res = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: Some(1),
            abort_after_reads: None,
            append_after_reads: None,
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_file(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            2026,
            11,
            27,
        ))
    };
    assert_eq!(res, Err(NorError::LowBatteryWriteLocked));
    assert!(
        lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261127.gpz\0")
    );
    assert!(
        !lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261127.gpsl0\0")
    );
    assert_eq!(bus.dpd_transitions, bus.wake_transitions);
}

#[test]
fn test_compaction_preempted_aborts_and_cleans_temp_files() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    let mut enc = GpsDataEncoder::new(FULL_BLOCK_INTERVAL);
    let mut gpz_bytes = Vec::new();
    for i in 0..200u32 {
        let pt = GpxPointInternal::from_raw(
            1_795_651_200u32 + i,
            31.23 + (i as f64) * 0.00004,
            121.47 - (i as f64) * 0.00002,
            12.0,
        );
        let n = enc.encode(pt);
        gpz_bytes.extend_from_slice(&enc.buffer()[..n]);
    }

    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 11).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, b"/2026/11/20261126.gpz\0", &gpz_bytes)
        .unwrap();

    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 4096];
    let res = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: None,
            abort_after_reads: Some(1),
            append_after_reads: None,
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_file(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            2026,
            11,
            26,
        ))
    };

    assert_eq!(res, Err(NorError::Aborted));
    assert!(
        lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261126.gpz\0")
    );
    assert_eq!(
        lfs_box
            .as_mut()
            .file_size(&mut bus, b"/2026/11/20261126.gpz\0"),
        Some(gpz_bytes.len() as u32)
    );
    assert!(
        !lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261126.gpsl0\0")
    );
    assert!(!lfs_box.as_mut().exists(&mut bus, b"/_comp.pay\0"));
    assert!(!lfs_box.as_mut().exists(&mut bus, b"/_comp.out\0"));
    assert_eq!(bus.dpd_transitions, bus.wake_transitions);
}

#[test]
fn test_rollover_gpz_to_gl0_fat32_extension() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    let mut enc = GpsDataEncoder::new(FULL_BLOCK_INTERVAL);
    let mut gpz_bytes = Vec::new();
    for i in 0..80u32 {
        let pt = GpxPointInternal::from_raw(
            1_795_564_800u32 + i,
            31.23 + (i as f64) * 0.00004,
            121.47 - (i as f64) * 0.00002,
            12.0,
        );
        let n = enc.encode(pt);
        gpz_bytes.extend_from_slice(&enc.buffer()[..n]);
    }

    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 11).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, b"/2026/11/20261125.gpz\0", &gpz_bytes)
        .unwrap();

    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 4096];
    let mut env = SimCompactEnv {
        lfs: lfs_box.as_mut(),
        bus: &mut bus,
        lock_after_reads: None,
        abort_after_reads: None,
        append_after_reads: None,
        aborted: false,
        reads_seen: 0,
    };
    let stats = pollster::block_on(compact_gpz_file_with_ext(
        &mut env,
        &mut encoder,
        &mut read_buf,
        &mut stage_buf,
        2026,
        11,
        25,
        b"gl0",
    ))
    .unwrap();
    assert_eq!(stats.n_points, 80);
    assert!(
        lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261125.gl0\0")
    );
    assert!(
        !lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261125.gpz\0")
    );
    assert!(
        !lfs_box
            .as_mut()
            .exists(&mut bus, b"/2026/11/20261125.gpsl0\0")
    );
}

#[test]
fn test_casic_parser_ack_nack_and_checksum() {
    let mut parser = CasicParser::new();

    // Valid ACK for AID-INI (0x0B, 0x01) from L76K AGNSS spec
    let ack: [u8; 14] = [
        0xBA, 0xCE, 0x04, 0x00, 0x05, 0x01, 0x0B, 0x01, 0x00, 0x00, 0x0F, 0x01, 0x05, 0x01,
    ];
    let mut completed = false;
    for &b in &ack {
        completed = parser.encode(b, 1_000);
    }
    assert!(completed);
    assert!(parser.has_new_ack());
    assert!(!parser.has_new_nack());
    assert_eq!(parser.parser_state(), CasicParserState::Idle);
    parser.clear_casic_data();

    // Valid NACK for (0x0B, 0x01)
    let nack: [u8; 14] = [
        0xBA, 0xCE, 0x04, 0x00, 0x05, 0x00, 0x0B, 0x01, 0x00, 0x00, 0x0F, 0x01, 0x05, 0x00,
    ];
    for &b in &nack {
        parser.encode(b, 1_010);
    }
    assert!(parser.has_new_nack());
    assert!(!parser.has_new_ack());
    parser.clear_casic_data();

    // Corrupt checksum must not produce a valid ACK/NACK
    let mut bad_ack = ack;
    bad_ack[10] ^= 0xFF;
    for &b in &bad_ack {
        parser.encode(b, 1_020);
    }
    assert!(!parser.is_new_casic_data());
    assert!(!parser.has_new_ack());
    assert_eq!(parser.parser_state(), CasicParserState::Idle);
}

#[test]
fn test_agnss_core_60_packets_ack_flow() {
    let mut pkts: Vec<[u8; 82]> = Vec::new();
    for i in 0..60u8 {
        let mut p = [0u8; 82];
        p[0] = 0xBA;
        p[1] = 0xCE;
        p[2] = 72;
        p[4] = 0x08;
        p[5] = 0x07;
        p[6] = i;
        pkts.push(p);
    }
    let refs: Vec<&[u8]> = pkts.iter().map(|p| &p[..]).collect();

    let mut core = AgnssCore::new();
    core.set_queue(&refs).unwrap();
    assert_eq!(core.len(), 60);
    assert!(!core.should_trigger(AGNSS_TRIGGER_DELAY_MS - 1, false));
    assert!(core.should_trigger(AGNSS_TRIGGER_DELAY_MS, false));

    let first = core.start_processing(AGNSS_TRIGGER_DELAY_MS).unwrap();
    assert_eq!(first.as_slice().len(), 82);
    assert_eq!(first.as_slice()[6], 0);
    core.mark_message_sent(AGNSS_TRIGGER_DELAY_MS);

    let mut sent = 1usize;
    while let AgnssOutcome::Send(msg) = core.ack_next() {
        assert_eq!(msg.as_slice().len(), 82);
        assert_eq!(msg.as_slice()[6], sent as u8);
        core.mark_message_sent(AGNSS_TRIGGER_DELAY_MS + sent as u64 * 20);
        sent += 1;
    }
    assert_eq!(sent, 60);
    core.clear_all();
    assert!(!core.should_trigger(AGNSS_TRIGGER_DELAY_MS + 5_000, false));
}

#[test]
fn test_agnss_core_staged_upload_streams_directly_without_staging_copy() {
    let mut core = AgnssCore::new();
    core.begin_staged_queue();
    assert!(core.is_empty());
    assert!(!core.should_trigger(AGNSS_TRIGGER_DELAY_MS, false));

    let pkt0 = [0xBAu8; 48];
    let pkt1 = [0xCEu8; 64];
    core.push_staged_message(&pkt0).unwrap();
    core.push_staged_message(&pkt1).unwrap();
    assert_eq!(core.len(), 2);
    // Still not armed until commit_staged_queue() is called on UP_FINISH.
    assert!(!core.should_trigger(AGNSS_TRIGGER_DELAY_MS, false));

    assert!(core.commit_staged_queue());
    assert!(core.should_trigger(AGNSS_TRIGGER_DELAY_MS, false));

    let first = core.start_processing(AGNSS_TRIGGER_DELAY_MS).unwrap();
    assert_eq!(first.as_slice(), &pkt0);
    match core.ack_next() {
        AgnssOutcome::Send(msg) => assert_eq!(msg.as_slice(), &pkt1),
        AgnssOutcome::Complete => panic!("expected second staged packet"),
    }
    assert!(matches!(core.ack_next(), AgnssOutcome::Complete));
}

#[test]
fn test_agnss_core_no_ack_completes_quickly_within_budget() {
    let pkt = [0xAAu8; 82];
    let refs = [&pkt[..]; 60];
    let mut core = AgnssCore::new();
    core.set_queue(&refs).unwrap();

    let mut now_ms = AGNSS_TRIGGER_DELAY_MS;
    let first = core.start_processing(now_ms).unwrap();
    assert_eq!(first.as_slice().len(), 82);
    core.mark_message_sent(now_ms);

    let mut sent = 1usize;
    loop {
        assert!(!core.message_timeout(now_ms + T_AGNSS_MESSAGE_SEND_TIMEOUT_MS - 1));
        now_ms += T_AGNSS_MESSAGE_SEND_TIMEOUT_MS;
        assert!(core.message_timeout(now_ms));
        if core.total_timeout(now_ms) {
            break;
        }
        match core.timeout_advance() {
            AgnssOutcome::Send(_) => {
                sent += 1;
                core.mark_message_sent(now_ms);
            }
            AgnssOutcome::Complete => break,
        }
    }

    assert_eq!(sent, 60);
    assert_eq!(core.current_index(), 60);
    let elapsed_ms = now_ms - AGNSS_TRIGGER_DELAY_MS;
    assert!(
        elapsed_ms <= T_AGNSS_TOTAL_TIMEOUT_MS,
        "expected no-ACK AGNSS to finish within {} ms, took {} ms",
        T_AGNSS_TOTAL_TIMEOUT_MS,
        elapsed_ms
    );
    core.clear_all();
}

#[test]
fn test_agnss_core_total_timeout_hard_cap() {
    let pkt = [0x55u8; 66];
    let refs = [&pkt[..]; 70];
    let mut core = AgnssCore::new();
    core.set_queue(&refs).unwrap();
    let start_ms = AGNSS_TRIGGER_DELAY_MS;
    let _ = core.start_processing(start_ms).unwrap();
    assert!(!core.total_timeout(start_ms + T_AGNSS_TOTAL_TIMEOUT_MS - 1));
    assert!(core.total_timeout(start_ms + T_AGNSS_TOTAL_TIMEOUT_MS));
}

// =========================================================================
// 9. LC76G(PA) Flash EPO Framing, Record Validation & $PAIR470 Verification
// =========================================================================

fn make_epo_record(svid: u8, gps_hour: u32, fill: u32) -> [u8; EPO_RECORD_BYTES] {
    let mut words = [fill; 18];
    words[0] = ((svid as u32) << 24) | (gps_hour & 0x00FF_FFFF);
    let mut xor = 0u32;
    for w in &words[..17] {
        xor ^= *w;
    }
    words[17] = xor;
    let mut rec = [0u8; EPO_RECORD_BYTES];
    for (i, w) in words.iter().enumerate() {
        rec[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    rec
}

#[test]
fn test_lc76g_epo_frame_encoding_and_vectors() {
    let mut buf = [0u8; 512];
    let start_len = encode_start_frame(EpoConstellation::Gps, &mut buf).unwrap();
    assert_eq!(
        &buf[..start_len],
        &[0x04, 0x24, 0xB0, 0x04, 0x01, 0x00, 0x47, 0xF2, 0xAA, 0x44]
    );

    let end_len = encode_end_frame(EpoConstellation::Bds, &mut buf).unwrap();
    assert_eq!(end_len, 10);
    assert_eq!(&buf[..2], &[0x04, 0x24]);
    assert_eq!(&buf[2..6], &[0xB2, 0x04, 0x01, 0x00]);
    assert_eq!(buf[6], b'C');
    assert_eq!(&buf[8..10], &[0xAA, 0x44]);

    let rec1 = make_epo_record(1, 411_264, 0x1234_5678);
    let d1_len = encode_data_frame(&rec1, &mut buf).unwrap();
    assert_eq!(d1_len, 81);
    assert_eq!(&buf[..6], &[0x04, 0x24, 0xB1, 0x04, 0x48, 0x00]);
    assert_eq!(&buf[d1_len - 2..d1_len], &[0xAA, 0x44]);

    let mut six_recs = [0u8; 6 * EPO_RECORD_BYTES];
    for i in 0..6 {
        let r = make_epo_record((i + 1) as u8, 411_264, i as u32);
        six_recs[i * EPO_RECORD_BYTES..(i + 1) * EPO_RECORD_BYTES].copy_from_slice(&r);
    }
    let d6_len = encode_data_frame(&six_recs, &mut buf).unwrap();
    assert_eq!(d6_len, 441);

    let mut seven_recs = [0u8; 7 * EPO_RECORD_BYTES];
    seven_recs[..6 * EPO_RECORD_BYTES].copy_from_slice(&six_recs);
    assert!(encode_data_frame(&seven_recs, &mut buf).is_none());
}

#[test]
fn test_lc76g_epo_record_validation_and_svid_mapping() {
    let gps = make_epo_record(12, 411_264, 0xA5A5_5A5A);
    let p_gps = validate_epo_record(&gps).unwrap();
    assert_eq!(p_gps.svid, 12);
    assert_eq!(p_gps.gps_hour, 411_264);
    assert_eq!(p_gps.constellation, Some(EpoConstellation::Gps));

    assert_eq!(
        validate_epo_record(&make_epo_record(86, 411_264, 1))
            .unwrap()
            .constellation,
        Some(EpoConstellation::Glonass)
    );
    assert_eq!(
        validate_epo_record(&make_epo_record(120, 411_264, 2))
            .unwrap()
            .constellation,
        Some(EpoConstellation::Galileo)
    );
    assert_eq!(
        validate_epo_record(&make_epo_record(215, 411_264, 3))
            .unwrap()
            .constellation,
        Some(EpoConstellation::Bds)
    );
    assert_eq!(
        validate_epo_record(&make_epo_record(0, 411_264, 0))
            .unwrap()
            .constellation,
        None
    );
    assert_eq!(
        validate_epo_record(&make_epo_record(254, 1, 0))
            .unwrap()
            .constellation,
        None
    );
    assert_eq!(
        validate_epo_record(&make_epo_record(255, 1, 0))
            .unwrap()
            .constellation,
        None
    );

    let mut corrupted = gps;
    corrupted[10] ^= 0x01;
    assert_eq!(
        validate_epo_record(&corrupted),
        Err(EpoRecordError::ChecksumMismatch)
    );
    assert_eq!(
        validate_epo_record(&gps[..71]),
        Err(EpoRecordError::InvalidLength)
    );
    assert_eq!(
        validate_epo_record(&make_epo_record(50, 411_264, 0)),
        Err(EpoRecordError::UnknownSvid(50))
    );
}

// =========================================================================
// 10. TECH-116: On-Demand GPZ -> GPSL0 v3 Snapshot Compaction & Degradation
// =========================================================================

type GpzTrackData = (Vec<u8>, Vec<i32>, Vec<i32>, Vec<i32>, Vec<i32>);

fn generate_gpz_track(start_ts: u32, count: u32) -> GpzTrackData {
    let mut enc = GpsDataEncoder::new(FULL_BLOCK_INTERVAL);
    let mut gpz = Vec::new();
    let mut t = Vec::with_capacity(count as usize);
    let mut lat = Vec::with_capacity(count as usize);
    let mut lon = Vec::with_capacity(count as usize);
    let mut alt = Vec::with_capacity(count as usize);
    for i in 0..count {
        let ts = start_ts + i;
        let la = 31.23040 + (i as f64) * 0.00004;
        let lo = 121.47370 - (i as f64) * 0.00003;
        let al = 18.0 + ((i % 25) as f32) * 0.2;
        let pt = GpxPointInternal::from_raw(ts, la, lo, al);
        t.push(pt.timestamp as i32);
        lat.push(pt.latitude_scaled_1e5 * 100);
        lon.push(pt.longitude_scaled_1e5 * 100);
        alt.push(pt.altitude_m_scaled_1e1);
        let n = enc.encode(pt);
        gpz.extend_from_slice(&enc.buffer()[..n]);
    }
    (gpz, t, lat, lon, alt)
}

fn reference_gpsl0_v3(t: &[i32], lat: &[i32], lon: &[i32], alt: &[i32]) -> Vec<u8> {
    let mut scanner = QuantumScanner::new();
    for i in 0..t.len() {
        scanner.push_point(t[i], lat[i], lon[i], alt[i]);
    }
    let opts = StreamV3Options::from_scan(&scanner);
    encode_v3_streaming_to_vec(t, lat, lon, alt, &opts).unwrap()
}

#[test]
fn test_on_demand_snapshot_compaction_byte_exact_vs_gpsl0_core() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    let (gpz_bytes, t, lat, lon, alt) = generate_gpz_track(1_796_515_200, 2_400);
    assert!(gpz_bytes.len() >= 2048);

    let src_path = b"/2026/12/20261206.gpz\0";
    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 12).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, src_path, &gpz_bytes)
        .unwrap();

    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 4096];
    let stats = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: None,
            abort_after_reads: None,
            append_after_reads: None,
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_snapshot_to_tmp(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            src_path,
            COMP_DL_TMP,
            gpz_bytes.len() as u32,
            2026,
            12,
            6,
        ))
        .unwrap()
    };

    assert_eq!(stats.n_points, 2_400);
    assert_eq!(stats.gpz_bytes, gpz_bytes.len() as u32);
    assert!(stats.gpsl0_bytes < stats.gpz_bytes);

    // Original .gpz MUST remain intact; staging temps MUST be cleaned up.
    assert_eq!(
        lfs_box.as_mut().file_size(&mut bus, src_path),
        Some(gpz_bytes.len() as u32)
    );
    assert!(!lfs_box.as_mut().exists(&mut bus, b"/_comp.pay\0"));
    assert!(!lfs_box.as_mut().exists(&mut bus, b"/_comp.out\0"));
    assert!(lfs_box.as_mut().exists(&mut bus, COMP_DL_TMP));

    // /_dl.gl0 MUST be hidden from LIST_DIR on root.
    let root0 = lfs_box
        .as_mut()
        .list_dir_at(&mut bus, b"/\0", 0)
        .unwrap()
        .unwrap();
    assert_eq!(&root0.1[..root0.2], b"2026");
    assert_eq!(
        lfs_box.as_mut().list_dir_at(&mut bus, b"/\0", 1).unwrap(),
        None
    );

    // Byte-for-byte identical to host gpsl0_core::encode_v3_streaming_to_vec!
    let mut dl_blob = vec![0u8; stats.gpsl0_bytes as usize];
    let nread = lfs_box
        .as_mut()
        .read_file_chunk(&mut bus, COMP_DL_TMP, 0, &mut dl_blob)
        .unwrap();
    assert_eq!(nread, stats.gpsl0_bytes as usize);
    let expected_blob = reference_gpsl0_v3(&t, &lat, &lon, &alt);
    assert_eq!(dl_blob, expected_blob);

    // Remount cleans up orphaned /_dl.gl0 without touching /2026/12/20261206.gpz.
    let mut lfs_reboot = Box::pin(LfsWorkspace::new_zeroed());
    lfs_reboot.as_mut().mount_or_format(&mut bus).unwrap();
    assert!(!lfs_reboot.as_mut().exists(&mut bus, COMP_DL_TMP));
    assert_eq!(
        lfs_reboot.as_mut().file_size(&mut bus, src_path),
        Some(gpz_bytes.len() as u32)
    );
}

#[test]
fn test_lc76g_epo_run_framer_multi_constellation() {
    let stream = [
        make_epo_record(1, 411_264, 1),
        make_epo_record(2, 411_264, 2),
        make_epo_record(65, 411_264, 3),
        make_epo_record(254, 1, 4), // GAL iono -> drop
        make_epo_record(102, 411_264, 5),
        make_epo_record(103, 411_264, 6),
        make_epo_record(104, 411_264, 7),
        make_epo_record(255, 1, 8),     // BDS iono -> drop
        make_epo_record(0, 411_264, 9), // BDS unassigned slot -> drop
        make_epo_record(201, 411_264, 10),
    ];

    let mut framer1 = EpoRunFramer::new(1);
    let mut frames1: Vec<Vec<u8>> = Vec::new();
    for rec in &stream {
        framer1
            .push_record(rec, &mut |f| frames1.push(f.to_vec()))
            .unwrap();
    }
    framer1.finish(&mut |f| frames1.push(f.to_vec()));

    assert_eq!(framer1.records_sent, 7);
    assert_eq!(framer1.records_dropped, 3);
    assert_eq!(framer1.sets_per_sys, [1, 1, 1, 1]);
    // 4 runs * (start + end) + 7 single-record data frames = 15 frames
    assert_eq!(frames1.len(), 15);
    assert_eq!(u16::from_le_bytes([frames1[0][2], frames1[0][3]]), 1200);
    assert_eq!(frames1[0][6], b'G');
    assert_eq!(u16::from_le_bytes([frames1[3][2], frames1[3][3]]), 1202);
    assert_eq!(frames1[3][6], b'G');
    assert_eq!(u16::from_le_bytes([frames1[4][2], frames1[4][3]]), 1200);
    assert_eq!(frames1[4][6], b'R');

    let mut framer6 = EpoRunFramer::new(6);
    let mut frames6: Vec<Vec<u8>> = Vec::new();
    for rec in &stream {
        framer6
            .push_record(rec, &mut |f| frames6.push(f.to_vec()))
            .unwrap();
    }
    framer6.finish(&mut |f| frames6.push(f.to_vec()));

    assert_eq!(framer6.records_sent, 7);
    assert_eq!(framer6.records_dropped, 3);
    // G(start, 2-rec data, end) + R(start, 1-rec data, end) + E(start, 3-rec data, end) + C(start, 1-rec data, end) = 12 frames
    assert_eq!(frames6.len(), 12);
    assert_eq!(u16::from_le_bytes([frames6[1][4], frames6[1][5]]), 144);
    assert_eq!(u16::from_le_bytes([frames6[7][4], frames6[7][5]]), 216);

    // Multi-hour records within the same constellation MUST stay inside one 1200..1202 session
    let multi_hr_gps = [
        make_epo_record(1, 411_264, 1),
        make_epo_record(2, 411_264, 2),
        make_epo_record(1, 411_270, 3),
        make_epo_record(2, 411_270, 4),
    ];
    let mut framer_mh = EpoRunFramer::new(1);
    let mut frames_mh: Vec<Vec<u8>> = Vec::new();
    for rec in &multi_hr_gps {
        framer_mh
            .push_record(rec, &mut |f| frames_mh.push(f.to_vec()))
            .unwrap();
    }
    framer_mh.finish(&mut |f| frames_mh.push(f.to_vec()));
    assert_eq!(framer_mh.sets_per_sys, [2, 0, 0, 0]);
    assert_eq!(frames_mh.len(), 6); // 1x1200 + 4x1201 + 1x1202
    assert_eq!(u16::from_le_bytes([frames_mh[0][2], frames_mh[0][3]]), 1200);
    assert_eq!(u16::from_le_bytes([frames_mh[5][2], frames_mh[5][3]]), 1202);
}

#[test]
fn test_lc76g_binary_ack_parser_spec_vectors_and_nmea_noise() {
    // Exact ACK vectors from Quectel LC76G AGNSS Application Note V1.0 §6.1 (p.39-40)
    let ack_1200: [u8; 13] = [
        0x04, 0x24, 0xE8, 0x03, 0x04, 0x00, 0xB0, 0x04, 0x00, 0x00, 0x5B, 0xAA, 0x44,
    ];
    let ack_1201: [u8; 13] = [
        0x04, 0x24, 0xE8, 0x03, 0x04, 0x00, 0xB1, 0x04, 0x00, 0x00, 0x5A, 0xAA, 0x44,
    ];
    let ack_1202: [u8; 13] = [
        0x04, 0x24, 0xE8, 0x03, 0x04, 0x00, 0xB2, 0x04, 0x00, 0x00, 0x59, 0xAA, 0x44,
    ];
    let mut bad_cs = ack_1201;
    bad_cs[10] ^= 0xFF;

    let mut wire = Vec::new();
    wire.extend_from_slice(b"$GNGGA,000001.00,,,,,0,00,99.99,,,,,,*56\r\n");
    wire.push(0x04); // stray preamble byte before real frame
    wire.extend_from_slice(&ack_1200);
    wire.extend_from_slice(&bad_cs); // corrupted frame must be skipped
    wire.extend_from_slice(b"$GNRMC,000001.00,V,,,,,,,060180,,,N*6A\r\n");
    wire.extend_from_slice(&ack_1201);
    wire.extend_from_slice(&ack_1202);

    let mut parser = BinaryAckParser::new();
    let mut got = Vec::new();
    for b in wire {
        if let Some(ack) = parser.push_byte(b) {
            got.push(ack);
        }
    }
    assert_eq!(
        got,
        vec![
            BinaryAck {
                cmd_id: 1200,
                result: 0
            },
            BinaryAck {
                cmd_id: 1201,
                result: 0
            },
            BinaryAck {
                cmd_id: 1202,
                result: 0
            },
        ]
    );
}

#[test]
fn test_lc76g_sv_bitmask_header_matches_quectel_figures_4_and_5() {
    // Quectel LC76G AGNSS Application Note V1.0 §2.2.2 Figure 4 (Galileo)
    let gal_prns: &[u8] = &[
        1, 2, 3, 4, 5, 7, 8, 9, 11, 12, 13, 15, 19, 21, 24, 25, 26, 27, 30, 31, 33, 36,
    ];
    let mut gal_mask = 0u64;
    for &prn in gal_prns {
        let bit = svid_to_bitmask_prn(EpoConstellation::Galileo, 100 + prn).unwrap();
        assert_eq!(bit, prn);
        gal_mask |= 1u64 << (bit - 1);
    }
    let gal_hdr = build_sv_bitmask_header(EpoConstellation::Galileo, gal_mask).unwrap();
    assert_eq!(gal_hdr[3], 0xFE);
    assert_eq!(&gal_hdr[4..8], &[0xDF, 0x5D, 0x94, 0x67]);
    assert_eq!(&gal_hdr[16..20], &[0x09, 0x00, 0x00, 0x00]);
    assert_eq!(validate_epo_record(&gal_hdr).unwrap().svid, 0xFE);

    // Quectel LC76G AGNSS Application Note V1.0 §2.2.2 Figure 5 (BDS)
    let mut bds_mask = 0u64;
    for prn in (1u8..=14).chain(19..=30).chain(32..=46) {
        let bit = svid_to_bitmask_prn(EpoConstellation::Bds, 200 + prn).unwrap();
        assert_eq!(bit, prn);
        bds_mask |= 1u64 << (bit - 1);
    }
    let bds_hdr = build_sv_bitmask_header(EpoConstellation::Bds, bds_mask).unwrap();
    assert_eq!(bds_hdr[3], 0xFF);
    assert_eq!(&bds_hdr[4..8], &[0xFF, 0x3F, 0xFC, 0xBF]);
    assert_eq!(&bds_hdr[16..20], &[0xFF, 0x3F, 0x00, 0x00]);
    assert_eq!(validate_epo_record(&bds_hdr).unwrap().svid, 0xFF);
    assert_eq!(svid_to_bitmask_prn(EpoConstellation::Bds, 190), Some(55));
    assert_eq!(svid_to_bitmask_prn(EpoConstellation::Bds, 198), Some(63));
}

#[test]
fn test_lc76g_flash_epo_sector_budget_planner() {
    // 3-day full 4-constellation fits easily without trimming
    assert_eq!(
        plan_flash_epo_set_caps([12, 12, 12, 12], [32, 24, 23, 35]),
        [12, 12, 12, 12]
    );
    // 14-day GPS+GLONASS-only fits full 56/56 sets (32 + 24 = 56 <= 58 sectors)
    assert_eq!(
        plan_flash_epo_set_caps([60, 60, 0, 0], [32, 24, 0, 0]),
        [56, 56, 0, 0]
    );
    // 14-day full 4-constellation trims GPS+GLO evenly so total sectors stay <= 58 (232 KiB)
    let caps = plan_flash_epo_set_caps([60, 60, 28, 12], [32, 24, 23, 35]);
    assert_eq!(caps[2], 28);
    assert_eq!(caps[3], 12);
    assert!(caps[0].abs_diff(caps[1]) <= 1);
    assert!(caps[0] >= 36 && caps[1] >= 36);
    let total = flash_epo_sectors_for(caps[0], 32, false)
        + flash_epo_sectors_for(caps[1], 24, false)
        + flash_epo_sectors_for(caps[2], 23, true)
        + flash_epo_sectors_for(caps[3], 35, true);
    assert!(total <= FLASH_EPO_MAX_TOTAL_SECTORS);
}

#[test]
fn test_lc76g_pair_commands_and_pair470_verification() {
    let mut cmd = [0u8; 96];

    let n470 = format_pair470_query(EpoConstellation::Galileo, &mut cmd).unwrap();
    assert!(verify_nmea_sentence(&cmd[..n470]));
    assert!(
        std::str::from_utf8(&cmd[..n470])
            .unwrap()
            .starts_with("$PAIR470,2*")
    );

    let n472 = format_pair472_erase(&mut cmd).unwrap();
    assert_eq!(&cmd[..n472], b"$PAIR472*3B\r\n");

    let n590 = format_pair590_utc(1_796_558_400, &mut cmd).unwrap();
    assert!(verify_nmea_sentence(&cmd[..n590]));
    assert!(
        std::str::from_utf8(&cmd[..n590])
            .unwrap()
            .starts_with("$PAIR590,2026,12,06,12,00,00*")
    );

    let n600 = format_pair600_pos(312_304_000, 1_214_737_000, 175, 50, &mut cmd).unwrap();
    assert!(verify_nmea_sentence(&cmd[..n600]));
    assert!(
        std::str::from_utf8(&cmd[..n600])
            .unwrap()
            .starts_with("$PAIR600,31.230400,121.473700,17.5,50.0,50.0,0.0,100.0*")
    );

    let n864 = format_pair864_baud(921_600, &mut cmd).unwrap();
    assert!(verify_nmea_sentence(&cmd[..n864]));
    assert!(
        std::str::from_utf8(&cmd[..n864])
            .unwrap()
            .starts_with("$PAIR864,0,0,921600*")
    );

    let n511 = format_pair511_save_nav(&mut cmd).unwrap();
    assert_eq!(&cmd[..n511], b"$PAIR511*3F\r\n");
    let n513 = format_pair513_save_cfg(&mut cmd).unwrap();
    assert_eq!(&cmd[..n513], b"$PAIR513*3D\r\n");
    let n003 = format_pair003_power_off(&mut cmd).unwrap();
    assert_eq!(&cmd[..n003], b"$PAIR003*39\r\n");
    let n002 = format_pair002_power_on(&mut cmd).unwrap();
    assert_eq!(&cmd[..n002], b"$PAIR002*38\r\n");

    let n_rsp = format_nmea_command(b"PAIR470,0,56,2448,0,2450,0,2448,0,2450,0", &mut cmd).unwrap();
    let parsed = parse_pair470(&cmd[..n_rsp]).unwrap();
    assert_eq!(parsed.system_id, 0);
    assert_eq!(parsed.set_count, 56);
    assert_eq!(parsed.fwn, 2448);
    assert_eq!(parsed.lwn, 2450);

    // $PAIR470 GPS week/TOW -> Unix UTC validity window
    let (start_utc, expires_utc) = pair470_validity_utc(&parsed).unwrap();
    assert_eq!(start_utc, 315_964_800 + 2448 * 604_800 - 18);
    assert_eq!(expires_utc, 315_964_800 + 2450 * 604_800 + 6 * 3600 - 18);

    // Aggregate prefers GPS validity when present (even if BDS has shorter 3d cap),
    // and falls back to max expiry across constellations when GPS is absent.
    let bds_short = Pair470Status {
        system_id: 3,
        set_count: 12,
        fwn: 2448,
        ftow: 0,
        lwn: 2448,
        ltow: 3 * 86_400,
        fcwn: 2448,
        fctow: 0,
        lcwn: 2448,
        lctow: 3 * 86_400,
    };
    let (agg_s, agg_e) = aggregate_pair470_validity(&[Some(parsed), None, None, Some(bds_short)]);
    assert_eq!((agg_s, agg_e), (start_utc, expires_utc));

    let (bds_only_s, bds_only_e) = aggregate_pair470_validity(&[None, None, None, Some(bds_short)]);
    assert_eq!(bds_only_s, 315_964_800 + 2448 * 604_800 - 18);
    assert_eq!(
        bds_only_e,
        315_964_800 + 2448 * 604_800 + 3 * 86_400 + 6 * 3600 - 18
    );

    assert_eq!(
        aggregate_pair470_validity(&[None, None, None, None]),
        (0, 0)
    );

    // 14d bundle sends 60 sets of GPS+GLO, module keeps 56 sets max; tolerates 1 leading set drop
    assert!(verify_pair470_against_sent(
        &[60, 60, 28, 12],
        &[56, 56, 28, 12]
    ));
    assert!(verify_pair470_against_sent(
        &[12, 12, 12, 12],
        &[11, 12, 11, 12]
    ));
    assert!(!verify_pair470_against_sent(
        &[12, 12, 12, 12],
        &[12, 0, 12, 12]
    ));
    assert!(!verify_pair470_against_sent(&[0, 0, 0, 0], &[0, 0, 0, 0]));
}

fn decode_epoc_chunks(
    stream: &[u8],
    expected_raw: u32,
    chunk_size: usize,
) -> Result<Vec<u8>, EpocError> {
    let mut dec = EpocV1Decoder::new();
    dec.reset(expected_raw);
    let mut out = Vec::new();
    for chunk in stream.chunks(chunk_size.max(1)) {
        let mut pos = 0usize;
        while pos < chunk.len() {
            let (consumed, _ready) = dec.feed_until_block(&chunk[pos..])?;
            pos += consumed;
            let mut rec = [0u8; EPO_RECORD_BYTES];
            while dec.next_record(&mut rec)? {
                out.extend_from_slice(&rec);
            }
        }
    }
    let finished = dec.finish()?;
    assert_eq!(finished as usize, out.len());
    Ok(out)
}

#[test]
fn test_lc76g_epo_codec_ts_golden_vector_cross_compat() {
    // Generated verbatim by frontend/src/modules/agnss/EpoCodec.ts compressEpoToEpocV1()
    const EPOC_TS_GOLDEN: [u8; 238] = [
        0x45, 0x50, 0x43, 0x31, 0x01, 0x00, 0x40, 0x00, 0x70, 0x08, 0x00, 0x00, 0x00, 0x01, 0xb1,
        0x04, 0x51, 0x00, 0xa3, 0x06, 0x80, 0x46, 0x06, 0x00, 0x03, 0x01, 0x02, 0x0c, 0x86, 0x08,
        0x00, 0x13, 0x8c, 0x08, 0x00, 0x13, 0x92, 0x08, 0x00, 0x13, 0x98, 0x08, 0x00, 0x13, 0x9e,
        0x08, 0x00, 0xfa, 0x07, 0x64, 0xc8, 0xb0, 0x01, 0x01, 0x01, 0x03, 0x03, 0x03, 0x01, 0x01,
        0x01, 0x0f, 0x07, 0x07, 0x01, 0x01, 0x01, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x3b, 0x20,
        0x20, 0x20, 0x12, 0x00, 0x3b, 0x10, 0x10, 0x10, 0x12, 0x00, 0x0f, 0x48, 0x00, 0xff, 0xff,
        0xff, 0xff, 0x24, 0x50, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x0f, 0x01, 0x27, 0x00,
        0x92, 0x02, 0x80, 0x46, 0x06, 0x00, 0x02, 0x41, 0x42, 0x86, 0x07, 0x00, 0xff, 0x01, 0x8a,
        0x94, 0x01, 0x01, 0x02, 0x02, 0x00, 0x00, 0x30, 0x30, 0x00, 0x00, 0x20, 0x20, 0x00, 0x00,
        0x10, 0x00, 0xd8, 0x50, 0x00, 0x20, 0x20, 0x00, 0x00, 0x02, 0x01, 0x0f, 0x01, 0x27, 0x00,
        0x92, 0x02, 0x80, 0x46, 0x06, 0x00, 0x02, 0x65, 0x66, 0x86, 0x07, 0x00, 0xff, 0x01, 0xf2,
        0xfc, 0x01, 0x01, 0x03, 0x03, 0x00, 0x00, 0x40, 0x40, 0x00, 0x00, 0x30, 0x30, 0x00, 0x00,
        0x10, 0x00, 0xd8, 0x50, 0x00, 0x30, 0x30, 0x00, 0x00, 0x03, 0x01, 0x0f, 0x01, 0x27, 0x00,
        0x92, 0x02, 0x80, 0x46, 0x06, 0x00, 0x02, 0xbe, 0xc9, 0x86, 0x07, 0x00, 0xff, 0x01, 0x6c,
        0xda, 0x01, 0x01, 0x07, 0x07, 0x00, 0x00, 0x50, 0x50, 0x00, 0x00, 0x40, 0x40, 0x00, 0x00,
        0x10, 0x00, 0xd8, 0x50, 0x00, 0x40, 0x40, 0x00, 0x00, 0xf5, 0xec, 0xa5, 0x00,
    ];

    let mut expected = Vec::with_capacity(30 * EPO_RECORD_BYTES);
    for k in 0..6u32 {
        let h = 411_264 + k * 6;
        for s in [1u8, 2, 12] {
            expected.extend_from_slice(&make_epo_record(s, h, 0x1020_0000 + (s as u32) * 100 + k));
        }
    }
    for k in 0..2u32 {
        let h = 411_264 + k * 6;
        for s in [65u8, 66] {
            expected.extend_from_slice(&make_epo_record(s, h, 0x2030_0000 + (s as u32) * 10 + k));
        }
    }
    for k in 0..2u32 {
        let h = 411_264 + k * 6;
        for s in [101u8, 102] {
            expected.extend_from_slice(&make_epo_record(s, h, 0x3040_0000 + (s as u32) * 10 + k));
        }
    }
    for k in 0..2u32 {
        let h = 411_264 + k * 6;
        for s in [190u8, 201] {
            expected.extend_from_slice(&make_epo_record(s, h, 0x4050_0000 + (s as u32) * 10 + k));
        }
    }
    assert_eq!(expected.len(), 30 * EPO_RECORD_BYTES);

    for chunk_sz in [1usize, 7, 37, 232, EPOC_TS_GOLDEN.len()] {
        let decoded = decode_epoc_chunks(&EPOC_TS_GOLDEN, expected.len() as u32, chunk_sz)
            .expect("golden TS EPOC v1 vector must decode cleanly in Rust");
        assert_eq!(decoded, expected, "mismatch for chunk size {chunk_sz}");
    }

    // Verify decoded records stream cleanly into EpoRunFramer (exact sets_per_sys)
    let mut framer = EpoRunFramer::new(1);
    let mut emitted = 0usize;
    for rec in expected.as_chunks::<EPO_RECORD_BYTES>().0 {
        assert_eq!(framer.push_record(rec, &mut |_| emitted += 1), Ok(true));
    }
    framer.finish(&mut |_| emitted += 1);
    assert_eq!(framer.records_sent, 30);
    assert_eq!(framer.sets_per_sys, [6, 2, 2, 2]);
    assert!(emitted >= 38);
}

fn encode_raw_epoc_block_stream(blocks: &[(u8, u8, u32, u8, &[u8; 64])]) -> (Vec<u8>, Vec<u8>) {
    let expected_raw = blocks.len() * EPO_RECORD_BYTES;
    let mut stream = Vec::new();
    stream.extend_from_slice(&EPOC_MAGIC);
    stream.push(EPOC_VERSION);
    stream.push(0);
    stream.extend_from_slice(&(EPOC_MAX_BLOCK_RECORDS as u16).to_le_bytes());
    stream.extend_from_slice(&(expected_raw as u32).to_le_bytes());

    let mut raw_out = Vec::new();
    let mut crc = 0u32;
    let mut active_sys = None;
    let mut prev = [0u8; 64];
    let mut has_prev = false;

    for &(sys, flags, hour, svid, body) in blocks {
        if active_sys != Some(sys) || (flags & BLOCK_FLAG_RESET_PREV) != 0 {
            has_prev = false;
            active_sys = Some(sys);
        }
        let mut delta = [0u8; 64];
        for b in 0..64 {
            delta[b] = if has_prev { body[b] ^ prev[b] } else { body[b] };
        }
        prev = *body;
        has_prev = true;

        let mut plain = Vec::new();
        plain.push(1); // num_sets = 1
        plain.extend_from_slice(&hour.to_le_bytes());
        plain.push(1); // rec_count = 1
        plain.push(svid);
        plain.extend_from_slice(&delta);

        stream.push(sys);
        stream.push(flags); // raw uncompressed block (BLOCK_FLAG_LZ4 == 0)
        stream.extend_from_slice(&(plain.len() as u16).to_le_bytes());
        stream.extend_from_slice(&(plain.len() as u16).to_le_bytes());
        stream.extend_from_slice(&plain);

        let mut rec = [0u8; EPO_RECORD_BYTES];
        let w0 = ((svid as u32) << 24) | (hour & 0x00FF_FFFF);
        rec[0..4].copy_from_slice(&w0.to_le_bytes());
        rec[4..68].copy_from_slice(body);
        let mut xor = w0;
        for w in 0..16 {
            let off = 4 + w * 4;
            xor ^= u32::from_le_bytes([rec[off], rec[off + 1], rec[off + 2], rec[off + 3]]);
        }
        rec[68..72].copy_from_slice(&xor.to_le_bytes());
        crc = crc32_update(crc, &rec);
        raw_out.extend_from_slice(&rec);
    }

    stream.extend_from_slice(&crc.to_le_bytes());
    (stream, raw_out)
}

#[test]
fn test_lc76g_epo_codec_raw_fallback_reset_prev_and_lz4_overlap() {
    // Overlapping LZ4 block (`offset = 3 < match_len`)
    let mut lz4_src = vec![
        0x3F, 0xAA, 0xBB, 0xCC, // 3 literals + match len base 15 + 4 = 19
        0x03, 0x00, // offset = 3
        231,  // total match = 19 + 231 = 250; total decoded = 253
    ];
    let mut lz4_dst = [0u8; 253];
    assert_eq!(lz4_decompress_block(&lz4_src, &mut lz4_dst), Ok(253));
    for (idx, &b) in lz4_dst.iter().enumerate() {
        assert_eq!(b, [0xAA, 0xBB, 0xCC][idx % 3]);
    }
    // Truncated LZ4 should reject cleanly
    lz4_src.pop();
    assert_eq!(
        lz4_decompress_block(&lz4_src, &mut lz4_dst),
        Err(EpocError::Lz4Corrupt)
    );

    let b1 = [0x11u8; 64];
    let b2 = [0x22u8; 64];
    let b3 = [0x33u8; 64];
    let (stream, expected) = encode_raw_epoc_block_stream(&[
        (0, 0, 411_264, 1, &b1),
        (0, 0, 411_270, 1, &b2),
        (0, BLOCK_FLAG_RESET_PREV, 411_276, 1, &b3),
    ]);
    let decoded = decode_epoc_chunks(&stream, expected.len() as u32, 19).unwrap();
    assert_eq!(decoded, expected);
}

#[test]
fn test_lc76g_epo_codec_rejects_corrupt_and_malformed_streams() {
    let b1 = [0x5Au8; 64];
    let b2 = [0xA5u8; 64];
    let (valid, expected) =
        encode_raw_epoc_block_stream(&[(0, 0, 411_264, 1, &b1), (0, 0, 411_270, 1, &b2)]);
    let raw_len = expected.len() as u32;

    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    assert_eq!(
        decode_epoc_chunks(&bad_magic, raw_len, 64),
        Err(EpocError::BadMagic)
    );

    let mut bad_ver = valid.clone();
    bad_ver[4] = 99;
    assert_eq!(
        decode_epoc_chunks(&bad_ver, raw_len, 64),
        Err(EpocError::UnsupportedVersion)
    );

    assert_eq!(
        decode_epoc_chunks(&valid, raw_len + 72, 64),
        Err(EpocError::SizeMismatch)
    );

    let mut bad_svid = valid.clone();
    // First block plain payload starts at offset 18: [num_sets=1, hour(4), rec_count=1, svid(1)] -> svid at 24
    bad_svid[24] = 200; // BDS SVID inside GPS constellation
    assert_eq!(
        decode_epoc_chunks(&bad_svid, raw_len, 64),
        Err(EpocError::InvalidSvid)
    );

    let mut bad_crc = valid.clone();
    *bad_crc.last_mut().unwrap() ^= 0x01;
    assert_eq!(
        decode_epoc_chunks(&bad_crc, raw_len, 64),
        Err(EpocError::CrcMismatch)
    );

    let trunc = &valid[..valid.len() - 2];
    assert_eq!(
        decode_epoc_chunks(trunc, raw_len, 64),
        Err(EpocError::IncompleteStream)
    );

    let mut trailing = valid.clone();
    trailing.push(0x00);
    assert_eq!(
        decode_epoc_chunks(&trailing, raw_len, 64),
        Err(EpocError::TrailingData)
    );
}

#[test]
fn test_on_demand_snapshot_concurrent_gps_append_mid_compaction() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    // Generate 1400-point GPZ, split cleanly at point 1200 (encoded with a single encoder).
    let mut enc = GpsDataEncoder::new(FULL_BLOCK_INTERVAL);
    let mut prefix_gpz = Vec::new();
    let mut suffix_gpz = Vec::new();
    let mut prefix_t = Vec::new();
    let mut prefix_lat = Vec::new();
    let mut prefix_lon = Vec::new();
    let mut prefix_alt = Vec::new();
    for i in 0..1_400u32 {
        let pt = GpxPointInternal::from_raw(
            1_796_515_200u32 + i,
            31.23040 + (i as f64) * 0.00004,
            121.47370 - (i as f64) * 0.00003,
            15.0 + ((i % 20) as f32) * 0.25,
        );
        let n = enc.encode(pt);
        if i < 1_200 {
            prefix_gpz.extend_from_slice(&enc.buffer()[..n]);
            prefix_t.push(pt.timestamp as i32);
            prefix_lat.push(pt.latitude_scaled_1e5 * 100);
            prefix_lon.push(pt.longitude_scaled_1e5 * 100);
            prefix_alt.push(pt.altitude_m_scaled_1e1);
        } else {
            suffix_gpz.extend_from_slice(&enc.buffer()[..n]);
        }
    }

    let src_path: &'static [u8] = b"/2026/12/20261206.gpz\0";
    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 12).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, src_path, &prefix_gpz)
        .unwrap();

    let snapshot_len = prefix_gpz.len() as u32;

    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 4096];
    let stats = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: None,
            abort_after_reads: None,
            append_after_reads: Some((1, src_path, suffix_gpz.clone())),
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_snapshot_to_tmp(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            src_path,
            COMP_DL_TMP,
            snapshot_len,
            2026,
            12,
            6,
        ))
        .unwrap()
    };

    assert_eq!(stats.n_points, 1_200);
    let mut dl_blob = vec![0u8; stats.gpsl0_bytes as usize];
    assert_eq!(
        lfs_box
            .as_mut()
            .read_file_chunk(&mut bus, COMP_DL_TMP, 0, &mut dl_blob)
            .unwrap(),
        stats.gpsl0_bytes as usize
    );
    assert_eq!(
        dl_blob,
        reference_gpsl0_v3(&prefix_t, &prefix_lat, &prefix_lon, &prefix_alt)
    );

    // Live .gpz now contains all 1400 points intact!
    let full_sz = lfs_box.as_mut().file_size(&mut bus, src_path).unwrap() as usize;
    assert_eq!(full_sz, prefix_gpz.len() + suffix_gpz.len());
    let mut full_gpz = vec![0u8; full_sz];
    lfs_box
        .as_mut()
        .read_file_chunk(&mut bus, src_path, 0, &mut full_gpz)
        .unwrap();
    let mut dec = GpzStreamDecoder::new();
    let mut decoded_count = 0usize;
    for b in full_gpz {
        if dec.push_byte(b).is_some() {
            decoded_count += 1;
        }
    }
    assert_eq!(decoded_count, 1_400);
}

#[test]
fn test_on_demand_degradation_low_battery_low_space_and_small_file() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    let free_empty = lfs_box.as_mut().free_bytes(&mut bus).unwrap();
    assert!(free_empty > FLASH_TOTAL_BYTES - 64 * 1024);

    assert_eq!(required_free_bytes_for_snapshot(40_000), 64 * 1024);
    assert_eq!(required_free_bytes_for_snapshot(400_000), 200_000);

    // Policy degradation matrix
    assert!(should_compact_on_demand(
        true,
        false,
        400_000,
        Some(free_empty)
    ));
    assert!(!should_compact_on_demand(
        false,
        false,
        400_000,
        Some(free_empty)
    ));
    assert!(!should_compact_on_demand(
        true,
        true,
        400_000,
        Some(free_empty)
    ));
    assert!(!should_compact_on_demand(
        true,
        false,
        1_500,
        Some(free_empty)
    ));
    assert!(!should_compact_on_demand(
        true,
        false,
        400_000,
        Some(199_999)
    ));

    // Mid-snapshot LowBatteryWriteLocked leaves source .gpz intact and cleans temps
    let (gpz_bytes, _, _, _, _) = generate_gpz_track(1_796_515_200, 600);
    let src_path = b"/2026/12/20261206.gpz\0";
    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 12).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, src_path, &gpz_bytes)
        .unwrap();
    let free_after_write = lfs_box.as_mut().free_bytes(&mut bus).unwrap();
    assert!(free_after_write < free_empty);

    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 4096];
    let err = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: Some(1),
            abort_after_reads: None,
            append_after_reads: None,
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_snapshot_to_tmp(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            src_path,
            COMP_DL_TMP,
            gpz_bytes.len() as u32,
            2026,
            12,
            6,
        ))
        .unwrap_err()
    };
    assert_eq!(err, NorError::LowBatteryWriteLocked);
    assert_eq!(
        lfs_box.as_mut().file_size(&mut bus, src_path),
        Some(gpz_bytes.len() as u32)
    );
    // Note: while write_locked == true, flash erases/removes are blocked; once lock clears
    // (or on remount), orphaned /_comp.pay is cleaned up without harming source .gpz.
    assert!(!lfs_box.as_mut().exists(&mut bus, b"/_comp.out\0"));
    assert!(!lfs_box.as_mut().exists(&mut bus, COMP_DL_TMP));
    assert_eq!(bus.dpd_transitions, bus.wake_transitions);

    bus.write_locked = false;
    let mut lfs_reboot = Box::pin(LfsWorkspace::new_zeroed());
    lfs_reboot.as_mut().mount_or_format(&mut bus).unwrap();
    assert!(!lfs_reboot.as_mut().exists(&mut bus, b"/_comp.pay\0"));
    assert_eq!(
        lfs_reboot.as_mut().file_size(&mut bus, src_path),
        Some(gpz_bytes.len() as u32)
    );
}

#[test]
fn test_on_demand_chunked_read_and_reconnect_resume_byte_exact() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    let (gpz_bytes, t, lat, lon, alt) = generate_gpz_track(1_796_515_200, 3_000);
    let src_path = b"/2026/12/20261206.gpz\0";
    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 12).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, src_path, &gpz_bytes)
        .unwrap();

    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 4096];
    let stats = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: None,
            abort_after_reads: None,
            append_after_reads: None,
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_snapshot_to_tmp(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            src_path,
            COMP_DL_TMP,
            gpz_bytes.len() as u32,
            2026,
            12,
            6,
        ))
        .unwrap()
    };

    // Simulate BLE READ_CHUNK (237 B max) disconnecting around ~45%, then resuming on reconnect.
    let total_sz = stats.gpsl0_bytes as usize;
    let disconnect_at = (total_sz * 45) / 100;
    let mut assembled = Vec::with_capacity(total_sz);
    let mut chunk_buf = [0u8; 237];
    while assembled.len() < disconnect_at {
        let req = chunk_buf.len().min(total_sz - assembled.len());
        let n = lfs_box
            .as_mut()
            .read_file_chunk(
                &mut bus,
                COMP_DL_TMP,
                assembled.len() as u32,
                &mut chunk_buf[..req],
            )
            .unwrap();
        assert!(n > 0);
        assembled.extend_from_slice(&chunk_buf[..n]);
    }

    // Reconnect: verify 36-byte FileHeaderV2 matches before resuming from assembled.len().
    let mut hdr_probe = [0u8; 36];
    assert_eq!(
        lfs_box
            .as_mut()
            .read_file_chunk(&mut bus, COMP_DL_TMP, 0, &mut hdr_probe)
            .unwrap(),
        36
    );
    assert_eq!(&hdr_probe[..], &assembled[..36]);

    while assembled.len() < total_sz {
        let req = chunk_buf.len().min(total_sz - assembled.len());
        let n = lfs_box
            .as_mut()
            .read_file_chunk(
                &mut bus,
                COMP_DL_TMP,
                assembled.len() as u32,
                &mut chunk_buf[..req],
            )
            .unwrap();
        assert!(n > 0);
        assembled.extend_from_slice(&chunk_buf[..n]);
    }

    assert_eq!(assembled, reference_gpsl0_v3(&t, &lat, &lon, &alt));
}

#[test]
fn test_on_demand_ram_fast_path_zero_writes_and_bit_exact() {
    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    // 1,300-point GPZ (~6.1 KB -> ~900 B GPSL0) must fit completely in the 8 KiB RAM stage buffer
    // without issuing a single flash program or sector erase.
    let mut enc = GpsDataEncoder::new(FULL_BLOCK_INTERVAL);
    let mut t = Vec::new();
    let mut lat = Vec::new();
    let mut lon = Vec::new();
    let mut alt = Vec::new();
    let mut gpz_bytes = Vec::new();
    for i in 0..1_300u32 {
        let ts = 1_796_601_600u32 + i;
        let la = 31.23040 + (i as f64) * 0.00004 + (((i * 17) % 5) as f64) * 0.00001;
        let lo = 121.47370 - (i as f64) * 0.00003 - (((i * 31) % 5) as f64) * 0.00001;
        let al = 18.0 + ((i % 25) as f32) * 0.3;
        let pt = GpxPointInternal::from_raw(ts, la, lo, al);
        t.push(pt.timestamp as i32);
        lat.push(pt.latitude_scaled_1e5 * 100);
        lon.push(pt.longitude_scaled_1e5 * 100);
        alt.push(pt.altitude_m_scaled_1e1);
        let n = enc.encode(pt);
        gpz_bytes.extend_from_slice(&enc.buffer()[..n]);
    }

    let src_path: &'static [u8] = b"/2026/12/20261216.gpz\0";
    lfs_box.as_mut().ensure_ym_dirs(&mut bus, 2026, 12).unwrap();
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, src_path, &gpz_bytes)
        .unwrap();

    // Lock flash writes to prove the RAM fast path performs zero writes/erases.
    bus.write_locked = true;
    let mut encoder = Box::new(StreamingEncoderV3::new_unconfigured());
    let mut read_buf = [0u8; 4096];
    let mut stage_buf = [0u8; 8192];
    let stats = {
        let mut env = SimCompactEnv {
            lfs: lfs_box.as_mut(),
            bus: &mut bus,
            lock_after_reads: None,
            abort_after_reads: None,
            append_after_reads: None,
            aborted: false,
            reads_seen: 0,
        };
        pollster::block_on(compact_gpz_snapshot(
            &mut env,
            &mut encoder,
            &mut read_buf,
            &mut stage_buf,
            true,
            src_path,
            COMP_DL_TMP,
            gpz_bytes.len() as u32,
            2026,
            12,
            16,
        ))
        .unwrap()
    };

    assert!(stats.in_ram, "small track should complete in RAM fast path");
    assert_eq!(stats.n_points, 1_300);
    assert!(stats.gpsl0_bytes < 2048);
    assert!(!lfs_box.as_mut().exists(&mut bus, COMP_DL_TMP));
    assert_eq!(
        &stage_buf[..stats.gpsl0_bytes as usize],
        reference_gpsl0_v3(&t, &lat, &lon, &alt).as_slice()
    );
}

#[test]
fn test_ble_mux_codec_and_fragmentation_roundtrip() {
    use firmware_sim::ble_mux::{
        BulkDownState, CH_BULK_DOWN, CH_RPC, DOWN_DATA, DOWN_FLAG_PREFER_COMPRESSED, ERR_NOT_FOUND,
        FLAG_ERR, FLAG_FIN, FLAG_MORE, FLAG_RESP, FrameHeader, MAX_GATT_PAYLOAD,
        OP_WRITE_FINDMY_KEYS, ReassembleOutcome, RpcReassembler, UP_FLAG_COMPRESSED, decode_frame,
        encode_down_data_frame, encode_err_frame, encode_frame, pack_dir_entry, parse_down_open,
        parse_telemetry_req, parse_up_data, parse_up_start,
    };

    assert_eq!(decode_frame(&[]), None);
    assert_eq!(decode_frame(&[1, 2]), None);

    let mut frame = [0u8; MAX_GATT_PAYLOAD];
    let n = encode_frame(
        FrameHeader::new(CH_RPC, FLAG_RESP, 0x03, 42),
        b"hello",
        &mut frame,
    )
    .unwrap();
    let (hdr, payload) = decode_frame(&frame[..n]).unwrap();
    assert_eq!(hdr, FrameHeader::new(CH_RPC, FLAG_RESP, 0x03, 42));
    assert_eq!(payload, b"hello");

    let n_err = encode_err_frame(CH_RPC, FLAG_RESP, 0x0A, 7, ERR_NOT_FOUND, &mut frame).unwrap();
    let (eh, ep) = decode_frame(&frame[..n_err]).unwrap();
    assert!(eh.has_flag(FLAG_ERR | FLAG_RESP));
    assert_eq!(ep, &[ERR_NOT_FOUND]);

    // Fragmented RPC reassembly (e.g. 68-byte FindMy keys over MTU=23 -> 17 B payload/frame).
    let keys: Vec<u8> = (0..68u8).collect();
    let mut reasm: RpcReassembler<256> = RpcReassembler::new();
    let mut assembled: Option<Vec<u8>> = None;
    for (idx, chunk) in keys.chunks(17).enumerate() {
        let more = (idx + 1) * 17 < keys.len();
        let flags = if more { FLAG_MORE } else { 0 };
        let out = reasm.push(
            FrameHeader::new(CH_RPC, flags, OP_WRITE_FINDMY_KEYS, 9),
            chunk,
        );
        if more {
            assert_eq!(out, ReassembleOutcome::NeedMore);
        } else if let ReassembleOutcome::Complete(len) = out {
            assembled = Some(reasm.buffer(len).to_vec());
        }
    }
    assert_eq!(assembled.as_deref(), Some(keys.as_slice()));

    // Telemetry parser clamps non-zero interval to 5..=100 ds, keeps 0 as off.
    let t_off = parse_telemetry_req(&[0, 0x03, 0, 0]).unwrap();
    assert_eq!(t_off.sysinfo_interval_ds, 0);
    assert_eq!(t_off.nmea_wake_s, 0);
    let t_fast = parse_telemetry_req(&[1, 0x03, 120, 0]).unwrap();
    assert_eq!(t_fast.sysinfo_interval_ds, 5);
    assert_eq!(t_fast.nmea_wake_s, 120);

    // DOWN_OPEN + DOWN_DATA + BulkDownState credit/abort lifecycle.
    let mut open_req = Vec::new();
    open_req.push(DOWN_FLAG_PREFER_COMPRESSED);
    open_req.extend_from_slice(&512u32.to_le_bytes());
    open_req.extend_from_slice(&16384u32.to_le_bytes());
    open_req.extend_from_slice(b"/20261213.gpz");
    let parsed_open = parse_down_open(&open_req).unwrap();
    assert!(parsed_open.prefer_compressed);
    assert_eq!(parsed_open.start_offset, 512);
    assert_eq!(parsed_open.initial_credit, 16384);
    assert_eq!(parsed_open.path, b"/20261213.gpz");

    let mut st = BulkDownState::idle();
    st.start(3, 512, 20000, 16384);
    assert!(!st.add_credit(99, 4096)); // wrong xfer_id ignored
    assert!(st.add_credit(3, 4096));
    assert_eq!(st.credit, 20480);
    assert!(!st.request_abort(99));
    assert!(st.request_abort(3));
    assert!(st.aborted);

    let dn = encode_down_data_frame(3, FLAG_FIN, 4096, &[1, 2, 3, 4], &mut frame).unwrap();
    assert_eq!(dn, 7 + 4);
    let (dh, dp) = decode_frame(&frame[..dn]).unwrap();
    assert_eq!(dh, FrameHeader::new(CH_BULK_DOWN, FLAG_FIN, DOWN_DATA, 3));
    assert_eq!(u32::from_le_bytes(dp[0..4].try_into().unwrap()), 4096);
    assert_eq!(&dp[4..], &[1, 2, 3, 4]);

    // UP_START + UP_DATA + pack_dir_entry.
    let mut up_req = [0u8; 26];
    up_req[0] = 1;
    up_req[1] = UP_FLAG_COMPRESSED;
    up_req[2..6].copy_from_slice(&7200u32.to_le_bytes());
    let parsed_up = parse_up_start(&up_req).unwrap();
    assert_eq!(parsed_up.profile, 1);
    assert_eq!(parsed_up.total_bytes, 7200);

    let mut ud = Vec::new();
    ud.extend_from_slice(&128u32.to_le_bytes());
    ud.extend_from_slice(b"abc");
    assert_eq!(parse_up_data(&ud), Some((128, &b"abc"[..])));

    let mut dir_buf = [0u8; 64];
    let e1 = pack_dir_entry(true, b"tracks", 0, &mut dir_buf).unwrap();
    let e2 = pack_dir_entry(false, b"a.gpz", 1234, &mut dir_buf[e1..]).unwrap();
    assert_eq!(dir_buf[0], 1);
    assert_eq!(dir_buf[1], 6);
    assert_eq!(&dir_buf[2..8], b"tracks");
    assert_eq!(dir_buf[e1], 0);
    assert_eq!(dir_buf[e1 + 1], 5);
    assert_eq!(
        u32::from_le_bytes(dir_buf[e1 + 7..e1 + 11].try_into().unwrap()),
        1234
    );
    assert_eq!(e2, 11);
}

#[test]
fn test_ble_mux_bulk_down_over_simulated_littlefs() {
    use firmware_sim::ble_mux::{
        BulkDownState, CH_BULK_DOWN, DOWN_DATA, DOWN_FRAME_OVERHEAD, DOWN_MAX_CHUNK_DATA, FLAG_FIN,
        MAX_GATT_PAYLOAD, decode_frame, encode_down_data_frame,
    };

    let mut bus = SimNorFlash::new();
    let mut lfs_box = Box::pin(LfsWorkspace::new_zeroed());
    lfs_box.as_mut().mount_or_format(&mut bus).unwrap();

    let payload: Vec<u8> = (0..12_288usize)
        .map(|i| ((i * 73 + 19) ^ (i >> 4)) as u8)
        .collect();
    let path = b"/mux_test.bin\0";
    lfs_box
        .as_mut()
        .write_new_file(&mut bus, path, &payload)
        .unwrap();

    let mut st = BulkDownState::idle();
    st.start(7, 0, payload.len() as u32, 16_384);
    let mut page_buf = [0u8; 4096];
    let mut frame = [0u8; MAX_GATT_PAYLOAD];
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut read_calls = 0usize;

    while st.offset < st.total_size && st.credit > 0 {
        let want = ((st.total_size - st.offset) as usize)
            .min(st.credit as usize)
            .min(page_buf.len());
        read_calls += 1;
        let n = lfs_box
            .as_mut()
            .read_file_chunk(&mut bus, path, st.offset, &mut page_buf[..want])
            .unwrap();
        let base_off = st.offset;
        let is_final = base_off + n as u32 >= st.total_size;
        let mut pos = 0usize;
        while pos < n {
            let take = (n - pos).min(DOWN_MAX_CHUNK_DATA);
            let flags = if is_final && pos + take == n {
                FLAG_FIN
            } else {
                0
            };
            let flen = encode_down_data_frame(
                st.xfer_id,
                flags,
                base_off + pos as u32,
                &page_buf[pos..pos + take],
                &mut frame,
            )
            .unwrap();
            assert!(flen <= DOWN_FRAME_OVERHEAD + DOWN_MAX_CHUNK_DATA);
            frames.push(frame[..flen].to_vec());
            pos += take;
            st.offset += take as u32;
            st.credit -= take as u32;
        }
    }

    assert_eq!(read_calls, 3);
    let mut reassembled = Vec::with_capacity(payload.len());
    for (idx, f) in frames.iter().enumerate() {
        let (hdr, body) = decode_frame(f).unwrap();
        assert_eq!(hdr.ch, CH_BULK_DOWN);
        assert_eq!(hdr.op, DOWN_DATA);
        assert_eq!(hdr.seq, 7);
        let off = u32::from_le_bytes(body[0..4].try_into().unwrap());
        assert_eq!(off as usize, reassembled.len());
        if idx + 1 == frames.len() {
            assert!(hdr.has_flag(FLAG_FIN));
        } else {
            assert!(!hdr.has_flag(FLAG_FIN));
        }
        reassembled.extend_from_slice(&body[4..]);
    }
    assert_eq!(reassembled, payload);
}

#[test]
fn test_display_brightness_solar_elevation_and_auto_policy() {
    use firmware_sim::ble_mux::{CAP_DISPLAY_BRIGHTNESS, OP_GET_BRIGHTNESS, OP_SET_BRIGHTNESS};
    use firmware_sim::display_brightness::{
        AutoBrightnessContext, BrightnessMode, DIM_BEFORE_OFF_MS, EffectiveBrightness,
        compute_effective_brightness, day_of_year, solar_elevation_deg,
    };

    // Wire constants & mode round-trip
    assert_eq!(CAP_DISPLAY_BRIGHTNESS, 1 << 7);
    assert_eq!(OP_GET_BRIGHTNESS, 0x0E);
    assert_eq!(OP_SET_BRIGHTNESS, 0x0F);
    assert_eq!(BrightnessMode::from_u8(0), Some(BrightnessMode::Auto));
    assert_eq!(BrightnessMode::from_u8(1), Some(BrightnessMode::Dim));
    assert_eq!(BrightnessMode::from_u8(2), Some(BrightnessMode::Normal));
    assert_eq!(BrightnessMode::from_u8(3), Some(BrightnessMode::Bright));
    assert_eq!(BrightnessMode::from_u8(4), None);

    // Day-of-year leap & non-leap sanity
    assert_eq!(day_of_year(2026, 1, 1), 1);
    assert_eq!(day_of_year(2026, 3, 1), 60);
    assert_eq!(day_of_year(2024, 3, 1), 61);
    assert_eq!(day_of_year(2024, 12, 31), 366);

    // Beijing (39.9°N, 116.4°E, UTC+8):
    // - Summer solstice local noon (04:00 UTC on 2026-06-21): sun ~73° high
    let bj_summer_noon = solar_elevation_deg(2026, 6, 21, 4, 0, 39.9, 116.4);
    assert!(
        (70.0..=76.0).contains(&bj_summer_noon),
        "unexpected Beijing summer noon solar elev: {bj_summer_noon}"
    );
    // - Winter solstice local noon (04:00 UTC on 2026-12-21): sun ~26° high
    let bj_winter_noon = solar_elevation_deg(2026, 12, 21, 4, 0, 39.9, 116.4);
    assert!(
        (23.0..=29.0).contains(&bj_winter_noon),
        "unexpected Beijing winter noon solar elev: {bj_winter_noon}"
    );
    // - Local midnight (16:00 UTC on 2026-06-21): sun well below horizon (< -20°)
    let bj_midnight = solar_elevation_deg(2026, 6, 21, 16, 0, 39.9, 116.4);
    assert!(
        bj_midnight < -20.0,
        "unexpected Beijing midnight solar elev: {bj_midnight}"
    );

    // Auto mode: daytime -> Normal
    let day_ctx = AutoBrightnessContext {
        utc_date_time: Some((2026, 6, 21, 4, 0)),
        coords: Some((39.9, 116.4)),
        local_time_fallback: None,
    };
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Auto, 0, &day_ctx),
        EffectiveBrightness::Normal
    );
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Auto, 5_000, &day_ctx),
        EffectiveBrightness::Normal
    );

    // Auto mode: nighttime -> Dim
    let night_ctx = AutoBrightnessContext {
        utc_date_time: Some((2026, 6, 21, 16, 0)),
        coords: Some((39.9, 116.4)),
        local_time_fallback: None,
    };
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Auto, 0, &night_ctx),
        EffectiveBrightness::Dim
    );

    // Auto mode: fallback local clock without coords (19:00..06:30 night, daytime otherwise)
    let local_night = AutoBrightnessContext {
        utc_date_time: None,
        coords: None,
        local_time_fallback: Some((21, 15)),
    };
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Auto, 0, &local_night),
        EffectiveBrightness::Dim
    );
    let local_early_morning = AutoBrightnessContext {
        local_time_fallback: Some((6, 29)),
        ..local_night
    };
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Auto, 0, &local_early_morning),
        EffectiveBrightness::Dim
    );
    let local_morning_day = AutoBrightnessContext {
        local_time_fallback: Some((6, 30)),
        ..local_night
    };
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Auto, 0, &local_morning_day),
        EffectiveBrightness::Normal
    );

    // Auto mode: cold boot with no time or coords -> Normal
    let unknown = AutoBrightnessContext::default();
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Auto, 0, &unknown),
        EffectiveBrightness::Normal
    );

    // Manual overrides ignore day/night context before dim-before-sleep
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Dim, 0, &day_ctx),
        EffectiveBrightness::Dim
    );
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Normal, 0, &day_ctx),
        EffectiveBrightness::Normal
    );
    assert_eq!(
        compute_effective_brightness(BrightnessMode::Bright, 0, &night_ctx),
        EffectiveBrightness::Brightest
    );

    // Pre-sleep dimming at >= DIM_BEFORE_OFF_MS applies across every mode
    for mode in [
        BrightnessMode::Auto,
        BrightnessMode::Dim,
        BrightnessMode::Normal,
        BrightnessMode::Bright,
    ] {
        assert_ne!(
            compute_effective_brightness(mode, DIM_BEFORE_OFF_MS - 1, &day_ctx),
            EffectiveBrightness::Dimmest
        );
        assert_eq!(
            compute_effective_brightness(mode, DIM_BEFORE_OFF_MS, &day_ctx),
            EffectiveBrightness::Dimmest
        );
        assert_eq!(
            compute_effective_brightness(mode, DIM_BEFORE_OFF_MS + 5_000, &night_ctx),
            EffectiveBrightness::Dimmest
        );
    }
}

#[test]
fn test_solar_panel_twilight_blue_and_golden_hour() {
    use firmware_sim::display_brightness::{
        SolarPhase, SolarWindowKind, compute_solar_panel, next_calendar_day, prev_calendar_day,
    };

    // Calendar rollover sanity
    assert_eq!(next_calendar_day(2024, 2, 28), (2024, 2, 29));
    assert_eq!(next_calendar_day(2026, 2, 28), (2026, 3, 1));
    assert_eq!(next_calendar_day(2026, 12, 31), (2027, 1, 1));
    assert_eq!(prev_calendar_day(2026, 1, 1), (2025, 12, 31));
    assert_eq!(prev_calendar_day(2024, 3, 1), (2024, 2, 29));

    let hm = |h: u16, m: u16| h * 60 + m;
    let assert_near =
        |got: Option<u16>, expected_h: u16, expected_m: u16, tol_min: i32, label: &str| {
            let v = got.unwrap_or_else(|| panic!("{label}: expected Some, got None"));
            let diff = (v as i32 - hm(expected_h, expected_m) as i32).abs();
            assert!(
                diff <= tol_min,
                "{label}: got {:02}:{:02}, expected {:02}:{:02} (±{}m)",
                v / 60,
                v % 60,
                expected_h,
                expected_m,
                tol_min
            );
        };

    // 1. Beijing (39.90°N, 116.40°E, UTC+8) — Summer solstice 2026-06-21 at 09:00 local (01:00 UTC)
    // Exact solar noon ~12:16 CST; sunrise ~04:45, civil ~04:11, nautical ~03:32, astro ~02:43
    let bj_am = compute_solar_panel(2026, 6, 21, 1, 0, 480, 39.90, 116.40).unwrap();
    assert_eq!(bj_am.window, SolarWindowKind::TodayMorning);
    assert_eq!(bj_am.phase, SolarPhase::Day);
    assert_near(bj_am.sun_event_min, 4, 45, 4, "BJ summer sunrise");
    assert_near(bj_am.civil_min, 4, 11, 4, "BJ summer civil dawn");
    assert_near(bj_am.nautical_min, 3, 32, 4, "BJ summer nautical dawn");
    assert_near(bj_am.astro_min, 2, 43, 4, "BJ summer astro dawn");
    let (b_start, b_end) = bj_am.blue_hour.expect("BJ summer morning blue hour");
    let (g_start, g_end) = bj_am.golden_hour.expect("BJ summer morning golden hour");
    assert_eq!(b_start, bj_am.civil_min.unwrap());
    assert_eq!(b_end, g_start);
    assert!(b_start < b_end && g_start < g_end);
    assert_near(Some(g_end), 5, 24, 4, "BJ summer golden end");

    // Round-trip self-consistency: evaluating solar_elevation_deg at each returned morning crossing
    // must match the target elevation within ±0.4° (one rounded minute of sun motion).
    for (local_min, expected_elev) in [
        (bj_am.sun_event_min.unwrap(), -0.833f32),
        (bj_am.civil_min.unwrap(), -6.0f32),
        (bj_am.nautical_min.unwrap(), -12.0f32),
        (bj_am.astro_min.unwrap(), -18.0f32),
        (b_end, -4.0f32),
        (g_end, 6.0f32),
    ] {
        let utc_min = (local_min as i32) - 480;
        let (uy, um, ud, um_day) = if utc_min < 0 {
            let (y, m, d) = prev_calendar_day(2026, 6, 21);
            (y, m, d, (utc_min + 1440) as u16)
        } else {
            (2026, 6, 21, utc_min as u16)
        };
        let got_elev = firmware_sim::display_brightness::solar_elevation_deg(
            uy,
            um,
            ud,
            (um_day / 60) as u8,
            (um_day % 60) as u8,
            39.90,
            116.40,
        );
        assert!(
            (got_elev - expected_elev).abs() <= 0.4,
            "crossing at {:02}:{:02} gave elev {got_elev:.2}°, expected {expected_elev:.2}°",
            local_min / 60,
            local_min % 60
        );
    }

    // 2. Beijing — Winter solstice 2026-12-21 at 15:00 local (07:00 UTC) -> TodayEvening
    // Sunset ~16:53, golden ~16:14..17:13, blue ~17:13..17:24, civil dusk ~17:24, astro dusk ~18:31
    let bj_pm = compute_solar_panel(2026, 12, 21, 7, 0, 480, 39.90, 116.40).unwrap();
    assert_eq!(bj_pm.window, SolarWindowKind::TodayEvening);
    assert_near(bj_pm.sun_event_min, 16, 53, 5, "BJ winter sunset");
    assert_near(bj_pm.civil_min, 17, 24, 5, "BJ winter civil dusk");
    assert_near(bj_pm.astro_min, 18, 31, 6, "BJ winter astro dusk");
    let (eg_start, eg_end) = bj_pm.golden_hour.expect("BJ winter evening golden hour");
    let (eb_start, eb_end) = bj_pm.blue_hour.expect("BJ winter evening blue hour");
    assert_eq!(eg_end, eb_start);
    assert_eq!(eb_end, bj_pm.civil_min.unwrap());
    assert!(eg_start < eg_end && eb_start < eb_end);

    // 3. Beijing — Winter solstice at 21:00 local (13:00 UTC), well past astro dusk (18:31)
    // Should automatically roll forward to TomorrowMorning (AM+)!
    let bj_late = compute_solar_panel(2026, 12, 21, 13, 0, 480, 39.90, 116.40).unwrap();
    assert_eq!(bj_late.window, SolarWindowKind::TomorrowMorning);
    assert_eq!(bj_late.phase, SolarPhase::Night);
    assert_near(
        bj_late.sun_event_min,
        7,
        33,
        5,
        "BJ winter tomorrow sunrise",
    );

    // 4. High-latitude polar summer (Tromsø 69.65°N, 18.96°E, UTC+2) on 2026-06-21: midnight sun -> no crossings
    let polar = compute_solar_panel(2026, 6, 21, 10, 0, 120, 69.65, 18.96).unwrap();
    assert!(polar.sun_event_min.is_none());
    assert!(polar.civil_min.is_none());
    assert!(polar.blue_hour.is_none());
}

#[test]
fn test_v2_pending_buf_page_alignment_and_error_retention() {
    use firmware_sim::storage::gpz::ENCODER_BUFFER_SIZE;
    use firmware_sim::storage::nor_w25q128::FLASH_PAGE_SIZE;
    use firmware_sim::storage::pending_buf::{
        PendingWriteBuf, V2_PENDING_CAP, V2_PENDING_FLUSH_THRESHOLD,
    };

    assert_eq!(FLASH_PAGE_SIZE, 256);
    assert_eq!(V2_PENDING_FLUSH_THRESHOLD, 1024);
    assert_eq!(V2_PENDING_CAP, 1024 + ENCODER_BUFFER_SIZE);

    let mut pb =
        PendingWriteBuf::<V2_PENDING_FLUSH_THRESHOLD, V2_PENDING_CAP, FLASH_PAGE_SIZE>::new();
    let ymd = (2026, 12, 19);
    let mut expected = Vec::new();
    let mut flushed = Vec::new();
    let mut routine_sizes = Vec::new();

    // Below 1 KiB threshold: never triggers routine flush.
    let head: Vec<u8> = (0u32..1020).map(|i| (i & 0xFF) as u8).collect();
    pb.set_ymd(ymd);
    assert!(pb.push(&head));
    expected.extend_from_slice(&head);
    assert_eq!(pb.len(), 1020);
    assert_eq!(pb.aligned_flush_len(), None);

    // Crossing 1 KiB with a 17-byte record leaves a 13-byte tail after a 1024-byte aligned flush.
    let rec17: Vec<u8> = (1020u32..1037).map(|i| (i & 0xFF) as u8).collect();
    assert!(pb.push(&rec17));
    expected.extend_from_slice(&rec17);
    assert_eq!(pb.aligned_flush_len(), Some(1024));

    // A failed flush keeps contents, length, and date untouched for retry.
    assert!(!pb.flush_prefix(1024, |got_ymd, bytes| {
        assert_eq!(got_ymd, ymd);
        assert_eq!(bytes.len(), 1024);
        false
    }));
    assert_eq!(pb.len(), 1037);
    assert_eq!(pb.ymd(), Some(ymd));

    // Overflowing push fails cleanly without mutating state.
    let too_big = [0xAAu8; ENCODER_BUFFER_SIZE];
    assert_eq!(pb.remaining_cap(), V2_PENDING_CAP - 1037);
    assert!(!pb.push(&too_big));
    assert_eq!(pb.len(), 1037);

    // Retrying the aligned flush emits exactly 1024 bytes and shifts the 13-byte tail to offset 0.
    assert!(pb.flush_prefix(1024, |got_ymd, bytes| {
        assert_eq!(got_ymd, ymd);
        routine_sizes.push(bytes.len());
        flushed.extend_from_slice(bytes);
        true
    }));
    assert_eq!(pb.len(), 13);
    assert_eq!(pb.ymd(), Some(ymd));

    // Push another 1020 bytes -> 1033 bytes -> second aligned flush of 1024 bytes, leaving 9 bytes.
    let chunk2: Vec<u8> = (1037u32..2057).map(|i| (i & 0xFF) as u8).collect();
    assert!(pb.push(&chunk2));
    expected.extend_from_slice(&chunk2);
    assert_eq!(pb.aligned_flush_len(), Some(1024));
    assert!(pb.flush_prefix(1024, |got_ymd, bytes| {
        assert_eq!(got_ymd, ymd);
        routine_sizes.push(bytes.len());
        flushed.extend_from_slice(bytes);
        true
    }));
    assert_eq!(pb.len(), 9);
    assert_eq!(pb.ymd(), Some(ymd));

    assert_eq!(routine_sizes, vec![1024, 1024]);
    assert!(pb.flush_all(|got_ymd, bytes| {
        assert_eq!(got_ymd, ymd);
        flushed.extend_from_slice(bytes);
        true
    }));
    assert!(pb.is_empty());
    assert_eq!(pb.ymd(), Some(ymd));
    assert_eq!(flushed, expected);

    pb.clear();
    assert_eq!(pb.ymd(), None);
}

#[test]
fn test_v2_pending_buf_littlefs_gpz_roundtrip_and_page_aligned_flushes() {
    use firmware_sim::storage::gpz::{
        ENCODER_BUFFER_SIZE, FULL_BLOCK_INTERVAL, GpsDataEncoder, GpxPointInternal,
        GpzStreamDecoder, format_track_cpath,
    };
    use firmware_sim::storage::nor_w25q128::FLASH_PAGE_SIZE;
    use firmware_sim::storage::pending_buf::{
        PendingWriteBuf, V2_PENDING_CAP, V2_PENDING_FLUSH_THRESHOLD,
    };

    let mut bus = SimNorFlash::new();
    let mut lfs = Box::pin(LfsWorkspace::new_zeroed());
    lfs.as_mut().mount_or_format(&mut bus).unwrap();

    let mut encoder = GpsDataEncoder::new(FULL_BLOCK_INTERVAL);
    let mut pending =
        PendingWriteBuf::<V2_PENDING_FLUSH_THRESHOLD, V2_PENDING_CAP, FLASH_PAGE_SIZE>::new();
    let mut routine_flush_sizes = Vec::new();
    let mut expected_pts = Vec::new();
    let mut cpath = [0u8; 32];
    let clen = format_track_cpath(2026, 12, 19, b"gpz", &mut cpath);
    let cstr = &cpath[..clen + 1];

    let base_ts = 1_797_638_400u32; // 2026-12-19T00:00:00Z
    for i in 0u32..600 {
        let pt = GpxPointInternal::from_raw(
            base_ts + i,
            39.9042 + (i as f64) * 0.00012,
            116.4074 + (i as f64) * 0.00015,
            45.0 + ((i % 20) as f32) * 0.3,
        );
        expected_pts.push(pt);
        pending.set_ymd((2026, 12, 19));
        assert!(pending.remaining_cap() >= ENCODER_BUFFER_SIZE);
        let n = encoder.encode(pt);
        assert!(n > 0);
        assert!(pending.push(encoder.buffer()));

        if let Some(aligned_len) = pending.aligned_flush_len() {
            assert_eq!(aligned_len % FLASH_PAGE_SIZE, 0);
            assert!(pending.flush_prefix(aligned_len, |(y, m, d), bytes| {
                routine_flush_sizes.push(bytes.len());
                lfs.as_mut().ensure_ym_dirs(&mut bus, y, m).unwrap();
                lfs.as_mut().append_bytes(&mut bus, cstr, bytes).unwrap();
                assert_eq!((y, m, d), (2026, 12, 19));
                true
            }));
        }
    }

    assert!(
        !routine_flush_sizes.is_empty(),
        "600 moving 1 Hz points should trigger at least one 1 KiB routine flush"
    );
    assert!(
        routine_flush_sizes.iter().all(|&sz| sz == 1024),
        "routine flushes must stay 1 KiB page-aligned: {routine_flush_sizes:?}"
    );
    let tail_len = pending.len();
    assert!(tail_len > 0 && tail_len < V2_PENDING_FLUSH_THRESHOLD);

    let size_before_flush_all = lfs.as_mut().file_size(&mut bus, cstr).unwrap();
    assert_eq!(
        size_before_flush_all as usize,
        routine_flush_sizes.iter().sum::<usize>()
    );

    assert!(pending.flush_all(|(y, m, _d), bytes| {
        lfs.as_mut().ensure_ym_dirs(&mut bus, y, m).unwrap();
        lfs.as_mut().append_bytes(&mut bus, cstr, bytes).unwrap();
        true
    }));
    let total_size = lfs.as_mut().file_size(&mut bus, cstr).unwrap();
    assert_eq!(total_size, size_before_flush_all + tail_len as u32);
    assert!(bus.in_dpd);

    let mut raw = vec![0u8; total_size as usize];
    let read_n = lfs
        .as_mut()
        .read_file_chunk(&mut bus, cstr, 0, &mut raw)
        .unwrap();
    assert_eq!(read_n, raw.len());

    let mut dec = GpzStreamDecoder::new();
    let mut got_pts = Vec::new();
    for b in raw {
        if let Some(pt) = dec.push_byte(b) {
            got_pts.push(pt);
        }
    }
    assert_eq!(got_pts, expected_pts);
    assert!(bus.in_dpd);
}

#[test]
fn test_internal_kv_roundtrip_persistence_wear_and_corruption_recovery() {
    use firmware_sim::storage::internal_kv::{
        FINDMY_KEY_SIZE, FINDMY_SK_CACHE_SIZE, KV_FLASH_END, KV_FLASH_START, KV_PAGE_SIZE, KvStore,
        MemFlash,
    };

    // Partition invariants matching Adafruit_nRF52_Bootloader DFU_APP_DATA_RESERVED (40 KiB).
    assert_eq!(KV_FLASH_START, 0x000E_A000);
    assert_eq!(KV_FLASH_END, 0x000F_4000);
    assert_eq!((KV_FLASH_END - KV_FLASH_START) as usize, 10 * KV_PAGE_SIZE);

    pollster::block_on(async {
        // 1. Fresh 10-page partition matching real hardware address window.
        let flash = MemFlash::<10>::new(KV_FLASH_START);
        let mut kv = KvStore::new(flash, KV_FLASH_START..KV_FLASH_END);

        assert_eq!(kv.read_findmy_keys().await.unwrap(), None);
        assert_eq!(kv.read_findmy_sk_cache().await.unwrap(), None);
        assert_eq!(kv.read_track_profile().await.unwrap(), None);
        assert_eq!(kv.read_display_brightness().await.unwrap(), None);

        let mut keys = [0u8; FINDMY_KEY_SIZE];
        for (i, b) in keys.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(7).wrapping_add(3);
        }
        let mut skc = [0u8; FINDMY_SK_CACHE_SIZE];
        for (i, b) in skc.iter_mut().enumerate() {
            *b = 0xA0u8.wrapping_add(i as u8);
        }

        kv.write_findmy_keys(&keys).await.unwrap();
        kv.write_findmy_sk_cache(&skc).await.unwrap();
        kv.write_track_profile(2).await.unwrap();
        kv.write_display_brightness(4).await.unwrap();

        assert_eq!(kv.read_findmy_keys().await.unwrap(), Some(keys));
        assert_eq!(kv.read_findmy_sk_cache().await.unwrap(), Some(skc));
        assert_eq!(kv.read_track_profile().await.unwrap(), Some(2));
        assert_eq!(kv.read_display_brightness().await.unwrap(), Some(4));

        // 2. Simulated reboot: drop KvStore, reopen over the exact same flash bytes.
        let flash = kv.into_inner();
        let mut kv = KvStore::new(flash, KV_FLASH_START..KV_FLASH_END);
        assert_eq!(kv.read_findmy_keys().await.unwrap(), Some(keys));
        assert_eq!(kv.read_findmy_sk_cache().await.unwrap(), Some(skc));
        assert_eq!(kv.read_track_profile().await.unwrap(), Some(2));
        assert_eq!(kv.read_display_brightness().await.unwrap(), Some(4));

        // 3. Delete SK cache (simulates key reprovisioning) without touching other keys.
        kv.delete_findmy_sk_cache().await.unwrap();
        assert_eq!(kv.read_findmy_sk_cache().await.unwrap(), None);
        assert_eq!(kv.read_findmy_keys().await.unwrap(), Some(keys));
        assert_eq!(kv.read_track_profile().await.unwrap(), Some(2));
        assert_eq!(kv.read_display_brightness().await.unwrap(), Some(4));

        // 4. Wear-leveling + GC wrap test over a small 3-page partition:
        //    overwrite SK cache 300 times (>2 full 4 KiB pages) and verify keys/profile survive GC.
        let small_end = KV_FLASH_START + (3 * KV_PAGE_SIZE) as u32;
        let mut small_kv = KvStore::new(
            MemFlash::<3>::new(KV_FLASH_START),
            KV_FLASH_START..small_end,
        );
        small_kv.write_findmy_keys(&keys).await.unwrap();
        small_kv.write_track_profile(1).await.unwrap();
        for step in 0..300u32 {
            let mut next_skc = [0u8; FINDMY_SK_CACHE_SIZE];
            next_skc[..32].fill((step & 0xFF) as u8);
            next_skc[32..36].copy_from_slice(&step.to_le_bytes());
            small_kv.write_findmy_sk_cache(&next_skc).await.unwrap();
        }
        let mut expected_last = [0u8; FINDMY_SK_CACHE_SIZE];
        expected_last[..32].fill((299u32 & 0xFF) as u8);
        expected_last[32..36].copy_from_slice(&299u32.to_le_bytes());
        let small_flash = small_kv.into_inner();
        assert!(
            small_flash.erase_count > 0 && small_flash.erase_count < 15,
            "expected GC erases across 3 pages to stay bounded, got {}",
            small_flash.erase_count
        );
        let mut reopened = KvStore::new(small_flash, KV_FLASH_START..small_end);
        assert_eq!(reopened.read_findmy_keys().await.unwrap(), Some(keys));
        assert_eq!(reopened.read_track_profile().await.unwrap(), Some(1));
        assert_eq!(
            reopened.read_findmy_sk_cache().await.unwrap(),
            Some(expected_last)
        );

        // 5. Auto-recovery from non-0xFF foreign data in DFU_APP_DATA_RESERVED (e.g.
        //    factory Arduino/CircuitPython LittleFS header on page 3 with a 0xFF gap in
        //    the middle that would otherwise trick sequential-storage into overwriting it).
        let mut foreign = MemFlash::<10>::new(KV_FLASH_START);
        let p3 = &mut foreign.raw_mut()[3];
        p3[0..4].copy_from_slice(&2u32.to_le_bytes());
        p3[40..48].copy_from_slice(b"littlefs");
        p3[128..132].copy_from_slice(&0u32.to_le_bytes());
        p3[168..176].copy_from_slice(b"littlefs");
        let mut foreign_kv = KvStore::new(foreign, KV_FLASH_START..KV_FLASH_END);
        assert_eq!(foreign_kv.read_findmy_keys().await.unwrap(), None);
        foreign_kv.write_track_profile(2).await.unwrap();
        foreign_kv.write_display_brightness(3).await.unwrap();
        foreign_kv.write_findmy_keys(&keys).await.unwrap();
        assert_eq!(foreign_kv.read_track_profile().await.unwrap(), Some(2));
        assert_eq!(foreign_kv.read_display_brightness().await.unwrap(), Some(3));
        assert_eq!(foreign_kv.read_findmy_keys().await.unwrap(), Some(keys));
        // Reopen after reboot: sentinel is already present so keys persist without erasing.
        let foreign_flash = foreign_kv.into_inner();
        let erases_after_init = foreign_flash.erase_count;
        let mut foreign_reopened = KvStore::new(foreign_flash, KV_FLASH_START..KV_FLASH_END);
        assert_eq!(
            foreign_reopened.read_findmy_keys().await.unwrap(),
            Some(keys)
        );
        assert_eq!(foreign_reopened.into_inner().erase_count, erases_after_init);
    });
}

#[test]
fn test_internal_kv_ble_bonds_fifo_eviction_update_and_clear() {
    use firmware_sim::storage::internal_kv::{
        BleBondRecord, KV_FLASH_END, KV_FLASH_START, KvStore, MAX_BLE_BONDS, MemFlash,
    };

    let make_bond = |id: u8, ltk_fill: u8| BleBondRecord {
        addr_kind: 1,
        addr: [id, 0x11, 0x22, 0x33, 0x44, 0xC0 | id],
        has_irk: true,
        irk: [id; 16],
        ltk: [ltk_fill; 16],
        security_level: 2,
        is_bonded: true,
        seq: 0,
    };

    pollster::block_on(async {
        let flash = MemFlash::<10>::new(KV_FLASH_START);
        let mut kv = KvStore::new(flash, KV_FLASH_START..KV_FLASH_END);

        let (_, count) = kv.read_ble_bonds().await.unwrap();
        assert_eq!(count, 0);

        // Fill all 8 FIFO slots.
        for i in 1..=(MAX_BLE_BONDS as u8) {
            let out = kv.upsert_ble_bond_fifo(make_bond(i, i * 10)).await.unwrap();
            assert_eq!(out.count, i as usize);
            assert_eq!(out.evicted, None);
            assert!(!out.updated_existing);
        }

        // Updating an existing peer's LTK keeps count at 8 and evicts nothing.
        let upd = kv.upsert_ble_bond_fifo(make_bond(3, 0xEE)).await.unwrap();
        assert_eq!(upd.count, MAX_BLE_BONDS);
        assert_eq!(upd.evicted, None);
        assert!(upd.updated_existing);

        // Inserting a 9th peer evicts the oldest (id=1) via FIFO.
        let evict1 = kv.upsert_ble_bond_fifo(make_bond(9, 0x99)).await.unwrap();
        assert_eq!(evict1.count, MAX_BLE_BONDS);
        assert!(!evict1.updated_existing);
        assert_eq!(evict1.evicted.unwrap().addr[0], 1);

        // Simulate reboot and verify exact FIFO ordering [2, 3(updated), 4, 5, 6, 7, 8, 9].
        let flash = kv.into_inner();
        let mut kv = KvStore::new(flash, KV_FLASH_START..KV_FLASH_END);
        let (bonds, count) = kv.read_ble_bonds().await.unwrap();
        assert_eq!(count, MAX_BLE_BONDS);
        let ids: Vec<u8> = bonds.iter().take(count).map(|b| b.unwrap().addr[0]).collect();
        assert_eq!(ids, vec![2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(bonds[1].unwrap().ltk, [0xEE; 16]);

        // Delete FIFO index 0 (oldest = id 2).
        let removed = kv.delete_ble_bond_at(0).await.unwrap().unwrap();
        assert_eq!(removed.addr[0], 2);
        let (bonds, count) = kv.read_ble_bonds().await.unwrap();
        assert_eq!(count, MAX_BLE_BONDS - 1);
        assert_eq!(bonds[0].unwrap().addr[0], 3);

        // Clear all bonds.
        let cleared = kv.clear_ble_bonds().await.unwrap();
        assert_eq!(cleared, MAX_BLE_BONDS - 1);
        let (_, count) = kv.read_ble_bonds().await.unwrap();
        assert_eq!(count, 0);
    });
}

#[test]
fn test_internal_kv_transient_storage_error_preserves_existing_keys() {
    use embedded_storage::nor_flash::ErrorType as StorageErrorType;
    use embedded_storage_async::nor_flash::{MultiwriteNorFlash, NorFlash, ReadNorFlash};
    use firmware_sim::storage::internal_kv::{
        FINDMY_KEY_SIZE, KV_FLASH_END, KV_FLASH_START, KvError, KvStore, MemFlash, MemFlashError,
    };

    struct TransientReadFaultFlash<const PAGES: usize> {
        inner: MemFlash<PAGES>,
        fail_reads_remaining: u32,
    }

    impl<const PAGES: usize> StorageErrorType for TransientReadFaultFlash<PAGES> {
        type Error = MemFlashError;
    }

    impl<const PAGES: usize> ReadNorFlash for TransientReadFaultFlash<PAGES> {
        const READ_SIZE: usize = 1;

        async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
            if self.fail_reads_remaining > 0 {
                self.fail_reads_remaining -= 1;
                return Err(MemFlashError::OutOfBounds);
            }
            self.inner.read(offset, bytes).await
        }

        fn capacity(&self) -> usize {
            self.inner.capacity()
        }
    }

    impl<const PAGES: usize> NorFlash for TransientReadFaultFlash<PAGES> {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = 4096;

        async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
            self.inner.erase(from, to).await
        }

        async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            self.inner.write(offset, bytes).await
        }
    }

    impl<const PAGES: usize> MultiwriteNorFlash for TransientReadFaultFlash<PAGES> {}

    pollster::block_on(async {
        let mut keys = [0u8; FINDMY_KEY_SIZE];
        for (i, b) in keys.iter_mut().enumerate() {
            *b = 0x5Au8.wrapping_add(i as u8);
        }

        // Provision keys on a healthy flash, then simulate reboot.
        let mut kv = KvStore::new(
            MemFlash::<10>::new(KV_FLASH_START),
            KV_FLASH_START..KV_FLASH_END,
        );
        kv.write_findmy_keys(&keys).await.unwrap();
        kv.write_track_profile(2).await.unwrap();
        let flash = kv.into_inner();
        let erases_before = flash.erase_count;

        // First read after reboot hits a transient Storage error inside ensure_formatted().
        let faulty = TransientReadFaultFlash {
            inner: flash,
            fail_reads_remaining: 1,
        };
        let mut kv_reopened = KvStore::new(faulty, KV_FLASH_START..KV_FLASH_END);

        let first = kv_reopened.read_findmy_keys().await;
        assert_eq!(
            first,
            Err(KvError::Storage),
            "transient Storage read error must propagate Err(KvError::Storage), not wipe flash"
        );

        // Next read succeeds and all previously provisioned keys & config are intact.
        assert_eq!(kv_reopened.read_findmy_keys().await.unwrap(), Some(keys));
        assert_eq!(kv_reopened.read_track_profile().await.unwrap(), Some(2));
        let recovered = kv_reopened.into_inner().inner;
        assert_eq!(
            recovered.erase_count, erases_before,
            "transient Storage read error must never call erase_all()"
        );
    });
}

#[test]
fn test_gnss_stillness_timeout_in_s1_acquiring_and_s4_reacquire() {
    // 1. S1Acquiring: visible sky (saw_signal=true) without fix while stationary must sleep at 60s.
    let mut sm = SmCore::new(&LC76G_PA_CAPS);
    sm.state = SmState::S1Acquiring;
    sm.moving = false;
    let mut slept_at = None;
    for s in 1..=65 {
        let act = sm.tick_1s_ex(false, 0.0, true, true, false);
        if matches!(
            act,
            SmAction::PowerOffGps {
                reason: SleepReason::Stillness,
                next_sniff_in_s: None
            }
        ) {
            slept_at = Some(s);
            break;
        }
    }
    assert_eq!(
        slept_at,
        Some(60),
        "S1Acquiring must enter Stillness sleep at 60s when stationary with visible sky"
    );

    // 2. S4Reacquire: lost fix while stationary with visible sky must sleep at 60s stillness.
    let mut sm2 = SmCore::new(&LC76G_PA_CAPS);
    sm2.state = SmState::S4Reacquire;
    sm2.moving = false;
    let mut slept_at_reacq = None;
    for s in 1..=65 {
        let act = sm2.tick_1s_ex(false, 0.0, true, true, false);
        if matches!(
            act,
            SmAction::PowerOffGps {
                reason: SleepReason::Stillness,
                next_sniff_in_s: None
            }
        ) {
            slept_at_reacq = Some(s);
            break;
        }
    }
    assert_eq!(
        slept_at_reacq,
        Some(60),
        "S4Reacquire must enter Stillness sleep at 60s when stationary with visible sky"
    );
}

#[test]
fn test_lfs_find_oldest_pending_gpz_uses_single_dpd_wake() {
    let mut bus = SimNorFlash::new();
    let mut lfs = Box::pin(LfsWorkspace::new_zeroed());
    lfs.as_mut().mount_or_format(&mut bus).unwrap();

    for &(y, m, d) in &[(2025u16, 1u8, 10u8), (2025, 2, 11), (2026, 3, 12)] {
        let mut cpath = [0u8; 32];
        let clen = format_track_cpath(y, m, d, b"gpz", &mut cpath);
        lfs.as_mut().ensure_ym_dirs(&mut bus, y, m).unwrap();
        lfs.as_mut()
            .append_bytes(&mut bus, &cpath[..clen + 1], b"trackdata")
            .unwrap();
    }

    let wakes_before = bus.wake_transitions;
    let oldest = lfs
        .as_mut()
        .find_oldest_pending_gpz(&mut bus, (2026, 4, 1), None, None);
    let wakes_used = bus.wake_transitions - wakes_before;
    assert_eq!(oldest, Some((2025, 1, 10)));
    assert_eq!(
        wakes_used, 1,
        "find_oldest_pending_gpz should reuse a single BusCtx/DPD wake across all dir traversals, got {}",
        wakes_used
    );
    assert!(bus.in_dpd);
}

#[test]
fn test_battery_gradual_droop_trips_low_battery_promptly() {
    use firmware_sim::battery::calc::BatteryEma;

    let mut ema = BatteryEma::new(0.2);
    let mut guard = LowBatteryGuard::new(V2_CAPS.low_batt_mv, V2_CAPS.low_batt_recover_mv);

    // Steady at 2900 mV, then gradual -25 mV steps (staying below 80 mV fast-step threshold) down to 2775 mV.
    let mut filtered = ema.update(2900.0);
    assert!(!guard.update(filtered));
    for raw in [2875.0f32, 2850.0, 2825.0, 2800.0] {
        filtered = ema.update(raw);
        assert!(!guard.update(filtered));
    }
    // Now raw drops to 2775 mV (< 2800 mV low_batt_mv), while 0.2 EMA is still ~2800.2 mV.
    let raw_droop = 2775.0f32;
    filtered = ema.update(raw_droop);
    assert!(
        filtered > V2_CAPS.low_batt_mv as f32,
        "sanity check: 0.2 EMA should still lag above 2800 mV (got {})",
        filtered
    );
    // Fixed behavior: update_raw_and_filtered trips promptly on raw_mv < low_batt_mv!
    assert!(
        guard.update_raw_and_filtered(raw_droop, filtered, false),
        "gradual droop to {} mV must trip LowBatteryGuard promptly despite EMA lag ({} mV)",
        raw_droop,
        filtered
    );
    // Recovery still obeys filtered hysteresis until filtered >= 3050 mV
    assert!(guard.update_raw_and_filtered(2900.0, 2850.0, false));
    assert!(!guard.update_raw_and_filtered(3100.0, 3050.0, false));

    // While USB powered (VBUS detected), low-battery lock must never trip and clears immediately.
    assert!(guard.update_raw_and_filtered(2750.0, 2780.0, false));
    assert!(!guard.update_raw_and_filtered(2750.0, 2780.0, true));
}

#[test]
fn test_lc76g_wake_commands_skip_flash_save_and_reboot_when_profile_unchanged() {
    use firmware_sim::gnss::epo_frame::pair470_probe_responded;

    let lc = Lc76gPaProtocol;
    let mut cmds = [[0u8; 64]; 8];
    let mut lens = [0usize; 8];

    // 1. First wake after MCU boot (`None`): full 8-cmd config including $PAIR513 + $PAIR066.
    let (n1, reboot1) = lc.build_wake_commands(None, TrackProfile::Auto, &mut cmds, &mut lens);
    assert_eq!(n1, 8);
    assert!(reboot1);
    assert_eq!(&cmds[6][..lens[6]], b"$PAIR513*3D\r\n");
    assert_eq!(&cmds[7][..lens[7]], b"$PAIR066,1,1,1,1,1,0*3B\r\n");

    // 2. Subsequent wake with same profile: only volatile `$PAIR732,0`, no flash write, no reboot.
    let (n2, reboot2) = lc.build_wake_commands(
        Some(TrackProfile::Auto),
        TrackProfile::Auto,
        &mut cmds,
        &mut lens,
    );
    assert_eq!(n2, 1);
    assert!(!reboot2);
    assert_eq!(&cmds[0][..lens[0]], b"$PAIR732,0*20\r\n");

    // 3. Subsequent wake after TrackProfile changed: runs full init once to persist new $PAIR080.
    let (n3, reboot3) = lc.build_wake_commands(
        Some(TrackProfile::Auto),
        TrackProfile::Walk,
        &mut cmds,
        &mut lens,
    );
    assert_eq!(n3, 8);
    assert!(reboot3);
    assert_eq!(&cmds[5][..lens[5]], b"$PAIR080,1*2F\r\n");
    assert_eq!(&cmds[6][..lens[6]], b"$PAIR513*3D\r\n");
    assert_eq!(&cmds[7][..lens[7]], b"$PAIR066,1,1,1,1,1,0*3B\r\n");

    // 4. L76K still emits its 4 volatile init commands without reboot.
    let l76k = L76kProtocol;
    let (nk, rebootk) = l76k.build_wake_commands(
        Some(TrackProfile::Auto),
        TrackProfile::Auto,
        &mut cmds,
        &mut lens,
    );
    assert_eq!(nk, 4);
    assert!(!rebootk);

    // 5. $PAIR470 boot-probe response check: all-None timeout must not mark probed_since_boot.
    assert!(!pair470_probe_responded(&[None, None, None, None]));
    assert!(pair470_probe_responded(&[
        Some(Pair470Status {
            system_id: 0,
            set_count: 10,
            fwn: 2400,
            ftow: 0,
            lwn: 2401,
            ltow: 0,
            fcwn: 2400,
            fctow: 0,
            lcwn: 2401,
            lctow: 0,
        }),
        None,
        None,
        None,
    ]));
}

#[test]
fn test_v2_lfs_fifo_eviction_and_compound_session_single_dpd_wake() {
    let mut bus = SimNorFlash::new();
    let mut lfs = Box::pin(LfsWorkspace::new_zeroed());
    lfs.as_mut().mount_or_format(&mut bus).unwrap();

    // Compound session: ensure_ym_dirs + append_bytes uses ONE DPD wake instead of two.
    let chunk = vec![0xA5u8; 32 * 1024]; // 32 KiB per track file
    let wakes_before = bus.wake_transitions;
    let mut cpath = [0u8; 36];
    let clen = format_track_cpath(2025, 1, 1, b"gpsl0", &mut cpath);
    lfs.as_mut()
        .with_session(&mut bus, |s| {
            s.ensure_ym_dirs(2025, 1)?;
            s.append_bytes(&cpath[..clen + 1], &chunk)
        })
        .unwrap();
    assert_eq!(
        bus.wake_transitions - wakes_before,
        1,
        "compound ensure_ym_dirs + append_bytes must only wake DPD once"
    );
    assert!(bus.in_dpd);

    // Write additional tracks across dates (oldest -> newest) + an active protected track.
    for &(y, m, d, ext) in &[
        (2025u16, 1u8, 2u8, b"gpz".as_slice()),
        (2025, 2, 1, b"gpsl0".as_slice()),
        (2026, 12, 20, b"gpz".as_slice()),
    ] {
        let len = format_track_cpath(y, m, d, ext, &mut cpath);
        lfs.as_mut()
            .with_session(&mut bus, |s| {
                s.ensure_ym_dirs(y, m)?;
                s.append_bytes(&cpath[..len + 1], &chunk)
            })
            .unwrap();
    }

    let free_before = lfs.as_mut().free_bytes(&mut bus).unwrap();
    // Set target watermark 56 KiB above current free space so at least the two oldest
    // 32 KiB files (2025-01-01.gpsl0 and 2025-01-02.gpz) must be evicted FIFO.
    let target_free = free_before + 56 * 1024;
    let protect = [Some((2026u16, 12u8, 20u8))];
    let wakes_evict = bus.wake_transitions;
    let (evicted, free_after) = lfs
        .as_mut()
        .evict_oldest_tracks_until_free(&mut bus, target_free, &protect)
        .unwrap();
    assert_eq!(
        bus.wake_transitions - wakes_evict,
        1,
        "evict_oldest_tracks_until_free must reuse a single DPD session"
    );
    assert_eq!(evicted, 2, "expected 2 oldest files to be evicted FIFO");
    assert!(
        free_after >= target_free,
        "free_after ({}) must reach target_free ({})",
        free_after,
        target_free
    );

    // Verify FIFO order: 2025-01-01 and 2025-01-02 removed, 2025-02-01 and protected 2026-12-20 kept.
    let l1 = format_track_cpath(2025, 1, 1, b"gpsl0", &mut cpath);
    assert!(!lfs.as_mut().exists(&mut bus, &cpath[..l1 + 1]));
    let l2 = format_track_cpath(2025, 1, 2, b"gpz", &mut cpath);
    assert!(!lfs.as_mut().exists(&mut bus, &cpath[..l2 + 1]));
    let l3 = format_track_cpath(2025, 2, 1, b"gpsl0", &mut cpath);
    assert!(lfs.as_mut().exists(&mut bus, &cpath[..l3 + 1]));
    let l4 = format_track_cpath(2026, 12, 20, b"gpz", &mut cpath);
    assert!(lfs.as_mut().exists(&mut bus, &cpath[..l4 + 1]));

    // If watermark exceeds total possible space, eviction stops cleanly without deleting protected file.
    let (evicted2, _) = lfs
        .as_mut()
        .evict_oldest_tracks_until_free(&mut bus, FLASH_TOTAL_BYTES, &protect)
        .unwrap();
    assert_eq!(
        evicted2, 1,
        "only the remaining unprotected 2025-02-01 file should be evicted"
    );
    assert!(
        lfs.as_mut().exists(&mut bus, &cpath[..l4 + 1]),
        "protected active track must never be evicted"
    );
    assert!(bus.in_dpd);
}

#[test]
fn test_v2_timestamp_sanity_guard_rejects_glitched_future_and_past_jumps() {
    use firmware_sim::storage::gpz::TimestampSanityGuard;

    let mut guard = TimestampSanityGuard::new();
    let base_ts = 1_797_638_400u32; // 2026-12-19T00:00:00Z

    // Reject zero, pre-2025, and 2080 sentinel dates before anchor is established.
    assert_eq!(guard.check_and_record(0, 10), None);
    assert_eq!(guard.check_and_record(1_672_531_200, 11), None); // 2023-01-01
    assert_eq!(guard.check_and_record(3_471_724_800, 12), None); // 2080-01-06

    // Valid initial timestamp establishes anchor.
    assert_eq!(guard.check_and_record(base_ts, 100), Some((2026, 12, 19)));
    assert_eq!(
        guard.check_and_record(base_ts + 5, 105),
        Some((2026, 12, 19))
    );

    // Glitched +2 day future jump within 1 second of monotonic time MUST be rejected
    // without advancing the anchor or rolling TODAY_YMD forward.
    assert_eq!(
        guard.check_and_record(base_ts + 2 * 86_400, 106),
        None,
        "glitched +2 day timestamp jump must be rejected"
    );
    // Glitched -2 hour backward jump MUST also be rejected.
    assert_eq!(
        guard.check_and_record(base_ts - 7200, 107),
        None,
        "glitched -2 hour backward jump must be rejected"
    );
    // Subsequent valid point continues smoothly from the unpoisoned anchor.
    assert_eq!(
        guard.check_and_record(base_ts + 10, 110),
        Some((2026, 12, 19))
    );
    // Legitimate midnight rollover with matching monotonic progression succeeds.
    assert_eq!(
        guard.check_and_record(base_ts + 86_400, 100 + 86_400),
        Some((2026, 12, 20))
    );
}

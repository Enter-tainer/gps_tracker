//! Corner cases around the pieces the emulator scenarios cannot reach: the pure
//! battery/rail calculations (the emulator has no battery divider), the UTC
//! date rollover that names the daily GPZ file, and NMEA parsing edge cases
//! (checksums, weak sky, oversized lines).

use firmware_sim::battery::calc::{
    BatteryEma, LowBatteryGuard, VBAT_MV_PER_LSB, adc_raw_to_mv, estimate_battery_level,
};
use firmware_sim::gnss::nmea_stream::{
    FixTracker, GsvSnrTracker, MAX_EPE_2D_FOR_VALID_FIX_M, MAX_HDOP_WITH_EPE_M,
    MIN_HDOP_FOR_VALID_FIX, NMEA_MAX_LEN, NmeaLineBuffer, format_nmea_command, is_fix_quality_good,
    trim_crlf, verify_nmea_sentence,
};
use firmware_sim::power_core::{AcquirePlan, RailCore, RailLease, ReleasePlan};
use firmware_sim::storage::gpz::{
    format_track_cpath, format_year_dir_cpath, format_ym_dir_cpath, two_digits, unix_to_date,
    year_to_digits,
};

fn epoch(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> u32 {
    chrono::NaiveDate::from_ymd_opt(y, mo, d)
        .unwrap()
        .and_hms_opt(h, mi, s)
        .unwrap()
        .and_utc()
        .timestamp() as u32
}

/// Build a valid `$<body>*CS\r\n` sentence.
fn sentence(body: &str) -> Vec<u8> {
    let mut buf = [0u8; NMEA_MAX_LEN];
    let len = format_nmea_command(body.as_bytes(), &mut buf).expect("sentence fits");
    assert_eq!(&buf[len - 2..len], b"\r\n");
    assert_eq!(buf[0], b'$');
    buf[..len].to_vec()
}

// --- battery voltage ---------------------------------------------------------

#[test]
fn battery_adc_scale_clamps_and_dividers() {
    // 12-bit, 0.6 V ref, gain 1/6 -> 0.87890625 mV/LSB.
    assert!((VBAT_MV_PER_LSB - 0.87890625).abs() < f32::EPSILON);
    assert!((adc_raw_to_mv(2048, 2, 1) - 3600.0).abs() < 0.001);
    assert!((adc_raw_to_mv(4095, 1, 1) - 4095.0 * VBAT_MV_PER_LSB).abs() < 0.001);
    // Half the divider ratio halves the voltage.
    assert!((adc_raw_to_mv(2048, 1, 2) - 900.0).abs() < 0.001);
    // Negative raw values (noise under the ADC floor) clamp to zero, never wrap.
    assert_eq!(adc_raw_to_mv(-1, 2, 1), 0.0);
    assert_eq!(adc_raw_to_mv(i16::MIN, 2, 1), 0.0);
    assert_eq!(adc_raw_to_mv(0, 2, 1), 0.0);
}

#[test]
fn battery_level_table_boundaries_and_interpolation() {
    assert_eq!(estimate_battery_level(4300.0), 100.0);
    assert_eq!(estimate_battery_level(4200.0), 100.0);
    assert_eq!(estimate_battery_level(3270.0), 0.0);
    assert_eq!(estimate_battery_level(3000.0), 0.0);

    // Exact table rows.
    assert_eq!(estimate_battery_level(3840.0), 50.0);
    assert_eq!(estimate_battery_level(3610.0), 5.0);
    assert_eq!(estimate_battery_level(3730.0), 20.0);
    // Half way between 50 % (3840 mV) and 55 % (3850 mV).
    assert!((estimate_battery_level(3845.0) - 52.5).abs() < 0.01);
    // Half way between 0 % (3270) and 5 % (3610 i.e. the next row up).
    assert!((estimate_battery_level(3310.0) - 0.58).abs() < 0.1);

    // Monotonic: more voltage never means less charge.
    let mut previous = -1.0;
    for mv in (3200..=4300).step_by(10) {
        let pct = estimate_battery_level(mv as f32);
        assert!(
            pct >= previous,
            "level dropped at {mv} mV: {pct} < {previous}"
        );
        assert!((0.0..=100.0).contains(&pct));
        previous = pct;
    }
}

#[test]
fn battery_ema_slow_and_fast_steps() {
    let mut ema = BatteryEma::new(0.1);
    assert_eq!(ema.update(4000.0), 4000.0);
    // A small step uses the configured alpha (0.1): 0.9 * 4000 + 0.1 * 4005.
    let slow = ema.update(4005.0);
    assert!((slow - 4000.5).abs() < 0.001);
    // >= 80 mV (charger plug/unplug) uses the fast 0.70 alpha.
    let fast = ema.update(4105.0);
    assert!((fast - 4073.65).abs() < 0.01, "fast step was {fast}");
    // Values stay between the previous value and the new sample while converging.
    let next = ema.update(4105.0);
    assert!(next >= fast && next <= 4105.0);
    assert!((ema.current().unwrap() - next).abs() < 0.001);
}

#[test]
fn low_battery_guard_strict_thresholds() {
    let mut guard = LowBatteryGuard::new(2800, 3050);
    assert!(!guard.update(4200.0));
    assert!(!guard.is_low());

    // Threshold is strict `<`: 2800 itself does not trip low-battery.
    let mut at_edge = LowBatteryGuard::new(2800, 3050);
    assert!(!at_edge.update(2800.0));

    // Below threshold enters low-battery and stays latched until >= recovery voltage.
    assert!(guard.update(2790.0));
    assert!(guard.update(3049.0));
    assert!(!guard.update(3050.0));
    assert!(!guard.is_low());
}

#[test]
fn low_battery_guard_seeded_state_and_recovery() {
    let mut guard = LowBatteryGuard::new(2800, 3050);
    guard.seed(true);
    // A seed survives readings between the trip and recovery thresholds.
    assert!(guard.update(3000.0));
    // Recovery releases it.
    assert!(!guard.update(3050.0));
}

// --- power rail --------------------------------------------------------------

#[test]
fn rail_core_disabled_revision_ignores_arbitration() {
    let mut rail = RailCore::new(false, 1000, true);
    assert_eq!(rail.plan_acquire(RailLease::Gps, 0), AcquirePlan::AlreadyOn);
    rail.commit_acquire(RailLease::Gps);
    assert!(rail.is_rail_on());
    assert_eq!(rail.release(RailLease::Gps, 10), ReleasePlan::KeepOn);
    assert!(rail.is_rail_on());
    assert_eq!(
        rail.plan_acquire(RailLease::Oled, 30),
        AcquirePlan::AlreadyOn
    );
}

#[test]
fn rail_core_min_off_window_and_release_plans() {
    let mut rail = RailCore::new(true, 1000, false);
    assert_eq!(
        rail.plan_acquire(RailLease::Gps, 0),
        AcquirePlan::PowerOnAfterWait { wait_ms: 0 }
    );
    rail.commit_acquire(RailLease::Gps);
    rail.commit_acquire(RailLease::Oled);
    assert!(rail.is_gps_held() && rail.is_oled_held());
    // One lease left keeps the rail up.
    assert_eq!(rail.release(RailLease::Gps, 500), ReleasePlan::KeepOn);
    // Last lease: power off at 900 ms, which starts the off window.
    assert_eq!(rail.release(RailLease::Oled, 900), ReleasePlan::PowerOff);
    assert!(!rail.is_rail_on() && !rail.any_lease_held());
    // 300 ms into a 1000 ms window -> 700 ms remain; after the window, no wait.
    assert_eq!(
        rail.plan_acquire(RailLease::Gps, 1200),
        AcquirePlan::PowerOnAfterWait { wait_ms: 700 }
    );
    assert_eq!(
        rail.plan_acquire(RailLease::Gps, 1900),
        AcquirePlan::PowerOnAfterWait { wait_ms: 0 }
    );
    // The discharge delay can push the timestamp later than the release instant.
    rail.record_off_timestamp(1500);
    assert_eq!(
        rail.plan_acquire(RailLease::Gps, 2000),
        AcquirePlan::PowerOnAfterWait { wait_ms: 500 }
    );
}

// --- UTC date rollover (daily GPZ file naming) --------------------------------

#[test]
fn gpz_unix_to_date_rollovers() {
    assert_eq!(unix_to_date(0), Some((1970, 1, 1)));
    // Day boundary: the last second of the 15th and the first of the 16th.
    let last = epoch(2026, 5, 15, 23, 59, 59);
    assert_eq!(unix_to_date(last), Some((2026, 5, 15)));
    assert_eq!(unix_to_date(last + 1), Some((2026, 5, 16)));
    // Month/year boundary.
    let nye = epoch(2026, 12, 31, 23, 59, 59);
    assert_eq!(unix_to_date(nye), Some((2026, 12, 31)));
    assert_eq!(unix_to_date(nye + 1), Some((2027, 1, 1)));
    // Leap day, and the day after it.
    let leap_eve = epoch(2028, 2, 28, 23, 59, 59);
    assert_eq!(unix_to_date(leap_eve), Some((2028, 2, 28)));
    assert_eq!(unix_to_date(leap_eve + 1), Some((2028, 2, 29)));
    assert_eq!(unix_to_date(leap_eve + 86_400), Some((2028, 2, 29)));
    assert_eq!(unix_to_date(leap_eve + 86_401), Some((2028, 3, 1)));
    // A non-leap February must not produce a 29th.
    let feb_2027 = epoch(2027, 2, 28, 23, 59, 59);
    assert_eq!(unix_to_date(feb_2027 + 1), Some((2027, 3, 1)));
    // u32 seconds reach 2106; the conversion must not overflow.
    assert_eq!(unix_to_date(u32::MAX), Some((2106, 2, 7)));
}

#[test]
fn gpz_daily_paths_and_digit_helpers() {
    assert_eq!(year_to_digits(2026), *b"2026");
    assert_eq!(year_to_digits(2000), *b"2000");
    assert_eq!(two_digits(5), *b"05");
    assert_eq!(two_digits(12), *b"12");
    assert_eq!(two_digits(0), *b"00");

    let mut track = [0u8; 32];
    let len = format_track_cpath(2026, 5, 15, b"GPZ", &mut track);
    assert_eq!(&track[..len], b"/2026/05/20260515.GPZ");
    assert_eq!(track[len], 0);

    // A midnight crossing changes only the day digits of the file name.
    let mut next_day = [0u8; 32];
    let len = format_track_cpath(2026, 5, 16, b"GPZ", &mut next_day);
    assert_eq!(&next_day[..len], b"/2026/05/20260516.GPZ");

    // Year/month directories stay valid across a year boundary.
    let mut year_dir = [0u8; 8];
    format_year_dir_cpath(2027, &mut year_dir);
    assert_eq!(&year_dir[..5], b"/2027");
    let mut ym_dir = [0u8; 10];
    format_ym_dir_cpath(2027, 1, &mut ym_dir);
    assert_eq!(&ym_dir[..7], b"/2027/0");
}

// --- NMEA parsing corner cases -----------------------------------------------

#[test]
fn nmea_checksum_and_trim_corners() {
    let gga = sentence("GPGGA,120000.00,3054.4440,N,10100.0000,E,1,08,1.0,3600.0,M,0.0,M,,");
    assert!(verify_nmea_sentence(&gga));
    assert_eq!(trim_crlf(&gga), &gga[..gga.len() - 2]);
    assert_eq!(trim_crlf(b"abc\r\n"), b"abc");
    assert_eq!(trim_crlf(b"abc\n"), b"abc");
    assert_eq!(trim_crlf(b"abc"), b"abc");

    // Flip one checksum nibble: the sentence must be rejected.
    let mut bad = gga.clone();
    let star = bad.iter().position(|&b| b == b'*').unwrap();
    bad[star + 1] = if bad[star + 1] == b'0' { b'1' } else { b'0' };
    assert!(!verify_nmea_sentence(&bad));
    // No checksum field at all.
    assert!(!verify_nmea_sentence(b"$GPGGA,120000.00,1,2,3\r\n"));
    // Empty input.
    assert!(!verify_nmea_sentence(b""));
}

#[test]
fn nmea_line_buffer_oversize_drops_only_that_line() {
    let mut buffer = NmeaLineBuffer::new();
    // One byte short of the limit still fits.
    assert!(buffer.push_byte(b'$').is_none());
    for _ in 0..NMEA_MAX_LEN - 2 {
        assert!(buffer.push_byte(b'A').is_none());
    }
    assert!(buffer.push_byte(b'\n').is_some());

    // Overflow resets the buffer; the next '$' starts a clean sentence.
    assert!(buffer.push_byte(b'$').is_none());
    for _ in 0..NMEA_MAX_LEN {
        assert!(buffer.push_byte(b'B').is_none());
    }
    assert!(
        buffer.push_byte(b'\n').is_none(),
        "oversized line must be dropped"
    );
    let line = sentence("GPGGA,120000.00,3054.4440,N,10100.0000,E,1,08,1.0,3600.0,M,0.0,M,,");
    for &byte in line.iter().take(line.len() - 1) {
        buffer.push_byte(byte);
    }
    let parsed = buffer
        .push_byte(b'\n')
        .expect("line survives the previous overflow");
    assert_eq!(parsed, &line[..line.len() - 2]);
}

#[test]
fn fix_quality_rejects_bad_inputs() {
    // No position, too few satellites, non-finite or non-positive HDOP.
    assert!(!is_fix_quality_good(false, 1.0, 8, None));
    assert!(!is_fix_quality_good(true, 1.0, 3, None));
    assert!(!is_fix_quality_good(true, 0.0, 8, None));
    assert!(!is_fix_quality_good(true, f32::NAN, 8, None));
    assert!(is_fix_quality_good(true, MIN_HDOP_FOR_VALID_FIX, 4, None));
    assert!(!is_fix_quality_good(
        true,
        MIN_HDOP_FOR_VALID_FIX + 0.01,
        20,
        None
    ));
    // With a horizontal-accuracy estimate the HDOP limit relaxes to 3.5 and the
    // EPE itself must be finite, non-negative and <= 15 m.
    assert!(is_fix_quality_good(
        true,
        MAX_HDOP_WITH_EPE_M,
        8,
        Some(MAX_EPE_2D_FOR_VALID_FIX_M)
    ));
    assert!(!is_fix_quality_good(
        true,
        1.0,
        8,
        Some(MAX_EPE_2D_FOR_VALID_FIX_M + 0.1)
    ));
    assert!(!is_fix_quality_good(true, 1.0, 8, Some(f32::NAN)));
    assert!(!is_fix_quality_good(true, 1.0, 8, Some(-1.0)));
}

#[test]
fn fix_tracker_weak_sky_and_invalid_fix() {
    let mut tracker = FixTracker::new();
    let gga_invalid =
        sentence("GPGGA,120000.00,3054.4440,N,10100.0000,E,0,08,1.0,3600.0,M,0.0,M,,");
    let rmc_inactive = sentence("GPRMC,120000.00,V,3054.4440,N,10100.0000,E,0.0,0.0,150526,,,A");
    tracker.feed_line(&gga_invalid, 1_000);
    tracker.feed_line(&rmc_inactive, 1_000);
    assert!(!tracker.gga_fix_valid);
    assert!(!tracker.rmc_active);
    assert!(!tracker.is_fresh_fix_ok(1_500, None, 0.0, false));

    // A valid pair fixes the position.
    let gga = sentence("GPGGA,120000.00,3054.4440,N,10100.0000,E,1,08,1.0,3600.0,M,0.0,M,,");
    let rmc = sentence("GPRMC,120000.00,A,3054.4440,N,10100.0000,E,0.0,0.0,150526,,,A");
    tracker.feed_line(&gga, 2_000);
    tracker.feed_line(&rmc, 2_000);
    assert!(tracker.is_fresh_fix_ok(2_500, None, 0.0, false));
    // Stale data (GGA/RMC older than the freshness window) is not a fix.
    assert!(!tracker.is_fresh_fix_ok(2_500 + 20_000, None, 0.0, false));

    // A weak sky never counts as strong satellites for the sniff.
    let mut gsv = GsvSnrTracker::new();
    // One sentence, four satellites, all below the 22 dB threshold. PRNs must be
    // distinct: a later sentence overwrites the SNR of the same PRN.
    let weak = sentence("GPGSV,1,1,04,01,000,090,10,02,090,180,15,03,180,270,8,04,270,000,12");
    assert!(gsv.feed_sentence(&weak, 100));
    let (strong, max_snr) = gsv.count_strong(22, 200);
    assert_eq!(strong, 0, "weak satellites must not count as strong");
    assert_eq!(max_snr, 15);
    // Strong sky does.
    let line = sentence("GPGSV,1,1,04,01,000,090,55,02,090,180,60,03,180,270,58,04,270,000,52");
    gsv.feed_sentence(&line, 300);
    let (strong, max_snr) = gsv.count_strong(22, 400);
    assert!(strong >= 4, "strong sky counted {strong}");
    assert_eq!(max_snr, 60);
    // The tracker expires stale satellites.
    let (strong, max_snr) = gsv.count_strong(22, 400 + 10_000);
    assert_eq!((strong, max_snr), (0, 0));
}

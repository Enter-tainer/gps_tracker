//! End-to-end host tests for the BLE Mux v2 NMEA tap (passive + active modes).

use firmware_sim::ble_mux::parse_telemetry_req;
use firmware_sim::gnss::caps::L76K_CAPS;
use firmware_sim::gnss::nmea_stream::NmeaLineBuffer;
use firmware_sim::gnss::nmea_tap::{
    NmeaTap, TAP_FRAME_MAX, TAP_MASK_ALL, TAP_MASK_DEFAULT, TAP_MASK_GGA, TAP_MASK_GSA,
    TAP_MASK_GSV, TAP_MASK_PQTMEPE, TAP_MASK_RMC, TAP_MAX_LINE, TAP_MAX_SECONDS, TAP_QUEUE_DEPTH,
    line_matches, sanitize_mask,
};
use firmware_sim::gnss::state_machine::{STILLNESS_SLEEP_SECS, SmAction, SmCore, SmState};

fn sentence(body: &str) -> String {
    let mut checksum = 0u8;
    for b in body.bytes() {
        checksum ^= b;
    }
    format!("${body}*{checksum:02X}\r\n")
}

fn gsv(talker: &str, in_view: u8, sats: &[(u16, u8, u16, u8)]) -> String {
    let mut body = format!("{talker}GSV,{},1,{in_view}", sats.len().div_ceil(4));
    for (prn, elev, az, snr) in sats {
        body.push_str(&format!(",{prn},{elev},{az},{snr}"));
    }
    for _ in sats.len()..4 {
        body.push_str(",,,");
    }
    sentence(&body)
}

fn gga(fix_quality: u8, sats: u8, hdop: &str) -> String {
    sentence(&format!(
        "GPGGA,120000.00,3054.4440,N,10100.0000,E,{fix_quality},{sats:02},{hdop},3600.0,M,0.0,M,,"
    ))
}

fn rmc() -> String {
    sentence("GPRMC,120000.00,A,3054.4440,N,10100.0000,E,15.6,45.0,150526,,,A")
}

fn gsa() -> String {
    sentence("GPGSA,A,3,01,02,03,04,05,06,07,08,,,,,1.8,1.0,1.5")
}

fn pqtmepe() -> String {
    sentence("PQTMEPE,2,3.1,2.8,4.2,4.2,5.9")
}

struct TapHost {
    tap: NmeaTap,
    line_buf: NmeaLineBuffer,
    wire: Vec<u8>,
}

impl TapHost {
    fn new() -> Self {
        Self {
            tap: NmeaTap::new(),
            line_buf: NmeaLineBuffer::new(),
            wire: Vec::new(),
        }
    }

    fn feed_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if let Some(line) = self.line_buf.push_byte(b) {
                let mut copy = [0u8; TAP_MAX_LINE];
                let n = line.len();
                copy[..n].copy_from_slice(line);
                if self.tap.offer(&copy[..n]) {
                    let mut frame = [0u8; TAP_FRAME_MAX];
                    while let Some(flen) = self.tap.pop_into(&mut frame) {
                        self.wire.extend_from_slice(&frame[..flen]);
                    }
                }
            }
        }
    }

    fn take_lines(&mut self) -> Vec<String> {
        let text = String::from_utf8(std::mem::take(&mut self.wire)).expect("valid UTF-8");
        text.lines().map(String::from).collect()
    }
}

#[test]
fn off_by_default_emits_zero_bytes() {
    let mut host = TapHost::new();
    assert!(!host.tap.is_forwarding());
    assert!(!host.tap.is_wake_active(0));
    let stream = format!(
        "{}{}{}",
        gsv("GP", 4, &[(1, 45, 90, 42)]),
        gga(1, 8, "0.9"),
        pqtmepe()
    );
    host.feed_bytes(stream.as_bytes());
    assert!(host.take_lines().is_empty());
    assert_eq!(host.tap.counters(), (0, 0));
}

#[test]
fn passive_mode_forwards_selected_sentences_without_holding_gps_awake() {
    let mut host = TapHost::new();
    let (mask, wake) = host.tap.configure(TAP_MASK_DEFAULT, 0, 1_000);
    assert_eq!(mask, TAP_MASK_DEFAULT);
    assert!(!wake);
    assert!(host.tap.is_forwarding());
    assert!(!host.tap.is_wake_active(1_000));

    let stream = format!(
        "{}{}{}{}{}",
        gsv("GP", 4, &[(2, 60, 120, 44), (5, 30, 210, 38)]),
        gga(1, 10, "0.8"),
        rmc(),
        gsa(),
        pqtmepe()
    );
    host.feed_bytes(stream.as_bytes());
    let lines = host.take_lines();
    // TAP_MASK_DEFAULT = GSV | GGA | RMC | PQTMEPE (GSA filtered out)
    assert_eq!(lines.len(), 4);
    assert!(lines[0].starts_with("$GPGSV,"));
    assert!(lines[1].starts_with("$GPGGA,"));
    assert!(lines[2].starts_with("$GPRMC,"));
    assert!(lines[3].starts_with("$PQTMEPE,"));

    // Verify passive mode NEVER prevents stillness sleep in SmCore!
    let mut sm = SmCore::new(&L76K_CAPS);
    sm.state = SmState::S3Tracking;
    sm.moving = false;
    sm.tap_awake = host.tap.is_wake_active(2_000);
    assert!(!sm.tap_awake);

    let mut slept = false;
    for t in 0..(STILLNESS_SLEEP_SECS + 5) {
        sm.tap_awake = host.tap.is_wake_active(2_000 + (t as u64) * 1000);
        if matches!(
            sm.tick_1s_ex(true, 0.0, true, true, false),
            SmAction::PowerOffGps { .. }
        ) {
            slept = true;
            break;
        }
    }
    assert!(
        slept,
        "passive tap must never keep GPS awake during stillness"
    );
}

#[test]
fn active_mode_wakes_sleeping_gps_and_reverts_to_passive_after_expiry() {
    let mut tap = NmeaTap::new();
    let mut sm = SmCore::new(&L76K_CAPS);
    sm.state = SmState::S2Sleep;
    sm.moving = false;

    // Host requests active 60s wake via OP_SET_TELEMETRY.
    let req = parse_telemetry_req(&[10, TAP_MASK_DEFAULT, 60, 0]).unwrap();
    let (mask, wake) = tap.configure(req.nmea_mask, req.nmea_wake_s, 10_000);
    assert_eq!(mask, TAP_MASK_DEFAULT);
    assert!(wake);
    assert!(tap.is_wake_active(10_000));

    // Wakes from S2Sleep immediately.
    let action = sm.on_tap_wake();
    assert!(matches!(action, SmAction::PowerOnGps { .. }));
    assert!(sm.is_awake());

    // Holds GPS awake while lease is unexpired.
    sm.state = SmState::S3Tracking;
    for sec in 0..59u64 {
        let now = 10_000 + sec * 1000;
        sm.tap_awake = tap.is_wake_active(now);
        assert!(sm.tap_awake);
        assert!(matches!(
            sm.tick_1s_ex(true, 0.0, true, true, false),
            SmAction::None
        ));
    }

    // At 60s expiry, wake lease drops to false, while passive forwarding remains armed!
    let after = 10_000 + 60_000;
    assert!(!tap.is_wake_active(after));
    assert!(tap.is_forwarding());

    let mut slept = false;
    for sec in 0..(STILLNESS_SLEEP_SECS + 5) {
        let now = after + (sec as u64) * 1000;
        sm.tap_awake = tap.is_wake_active(now);
        if matches!(
            sm.tick_1s_ex(true, 0.0, true, true, false),
            SmAction::PowerOffGps { .. }
        ) {
            slept = true;
            break;
        }
    }
    assert!(slept, "receiver must sleep after active wake lease expires");
}

#[test]
fn clear_wake_lease_keeps_passive_forwarding_while_disable_stops_all() {
    let mut tap = NmeaTap::new();
    tap.configure(TAP_MASK_ALL, TAP_MAX_SECONDS + 500, 1_000);
    assert!(tap.is_wake_active(1_000 + (TAP_MAX_SECONDS as u64) * 1000 - 1));
    assert!(!tap.is_wake_active(1_000 + (TAP_MAX_SECONDS as u64) * 1000));

    tap.configure(TAP_MASK_ALL, 120, 5_000);
    tap.clear_wake_lease();
    assert!(!tap.is_wake_active(5_000));
    assert!(tap.is_forwarding());

    tap.disable();
    assert!(!tap.is_forwarding());
    assert!(!tap.is_wake_active(5_000));
    assert_eq!(sanitize_mask(0xE0), 0);
    assert_eq!(sanitize_mask(0xFF), TAP_MASK_ALL);
    assert!(line_matches(
        b"$PQTMEPE,2,3.1,2.8,4.2,4.2,5.9*00",
        TAP_MASK_PQTMEPE
    ));
    assert!(!line_matches(
        b"$PQTMEPE,2,3.1,2.8,4.2,4.2,5.9*00",
        TAP_MASK_GSV
    ));
}

#[test]
fn backpressure_drops_oldest_and_preserves_newest_exact_bytes() {
    let mut tap = NmeaTap::new();
    tap.configure(TAP_MASK_GSV, 0, 0);

    for i in 0..(TAP_QUEUE_DEPTH + 10) {
        let line = format!("$GPGSV,1,1,01,{:02},45,180,40*00", i + 1);
        assert!(line_matches(line.as_bytes(), TAP_MASK_GSV));
        assert!(tap.offer(line.as_bytes()));
    }

    let (forwarded, dropped) = tap.counters();
    assert_eq!(forwarded as usize, TAP_QUEUE_DEPTH + 10);
    assert_eq!(dropped, 10);

    let mut frame = [0u8; TAP_FRAME_MAX];
    let first_len = tap.pop_into(&mut frame).unwrap();
    let first = std::str::from_utf8(&frame[..first_len]).unwrap();
    assert_eq!(first, "$GPGSV,1,1,01,11,45,180,40*00\r\n");

    let mut count = 1usize;
    let mut last = String::new();
    while let Some(n) = tap.pop_into(&mut frame) {
        last = std::str::from_utf8(&frame[..n]).unwrap().to_string();
        count += 1;
    }
    assert_eq!(count, TAP_QUEUE_DEPTH);
    assert_eq!(
        last,
        format!("$GPGSV,1,1,01,{:02},45,180,40*00\r\n", TAP_QUEUE_DEPTH + 10)
    );
}

#[test]
fn v1_and_v2_multi_constellation_sentences_pass_verbatim() {
    let mut host = TapHost::new();
    host.tap.configure(
        TAP_MASK_GSV | TAP_MASK_GGA | TAP_MASK_RMC | TAP_MASK_GSA,
        0,
        0,
    );
    let stream = format!(
        "{}{}{}{}{}{}{}{}",
        gsv("GP", 4, &[(2, 67, 229, 45), (193, 48, 180, 36)]),
        gsv("GL", 2, &[(65, 54, 120, 39)]),
        gsv("GA", 2, &[(11, 61, 30, 42)]),
        gsv("GB", 2, &[(30, 74, 259, 46)]),
        gsv("BD", 2, &[(10, 50, 200, 41)]),
        gga(1, 14, "0.7"),
        rmc(),
        gsa()
    );
    host.feed_bytes(stream.as_bytes());
    let lines = host.take_lines();
    assert_eq!(lines.len(), 8);
    assert!(lines.iter().any(|l| l.starts_with("$GBGSV,")));
    assert!(lines.iter().any(|l| l.starts_with("$BDGSV,")));
    assert!(lines.iter().any(|l| l.starts_with("$GAGSV,")));
    assert!(lines.iter().any(|l| l.starts_with("$GLGSV,")));
}

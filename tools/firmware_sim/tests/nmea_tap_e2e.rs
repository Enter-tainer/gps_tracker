//! End-to-end host test for the opt-in NMEA tap (`CMD_NMEA_STREAM`, `0x12`).
//!
//! It runs the firmware's own modules: the protocol request decoder, the
//! `NmeaLineBuffer` framing the receiver's byte stream, the `NmeaTap` filter and
//! queue, and the wire framing the BLE drain emits. The host side of this test
//! does exactly what the web panel will do: send the request, collect the raw
//! NMEA text, split it into sentences and compute C/N0 from `$xxGSV`.
//!
//! Covered here:
//! * the tap is off (no bytes at all) until a host enables it;
//! * the mask selects sentences and nothing else is forwarded;
//! * the stream is byte-exact (`sentence + \r\n`), including a 128-byte line;
//! * the window expires on its own;
//! * a stalled host drops the oldest sentences instead of growing or blocking;
//! * the same path works for the v1 (L76K, GPS+BDS+GLONASS) and the v2
//!   (LC76G-PA, GPS+GLONASS+Galileo+BDS+QZSS) sentence sets.

use firmware_sim::gnss::caps::L76K_CAPS;
use firmware_sim::gnss::state_machine::{SmAction, SmCore, SmState, STILLNESS_SLEEP_SECS};
use firmware_sim::gnss::nmea_stream::NmeaLineBuffer;
use firmware_sim::gnss::nmea_tap::{
    line_matches, normalize_mask, parse_request, NmeaTap, TapRequest, TAP_DEFAULT_SECONDS,
    TAP_FRAME_MAX, TAP_MASK_ALL, TAP_MASK_DEFAULT, TAP_MASK_GGA, TAP_MASK_GSA, TAP_MASK_GSV,
    TAP_MASK_RMC, TAP_QUEUE_DEPTH, TAP_MAX_LINE,
};

// =========================================================================
// Host side: what the web panel does with the stream
// =========================================================================

/// The BLE `CMD_NMEA_STREAM` payload: `[on][mask][seconds: u16 LE]`.
fn req(on: bool, mask: u8, seconds: u16) -> [u8; 4] {
    let [lo, hi] = seconds.to_le_bytes();
    [u8::from(on), mask, lo, hi]
}

/// A complete NMEA sentence (with checksum and `\r\n`).
fn sentence(body: &str) -> String {
    let mut checksum = 0u8;
    for b in body.bytes() {
        checksum ^= b;
    }
    format!("${body}*{checksum:02X}\r\n")
}

/// One `$xxGSV` sentence carrying up to four satellites.
fn gsv(talker: &str, in_view: u8, sats: &[(u16, u8, u16, u8)]) -> String {
    let mut body = format!(
        "{talker}GSV,{},{},{in_view}",
        (sats.len() + 3) / 4.max(1),
        1
    );
    for (prn, elev, az, snr) in sats {
        body.push_str(&format!(",{prn},{elev},{az},{snr}"));
    }
    // Pad the last sentence with empty fields so every group has four positions.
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

/// The receiver's byte stream plus the tap, wired the way the firmware wires them.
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

    /// The BLE `CMD_NMEA_STREAM` payload, decoded by the firmware's own parser.
    fn request(&mut self, payload: &[u8], now_ms: u64) -> bool {
        let Some(req) = parse_request(payload) else {
            return false;
        };
        if req.on {
            self.tap.enable(req.mask, req.seconds, now_ms);
        } else {
            self.tap.disable();
        }
        true
    }

    /// Feed raw receiver bytes, exactly as the GNSS read loop does.
    fn feed_bytes(&mut self, bytes: &[u8], now_ms: u64) {
        for &b in bytes {
            if let Some(line) = self.line_buf.push_byte(b) {
                // The line borrows the buffer; copy it out before touching `self`.
                let mut line_buf = [0u8; TAP_MAX_LINE];
                let n = line.len();
                line_buf[..n].copy_from_slice(line);
                self.drain_line(&line_buf[..n], now_ms);
            }
        }
    }

    fn drain_line(&mut self, line: &[u8], now_ms: u64) {
        self.tap.offer(line, now_ms);
        let mut frame = [0u8; TAP_FRAME_MAX];
        while let Some(len) = self.tap.pop_into(&mut frame) {
            self.wire.extend_from_slice(&frame[..len]);
        }
    }

    /// The host's view: one string per received line (CRLF stripped).
    fn lines(&self) -> Vec<String> {
        String::from_utf8(self.wire.clone())
            .expect("tap frames are UTF-8 NMEA")
            .split('\n')
            .filter(|l| !l.is_empty())
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect()
    }
}

/// `(prn, elevation, azimuth, C/N0)` for every satellite in one `$xxGSV`.
fn parse_gsv(line: &str) -> Vec<(u16, u8, u16, u8)> {
    let body = line.trim_start_matches('$');
    let body = body.split('*').next().unwrap_or(body);
    let fields: Vec<&str> = body.split(',').collect();
    let mut out = Vec::new();
    let mut i = 4;
    while i + 3 < fields.len() {
        if let (Ok(prn), Ok(elev), Ok(az), Ok(snr)) = (
            fields[i].parse::<u16>(),
            fields[i + 1].parse::<u8>(),
            fields[i + 2].parse::<u16>(),
            fields[i + 3].parse::<u8>(),
        ) {
            out.push((prn, elev, az, snr));
        }
        i += 4;
    }
    out
}

// =========================================================================
// 1. Off by default
// =========================================================================

#[test]
fn tap_forwards_nothing_until_a_host_enables_it() {
    let mut host = TapHost::new();
    let bytes = format!(
        "{}{}{}{}",
        gga(1, 8, "1.0"),
        rmc(),
        gsa(),
        gsv("GP", 8, &[(1, 45, 120, 44), (2, 30, 240, 40), (3, 60, 10, 46), (4, 15, 200, 33)])
    );

    for t in 0..60u64 {
        host.feed_bytes(bytes.as_bytes(), t * 1000);
        assert!(!host.tap.is_on(t * 1000), "tap must stay off");
    }

    assert!(host.wire.is_empty(), "an off tap must not emit a single byte");
    assert_eq!(host.tap.counters(), (0, 0));
}

#[test]
fn empty_request_is_rejected_and_never_enables() {
    assert_eq!(parse_request(&[]), None);

    let mut host = TapHost::new();
    assert!(!host.request(&[], 0));
    host.feed_bytes(gsv("GP", 4, &[(1, 45, 120, 44)]).as_bytes(), 0);
    assert!(host.wire.is_empty());
    assert_eq!(host.tap.counters(), (0, 0));
}

// =========================================================================
// 2. Mask selection
// =========================================================================

#[test]
fn gsv_mask_forwards_only_gsv_sentences() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GSV, 60), 0));

    let all = format!(
        "{}{}{}{}{}",
        gga(1, 8, "1.0"),
        rmc(),
        gsa(),
        pqtmepe(),
        gsv("GP", 4, &[(1, 45, 120, 44), (2, 30, 240, 40), (3, 60, 10, 46), (4, 15, 200, 33)])
    );
    host.feed_bytes(all.as_bytes(), 0);

    let lines = host.lines();
    assert_eq!(lines.len(), 1, "only the GSV sentence is selected: {lines:?}");
    assert!(lines[0].starts_with("$GPGSV,"));
    assert_eq!(parse_gsv(&lines[0]).len(), 4);
}

#[test]
fn default_mask_forwards_gsv_and_gga_only() {
    let mut host = TapHost::new();
    // A lone `[1]` takes the default mask and the default window.
    assert!(host.request(&[1], 0));
    assert_eq!(host.tap.counters(), (0, 0));

    let rx = format!("{}{}{}{}", gga(1, 8, "1.0"), rmc(), gsa(), gsv("GP", 4, &[(1, 45, 120, 44)]));
    host.feed_bytes(rx.as_bytes(), 0);

    let lines = host.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("$GPGGA,"));
    assert!(lines[1].starts_with("$GPGSV,"));
}

#[test]
fn full_mask_forwards_every_supported_sentence() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_ALL, 60), 0));

    let rx = format!("{}{}{}{}", gga(1, 8, "1.0"), rmc(), gsa(), gsv("GP", 4, &[(1, 45, 120, 44)]));
    host.feed_bytes(rx.as_bytes(), 0);

    let lines = host.lines();
    let heads: Vec<&str> = lines.iter().map(|l| &l[3..6]).collect();
    assert_eq!(heads, vec!["GGA", "RMC", "GSA", "GSV"]);
    assert!(!lines.iter().any(|l| l.contains("PQTMEPE")), "EPE is not a tap sentence");
}

#[test]
fn mask_clamping_and_normalisation() {
    assert_eq!(normalize_mask(0), TAP_MASK_DEFAULT);
    assert_eq!(normalize_mask(0xF0), TAP_MASK_DEFAULT);
    assert_eq!(normalize_mask(TAP_MASK_GSA), TAP_MASK_GSA);
    assert_eq!(normalize_mask(TAP_MASK_ALL | 0xF0), TAP_MASK_ALL);

    assert!(line_matches(b"$GPGSV,1,1,01,01,45,120,44", TAP_MASK_GSV));
    assert!(line_matches(b"$GBGSV,1,1,01,01,45,120,44", TAP_MASK_GSV));
    assert!(line_matches(b"$GPGGA,120000.00,,,", TAP_MASK_GGA));
    assert!(line_matches(b"$GPRMC,120000.00,A,,,", TAP_MASK_RMC));
    assert!(line_matches(b"$GNGSA,A,3,01,,,", TAP_MASK_GSA));
    assert!(!line_matches(b"$PQTMEPE,2,3.1,2.8,4.2,4.2,5.9", TAP_MASK_ALL));
    assert!(!line_matches(b"$GPTXT,hello", TAP_MASK_ALL));
    assert!(!line_matches(b"GSV,1,1,01,01,45,120,44", TAP_MASK_GSV));
    assert!(!line_matches(b"$GPGSV1,1,01,01,45,120,44", TAP_MASK_GSV));
}

// =========================================================================
// 3. Wire framing
// =========================================================================

#[test]
fn forwarded_sentence_is_byte_exact() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GSV, 60), 0));

    let line = gsv("GP", 4, &[(7, 51, 229, 37), (9, 56, 221, 39), (10, 56, 301, 38), (12, 17, 251, 33)]);
    let expected = line.trim_end_matches("\r\n").to_string();
    host.feed_bytes(line.as_bytes(), 0);

    assert_eq!(host.wire, format!("{expected}\r\n").into_bytes());
}

#[test]
fn maximum_length_sentence_survives_intact() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GGA, 60), 0));

    // 127 bytes is the longest `NmeaLineBuffer` can deliver (128 minus the CR),
    // and a frame adds exactly the CRLF back.
    let mut line = format!("$GPGGA,{}", "1".repeat(200));
    line.truncate(127);
    assert_eq!(line.len(), 127);
    host.feed_bytes(format!("{line}\r\n").as_bytes(), 0);

    assert_eq!(host.wire.len(), 129, "one frame is sentence + CRLF");
    assert_eq!(host.lines(), vec![line]);
}

#[test]
fn over_long_sentence_is_dropped_not_truncated() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GGA, 60), 0));

    // The framing layer resets on an over-long line, so nothing reaches the tap
    // and no half sentence can ever be emitted.
    let long = format!("$GPGGA,{}*00\r\n", "1".repeat(200));
    host.feed_bytes(long.as_bytes(), 0);
    assert!(host.wire.is_empty());
    assert_eq!(host.tap.counters(), (0, 0));

    // A direct caller longer than a frame can carry is counted as dropped.
    let mut over = [b'1'; TAP_MAX_LINE + 1];
    over[0] = b'$';
    over[3] = b'G';
    over[4] = b'G';
    over[5] = b'A';
    over[6] = b',';
    assert!(!host.tap.offer(&over, 0));
    assert_eq!(host.tap.counters(), (0, 1));
}

// =========================================================================
// 4. Expiry
// =========================================================================

#[test]
fn window_expires_on_its_own() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GSV, 5), 0));

    host.feed_bytes(gsv("GP", 4, &[(1, 45, 120, 44)]).as_bytes(), 4_000);
    assert_eq!(host.lines().len(), 1);
    assert!(host.tap.is_on(4_999));

    // The window closes exactly at `seconds`, without the host asking.
    host.feed_bytes(gsv("GP", 4, &[(1, 45, 120, 44)]).as_bytes(), 5_000);
    assert!(!host.tap.is_on(5_000));
    assert_eq!(host.lines().len(), 1, "nothing after the window");
    assert_eq!(host.tap.counters(), (1, 0));
}

#[test]
fn explicit_off_stops_immediately() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GSV, 600), 0));
    host.feed_bytes(gsv("GP", 4, &[(1, 45, 120, 44)]).as_bytes(), 1_000);
    assert_eq!(host.lines().len(), 1);

    assert!(host.request(&[0], 2_000));
    host.feed_bytes(gsv("GP", 4, &[(1, 45, 120, 44)]).as_bytes(), 3_000);
    assert_eq!(host.lines().len(), 1, "off wins over the long window");
}

#[test]
fn request_defaults_and_clamps() {
    assert_eq!(
        parse_request(&[0]),
        Some(TapRequest {
            on: false,
            mask: TAP_MASK_DEFAULT,
            seconds: TAP_DEFAULT_SECONDS,
        })
    );
    assert_eq!(parse_request(&req(true, TAP_MASK_GSA, 0)).unwrap().seconds, 1);
    assert_eq!(parse_request(&[1, TAP_MASK_GSA, 0xFF, 0xFF]).unwrap().seconds, 600);
    assert_eq!(parse_request(&[1, 0xF3]).unwrap().mask, TAP_MASK_DEFAULT);
}

// =========================================================================
// 5. Backpressure
// =========================================================================

#[test]
fn stalled_host_drops_the_oldest_sentences() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GSV, 600), 0));

    // Feed more sentences than the queue holds without draining it.
    for prn in 1..=(TAP_QUEUE_DEPTH as u16 + 8) {
        let line = gsv("GP", 4, &[(prn, 45, 120, 44)]);
        for &b in line.as_bytes() {
            if let Some(l) = host.line_buf.push_byte(b) {
                host.tap.offer(l, 0);
            }
        }
    }
    assert_eq!(
        host.tap.counters(),
        (TAP_QUEUE_DEPTH as u32 + 8, 8),
        "every sentence is offered, the eight oldest are dropped"
    );

    // Draining now yields exactly the newest `TAP_QUEUE_DEPTH` sentences, in order.
    let mut frame = [0u8; TAP_FRAME_MAX];
    let mut prns = Vec::new();
    while let Some(len) = host.tap.pop_into(&mut frame) {
        let text = String::from_utf8(frame[..len].to_vec()).unwrap();
        prns.push(parse_gsv(&text)[0].0);
    }
    assert_eq!(prns.len(), TAP_QUEUE_DEPTH);
    assert_eq!(prns.first().copied(), Some(9));
    assert_eq!(prns.last().copied(), Some(TAP_QUEUE_DEPTH as u16 + 8));
}

// =========================================================================
// 6. v1 / v2 receiver sentence sets
// =========================================================================

/// v1 board: Quectel L76K, GPS + BDS + GLONASS (`$PCAS04,7`), 1 Hz fix.
fn feed_v1_track(host: &mut TapHost, seconds: u64) {
    for t in 0..seconds {
        let now_ms = t * 1000;
        host.feed_bytes(gga(1, 10, "0.9").as_bytes(), now_ms);
        host.feed_bytes(rmc().as_bytes(), now_ms);
        host.feed_bytes(gsv("GP", 8, &[(2, 37, 229, 37), (5, 51, 192, 37)]).as_bytes(), now_ms);
        host.feed_bytes(gsv("GB", 6, &[(30, 60, 259, 43), (31, 12, 100, 28)]).as_bytes(), now_ms);
        host.feed_bytes(gsv("GL", 6, &[(65, 40, 120, 33), (66, 20, 300, 30)]).as_bytes(), now_ms);
    }
}

/// v2 board: Quectel LC76G-PA, GPS + GLONASS + Galileo + BDS + QZSS, 8 s sniff.
fn feed_v2_track(host: &mut TapHost, seconds: u64) {
    for t in 0..seconds {
        let now_ms = t * 1000;
        host.feed_bytes(gga(1, 14, "0.8").as_bytes(), now_ms);
        host.feed_bytes(rmc().as_bytes(), now_ms);
        host.feed_bytes(gsa().as_bytes(), now_ms);
        host.feed_bytes(pqtmepe().as_bytes(), now_ms);
        host.feed_bytes(gsv("GP", 8, &[(2, 37, 229, 45), (5, 51, 192, 43)]).as_bytes(), now_ms);
        host.feed_bytes(gsv("GL", 8, &[(65, 40, 120, 38), (66, 20, 300, 35)]).as_bytes(), now_ms);
        host.feed_bytes(gsv("GA", 6, &[(11, 60, 30, 41), (12, 25, 150, 36)]).as_bytes(), now_ms);
        host.feed_bytes(gsv("GB", 8, &[(30, 60, 259, 43), (31, 12, 100, 28)]).as_bytes(), now_ms);
        host.feed_bytes(gsv("GQ", 4, &[(193, 70, 180, 26)]).as_bytes(), now_ms);
    }
}

#[test]
fn v1_l76k_stream_round_trips_with_cn0() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_GSV | TAP_MASK_GGA, 120), 0));

    feed_v1_track(&mut host, 30);
    let lines = host.lines();

    // 30 s x (1 GGA + 3 GSV) = 120 frames.
    assert_eq!(lines.len(), 120);
    assert_eq!(lines.iter().filter(|l| l.contains("GGA")).count(), 30);
    assert_eq!(lines.iter().filter(|l| l.contains("GSV")).count(), 90);

    // C/N0 is exactly what the receiver reported, one sentence per constellation.
    let gp = lines.iter().find(|l| l.starts_with("$GPGSV")).unwrap();
    assert_eq!(parse_gsv(gp), vec![(2, 37, 229, 37), (5, 51, 192, 37)]);
    let gb = lines.iter().find(|l| l.starts_with("$GBGSV")).unwrap();
    assert_eq!(parse_gsv(gb), vec![(30, 60, 259, 43), (31, 12, 100, 28)]);
    let gl = lines.iter().find(|l| l.starts_with("$GLGSV")).unwrap();
    assert_eq!(parse_gsv(gl), vec![(65, 40, 120, 33), (66, 20, 300, 30)]);

    // The host-side metric the panel will show: mean C/N0 of high-elevation satellites.
    let mean_high: f32 = {
        let sats: Vec<(u16, u8, u16, u8)> = lines.iter().flat_map(|l| parse_gsv(l)).collect();
        let high: Vec<f32> = sats.iter().filter(|s| s.1 >= 45).map(|s| s.3 as f32).collect();
        high.iter().sum::<f32>() / high.len() as f32
    };
    // High-elevation satellites here: GP 5 (elev 51, C/N0 37) and GB 30
    // (elev 60, C/N0 43), so the panel's headline number is 40.0 dB-Hz.
    assert!((mean_high - 40.0).abs() < 0.01, "mean high C/N0 {mean_high}");
}

#[test]
fn v2_lc76g_stream_round_trips_with_cn0() {
    let mut host = TapHost::new();
    assert!(host.request(&req(true, TAP_MASK_ALL, 120), 0));

    feed_v2_track(&mut host, 20);
    let lines = host.lines();

    // 20 s x (1 GGA + 1 RMC + 1 GSA + 5 GSV) = 160 frames.
    assert_eq!(lines.len(), 160);
    assert_eq!(lines.iter().filter(|l| l.starts_with("$PQTMEPE")).count(), 0);

    let heads: Vec<&str> = lines
        .iter()
        .filter(|l| l.len() >= 6)
        .map(|l| &l[3..6])
        .collect();
    assert!(heads.contains(&"GSV"));
    assert!(heads.contains(&"GGA"));
    assert!(heads.contains(&"RMC"));
    assert!(heads.contains(&"GSA"));

    // Every constellation survives, including QZSS.
    let talks: Vec<&str> = lines
        .iter()
        .filter(|l| l.len() >= 6 && &l[3..6] == "GSV")
        .map(|l| &l[1..3])
        .collect();
    for talker in ["GP", "GL", "GA", "GB", "GQ"] {
        assert!(talks.contains(&talker), "missing {talker}: {talks:?}");
    }
}


// =========================================================================
// 7. Power: the tap is the only thing holding the receiver awake
// =========================================================================

/// A still device tracking a valid fix, i.e. the state the panel is used in.
fn still_tracking() -> SmCore {
    let mut sm = SmCore::new(&L76K_CAPS);
    sm.on_motion_change(false);
    let _ = sm.tick_1s_ex(true, 0.0, true, true, false);
    assert_eq!(sm.state, SmState::S3Tracking);
    sm
}

#[test]
fn tap_off_keeps_the_normal_sleep_schedule() {
    let mut sm = still_tracking();
    let mut slept = false;
    for _ in 0..(STILLNESS_SLEEP_SECS + 10) {
        if let SmAction::PowerOffGps { .. } = sm.tick_1s_ex(true, 0.0, true, true, false) {
            slept = true;
            break;
        }
    }
    assert!(slept, "a still device without the tap sleeps after the stillness window");
    assert_eq!(sm.state, SmState::S2Sleep);
}

#[test]
fn tap_window_holds_the_receiver_awake_until_it_expires() {
    let mut sm = still_tracking();
    for _ in 0..(STILLNESS_SLEEP_SECS * 4) {
        sm.tap_awake = true;
        assert!(
            !matches!(sm.tick_1s_ex(true, 0.0, true, true, false), SmAction::PowerOffGps { .. }),
            "the tap window must keep a still device awake"
        );
    }
    assert_eq!(sm.state, SmState::S3Tracking);

    // The window closes: the same stillness now puts the receiver to sleep.
    sm.tap_awake = false;
    let mut slept = false;
    for _ in 0..(STILLNESS_SLEEP_SECS + 10) {
        if let SmAction::PowerOffGps { .. } = sm.tick_1s_ex(true, 0.0, true, true, false) {
            slept = true;
            break;
        }
    }
    assert!(slept, "closing the tap must release the receiver");
}

#[test]
fn tap_wake_starts_a_sleeping_receiver() {
    let mut sm = SmCore::new(&L76K_CAPS);
    sm.on_motion_change(false);
    let mut slept = false;
    for _ in 0..(STILLNESS_SLEEP_SECS * 2) {
        if let SmAction::PowerOffGps { .. } = sm.tick_1s_ex(false, 0.0, false, false, false) {
            slept = true;
            break;
        }
    }
    assert!(slept);
    assert_eq!(sm.state, SmState::S2Sleep);

    assert!(matches!(sm.on_tap_wake(), SmAction::PowerOnGps { .. }));
    assert!(sm.tap_awake);
    assert_eq!(sm.state, SmState::S1Sniffing);
}

#[test]
fn tap_never_powers_a_low_battery_locked_receiver() {
    let mut sm = SmCore::new(&L76K_CAPS);
    let _ = sm.on_low_battery_lock(true);
    assert_eq!(sm.state, SmState::S2Sleep);

    assert!(matches!(sm.on_tap_wake(), SmAction::None));
    assert_eq!(sm.state, SmState::S2Sleep);

    sm.tap_awake = true;
    assert!(matches!(
        sm.tick_1s_ex(false, 0.0, false, false, false),
        SmAction::None
    ));
    assert_eq!(sm.state, SmState::S2Sleep);
}

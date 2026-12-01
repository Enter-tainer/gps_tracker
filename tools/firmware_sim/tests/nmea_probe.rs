//! Host-side probe for the exact NMEA lines the emulator replays: does the
//! firmware's own parser handle them outside the simulator? If this panics, the
//! emulator BusFault is the firmware; if it passes, the fault is a model artefact.

use firmware_sim::gnss::nmea_stream::{FixTracker, GsvSnrTracker};

fn nmea(body: &str) -> Vec<u8> {
    let mut checksum = 0u8;
    for b in body.bytes() {
        checksum ^= b;
    }
    format!("${body}*{checksum:02X}").into_bytes()
}

#[test]
fn parses_the_replayed_sentences() {
    let lines: Vec<Vec<u8>> = vec![
        nmea("GPTXT,hello"),
        nmea("GPGGA,120000.00,3054.4440,N,10100.0000,E,1,08,1.0,3600.0,M,0.0,M,,"),
        nmea("GPRMC,120000.00,A,3054.4440,N,10100.0000,E,15.6,45.0,150526,,,A"),
        nmea("GPGSV,1,1,08,01,000,70,02,090,68,03,180,66,04,270,64"),
    ];

    let mut fix = FixTracker::new();
    let mut gsv = GsvSnrTracker::new();
    for (i, line) in lines.iter().enumerate() {
        let now_ms = 1000 * (i as u64 + 1);
        if !gsv.feed_sentence(line, now_ms) {
            fix.feed_line(line, now_ms);
        }
    }

    assert!(fix.gga_fix_valid, "GGA fix flag");
    assert!(fix.last_gga_ms.is_some(), "GGA tracked");
    assert!(fix.rmc_active, "RMC active");
    assert!((fix.lat - 30.9074).abs() < 1e-4, "lat {}", fix.lat);
    let (_strong, max_snr) = gsv.count_strong(22, 5000);
    assert!(max_snr > 0, "GSV tracker saw satellites");
}


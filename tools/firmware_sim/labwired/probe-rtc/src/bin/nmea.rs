#![no_std]
#![no_main]

//! Minimal reproduction: `nmea::parse_bytes("$GPTXT,hello*01")` on the simulated
//! nRF52840 dies in `compiler_builtins::mem::compare_bytes` with a wild pointer
//! (BFAR=0x28C0_F85F), while the same call is fine in the host suite
//! (`tools/firmware_sim/tests/nmea_probe.rs`). So this is a CPU-model bug or a
//! compiler/`nom` interaction specific to the emulated core, not the sentence.
//!
//! Run with `probe-nmea.yaml`; the RTT log stops after "line len=15".

use defmt_rtt as _;
use panic_probe as _;

fn nmea(body: &str, out: &mut [u8]) -> usize {
    out[0] = b'$';
    let mut n = 1;
    let mut checksum = 0u8;
    for b in body.bytes() {
        checksum ^= b;
        out[n] = b;
        n += 1;
    }
    out[n] = b'*';
    n += 1;
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out[n] = HEX[(checksum >> 4) as usize];
    out[n + 1] = HEX[(checksum & 0xF) as usize];
    n + 2
}

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    let _p = embassy_nrf::init(Default::default());
    defmt::info!("nmea probe boot");

    let mut buf = [0u8; 64];
    let n = nmea("GPTXT,hello", &mut buf);
    defmt::info!("nmea probe: line len={}", n);
    let parsed = nmea::parse_bytes(&buf[..n]);
    defmt::info!("nmea probe: parsed ok={}", parsed.is_ok());

    loop {
        embassy_time::Timer::after_millis(500).await;
        defmt::info!("nmea probe: alive");
    }
}

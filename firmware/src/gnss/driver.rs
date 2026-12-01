//! Pure command formatting & capability abstraction for GNSS protocols (LC76G(PA) PAIR/PQTM vs L76K PCAS/CASIC).

use super::caps::{GnssCaps, L76K_CAPS, LC76G_PA_CAPS};
use super::nmea_stream::{format_nmea_command, parse_pair_ack};

pub trait GnssProtocol {
    fn caps(&self) -> &'static GnssCaps;

    /// Commands emitted right after UART wakes up (into caller's slice of small byte buffers).
    /// Returns number of commands written (each ended with `\r\n`).
    fn build_init_commands(&self, out: &mut [[u8; 64]; 4], lens: &mut [usize; 4]) -> usize;

    /// Command to set fix update rate (Hz), clamped to `caps().max_fix_rate_hz`.
    /// Returns `Some(len)` if a command should be sent, `None` if already fixed at 1 Hz (LC76G PA).
    fn build_fix_rate_cmd(&self, requested_hz: u8, out: &mut [u8; 64]) -> Option<usize>;

    /// If non-empty, send before entering sleep and await ACK up to timeout.
    fn build_sleep_cmd(&self, out: &mut [u8; 64]) -> Option<usize>;

    /// Verify if an incoming NMEA line is an ACK for the sleep command.
    fn is_sleep_ack(&self, line: &[u8]) -> bool;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Lc76gPaProtocol;

impl GnssProtocol for Lc76gPaProtocol {
    fn caps(&self) -> &'static GnssCaps {
        &LC76G_PA_CAPS
    }

    fn build_init_commands(&self, out: &mut [[u8; 64]; 4], lens: &mut [usize; 4]) -> usize {
        // 1. Enable $PQTMEPE horizontal/vertical error output every epoch
        let n0 = format_nmea_command(b"PQTMCFGMSGRATE,W,PQTMEPE,1,2", &mut out[0]).unwrap_or(0);
        // 2. Enable ALP (Adaptive Low Power / long-orbit prediction in Normal 1Hz mode)
        let n1 = format_nmea_command(b"PAIR732,1", &mut out[1]).unwrap_or(0);
        lens[0] = n0;
        lens[1] = n1;
        2
    }

    fn build_fix_rate_cmd(&self, _requested_hz: u8, _out: &mut [u8; 64]) -> Option<usize> {
        // LC76G(PA) max update rate is 1 Hz (`GNSS_CAPS.max_fix_rate_hz == 1`)
        None
    }

    fn build_sleep_cmd(&self, out: &mut [u8; 64]) -> Option<usize> {
        // $PAIR650,0*25\r\n (LC76G HW Design §3.5: required before VCC cut to avoid ~30uA vs 13uA)
        format_nmea_command(b"PAIR650,0", out)
    }

    fn is_sleep_ack(&self, line: &[u8]) -> bool {
        matches!(parse_pair_ack(line), Some(ack) if ack.cmd_id == 650 && ack.result == 0)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct L76kProtocol;

impl GnssProtocol for L76kProtocol {
    fn caps(&self) -> &'static GnssCaps {
        &L76K_CAPS
    }

    fn build_init_commands(&self, out: &mut [[u8; 64]; 4], lens: &mut [usize; 4]) -> usize {
        // Switch baud to 115200 is handled at startup before calling NMEA init;
        // configure proven 14-field $PCAS03 (GGA=1, GSV=1 for 8s sky sniffer, RMC=1, GSA=0),
        // GPS+BDS+GLONASS ($PCAS04,7), and 1 Hz default fix rate ($PCAS02,1000).
        let n0 = format_nmea_command(b"PCAS03,1,0,0,1,1,0,0,0,0,0,,,0,0", &mut out[0]).unwrap_or(0);
        let n1 = format_nmea_command(b"PCAS04,7", &mut out[1]).unwrap_or(0);
        let n2 = format_nmea_command(b"PCAS02,1000", &mut out[2]).unwrap_or(0);
        lens[0] = n0;
        lens[1] = n1;
        lens[2] = n2;
        3
    }

    fn build_fix_rate_cmd(&self, requested_hz: u8, out: &mut [u8; 64]) -> Option<usize> {
        let clamped = requested_hz.clamp(1, self.caps().max_fix_rate_hz);
        let period_ms = 1000u16 / clamped as u16;
        let body: &[u8] = match period_ms {
            200 => b"PCAS02,200",
            500 => b"PCAS02,500",
            _ => b"PCAS02,1000",
        };
        format_nmea_command(body, out)
    }

    fn build_sleep_cmd(&self, _out: &mut [u8; 64]) -> Option<usize> {
        None
    }

    fn is_sleep_ack(&self, _line: &[u8]) -> bool {
        false
    }
}

#[cfg(feature = "gps-lc76g-pa")]
pub type ActiveProtocol = Lc76gPaProtocol;

#[cfg(not(feature = "gps-lc76g-pa"))]
pub type ActiveProtocol = L76kProtocol;

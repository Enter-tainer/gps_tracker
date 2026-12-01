//! Pure command formatting & capability abstraction for GNSS protocols (LC76G(PA) PAIR/PQTM vs L76K PCAS/CASIC).

use super::caps::{GnssCaps, LC76G_PA_CAPS, L76K_CAPS};
use super::nmea_stream::{format_nmea_command, parse_pair_ack};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepProtocolCmd {
    /// LC76G(PA): send `$PAIR650,0*25\r\n` then cut VCC (`3.3V_SW`). Wait up to 250ms for `$PAIR001,650,0`.
    Pair650BackupThenCutVcc { expected_ack_cmd: u16 },
    /// L76K: drive WAKEUP / EN pin low (or cut `3.3V_SW` on v2).
    PinBackupOrCutVcc,
}

pub trait GnssProtocol {
    fn caps(&self) -> &'static GnssCaps;

    /// Commands emitted right after UART wakes up (into caller's slice of small byte buffers).
    /// Returns number of commands written (each ended with `\r\n`).
    fn build_init_commands(&self, out: &mut [[u8; 64]; 4], lens: &mut [usize; 4]) -> usize;

    /// Command to trigger warm restart (`$PAIR005` or `$PCAS10,1`).
    fn build_warm_restart(&self, out: &mut [u8; 64]) -> usize;

    /// Command to set fix update rate (Hz), clamped to `caps().max_fix_rate_hz`.
    /// Returns `Some(len)` if a command should be sent, `None` if already fixed at 1 Hz (LC76G PA).
    fn build_fix_rate_cmd(&self, requested_hz: u8, out: &mut [u8; 64]) -> Option<usize>;

    /// Sleep command sequence specification.
    fn sleep_protocol(&self) -> SleepProtocolCmd;

    /// If non-empty, send before entering sleep and await ACK up to timeout.
    fn build_sleep_cmd(&self, out: &mut [u8; 64]) -> Option<usize>;

    /// Verify if an incoming NMEA line is an ACK for `expected_cmd`.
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

    fn build_warm_restart(&self, out: &mut [u8; 64]) -> usize {
        // $PAIR005*3B\r\n (Warm Start)
        format_nmea_command(b"PAIR005", out).unwrap_or(0)
    }

    fn build_fix_rate_cmd(&self, _requested_hz: u8, _out: &mut [u8; 64]) -> Option<usize> {
        // LC76G(PA) max update rate is 1 Hz (`GNSS_CAPS.max_fix_rate_hz == 1`)
        None
    }

    fn sleep_protocol(&self) -> SleepProtocolCmd {
        SleepProtocolCmd::Pair650BackupThenCutVcc {
            expected_ack_cmd: 650,
        }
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

    fn build_warm_restart(&self, out: &mut [u8; 64]) -> usize {
        format_nmea_command(b"PCAS10,1", out).unwrap_or(0)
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

    fn sleep_protocol(&self) -> SleepProtocolCmd {
        SleepProtocolCmd::PinBackupOrCutVcc
    }

    fn build_sleep_cmd(&self, _out: &mut [u8; 64]) -> Option<usize> {
        None
    }

    fn is_sleep_ack(&self, _line: &[u8]) -> bool {
        false
    }
}

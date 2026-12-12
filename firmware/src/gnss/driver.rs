//! Pure command formatting & capability abstraction for GNSS protocols (LC76G(PA) PAIR/PQTM vs L76K PCAS/CASIC).

use super::caps::{GnssCaps, L76K_CAPS, LC76G_PA_CAPS};
use super::nmea_stream::{format_nmea_command, parse_pair_ack};

pub trait GnssProtocol {
    fn caps(&self) -> &'static GnssCaps;

    /// Commands emitted right after UART wakes up (into caller's slice of small byte buffers).
    /// Returns number of commands written (each ended with `\r\n`).
    fn build_init_commands(&self, out: &mut [[u8; 64]; 8], lens: &mut [usize; 8]) -> usize;

    /// If non-empty, send before entering sleep to persist RTC RAM (e.g. EASY/EPOC) to flash.
    fn build_nv_save_cmd(&self, _out: &mut [u8; 64]) -> Option<usize> {
        None
    }

    /// Classify an incoming NMEA line as an NV-save ACK result (`Some(0)` = OK).
    fn nv_save_ack_result(&self, _line: &[u8]) -> Option<u8> {
        None
    }

    /// If non-empty, send before entering sleep and await ACK up to timeout.
    fn build_sleep_cmd(&self, out: &mut [u8; 64]) -> Option<usize>;

    /// Classify an incoming NMEA line as a sleep-command ACK result (`Some(0)` = OK, `Some(err)` = rejected).
    fn sleep_ack_result(&self, _line: &[u8]) -> Option<u8> {
        None
    }

    /// Verify if an incoming NMEA line is an ACK for the sleep command.
    #[allow(dead_code)]
    fn is_sleep_ack(&self, line: &[u8]) -> bool {
        self.sleep_ack_result(line) == Some(0)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Lc76gPaProtocol;

impl GnssProtocol for Lc76gPaProtocol {
    fn caps(&self) -> &'static GnssCaps {
        &LC76G_PA_CAPS
    }

    fn build_init_commands(&self, out: &mut [[u8; 64]; 8], lens: &mut [usize; 8]) -> usize {
        // LC76G Protocol Spec V1.2 §2.4.15: `$PAIR066` sets the GNSS search
        // mode and **reboots the module**. Everything else has to be configured
        // and saved *before* it, or the reboot drops those commands.
        // 1. Enable $PQTMEPE v2 horizontal/vertical error output every epoch
        let n0 = format_nmea_command(b"PQTMCFGMSGRATE,W,PQTMEPE,1,2", &mut out[0]).unwrap_or(0);
        // 2-4. Disable unused default NMEA sentences (GLL=1, GSA=2, VTG=5) to cut UART burst/buffer load
        let n1 = format_nmea_command(b"PAIR062,1,0", &mut out[1]).unwrap_or(0);
        let n2 = format_nmea_command(b"PAIR062,2,0", &mut out[2]).unwrap_or(0);
        let n3 = format_nmea_command(b"PAIR062,5,0", &mut out[3]).unwrap_or(0);
        // 5. Adaptive Low Power (ALP) OFF while acquiring. ALP duty-cycles the fix
        //    engine (~5.5 mA instead of ~10 mA) but it slows convergence and drops
        //    SBAS, so the GNSS task turns it back on only after a stable fix
        //    (see `SmCore::alp_desired`). The setting is not kept in flash, so it is
        //    re-issued on every wake.
        let n4 = format_nmea_command(b"PAIR732,0", &mut out[4]).unwrap_or(0);
        // 6. Persist the configuration to the module's internal flash.
        let n5 = format_nmea_command(b"PAIR513", &mut out[5]).unwrap_or(0);
        // 7. Multi-GNSS set LAST: GPS + GLONASS + Galileo + BDS + QZSS
        // (the 6th `PAIR066` field is Reserved and must stay 0; there is no
        // NavIC field — the LC76G does not track NavIC).
        // `$PAIR066` reboots the module, so it must come after the save.
        let n6 = format_nmea_command(b"PAIR066,1,1,1,1,1,0", &mut out[6]).unwrap_or(0);
        lens[0] = n0;
        lens[1] = n1;
        lens[2] = n2;
        lens[3] = n3;
        lens[4] = n4;
        lens[5] = n5;
        lens[6] = n6;
        7
    }

    fn build_nv_save_cmd(&self, out: &mut [u8; 64]) -> Option<usize> {
        // $PAIR511*3F\r\n (sync EASY/EPOC RTC RAM navigation data to flash before sleep)
        super::epo_frame::format_pair511_save_nav(out)
    }

    fn nv_save_ack_result(&self, line: &[u8]) -> Option<u8> {
        parse_pair_ack(line).and_then(|ack| (ack.cmd_id == 511).then_some(ack.result))
    }

    fn build_sleep_cmd(&self, out: &mut [u8; 64]) -> Option<usize> {
        // $PAIR650,0*25\r\n (LC76G HW Design §3.5: required before VCC cut to avoid ~30uA vs 13uA)
        format_nmea_command(b"PAIR650,0", out)
    }

    fn sleep_ack_result(&self, line: &[u8]) -> Option<u8> {
        parse_pair_ack(line).and_then(|ack| (ack.cmd_id == 650).then_some(ack.result))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct L76kProtocol;

impl GnssProtocol for L76kProtocol {
    fn caps(&self) -> &'static GnssCaps {
        &L76K_CAPS
    }

    fn build_init_commands(&self, out: &mut [[u8; 64]; 8], lens: &mut [usize; 8]) -> usize {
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

    fn build_sleep_cmd(&self, _out: &mut [u8; 64]) -> Option<usize> {
        None
    }
}

#[cfg(feature = "gps-lc76g-pa")]
pub type ActiveProtocol = Lc76gPaProtocol;

#[cfg(not(feature = "gps-lc76g-pa"))]
pub type ActiveProtocol = L76kProtocol;

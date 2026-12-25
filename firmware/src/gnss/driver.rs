//! Pure command formatting & capability abstraction for GNSS protocols (LC76G(PA) PAIR/PQTM vs L76K PCAS/CASIC).

use super::caps::{GnssCaps, L76K_CAPS, LC76G_PA_CAPS, TrackProfile};
use super::nmea_stream::{format_nmea_command, parse_pair_ack};

pub trait GnssProtocol {
    fn caps(&self) -> &'static GnssCaps;

    /// Commands emitted right after UART wakes up (into caller's slice of small byte buffers).
    /// Returns number of commands written (each ended with `\r\n`).
    fn build_init_commands(&self, out: &mut [[u8; 64]; 8], lens: &mut [usize; 8]) -> usize {
        self.build_init_commands_for_profile(TrackProfile::Auto, out, lens)
    }

    /// Profile-aware wake init commands (includes `$PAIR080,<nav_mode>` before `$PAIR513` on LC76G).
    fn build_init_commands_for_profile(
        &self,
        profile: TrackProfile,
        out: &mut [[u8; 64]; 8],
        lens: &mut [usize; 8],
    ) -> usize;

    /// Build wake commands given the last `TrackProfile` persisted to the receiver's flash
    /// (`None` on first wake after MCU boot). Returns `(cmd_count, reboots_module)`.
    fn build_wake_commands(
        &self,
        last_configured_profile: Option<TrackProfile>,
        profile: TrackProfile,
        out: &mut [[u8; 64]; 8],
        lens: &mut [usize; 8],
    ) -> (usize, bool) {
        let _ = last_configured_profile;
        (
            self.build_init_commands_for_profile(profile, out, lens),
            false,
        )
    }

    /// Live command to update the receiver's navigation/dynamic profile without rebooting.
    fn build_profile_cmd(&self, _profile: TrackProfile, _out: &mut [u8; 64]) -> Option<usize> {
        None
    }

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

    fn build_init_commands_for_profile(
        &self,
        profile: TrackProfile,
        out: &mut [[u8; 64]; 8],
        lens: &mut [usize; 8],
    ) -> usize {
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
        // 6. Set navigation/dynamic model (`$PAIR080,<nav_mode>`) before `$PAIR513` so it
        //    survives the `$PAIR066` reboot below.
        let n5 = self.build_profile_cmd(profile, &mut out[5]).unwrap_or(0);
        // 7. Persist the configuration to the module's internal flash.
        let n6 = format_nmea_command(b"PAIR513", &mut out[6]).unwrap_or(0);
        // 8. Multi-GNSS set LAST: GPS + GLONASS + Galileo + BDS + QZSS
        // (the 6th `PAIR066` field is Reserved and must stay 0; there is no
        // NavIC field — the LC76G does not track NavIC).
        // `$PAIR066` reboots the module, so it must come after the save.
        let n7 = format_nmea_command(b"PAIR066,1,1,1,1,1,0", &mut out[7]).unwrap_or(0);
        lens[0] = n0;
        lens[1] = n1;
        lens[2] = n2;
        lens[3] = n3;
        lens[4] = n4;
        lens[5] = n5;
        lens[6] = n6;
        lens[7] = n7;
        8
    }

    fn build_wake_commands(
        &self,
        last_configured_profile: Option<TrackProfile>,
        profile: TrackProfile,
        out: &mut [[u8; 64]; 8],
        lens: &mut [usize; 8],
    ) -> (usize, bool) {
        if last_configured_profile == Some(profile) {
            // Persistent settings ($PQTMCFGMSGRATE, $PAIR062, $PAIR080, $PAIR066) are
            // already saved in LC76G flash by $PAIR513. Re-issue only volatile ALP OFF
            // so normal wakes avoid unnecessary flash writes and module reboots.
            let n0 = format_nmea_command(b"PAIR732,0", &mut out[0]).unwrap_or(0);
            lens[0] = n0;
            return (1, false);
        }
        (
            self.build_init_commands_for_profile(profile, out, lens),
            true,
        )
    }

    fn build_profile_cmd(&self, profile: TrackProfile, out: &mut [u8; 64]) -> Option<usize> {
        let mode_digit = b'0' + profile.lc76g_nav_mode();
        let body = [b'P', b'A', b'I', b'R', b'0', b'8', b'0', b',', mode_digit];
        format_nmea_command(&body, out)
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

    fn build_init_commands_for_profile(
        &self,
        profile: TrackProfile,
        out: &mut [[u8; 64]; 8],
        lens: &mut [usize; 8],
    ) -> usize {
        // Switch baud to 115200 is handled at startup before calling NMEA init;
        // configure proven 14-field $PCAS03 (GGA=1, GSV=1 for 8s sky sniffer, RMC=1, GSA=0),
        // GPS+BDS+GLONASS ($PCAS04,7), 1 Hz default fix rate ($PCAS02,1000),
        // and CASIC dynamic navigation model ($PCAS11,<model>).
        let n0 = format_nmea_command(b"PCAS03,1,0,0,1,1,0,0,0,0,0,,,0,0", &mut out[0]).unwrap_or(0);
        let n1 = format_nmea_command(b"PCAS04,7", &mut out[1]).unwrap_or(0);
        let n2 = format_nmea_command(b"PCAS02,1000", &mut out[2]).unwrap_or(0);
        let n3 = self.build_profile_cmd(profile, &mut out[3]).unwrap_or(0);
        lens[0] = n0;
        lens[1] = n1;
        lens[2] = n2;
        lens[3] = n3;
        4
    }

    fn build_profile_cmd(&self, profile: TrackProfile, out: &mut [u8; 64]) -> Option<usize> {
        let model_digit = b'0' + profile.l76k_dyn_model();
        let body = [b'P', b'C', b'A', b'S', b'1', b'1', b',', model_digit];
        format_nmea_command(&body, out)
    }

    fn build_sleep_cmd(&self, _out: &mut [u8; 64]) -> Option<usize> {
        None
    }
}

#[cfg(feature = "gps-lc76g-pa")]
pub type ActiveProtocol = Lc76gPaProtocol;

#[cfg(not(feature = "gps-lc76g-pa"))]
pub type ActiveProtocol = L76kProtocol;

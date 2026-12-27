//! Compile-time GNSS chip capability descriptors (`GnssCaps`).
//!
//! Pure-Rust, `no_std` module shared between the firmware and `tools/firmware_sim`.

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GnssChip {
    Lc76gPa,
    L76k,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgnssProtocol {
    Casic,
    PairEasyAlp,
}

/// User-selectable GNSS tracking & navigation profile (persisted in internal flash KV,
/// switched live over BLE via `OP_SET_PROFILE`).
///
/// Couples LC76G's native dynamic model (`$PAIR080,<nav_mode>`) with firmware-side
/// speed sanity ceiling, HDOP/EPE fix gate, stillness sleep window, and ALP policy.
#[allow(dead_code)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackProfile {
    /// Default general / car / high-speed rail / flight mode (`$PAIR080,0` Normal, <= 1200 km/h).
    #[default]
    Auto = 0,
    /// Walking / running / hiking (`$PAIR080,1` Fitness, <= 60 km/h, tight accuracy gate).
    Walk = 1,
    /// Commercial aviation / UAV (`$PAIR080,5` Drone/Aviation, <= 1200 km/h, relaxed
    /// window-seat EPE/HDOP gate, ALP off, 15 min stillness timeout).
    Flight = 2,
}

#[allow(dead_code)]
impl TrackProfile {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Auto),
            1 => Some(Self::Walk),
            2 => Some(Self::Flight),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Short uppercase tag for OLED footer when non-default.
    pub const fn short_tag(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Walk => "WLK",
            Self::Flight => "FLT",
        }
    }

    /// Quectel LC76G `$PAIR080,<NavMode>` argument (`0`=Normal, `1`=Fitness, `5`=Drone/Aviation).
    pub const fn lc76g_nav_mode(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Walk => 1,
            Self::Flight => 5,
        }
    }

    /// Quectel L76K / CASIC AT6558R `$PCAS11,<Model>` dynamic model argument
    /// (`0`=Portable, `2`=Pedestrian, `6`=Airborne < 2g).
    pub const fn l76k_dyn_model(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Walk => 2,
            Self::Flight => 6,
        }
    }

    /// Upper bound on plausible RMC ground speed before samples are dropped as cold-start noise.
    /// `Auto` uses 1200 km/h (same as `Flight`) so commercial aviation ground speeds do not get
    /// rejected when the user stays in the default profile.
    pub const fn max_plausible_speed_kmh(self) -> f32 {
        match self {
            Self::Auto => 1_200.0,
            Self::Walk => 60.0,
            Self::Flight => 1_200.0,
        }
    }

    /// Consecutive IMU-still seconds (without vehicle speed > 5 km/h) before stillness sleep.
    pub const fn stillness_sleep_s(self) -> u32 {
        match self {
            Self::Auto => 60,
            Self::Walk => 60,
            Self::Flight => 900,
        }
    }

    /// Whether Adaptive Low Power (`$PAIR732,1`) is permitted after a stable `Fine` fix.
    pub const fn allow_alp(self) -> bool {
        match self {
            Self::Auto | Self::Walk => true,
            Self::Flight => false,
        }
    }

    /// Fix-gate `(hdop_no_epe, hdop_with_epe, max_epe_2d_m)` for acquiring or holding a `Fine` fix
    /// (full 1 Hz logging and eligible for ALP once stable).
    pub const fn fix_budget(self, hold_fix: bool) -> (f32, f32, f32) {
        match (self, hold_fix) {
            (Self::Auto | Self::Walk, false) => (2.0, 3.5, 30.0),
            (Self::Auto | Self::Walk, true) => (3.0, 4.5, 40.0),
            (Self::Flight, false) => (5.0, 6.0, 80.0),
            (Self::Flight, true) => (6.0, 8.0, 100.0),
        }
    }

    /// V1-parity HDOP budget `(hdop_no_epe, hdop_with_epe, max_epe_2d_m)` for `Coarse` fixes
    /// when receiver-reported `$PQTMEPE` is elevated (in-car, pocket, urban canyon).
    /// Keeps `S3Tracking` locked with zero grace delay and no drops when stopping at traffic lights,
    /// while `TrackLogGate` suppresses stationary drift and decimates moving Coarse points.
    pub const fn coarse_budget(self, hold_fix: bool) -> (f32, f32, f32) {
        match (self, hold_fix) {
            (Self::Auto | Self::Walk, false) => (2.0, 2.0, 150.0),
            (Self::Auto | Self::Walk, true) => (3.0, 3.0, 180.0),
            (Self::Flight, false) => (5.0, 5.0, 150.0),
            (Self::Flight, true) => (6.0, 6.0, 180.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GnssCaps {
    pub chip: GnssChip,
    pub default_baud: u32,
    pub target_baud: u32,
    pub uses_pair_cmds: bool,
    pub supports_pqtmepe: bool,
    pub agnss_protocol: AgnssProtocol,
    /// `RESET_N` (`P0.02`) low pulse duration in milliseconds.
    pub reset_pulse_low_ms: u32,
    /// Enable 8-second `$xxGSV` SNR sniffing to reject indoor cold searches early.
    pub gsv_sniff_enabled: bool,
    pub gsv_sniff_window_s: u32,
    pub gsv_min_strong_sats: u8,
    pub gsv_min_snr_db: u8,
    /// Consecutive seconds *without* a single tracked satellite before an acquisition
    /// gives up. Seconds with sky visible do not count, so a fix that is still
    /// converging keeps the receiver awake instead of being cut off mid-convergence.
    pub acquire_no_signal_s: u32,
    /// Hard ceiling (seconds) on one awake acquisition whatever the sky shows. This
    /// is the guard for "three weak satellites by the window, never a fix": without
    /// it the receiver would stay powered forever because signal never drops out.
    pub acquire_hard_cap_s: u32,
    /// Satellite count and SNR (dB) that count as "signal is present" for extending
    /// the acquisition window. Deliberately looser than "enough to fix" (4 sats):
    /// the question is "is there sky above me", not "can I solve a position".
    pub acquire_min_strong_sats: u8,
    pub acquire_min_snr_db: u8,
    /// Same two budgets for reacquisition after a previously good fix was lost.
    pub reacquire_no_signal_s: u32,
    pub reacquire_hard_cap_s: u32,
    /// Continuous tracking seconds required before Adaptive Low Power (ALP, `$PAIR732,1`)
    /// is enabled. ALP duty-cycles the fix engine for ~5.5 mA instead of ~10 mA, but it
    /// slows convergence and (per Quectel's Low Power note) drops SBAS, so it must not be
    /// on while the receiver is still acquiring. `0` disables the deferred policy.
    pub alp_after_track_s: u32,
    /// Capped sleep backoff schedule (seconds) when indoor/unfixed while moving: 20 -> 40 -> 60 -> 60...
    pub backoff_schedule_s: [u32; 3],
}

#[allow(dead_code)]
pub const LC76G_PA_CAPS: GnssCaps = GnssCaps {
    chip: GnssChip::Lc76gPa,
    default_baud: 115200,
    target_baud: 921600,
    uses_pair_cmds: true,
    supports_pqtmepe: true,
    agnss_protocol: AgnssProtocol::PairEasyAlp,
    reset_pulse_low_ms: 120,
    gsv_sniff_enabled: true,
    gsv_sniff_window_s: 8,
    gsv_min_strong_sats: 3,
    gsv_min_snr_db: 22,
    acquire_no_signal_s: 60,
    acquire_hard_cap_s: 300,
    acquire_min_strong_sats: 3,
    acquire_min_snr_db: 22,
    reacquire_no_signal_s: 30,
    reacquire_hard_cap_s: 120,
    alp_after_track_s: 30,
    backoff_schedule_s: [20, 40, 60],
};

#[allow(dead_code)]
pub const L76K_CAPS: GnssCaps = GnssCaps {
    chip: GnssChip::L76k,
    default_baud: 9600,
    target_baud: 115200,
    uses_pair_cmds: false,
    supports_pqtmepe: false,
    agnss_protocol: AgnssProtocol::Casic,
    reset_pulse_low_ms: 100,
    gsv_sniff_enabled: true,
    gsv_sniff_window_s: 8,
    gsv_min_strong_sats: 3,
    gsv_min_snr_db: 22,
    acquire_no_signal_s: 60,
    acquire_hard_cap_s: 300,
    acquire_min_strong_sats: 3,
    acquire_min_snr_db: 22,
    reacquire_no_signal_s: 30,
    reacquire_hard_cap_s: 120,
    // L76K (CASIC) does not support Quectel `$PAIR732` Adaptive Low Power.
    alp_after_track_s: 0,
    backoff_schedule_s: [20, 40, 60],
};

#[cfg(feature = "gps-lc76g-pa")]
pub const GNSS_CAPS: GnssCaps = LC76G_PA_CAPS;

#[cfg(feature = "gps-l76k")]
pub const GNSS_CAPS: GnssCaps = L76K_CAPS;

#[cfg(all(not(feature = "gps-lc76g-pa"), not(feature = "gps-l76k")))]
pub const GNSS_CAPS: GnssCaps = L76K_CAPS;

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
    alp_after_track_s: 30,
    backoff_schedule_s: [20, 40, 60],
};

#[cfg(feature = "gps-lc76g-pa")]
pub const GNSS_CAPS: GnssCaps = LC76G_PA_CAPS;

#[cfg(feature = "gps-l76k")]
pub const GNSS_CAPS: GnssCaps = L76K_CAPS;

#[cfg(all(not(feature = "gps-lc76g-pa"), not(feature = "gps-l76k")))]
pub const GNSS_CAPS: GnssCaps = L76K_CAPS;

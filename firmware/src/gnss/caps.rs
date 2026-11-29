//! Compile-time GNSS chip capability descriptors (`GnssCaps`).
//!
//! Pure-Rust, `no_std` module shared between the firmware and `tools/firmware_sim`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GnssChip {
    Lc76gPa,
    L76k,
}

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
    pub max_fix_rate_hz: u8,
    pub uses_pair_cmds: bool,
    pub uses_pcas_cmds: bool,
    pub supports_alp: bool,
    pub supports_pqtmepe: bool,
    pub agnss_protocol: AgnssProtocol,
    /// LC76G(PA) HW Design §3.5: Backup sleep requires BOTH `$PAIR650,0*25` AND cutting VCC (`3.3V_SW`).
    pub backup_requires_vcc_cut: bool,
    /// LC76G(PA) Pin 5 (`RESERVED`) must stay permanent Hi-Z.
    pub pin5_must_stay_hi_z: bool,
    /// `RESET_N` (`P0.02`) low pulse duration in milliseconds.
    pub reset_pulse_low_ms: u32,
    /// Enable 8-second `$xxGSV` SNR sniffing to reject indoor cold searches early.
    pub gsv_sniff_enabled: bool,
    pub gsv_sniff_window_s: u32,
    pub gsv_min_strong_sats: u8,
    pub gsv_min_snr_db: u8,
    /// Maximum acquisition window (seconds) once strong sky signals are detected.
    pub acquire_window_s: u32,
    /// Capped sleep backoff schedule (seconds) when indoor/unfixed while moving: 20 -> 40 -> 60 -> 60...
    pub backoff_schedule_s: [u32; 3],
}

pub const LC76G_PA_CAPS: GnssCaps = GnssCaps {
    chip: GnssChip::Lc76gPa,
    default_baud: 115200,
    target_baud: 115200,
    max_fix_rate_hz: 1,
    uses_pair_cmds: true,
    uses_pcas_cmds: false,
    supports_alp: true,
    supports_pqtmepe: true,
    agnss_protocol: AgnssProtocol::PairEasyAlp,
    backup_requires_vcc_cut: true,
    pin5_must_stay_hi_z: true,
    reset_pulse_low_ms: 120,
    gsv_sniff_enabled: true,
    gsv_sniff_window_s: 8,
    gsv_min_strong_sats: 3,
    gsv_min_snr_db: 22,
    acquire_window_s: 60,
    backoff_schedule_s: [20, 40, 60],
};

pub const L76K_CAPS: GnssCaps = GnssCaps {
    chip: GnssChip::L76k,
    default_baud: 9600,
    target_baud: 115200,
    max_fix_rate_hz: 5,
    uses_pair_cmds: false,
    uses_pcas_cmds: true,
    supports_alp: false,
    supports_pqtmepe: false,
    agnss_protocol: AgnssProtocol::Casic,
    backup_requires_vcc_cut: false,
    pin5_must_stay_hi_z: false,
    reset_pulse_low_ms: 100,
    gsv_sniff_enabled: true,
    gsv_sniff_window_s: 8,
    gsv_min_strong_sats: 3,
    gsv_min_snr_db: 22,
    acquire_window_s: 60,
    backoff_schedule_s: [20, 40, 60],
};

#[cfg(feature = "gps-lc76g-pa")]
pub const GNSS_CAPS: GnssCaps = LC76G_PA_CAPS;

#[cfg(feature = "gps-l76k")]
pub const GNSS_CAPS: GnssCaps = L76K_CAPS;

#[cfg(all(not(feature = "gps-lc76g-pa"), not(feature = "gps-l76k")))]
pub const GNSS_CAPS: GnssCaps = L76K_CAPS;

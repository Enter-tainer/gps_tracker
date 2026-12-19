//! Compile-time board capability descriptors (`BoardCaps`).
//!
//! Pure-Rust, `no_std` module shared between the firmware and `tools/firmware_sim`.

#[cfg(all(not(feature = "host-test"), feature = "board-v1", feature = "board-v2"))]
compile_error!("Enable exactly one of `board-v1` or `board-v2`.");

#[cfg(all(
    not(feature = "host-test"),
    not(any(feature = "board-v1", feature = "board-v2"))
))]
compile_error!("Enable either `board-v1` or `board-v2`.");

#[cfg(all(
    not(feature = "host-test"),
    feature = "gps-lc76g-pa",
    feature = "gps-l76k"
))]
compile_error!("Enable exactly one of `gps-lc76g-pa` or `gps-l76k`.");

#[cfg(all(
    not(feature = "host-test"),
    not(any(feature = "gps-lc76g-pa", feature = "gps-l76k"))
))]
compile_error!("Enable either `gps-lc76g-pa` or `gps-l76k`.");

#[cfg(all(
    not(feature = "host-test"),
    feature = "board-v1",
    feature = "gps-lc76g-pa"
))]
compile_error!("`gps-lc76g-pa` requires `board-v2` hardware.");

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardRevision {
    V1,
    V2,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LfclkMode {
    InternalRc,
    ExternalXtal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoardCaps {
    pub revision: BoardRevision,
    pub lfclk: LfclkMode,
    pub reg0_dcdc: bool,
    pub reg1_dcdc: bool,
    pub has_sw_rail_arbitration: bool,
    pub sw_rail_min_off_ms: u32,
    pub oled_discharge_ms: u32,
    pub bat_divider_num: u32,
    pub bat_divider_den: u32,
    pub bat_idle_sample_secs: u32,
    pub bat_active_sample_secs: u32,
    pub low_batt_mv: u16,
    pub low_batt_recover_mv: u16,
}

#[allow(dead_code)]
pub const V1_CAPS: BoardCaps = BoardCaps {
    revision: BoardRevision::V1,
    lfclk: LfclkMode::InternalRc,
    reg0_dcdc: true,
    reg1_dcdc: true,
    has_sw_rail_arbitration: false,
    sw_rail_min_off_ms: 0,
    oled_discharge_ms: 0,
    // v1: 200kOhm / 300kOhm divider => Vbat = Vadc * (1 + 200/300) = Vadc * 5 / 3
    bat_divider_num: 5,
    bat_divider_den: 3,
    bat_idle_sample_secs: 60,
    bat_active_sample_secs: 60,
    low_batt_mv: 0,
    low_batt_recover_mv: 0,
};

#[allow(dead_code)]
pub const V2_CAPS: BoardCaps = BoardCaps {
    revision: BoardRevision::V2,
    lfclk: LfclkMode::ExternalXtal,
    reg0_dcdc: true,
    // ProMicro (SuperMini) module schematic: NL1 = 3.3uH on DCCH (REG0) and NL3 = 15nH + NL4 = 10uH
    // in series on the DCC/DEC4 side (REG1) with NC21 = 1uF + NC22 = 47nF on DEC4 -> both DC/DC
    // networks are populated (the earlier "REG1 has no inductor" note came from a different board).
    reg1_dcdc: true,
    has_sw_rail_arbitration: true,
    // LC76G HW Design §3.5: VCC must stay < 100 mV for >= 1 s between power cycles
    sw_rail_min_off_ms: 1000,
    oled_discharge_ms: 200,
    // v2.1: 1M / 1M + 100nF divider => Vbat = Vadc * 2
    bat_divider_num: 2,
    bat_divider_den: 1,
    bat_idle_sample_secs: 300,
    bat_active_sample_secs: 30,
    low_batt_mv: 2800,
    low_batt_recover_mv: 3050,
};

#[cfg(feature = "board-v1")]
pub const BOARD_CAPS: BoardCaps = V1_CAPS;

#[cfg(feature = "board-v2")]
pub const BOARD_CAPS: BoardCaps = V2_CAPS;

#[cfg(all(not(feature = "board-v1"), not(feature = "board-v2")))]
pub const BOARD_CAPS: BoardCaps = V1_CAPS;

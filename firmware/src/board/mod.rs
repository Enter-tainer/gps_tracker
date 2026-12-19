pub mod caps;

#[cfg(feature = "board-v1")]
pub mod v1;
#[cfg(feature = "board-v2")]
pub mod v2;

#[allow(unused_imports)]
pub use caps::{BOARD_CAPS, BoardCaps, BoardRevision, LfclkMode, V1_CAPS, V2_CAPS};

#[cfg(feature = "board-v1")]
pub use v1::Board;
#[cfg(feature = "board-v2")]
pub use v2::{AonFlashPeripherals, AonImuPeripherals, Board, SwGpsPeripherals, SwOledPeripherals};

use embassy_nrf::Peri;
use embassy_nrf::gpio::{Flex, OutputDrive, Pin};
#[cfg(feature = "board-v2")]
use embassy_nrf::gpio::{Port, Pull};
#[cfg(feature = "board-v2")]
use nrf_pac::gpio::vals::{Dir, Drive, Input as PacInput, Pull as PacPull, Sense};

/// Pin identifier derived purely from an owned `Peri<'_, P: Pin>` field in `Board`.
#[cfg(feature = "board-v2")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinId {
    pub is_port1: bool,
    pub pin: u8,
}

#[cfg(feature = "board-v2")]
impl PinId {
    #[inline]
    pub fn of<P: Pin>(p: &Peri<'_, P>) -> Self {
        Self {
            is_port1: matches!(p.port(), Port::Port1),
            pin: p.pin(),
        }
    }

    #[inline]
    fn gpio(&self) -> nrf_pac::gpio::Gpio {
        if self.is_port1 {
            nrf_pac::P1
        } else {
            nrf_pac::P0
        }
    }
}

/// Configure an owned peripheral pin to true analog Hi-Z (Input + Disconnected + No Pull).
#[cfg(feature = "board-v2")]
pub fn set_pin_hi_z<P: Pin>(p: &mut Peri<'_, P>) {
    let mut flex = Flex::new(p.reborrow());
    flex.set_as_disconnected();
}

/// Drive an owned peripheral pin LOW cleanly (`OUT` written before `DIR` Output).
/// Uses `core::mem::forget` because `Flex::drop` resets the pin back to Disconnected.
pub fn set_pin_output_low<P: Pin>(p: &mut Peri<'_, P>) {
    let mut flex = Flex::new(p.reborrow());
    flex.set_low();
    flex.set_as_output(OutputDrive::Standard);
    core::mem::forget(flex);
}

/// Drive an owned peripheral pin HIGH cleanly (`OUT` written before `DIR` Output).
/// Uses `core::mem::forget` because `Flex::drop` resets the pin back to Disconnected.
#[cfg(feature = "board-v1")]
pub fn set_pin_output_high<P: Pin>(p: &mut Peri<'_, P>) {
    let mut flex = Flex::new(p.reborrow());
    flex.set_high();
    flex.set_as_output(OutputDrive::Standard);
    core::mem::forget(flex);
}

#[cfg(feature = "board-v2")]
fn pin_id_hi_z(id: PinId) {
    id.gpio().pin_cnf(id.pin as usize).write(|w| {
        w.set_dir(Dir::Input);
        w.set_input(PacInput::Disconnect);
        w.set_pull(PacPull::Disabled);
        w.set_drive(Drive::S0s1);
        w.set_sense(Sense::Disabled);
    });
}

#[cfg(feature = "board-v2")]
fn pin_id_output_low(id: PinId) {
    let g = id.gpio();
    g.outclr().write(|w| w.set_pin(id.pin as usize, true));
    g.pin_cnf(id.pin as usize).write(|w| {
        w.set_dir(Dir::Output);
        w.set_input(PacInput::Disconnect);
        w.set_pull(PacPull::Disabled);
        w.set_drive(Drive::S0s1);
        w.set_sense(Sense::Disabled);
    });
    g.outclr().write(|w| w.set_pin(id.pin as usize, true));
}

#[cfg(feature = "board-v2")]
fn pin_id_is_hi_z(id: PinId) -> bool {
    let cnf = id.gpio().pin_cnf(id.pin as usize).read();
    cnf.dir() == Dir::Input
        && cnf.input() == PacInput::Disconnect
        && cnf.pull() == PacPull::Disabled
}

#[cfg(feature = "board-v2")]
#[derive(Clone, Copy)]
pub struct V2AuditPins {
    pub cross_rail: [(PinId, &'static str); 6],
    pub oled_sda: PinId,
    pub oled_scl: PinId,
    pub v3v3_sw_en: PinId,
}

#[cfg(feature = "board-v2")]
impl V2AuditPins {
    pub fn from_board(board: &Board) -> Self {
        let gps_tx = PinId::of(&board.gps.tx);
        let gps_rx = PinId::of(&board.gps.rx);
        let gps_rst = PinId::of(&board.gps.rst_n);
        let gps_en = PinId::of(&board.gps.en_pin5);
        let oled_sda = PinId::of(&board.oled.sda);
        let oled_scl = PinId::of(&board.oled.scl);
        let v3v3_sw_en = PinId::of(&board.v3v3_sw_en);
        Self {
            cross_rail: [
                (gps_tx, "GPS_TX"),
                (gps_rx, "GPS_RX"),
                (gps_rst, "GPS_RST"),
                (gps_en, "GPS_EN"),
                (oled_sda, "OLED_SDA"),
                (oled_scl, "OLED_SCL"),
            ],
            oled_sda,
            oled_scl,
            v3v3_sw_en,
        }
    }

    pub fn release_cross_rail_hi_z(&self) {
        for &(id, _) in &self.cross_rail {
            pin_id_hi_z(id);
        }
    }

    pub fn drive_oled_low_for_discharge(&self) {
        pin_id_output_low(self.oled_sda);
        pin_id_output_low(self.oled_scl);
    }

    pub fn release_oled_hi_z(&self) {
        pin_id_hi_z(self.oled_sda);
        pin_id_hi_z(self.oled_scl);
    }
}

/// Configure safe boot pin levels directly from `Board` ownership before peripherals start.
#[cfg(feature = "board-v2")]
pub fn configure_safe_boot_pins(board: &mut Board) {
    set_pin_output_low(&mut board.v3v3_sw_en);
    set_pin_output_low(&mut board.led);

    release_v2_gps_pins_hi_z(&mut board.gps);
    release_v2_oled_pins_hi_z(&mut board.oled);
    release_v2_flash_pins_hi_z(&mut board.flash);

    set_pin_hi_z(&mut board.unused_p0_29);
    set_pin_hi_z(&mut board.unused_p0_09);
    set_pin_hi_z(&mut board.bat_adc);
}

#[cfg(feature = "board-v2")]
pub fn release_v2_gps_pins_hi_z(gps: &mut SwGpsPeripherals) {
    set_pin_hi_z(&mut gps.tx);
    set_pin_hi_z(&mut gps.rx);
    set_pin_hi_z(&mut gps.rst_n);
    set_pin_hi_z(&mut gps.en_pin5);
}

#[cfg(feature = "board-v2")]
const TWIM0_POWER_REG: usize = 0x4000_3FFC;
#[cfg(feature = "board-v2")]
const TWIM1_POWER_REG: usize = 0x4000_4FFC;
#[cfg(feature = "board-v2")]
const SPIM2_POWER_REG: usize = 0x4002_3FFC;

/// Power-cycle an nRF52840 EasyDMA peripheral (`0x...FFC = 0; read; 1`) after disabling it
/// to clear internal EasyDMA/HFCLK latches (Nordic Errata 89).
#[cfg(feature = "board-v2")]
#[inline]
pub fn power_cycle_easydma_reg(power_reg_addr: usize) {
    #[cfg(not(feature = "sim"))]
    unsafe {
        let reg = power_reg_addr as *mut u32;
        core::ptr::write_volatile(reg, 0);
        let _ = core::ptr::read_volatile(reg);
        core::ptr::write_volatile(reg, 1);
    }
    #[cfg(feature = "sim")]
    let _ = power_reg_addr;
}

#[cfg(feature = "board-v2")]
pub fn power_cycle_twim0() {
    power_cycle_easydma_reg(TWIM0_POWER_REG);
}

#[cfg(feature = "board-v2")]
pub fn release_v2_oled_pins_hi_z(oled: &mut SwOledPeripherals) {
    power_cycle_easydma_reg(TWIM1_POWER_REG);
    set_pin_hi_z(&mut oled.sda);
    set_pin_hi_z(&mut oled.scl);
}

#[cfg(feature = "board-v2")]
pub fn release_v2_flash_pins_hi_z(flash: &mut AonFlashPeripherals) {
    power_cycle_easydma_reg(SPIM2_POWER_REG);
    // W25Q128JV sits on always-on 3.3V_AON with no external pull-ups/downs on CLK/DI.
    // Leaving SCK (P0.17) and MOSI (P0.20) Hi-Z lets its CMOS input buffers drift to mid-rail
    // and leak ~110-160 uA (W25Q128JV DS §9.4 ICC2 requires /CS = VCC and VIN = GND or VCC).
    set_pin_output_low(&mut flash.sck);
    set_pin_output_low(&mut flash.mosi);
    set_pin_hi_z(&mut flash.miso);
    set_pin_hi_z(&mut flash.cs); // R10 10kOhm external pull-up holds /CS HIGH
}

#[cfg(feature = "board-v2")]
fn i2c_bus_clear_pins<'d, SDA: Pin, SCL: Pin>(
    sda_pin: &mut Peri<'d, SDA>,
    scl_pin: &mut Peri<'d, SCL>,
    bus_label: &str,
) -> bool {
    let delay_us = || cortex_m::asm::delay(320); // ~5us at 64MHz
    let mut sda = Flex::new(sda_pin.reborrow());
    let mut scl = Flex::new(scl_pin.reborrow());

    sda.set_as_input(Pull::None);
    scl.set_as_input(Pull::None);
    delay_us(); // Wait for nRF52840 2-cycle GPIO input synchronizer + pull-up settle

    if sda.is_low() || scl.is_low() {
        defmt::warn!(
            "{} bus not idle (sda_low={}, scl_low={}), running 9-clock bus clear",
            bus_label,
            sda.is_low(),
            scl.is_low()
        );
        for _ in 0..9 {
            scl.set_low();
            scl.set_as_output(OutputDrive::Standard);
            delay_us();
            scl.set_as_input(Pull::None);
            delay_us();
            if sda.is_high() && scl.is_high() {
                break;
            }
        }
        // STOP: SDA low -> SCL high (external 4.7k pull-up) -> SDA high
        sda.set_low();
        sda.set_as_output(OutputDrive::Standard);
        delay_us();
        scl.set_as_input(Pull::None);
        delay_us();
        sda.set_as_input(Pull::None);
        delay_us();
    }
    let bus_idle = sda.is_high() && scl.is_high();
    if !bus_idle {
        defmt::warn!(
            "{} bus remains low (unpopulated or missing pull-ups); skipping TWIM",
            bus_label
        );
    }
    bus_idle
    // `Flex::drop` calls `set_as_disconnected()` -> Hi-Z on both SDA and SCL.
}

/// Recover `TWISPI1` (OLED on `3.3V_SW`). Returns `true` only if both SDA & SCL rest HIGH.
#[cfg(feature = "board-v2")]
pub fn i2c_bus_clear_oled(oled: &mut SwOledPeripherals) -> bool {
    i2c_bus_clear_pins(&mut oled.sda, &mut oled.scl, "TWISPI1")
}

/// Recover `TWISPI0` (IMU on `3.3V_AON`). Returns `true` only if both SDA & SCL rest HIGH.
#[cfg(feature = "board-v2")]
pub fn i2c_bus_clear_imu(imu: &mut AonImuPeripherals) -> bool {
    i2c_bus_clear_pins(&mut imu.sda, &mut imu.scl, "TWISPI0")
}

/// Log PIN_CNF audit of all v2 cross-rail pins and `3.3V_SW` peripherals derived from `Board`.
#[cfg(feature = "board-v2")]
pub fn audit_v2_sleep_pins(pins: &V2AuditPins) -> bool {
    let mut all_ok = true;
    for &(id, label) in &pins.cross_rail {
        if !pin_id_is_hi_z(id) {
            defmt::error!("PIN_CNF audit FAIL: {} is not Hi-Z!", label);
            all_ok = false;
        }
    }
    let sw_g = pins.v3v3_sw_en.gpio();
    let sw_cnf = sw_g.pin_cnf(pins.v3v3_sw_en.pin as usize).read();
    let sw_is_out_low =
        sw_cnf.dir() == Dir::Output && !sw_g.out().read().pin(pins.v3v3_sw_en.pin as usize);
    if !sw_is_out_low {
        defmt::error!("PIN_CNF audit FAIL: 3.3V_SW enable pin is not Output LOW!");
        all_ok = false;
    }
    if nrf_pac::UARTE0.enable().read().enable() != nrf_pac::uarte::vals::Enable::Disabled {
        defmt::error!("PIN_CNF audit FAIL: UARTE0 still enabled during 3.3V_SW sleep!");
        all_ok = false;
    }
    if nrf_pac::TWIM1.enable().read().enable() != nrf_pac::twim::vals::Enable::Disabled {
        defmt::error!("PIN_CNF audit FAIL: TWIM1 still enabled during 3.3V_SW sleep!");
        all_ok = false;
    }
    if all_ok {
        defmt::info!(
            "PIN_CNF audit OK: 6 cross-rail pins Hi-Z, UARTE0/TWIM1 disabled, 3.3V_SW Output LOW"
        );
    }
    all_ok
}

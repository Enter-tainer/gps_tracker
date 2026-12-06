//! LC76G(PA) hardware pin & sleep helper.
//!
//! Safety guarantees per Quectel LC76G HW Design V1.2:
//! - U4 Pin 5 (`en_pin5`) is `RESERVED` and MUST stay permanently Hi-Z (`Input / Disconnect`).
//! - U4 Pin 9 (`rst_n`) is in `V_BCKP` 1.8V domain with isolated diode: drive LOW >=110 ms,
//!   otherwise release to true Hi-Z, NEVER push-pull HIGH.

#[cfg(feature = "board-v2")]
use embassy_nrf::{peripherals, Peri};
#[cfg(feature = "board-v2")]
use embassy_time::Timer;

#[cfg(feature = "board-v2")]
pub fn ensure_safe_idle_pins(gps: &mut crate::board::SwGpsPeripherals) {
    crate::board::set_pin_hi_z(&mut gps.rst_n);
    crate::board::set_pin_hi_z(&mut gps.en_pin5); // Pin 5 RESERVED permanent Hi-Z
}

#[cfg(feature = "board-v2")]
#[allow(dead_code)]
pub async fn pulse_reset_pin(rst_n: &mut Peri<'static, peripherals::P0_02>) {
    crate::board::set_pin_output_low(rst_n);
    Timer::after_millis(super::caps::GNSS_CAPS.reset_pulse_low_ms as u64).await;
    crate::board::set_pin_hi_z(rst_n);
}

#[cfg(feature = "board-v2")]
#[allow(dead_code)]
pub async fn pulse_reset_n(gps: &mut crate::board::SwGpsPeripherals) {
    pulse_reset_pin(&mut gps.rst_n).await;
}

#[cfg(feature = "board-v1")]
pub fn ensure_safe_idle_pins() {}

#[cfg(feature = "board-v1")]
#[allow(dead_code)]
pub async fn pulse_reset_n() {}

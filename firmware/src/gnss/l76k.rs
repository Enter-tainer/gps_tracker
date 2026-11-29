//! L76K hardware WAKEUP / EN pin helper using typed `Pin` / `Peri` handles.

#[cfg(feature = "board-v2")]
use embassy_time::Timer;

#[cfg(feature = "board-v1")]
pub fn set_wakeup_pin(hw: &mut super::GnssHw, high: bool) {
    if high {
        crate::board::set_pin_output_high(&mut hw.en);
    } else {
        crate::board::set_pin_output_low(&mut hw.en);
    }
}

#[cfg(feature = "board-v2")]
pub fn set_wakeup_pin(hw: &mut crate::board::SwGpsPeripherals, high: bool) {
    // Open-drain compatible for L76K WAKEUP: Hi-Z (module pull-up) vs LOW
    if high {
        crate::board::set_pin_hi_z(&mut hw.en_pin5);
    } else {
        crate::board::set_pin_output_low(&mut hw.en_pin5);
    }
}

#[cfg(feature = "board-v2")]
#[allow(dead_code)]
pub async fn pulse_reset_n(hw: &mut crate::board::SwGpsPeripherals) {
    crate::board::set_pin_output_low(&mut hw.rst_n);
    Timer::after_millis(super::caps::GNSS_CAPS.reset_pulse_low_ms as u64).await;
    crate::board::set_pin_hi_z(&mut hw.rst_n);
}

#[cfg(feature = "board-v1")]
#[allow(dead_code)]
pub async fn pulse_reset_n(_hw: &mut super::GnssHw) {}

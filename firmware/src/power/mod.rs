pub mod core;

pub use self::core::{AcquirePlan, RailCore, RailLease, ReleasePlan};

use embassy_nrf::gpio::{Level, Output, OutputDrive};
use embassy_nrf::peripherals;
use embassy_nrf::Peri;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Instant, Timer};

use crate::board::BOARD_CAPS;
#[cfg(feature = "board-v2")]
use crate::board::{audit_v2_sleep_pins, V2AuditPins};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailError {
    LowBattery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailAcquireOutcome {
    AlreadyOn,
    PoweredOn,
}

struct RailState {
    pin: Option<Output<'static>>,
    #[cfg(feature = "board-v2")]
    audit_pins: Option<V2AuditPins>,
    core: RailCore,
}

static RAIL_MUTEX: Mutex<CriticalSectionRawMutex, RailState> = Mutex::new(RailState {
    pin: None,
    #[cfg(feature = "board-v2")]
    audit_pins: None,
    core: RailCore::new(
        BOARD_CAPS.has_sw_rail_arbitration,
        BOARD_CAPS.sw_rail_min_off_ms,
        !BOARD_CAPS.has_sw_rail_arbitration,
    ),
});

/// Initialize `3.3V_SW` enable pin once at startup (`board-v1`: HIGH, `board-v2`: LOW).
#[cfg(feature = "board-v1")]
pub fn init(v3v3_en: Peri<'static, peripherals::P0_13>) {
    let pin = Output::new(v3v3_en, Level::High, OutputDrive::Standard);
    let mut st = defmt::unwrap!(RAIL_MUTEX.try_lock());
    st.pin = Some(pin);
}

/// Initialize `3.3V_SW` enable pin and derived cross-rail audit pins once at startup (`board-v2`).
#[cfg(feature = "board-v2")]
pub fn init(v3v3_sw_en: Peri<'static, peripherals::P0_13>, audit_pins: V2AuditPins) {
    let pin = Output::new(v3v3_sw_en, Level::Low, OutputDrive::Standard);
    let mut st = defmt::unwrap!(RAIL_MUTEX.try_lock());
    st.pin = Some(pin);
    st.audit_pins = Some(audit_pins);
    if BOARD_CAPS.oled_discharge_ms > 0 {
        if let Some(audit) = st.audit_pins {
            audit.release_cross_rail_hi_z();
            audit.drive_oled_low_for_discharge();
            cortex_m::asm::delay(64_000 * 50); // ~50 ms discharge of warm-boot charge
            audit.release_oled_hi_z();
        }
    }
    st.core.record_off_timestamp(Instant::now().as_millis());
}

/// Acquire `3.3V_SW` for `lease` (`Gps` or `Oled`).
/// Serialized by `RAIL_MUTEX` so concurrent leases never race against off-time or discharge.
pub async fn acquire(lease: RailLease) -> Result<RailAcquireOutcome, RailError> {
    if crate::battery::is_low_battery() {
        return Err(RailError::LowBattery);
    }
    let mut st = RAIL_MUTEX.lock().await;
    if !st.core.arbitration_enabled {
        st.core.commit_acquire(lease);
        return Ok(RailAcquireOutcome::AlreadyOn);
    }

    let now_ms = Instant::now().as_millis();
    match st.core.plan_acquire(lease, now_ms) {
        AcquirePlan::AlreadyOn => {
            st.core.commit_acquire(lease);
            Ok(RailAcquireOutcome::AlreadyOn)
        }
        AcquirePlan::PowerOnAfterWait { wait_ms } => {
            if wait_ms > 0 {
                defmt::debug!("3.3V_SW min off-time wait: {} ms", wait_ms);
                Timer::after_millis(wait_ms as u64).await;
            }
            if crate::battery::is_low_battery() {
                defmt::warn!("3.3V_SW acquire aborted: low battery during min off-time wait");
                return Err(RailError::LowBattery);
            }
            if let Some(pin) = st.pin.as_mut() {
                pin.set_high();
            }
            st.core.commit_acquire(lease);
            Timer::after_millis(15).await;
            defmt::info!("3.3V_SW ON (lease={:?})", defmt::Debug2Format(&lease));
            Ok(RailAcquireOutcome::PoweredOn)
        }
    }
}

/// Release `lease`; if no leases remain on `board-v2`, shut off `3.3V_SW` safely.
pub async fn release(lease: RailLease) {
    let mut st = RAIL_MUTEX.lock().await;
    let now_ms = Instant::now().as_millis();
    if matches!(st.core.release(lease, now_ms), ReleasePlan::PowerOff) {
        power_off_rail_locked(&mut st).await;
    } else if st.core.is_rail_on() {
        defmt::debug!(
            "3.3V_SW release({:?}): another lease active, keeping rail ON",
            defmt::Debug2Format(&lease)
        );
    } else {
        defmt::debug!(
            "3.3V_SW release({:?}): rail already OFF",
            defmt::Debug2Format(&lease)
        );
    }
}

async fn power_off_rail_locked(st: &mut RailState) {
    #[cfg(feature = "board-v2")]
    if let Some(audit) = st.audit_pins {
        audit.release_cross_rail_hi_z();
    }

    if let Some(pin) = st.pin.as_mut() {
        pin.set_low();
    }

    #[cfg(feature = "board-v2")]
    if let Some(audit) = st.audit_pins {
        if BOARD_CAPS.oled_discharge_ms > 0 {
            audit.drive_oled_low_for_discharge();
            Timer::after_millis(BOARD_CAPS.oled_discharge_ms as u64).await;
            audit.release_oled_hi_z();
        }
        audit_v2_sleep_pins(&audit);
    }

    st.core.record_off_timestamp(Instant::now().as_millis());
    defmt::info!("3.3V_SW OFF");
}

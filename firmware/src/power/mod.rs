pub mod core;

pub use self::core::{AcquirePlan, RailCore, RailLease, ReleasePlan};

use ::core::sync::atomic::{AtomicBool, Ordering};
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

static RAIL_ON_FLAG: AtomicBool = AtomicBool::new(!BOARD_CAPS.has_sw_rail_arbitration);
static LOW_BATT_LOCK_FLAG: AtomicBool = AtomicBool::new(false);

/// Initialize `3.3V_SW` enable pin once at startup (`board-v1`: HIGH, `board-v2`: LOW).
#[cfg(feature = "board-v1")]
pub fn init(v3v3_en: Peri<'static, peripherals::P0_13>) {
    let pin = Output::new(v3v3_en, Level::High, OutputDrive::Standard);
    let mut st = defmt::unwrap!(RAIL_MUTEX.try_lock());
    st.pin = Some(pin);
    RAIL_ON_FLAG.store(true, Ordering::Relaxed);
}

/// Initialize `3.3V_SW` enable pin and derived cross-rail audit pins once at startup (`board-v2`).
#[cfg(feature = "board-v2")]
pub fn init(v3v3_sw_en: Peri<'static, peripherals::P0_13>, audit_pins: V2AuditPins) {
    let pin = Output::new(v3v3_sw_en, Level::Low, OutputDrive::Standard);
    {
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
    RAIL_ON_FLAG.store(false, Ordering::Relaxed);
}

#[allow(dead_code)]
pub fn is_rail_on() -> bool {
    RAIL_ON_FLAG.load(Ordering::Acquire)
}

#[allow(dead_code)]
pub fn is_low_batt_locked() -> bool {
    LOW_BATT_LOCK_FLAG.load(Ordering::Acquire)
}

/// Non-blocking low-battery gate: immediately blocks any future or in-flight `acquire()`,
/// while letting active `Gps` / `Oled` tasks cleanly shut down UARTE/TWIM before `3.3V_SW` drops.
#[allow(dead_code)]
pub fn set_low_batt_lock_gate(locked: bool) {
    LOW_BATT_LOCK_FLAG.store(locked, Ordering::Release);
    if let Ok(mut st) = RAIL_MUTEX.try_lock() {
        st.core.set_low_batt_gate(locked);
    }
}

/// Acquire `3.3V_SW` for `lease` (`Gps` or `Oled`).
/// Serialized by `RAIL_MUTEX` so concurrent leases never race against off-time or discharge.
pub async fn acquire(lease: RailLease) -> Result<RailAcquireOutcome, RailError> {
    if is_low_batt_locked() {
        return Err(RailError::LowBattery);
    }
    let mut st = RAIL_MUTEX.lock().await;
    st.core.set_low_batt_gate(is_low_batt_locked());
    if !st.core.arbitration_enabled {
        st.core.commit_acquire(lease);
        return Ok(RailAcquireOutcome::AlreadyOn);
    }

    let now_ms = Instant::now().as_millis();
    match st.core.plan_acquire(lease, now_ms) {
        AcquirePlan::DeniedLowBattery => Err(RailError::LowBattery),
        AcquirePlan::AlreadyOn => {
            st.core.commit_acquire(lease);
            Ok(RailAcquireOutcome::AlreadyOn)
        }
        AcquirePlan::PowerOnAfterWait { wait_ms } => {
            if wait_ms > 0 {
                defmt::debug!("3.3V_SW min off-time wait: {} ms", wait_ms);
                Timer::after_millis(wait_ms as u64).await;
            }
            if is_low_batt_locked() {
                st.core.set_low_batt_gate(true);
                defmt::warn!("3.3V_SW acquire aborted: low battery locked during min off-time wait");
                return Err(RailError::LowBattery);
            }
            if let Some(pin) = st.pin.as_mut() {
                pin.set_high();
            }
            st.core.commit_acquire(lease);
            RAIL_ON_FLAG.store(true, Ordering::Release);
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

/// Update `RailCore` gate state and, if `locked == true` after the graceful shutdown window,
/// force-disable active cross-rail peripherals and cut `3.3V_SW`.
pub async fn sync_low_batt_lock(locked: bool, force_cut_if_on: bool) {
    LOW_BATT_LOCK_FLAG.store(locked, Ordering::Release);
    let mut st = RAIL_MUTEX.lock().await;
    let now_ms = Instant::now().as_millis();
    if !locked {
        st.core.set_low_batt_gate(false);
        return;
    }
    if force_cut_if_on {
        if st.core.set_low_batt_locked(true, now_ms) {
            #[cfg(feature = "board-v2")]
            crate::board::force_disable_sw_peripherals();
            defmt::warn!("Low battery lock timeout: force-cutting 3.3V_SW");
            power_off_rail_locked(&mut st).await;
        }
    } else {
        st.core.set_low_batt_gate(true);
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
    RAIL_ON_FLAG.store(false, Ordering::Release);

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

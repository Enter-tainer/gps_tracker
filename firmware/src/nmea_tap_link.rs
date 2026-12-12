//! Shared state and transport hooks for the opt-in NMEA tap.
//!
//! The GNSS task offers sentences here; the BLE task drains them onto the
//! diagnostic characteristic. The state is kept behind a `BlockingMutex` so the
//! GNSS read loop never awaits: a stalled BLE link can drop sentences but can
//! never stall the UART and lose receiver bytes.
//!
//! Without the `ble` feature (simulator build) there is no drain task, so the
//! simulator-only mirror prints each forwarded sentence with `defmt` instead.

use core::cell::RefCell;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
#[cfg(feature = "ble")]
use embassy_sync::signal::Signal;

use crate::gnss::nmea_tap::NmeaTap;
#[cfg(feature = "ble")]
use crate::gnss::nmea_tap::TAP_FRAME_MAX;

static TAP: BlockingMutex<CriticalSectionRawMutex, RefCell<NmeaTap>> =
    BlockingMutex::new(RefCell::new(NmeaTap::new()));

/// Raised when a sentence was queued, so the BLE drain parks instead of polling.
#[cfg(feature = "ble")]
static TAP_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Arm the tap and return the mask that is in effect.
pub fn enable(mask: u8, seconds: u16, now_ms: u64) -> u8 {
    TAP.lock(|cell| cell.borrow_mut().enable(mask, seconds, now_ms))
}

pub fn disable() {
    TAP.lock(|cell| cell.borrow_mut().disable());
}

/// `true` while an unexpired window is armed.
pub fn is_on(now_ms: u64) -> bool {
    TAP.lock(|cell| cell.borrow().is_on(now_ms))
}

/// `(forwarded, dropped)` for the current window.
pub fn counters() -> (u32, u32) {
    TAP.lock(|cell| cell.borrow().counters())
}

/// Offer one complete NMEA sentence (no `\r\n`) from the GNSS read loop.
///
/// Cheap and non-blocking by construction: with the tap off it is one branch on a
/// cached flag, and with it on it is one bounded copy. The read loop must never
/// await here or the UART buffer overruns.
pub fn offer(line: &[u8], now_ms: u64) {
    #[cfg(feature = "ble")]
    {
        if TAP.lock(|cell| cell.borrow_mut().offer(line, now_ms)) {
            TAP_WAKE.signal(());
        }
    }
    // The simulator build has no BLE drain, so the harness reads the forwarded
    // sentences out of the defmt log instead (one line per sentence).
    #[cfg(all(feature = "sim", not(feature = "ble")))]
    {
        let accepted = TAP.lock(|cell| cell.borrow().accepts(line, now_ms));
        if accepted {
            if let Ok(text) = core::str::from_utf8(line) {
                defmt::info!("nmea tap: {=str}", text);
            }
        }
    }
    #[cfg(all(not(feature = "ble"), not(feature = "sim")))]
    let _ = (line, now_ms);
}

/// Park until the next sentence is queued (BLE drain task only).
#[cfg(feature = "ble")]
pub async fn wait() {
    TAP_WAKE.wait().await;
}

/// Pop the oldest queued sentence as `sentence + \r\n` (BLE drain task only).
#[cfg(feature = "ble")]
pub fn pop_into(out: &mut [u8; TAP_FRAME_MAX]) -> Option<usize> {
    TAP.lock(|cell| cell.borrow_mut().pop_into(out))
}

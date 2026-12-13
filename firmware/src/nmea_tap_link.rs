//! Shared state and transport hooks for the BLE NMEA tap.
//!
//! The GNSS read loop offers sentences here behind a `BlockingMutex` so a slow
//! BLE link can never stall UART RX. The single BLE TX arbitrator drains queued
//! sentences onto `CH_TELEM / TELEM_NMEA` at lowest priority.

#![allow(dead_code)]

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

#[cfg(feature = "ble")]
static TAP_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Configure forwarding mask and optional active wake lease (`0` = passive).
pub fn configure(mask: u8, wake_seconds: u16, now_ms: u64) -> (u8, bool) {
    TAP.lock(|cell| cell.borrow_mut().configure(mask, wake_seconds, now_ms))
}

/// Clear only the active GPS wake lease (keeps passive forwarding armed).
pub fn clear_wake_lease() {
    TAP.lock(|cell| cell.borrow_mut().clear_wake_lease());
}

/// Disable forwarding and clear queue + wake lease (on BLE disconnect or mask=0).
pub fn disable() {
    TAP.lock(|cell| cell.borrow_mut().disable());
}

/// Drop queued sentences (e.g. when resuming after bulk transfer) without disabling.
#[cfg(feature = "ble")]
pub fn clear_queue() {
    TAP.lock(|cell| cell.borrow_mut().clear_queue());
}

/// `true` while an unexpired active GPS wake lease is armed.
pub fn is_wake_active(now_ms: u64) -> bool {
    TAP.lock(|cell| cell.borrow().is_wake_active(now_ms))
}

/// `true` when forwarding is armed (passive or active).
pub fn is_forwarding() -> bool {
    TAP.lock(|cell| cell.borrow().is_forwarding())
}

/// Offer one complete NMEA sentence (no `\r\n`) from the GNSS read loop.
pub fn offer(line: &[u8]) {
    #[cfg(feature = "ble")]
    {
        if TAP.lock(|cell| cell.borrow_mut().offer(line)) {
            TAP_WAKE.signal(());
        }
    }
    #[cfg(all(feature = "sim", not(feature = "ble")))]
    {
        let accepted = TAP.lock(|cell| cell.borrow().accepts(line));
        if accepted {
            if let Ok(text) = core::str::from_utf8(line) {
                defmt::info!("nmea tap: {=str}", text);
            }
        }
    }
    #[cfg(all(not(feature = "ble"), not(feature = "sim")))]
    let _ = line;
}

/// Park until the next sentence is queued (BLE TX arbitrator only).
#[cfg(feature = "ble")]
pub async fn wait() {
    TAP_WAKE.wait().await;
}

/// Pop the oldest queued sentence as `sentence + \r\n`.
#[cfg(feature = "ble")]
pub fn pop_into(out: &mut [u8; TAP_FRAME_MAX]) -> Option<usize> {
    TAP.lock(|cell| cell.borrow_mut().pop_into(out))
}

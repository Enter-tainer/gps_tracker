use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(feature = "board-v1")]
use cortex_m::peripheral::SCB;
use embassy_executor::task;
use embassy_futures::select::{Either, select};
use embassy_nrf::gpio::Input;
use embassy_time::{Instant, Timer};

use crate::ble;
use crate::ble_auth;
use crate::display::{DisplayCommand, send_command};
use crate::gnss;
use crate::storage::{self, ListDirOutcome};
#[cfg(feature = "board-v1")]
use crate::{request_usb_mode_transition, usb_connected};

const DEBOUNCE_DELAY_MS: u64 = 50;
const LONG_PRESS_MS: u64 = 2000;
const VERY_LONG_PRESS_MS: u64 = 5000;
const LIST_SD_ON_BUTTON: bool = false;
const IMU_AFTER_BUTTON_GUARD_MS: u32 = 500;
const IMU_DOUBLE_TAP_COOLDOWN_MS: u32 = 700;

static PHYSICAL_PRESS_SEEN: AtomicBool = AtomicBool::new(false);
static LAST_PHYSICAL_PRESS_MS: AtomicU32 = AtomicU32::new(0);
static IMU_TAP_SEEN: AtomicBool = AtomicBool::new(false);
static LAST_IMU_TAP_MS: AtomicU32 = AtomicU32::new(0);

#[task]
pub async fn button_task(mut button: Input<'static>) {
    let mut last_valid = Instant::now().as_millis();

    loop {
        button.wait_for_falling_edge().await;
        let now = Instant::now().as_millis();
        if now.wrapping_sub(last_valid) < DEBOUNCE_DELAY_MS {
            continue;
        }

        // Tier 1: wait for short press threshold
        match select(button.wait_for_high(), Timer::after_millis(LONG_PRESS_MS)).await {
            Either::First(_) => {
                let release_ms = Instant::now().as_millis();
                LAST_PHYSICAL_PRESS_MS.store(release_ms as u32, Ordering::Relaxed);
                PHYSICAL_PRESS_SEEN.store(true, Ordering::Release);

                if ble_auth::is_confirm_pending() {
                    defmt::info!("Button short press -> confirm BLE passkey");
                    ble_auth::user_confirm_passkey();
                } else if ble_auth::is_pairing_waiting_overlay() {
                    defmt::info!("Button short press during pairing wait -> keep OLED awake");
                    send_command(DisplayCommand::ResetTimeout);
                } else {
                    defmt::info!("Button short press");
                    handle_short_press().await;
                }
                last_valid = Instant::now().as_millis();
                Timer::after_millis(1).await;
                continue;
            }
            Either::Second(_) => {
                // Held past LONG_PRESS_MS — execute long press action
                if ble_auth::is_confirm_pending() {
                    defmt::info!("Button long press -> cancel BLE passkey");
                    ble_auth::user_cancel_passkey();
                    button.wait_for_high().await;
                    last_valid = Instant::now().as_millis();
                    Timer::after_millis(1).await;
                    continue;
                } else if ble_auth::is_pairing_waiting_overlay() {
                    defmt::info!("Button long press -> exit BLE pairing mode");
                    ble_auth::request_cancel_pairing();
                    button.wait_for_high().await;
                    last_valid = Instant::now().as_millis();
                    Timer::after_millis(1).await;
                    continue;
                } else {
                    defmt::info!("Button long press");
                    handle_long_press().await;
                }
            }
        }

        // Tier 2: wait for very long press threshold (~5s)
        // - board-v1 with USB connected: enter USB MSC mode
        // - board-v2 (or board-v1 without USB): enter 60s BLE pairing mode
        if button.is_low() {
            let remaining = VERY_LONG_PRESS_MS - LONG_PRESS_MS;
            match select(button.wait_for_high(), Timer::after_millis(remaining)).await {
                Either::First(_) => {}
                Either::Second(_) => {
                    defmt::info!("Button very long press (5s)");
                    handle_very_long_press();
                    button.wait_for_high().await;
                }
            }
        }

        last_valid = Instant::now().as_millis();
        Timer::after_millis(1).await;
    }
}

#[cfg(feature = "board-v1")]
#[task]
pub async fn usb_only_button_task(mut button: Input<'static>) {
    let mut last_valid = Instant::now().as_millis();

    loop {
        button.wait_for_falling_edge().await;
        let now = Instant::now().as_millis();
        if now.wrapping_sub(last_valid) < DEBOUNCE_DELAY_MS {
            continue;
        }

        match select(button.wait_for_high(), Timer::after_millis(LONG_PRESS_MS)).await {
            Either::First(_) => {
                defmt::info!("USB mode short press ignored");
            }
            Either::Second(_) => {
                defmt::info!("USB mode long press -> reboot normal");
                button.wait_for_high().await;
                SCB::sys_reset();
            }
        }
        last_valid = Instant::now().as_millis();
        Timer::after_millis(1).await;
    }
}

/// Trigger the same short-press action from an IMU double-tap (v1 LIS3DH or v2 LIS2DW12).
/// Suppresses spurious taps right after a physical button press, duplicate edges,
/// or while BLE pairing confirmation / waiting overlay is active.
#[allow(dead_code)]
pub async fn trigger_short_press_from_imu() {
    if ble_auth::is_confirm_pending() || ble_auth::is_pairing_waiting_overlay() {
        defmt::debug!("IMU double-tap suppressed (BLE pairing overlay active)");
        return;
    }
    let now_ms = Instant::now().as_millis() as u32;
    if PHYSICAL_PRESS_SEEN.load(Ordering::Acquire) {
        let last_btn = LAST_PHYSICAL_PRESS_MS.load(Ordering::Relaxed);
        if now_ms.wrapping_sub(last_btn) < IMU_AFTER_BUTTON_GUARD_MS {
            defmt::debug!("IMU double-tap suppressed (physical button guard)");
            return;
        }
    }
    if IMU_TAP_SEEN.load(Ordering::Acquire) {
        let last_tap = LAST_IMU_TAP_MS.load(Ordering::Relaxed);
        if now_ms.wrapping_sub(last_tap) < IMU_DOUBLE_TAP_COOLDOWN_MS {
            defmt::debug!("IMU double-tap suppressed (cooldown)");
            return;
        }
    }
    LAST_IMU_TAP_MS.store(now_ms, Ordering::Relaxed);
    IMU_TAP_SEEN.store(true, Ordering::Release);
    handle_short_press().await;
}

/// Short press / IMU double-tap: control OLED only (do not wake indoor GNSS)
async fn handle_short_press() {
    send_command(DisplayCommand::ResetTimeout);
    send_command(DisplayCommand::Toggle);
}

/// Long press (~2s): BLE fast broadcast + flush track cache + explicit GNSS user wake
async fn handle_long_press() {
    gnss::trigger_user_wake().await;
    ble::request_fast_advertising();

    if storage::flush_sd_cache().await {
        defmt::info!("Storage cache flushed");
    } else {
        defmt::warn!("Storage cache flush failed");
    }

    if LIST_SD_ON_BUTTON {
        list_sd_root().await;
    }

    send_command(DisplayCommand::ResetTimeout);
}

/// Very long press (~5s):
/// - board-v1 with USB connected: enter USB MSC mode
/// - board-v2 (or board-v1 without USB): enter 60s BLE pairing mode
fn handle_very_long_press() {
    #[cfg(feature = "board-v1")]
    if usb_connected() {
        defmt::info!("Very long press (USB connected) -> request USB MSC mode");
        request_usb_mode_transition();
        return;
    }
    defmt::info!("Very long press -> enter BLE pairing mode");
    ble_auth::request_enter_pairing();
}

async fn list_sd_root() {
    loop {
        match storage::list_dir_next(b"/").await {
            ListDirOutcome::Entry {
                is_dir,
                name,
                name_len,
                size,
            } => {
                let name_str = core::str::from_utf8(&name[..name_len]).unwrap_or("?");
                defmt::info!("SD entry: {=str} dir={} size={}", name_str, is_dir, size);
            }
            ListDirOutcome::Done => {
                defmt::info!("SD list done");
                break;
            }
            ListDirOutcome::Error => {
                defmt::warn!("SD list error");
                break;
            }
        }
        Timer::after_millis(0).await;
    }
}

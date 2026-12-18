#[cfg(feature = "board-v2")]
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(feature = "board-v1")]
use cortex_m::peripheral::SCB;
use embassy_executor::task;
use embassy_futures::select::{select, Either};
use embassy_nrf::gpio::Input;
use embassy_time::{Instant, Timer};

use crate::ble;
use crate::display::{send_command, DisplayCommand};
use crate::gnss;
use crate::storage::{self, ListDirOutcome};
#[cfg(feature = "board-v1")]
use crate::{request_usb_mode_transition, usb_connected};

const DEBOUNCE_DELAY_MS: u64 = 50;
const LONG_PRESS_MS: u64 = 2000;
#[cfg(feature = "board-v1")]
const VERY_LONG_PRESS_MS: u64 = 5000;
const LIST_SD_ON_BUTTON: bool = false;
#[cfg(feature = "board-v2")]
const IMU_AFTER_BUTTON_GUARD_MS: u32 = 300;
#[cfg(feature = "board-v2")]
const IMU_DOUBLE_TAP_COOLDOWN_MS: u32 = 200;

#[cfg(feature = "board-v2")]
static PHYSICAL_PRESS_SEEN: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "board-v2")]
static LAST_PHYSICAL_PRESS_MS: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "board-v2")]
static IMU_TAP_SEEN: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "board-v2")]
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
                defmt::info!("Button short press");
                #[cfg(feature = "board-v2")]
                {
                    LAST_PHYSICAL_PRESS_MS
                        .store(Instant::now().as_millis() as u32, Ordering::Relaxed);
                    PHYSICAL_PRESS_SEEN.store(true, Ordering::Release);
                }
                handle_short_press().await;
                last_valid = Instant::now().as_millis();
                Timer::after_millis(1).await;
                continue;
            }
            Either::Second(_) => {
                // Held past LONG_PRESS_MS — execute long press action
                defmt::info!("Button long press");
                handle_long_press().await;
            }
        }

        // Tier 2: wait for very long press threshold (USB MSC on board-v1 only)
        #[cfg(feature = "board-v1")]
        {
            if button.is_low() {
                let remaining = VERY_LONG_PRESS_MS - LONG_PRESS_MS;
                match select(button.wait_for_high(), Timer::after_millis(remaining)).await {
                    Either::First(_) => {}
                    Either::Second(_) => {
                        defmt::info!("Button very long press");
                        handle_very_long_press();
                        button.wait_for_high().await;
                    }
                }
            }
        }
        #[cfg(not(feature = "board-v1"))]
        {
            button.wait_for_high().await;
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

/// Trigger the same short-press action from a board-v2 IMU double-tap.
/// Suppresses spurious taps right after a physical button press or duplicate edges.
#[cfg(feature = "board-v2")]
pub async fn trigger_short_press_from_imu() {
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

/// Short press: toggle display + wake GNSS & clear indoor backoff
async fn handle_short_press() {
    gnss::trigger_user_wake().await;
    send_command(DisplayCommand::ResetTimeout);
    send_command(DisplayCommand::Toggle);
}

/// Long press (~2s): BLE broadcast + flush track cache
async fn handle_long_press() {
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

/// Very long press (~5s): enter USB MSC mode (board-v1)
#[cfg(feature = "board-v1")]
fn handle_very_long_press() {
    if usb_connected() {
        defmt::info!("Very long press -> request USB mode");
        request_usb_mode_transition();
    } else {
        defmt::warn!("Very long press but USB not connected");
    }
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
                defmt::info!(
                    "SD entry: {=str} dir={} size={}",
                    name_str,
                    is_dir,
                    size
                );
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

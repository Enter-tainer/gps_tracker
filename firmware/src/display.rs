use core::fmt::Write;
use core::sync::atomic::{AtomicU8, Ordering};

use chrono::{Datelike, Timelike};
use display_interface::{DataFormat, DisplayError};
#[cfg(feature = "board-v1")]
use embassy_embedded_hal::shared_bus::blocking::i2c::I2cDevice;
use embassy_executor::task;
use embassy_futures::select::{Either, select};
use embassy_nrf::twim;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
#[cfg(feature = "board-v1")]
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Instant, Timer};
use embedded_graphics::image::{Image, ImageRaw};
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::{FONT_6X9, FONT_10X20};
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Circle, Line, PrimitiveStyle, Rectangle};
use embedded_graphics::text::renderer::TextRenderer;
use embedded_graphics::text::{Baseline, Text, TextStyleBuilder};
use heapless::String;
use ssd1306::mode::BufferedGraphicsMode;
use ssd1306::prelude::{
    Brightness, DisplayConfig, DisplayRotation, DisplaySize128x64, I2CInterface,
    WriteOnlyDataCommand,
};
use ssd1306::{I2CDisplayInterface, Ssd1306};

// Ferris logo bitmap: 64x42 pixels, 1-bit per pixel (MSB first)
// Each row is 8 bytes (64 bits), 42 rows total = 336 bytes
const FERRIS_WIDTH: u32 = 64;
#[allow(dead_code)]
const FERRIS_HEIGHT: u32 = 42;
const FERRIS_LOGO: [u8; 336] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 0
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 1
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 2
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 3
    0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, // Row 4
    0x00, 0x00, 0x00, 0x19, 0xCC, 0x00, 0x00, 0x00, // Row 5
    0x00, 0x00, 0x03, 0x3F, 0xDC, 0xC0, 0x00, 0x00, // Row 6
    0x00, 0x00, 0x03, 0xFF, 0xFF, 0xE0, 0x00, 0x00, // Row 7
    0x00, 0x00, 0x13, 0xFF, 0xFF, 0xE4, 0x00, 0x00, // Row 8
    0x00, 0x00, 0x3F, 0xFF, 0xFF, 0xFE, 0x00, 0x00, // Row 9
    0x00, 0x00, 0x3F, 0xFF, 0xFF, 0xFE, 0x00, 0x30, // Row 10
    0x04, 0x01, 0xBF, 0xFF, 0xFF, 0xFC, 0xC0, 0xE2, // Row 11
    0x06, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xC1, 0xE6, // Row 12
    0x67, 0x81, 0xFF, 0xFF, 0xFF, 0xFF, 0xC3, 0xE7, // Row 13
    0x77, 0x81, 0xFF, 0xFF, 0xFF, 0xFF, 0xC3, 0xEF, // Row 14
    0xF7, 0xCF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFB, 0xEF, // Row 15
    0xFF, 0xCF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFB, 0xFE, // Row 16
    0xFF, 0xCF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFB, 0xFE, // Row 17
    0x7F, 0xC7, 0xFF, 0xFF, 0xFF, 0xFF, 0xF3, 0xFC, // Row 18
    0x3F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xF8, // Row 19
    0x1F, 0xBF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xF0, // Row 20
    0x0F, 0xBF, 0xFF, 0xEF, 0xFF, 0xFF, 0xFF, 0xE0, // Row 21
    0x03, 0xDF, 0xFF, 0xE7, 0xFB, 0xFF, 0xFF, 0xC0, // Row 22
    0x03, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, // Row 23
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, // Row 24
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x80, // Row 25
    0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xC0, // Row 26
    0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xC0, // Row 27
    0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xDB, 0xC0, // Row 28
    0x00, 0xF7, 0x7F, 0xFF, 0xFF, 0xFF, 0x3F, 0x80, // Row 29
    0x00, 0x7B, 0x0F, 0xFF, 0xFF, 0xF8, 0x37, 0x00, // Row 30
    0x00, 0x3D, 0x80, 0x3F, 0xFF, 0x00, 0x67, 0x00, // Row 31
    0x00, 0x1D, 0xC0, 0x00, 0x00, 0x00, 0x6E, 0x00, // Row 32
    0x00, 0x0E, 0xC0, 0x00, 0x00, 0x00, 0x4C, 0x00, // Row 33
    0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x18, 0x00, // Row 34
    0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x18, 0x00, // Row 35
    0x00, 0x01, 0x80, 0x00, 0x00, 0x00, 0x10, 0x00, // Row 36
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 37
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 38
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 39
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 40
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Row 41
];

const LOGO_DISPLAY_MS: u64 = 2000;

// USB_ICON bitmap: 32x32 pixels, 1-bit per pixel (MSB first)
// Each row is 4 bytes (32 bits), 32 rows total = 128 bytes
const USB_ICON_WIDTH: u32 = 32;
#[allow(dead_code)]
const USB_ICON_HEIGHT: u32 = 32;
const USB_ICON: [u8; 128] = [
    0xFF, 0xFF, 0xFF, 0xFF, // Row 0
    0xFF, 0xFF, 0xFF, 0xFF, // Row 1
    0xFF, 0xFF, 0xFF, 0xFF, // Row 2
    0xFF, 0xFF, 0xFF, 0xFF, // Row 3
    0xFF, 0xFF, 0xFF, 0xFF, // Row 4
    0xFF, 0xFF, 0xFF, 0xFF, // Row 5
    0xFF, 0x80, 0x00, 0x0F, // Row 6
    0xFE, 0x00, 0x00, 0x0F, // Row 7
    0xF8, 0x00, 0x00, 0x1F, // Row 8
    0xF0, 0x00, 0x00, 0x01, // Row 9
    0xE0, 0x00, 0x00, 0x00, // Row 10
    0xE0, 0x00, 0x60, 0x00, // Row 11
    0xE3, 0x09, 0x99, 0xFC, // Row 12
    0x83, 0x09, 0x81, 0x0C, // Row 13
    0x03, 0x19, 0x81, 0x18, // Row 14
    0x03, 0x18, 0x71, 0xF8, // Row 15
    0x02, 0x18, 0x19, 0x18, // Row 16
    0x03, 0x33, 0x1B, 0x18, // Row 17
    0xC3, 0xF1, 0xF3, 0xF8, // Row 18
    0xC0, 0x00, 0x00, 0x01, // Row 19
    0xE0, 0x00, 0x00, 0x01, // Row 20
    0xE0, 0x00, 0x00, 0x07, // Row 21
    0xF0, 0x00, 0x00, 0x7F, // Row 22
    0xF8, 0x00, 0x00, 0x7F, // Row 23
    0xFF, 0x80, 0x00, 0xFF, // Row 24
    0xFF, 0xFF, 0xFF, 0xFF, // Row 25
    0xFF, 0xFF, 0xFF, 0xFF, // Row 26
    0xFF, 0xFF, 0xFF, 0xFF, // Row 27
    0xFF, 0xFF, 0xFF, 0xFF, // Row 28
    0xFF, 0xFF, 0xFF, 0xFF, // Row 29
    0xFF, 0xFF, 0xFF, 0xFF, // Row 30
    0xFF, 0xFF, 0xFF, 0xFF, // Row 31
];

use crate::battery::estimate_battery_level;
use crate::ble_auth::{self, PairingOverlay, PairingResultReason};
use crate::display_brightness::{
    AutoBrightnessContext, BrightnessMode, EffectiveBrightness, SolarPhase,
    compute_effective_brightness, compute_solar_panel,
};
use crate::gnss as gps;
use crate::storage::MAX_BLE_BONDS;
use crate::system_info::{
    DISPLAY_TELEM, DisplayTelemetry, GpsState, SYSTEM_INFO, SystemInfo, flash_usage_kb,
};
use crate::timezone::TzCache;

const DISPLAY_UPDATE_INTERVAL_MS: u64 = 500;
const PAIRING_OVERLAY_UPDATE_INTERVAL_MS: u64 = 250;
const DISPLAY_TIMEOUT_MS: u64 = 30_000;
const SCREEN_WIDTH: i32 = 128;
const PAGE_COUNT: usize = 6;

#[cfg(feature = "ble")]
fn ble_is_connected() -> bool {
    crate::ble::is_connected()
}

#[cfg(not(feature = "ble"))]
fn ble_is_connected() -> bool {
    false
}

#[cfg(all(feature = "ble", feature = "findmy"))]
fn findmy_is_adv_active() -> bool {
    crate::ble::is_findmy_adv_active()
}

#[cfg(all(not(feature = "ble"), feature = "findmy"))]
fn findmy_is_adv_active() -> bool {
    false
}

/// Transparent `WriteOnlyDataCommand` wrapper that expands `ssd1306::set_brightness`
/// tagged precharge levels into full 3-register hardware dimming (`0xD9` Phase1/Phase2
/// Pre-Charge + `0xDB` VCOMH Deselect + `0x81` Contrast) so low/pre-sleep dimming
/// spans the full perceptual luminance range on SSD1306/SSD1315 panels.
struct BrightnessDi<DI>(DI);

impl<DI: WriteOnlyDataCommand> WriteOnlyDataCommand for BrightnessDi<DI> {
    fn send_commands(&mut self, cmd: DataFormat<'_>) -> Result<(), DisplayError> {
        if let DataFormat::U8(bytes) = cmd
            && bytes.len() == 2
            && bytes[0] == 0xD9
        {
            let override_regs: Option<(u8, u8)> = match bytes[1] {
                0x11 => Some((0x22, 0x00)), // Dimmest: safe 0x22 pre-charge, VCOMH=0.65*Vcc
                0x31 => Some((0x22, 0x00)), // Dim:     safe 0x22 pre-charge, VCOMH=0.65*Vcc
                0x51 => Some((0x22, 0x20)), // Normal:  safe 0x22 pre-charge, VCOMH=0.77*Vcc
                0xF1 => Some((0xF1, 0x30)), // Brightest: Phase1=1, Phase2=15, VCOMH=0.83*Vcc
                _ => None,
            };
            if let Some((precharge, vcomh)) = override_regs {
                self.0.send_commands(DataFormat::U8(&[0xD9, precharge]))?;
                return self.0.send_commands(DataFormat::U8(&[0xDB, vcomh]));
            }
        }
        self.0.send_commands(cmd)
    }

    fn send_data(&mut self, buf: DataFormat<'_>) -> Result<(), DisplayError> {
        self.0.send_data(buf)
    }
}

#[cfg(feature = "board-v1")]
type SharedI2c = I2cDevice<'static, NoopRawMutex, twim::Twim<'static>>;
#[cfg(feature = "board-v1")]
type DefaultDi = BrightnessDi<I2CInterface<SharedI2c>>;
#[cfg(feature = "board-v2")]
type DefaultDi = BrightnessDi<I2CInterface<twim::Twim<'static>>>;

type Display<DI = DefaultDi> =
    Ssd1306<DI, DisplaySize128x64, BufferedGraphicsMode<DisplaySize128x64>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DisplayPage {
    Main,
    Gnss,
    Location,
    Sun,
    FindMy,
    Diag,
}

impl DisplayPage {
    const fn index(self) -> usize {
        match self {
            DisplayPage::Main => 0,
            DisplayPage::Gnss => 1,
            DisplayPage::Location => 2,
            DisplayPage::Sun => 3,
            DisplayPage::FindMy => 4,
            DisplayPage::Diag => 5,
        }
    }
}

#[derive(Clone, Copy)]
struct DisplayTimeAnchor {
    unix_ts: u64,
    monotonic_ms: u64,
}

#[derive(Clone, Copy)]
struct FindMyDisplayTime {
    unix_ts: Option<u64>,
    estimated: bool,
}

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum DisplayCommand {
    Toggle,
    TurnOn,
    TurnOff,
    ResetTimeout,
    UsbMode,
    SetFindMyAddress([u8; 6]),
    ClearFindMyAddress,
    BrightnessChanged,
    PairingOverlayChanged,
}

static DISPLAY_COMMANDS: Channel<CriticalSectionRawMutex, DisplayCommand, 8> = Channel::new();
static DISPLAY_BRIGHTNESS_MODE: AtomicU8 = AtomicU8::new(BrightnessMode::Auto as u8);

pub fn send_command(cmd: DisplayCommand) {
    let _ = DISPLAY_COMMANDS.try_send(cmd);
}

pub fn get_brightness_mode() -> BrightnessMode {
    BrightnessMode::from_u8(DISPLAY_BRIGHTNESS_MODE.load(Ordering::Relaxed))
        .unwrap_or(BrightnessMode::Auto)
}

pub fn set_brightness_mode(mode: BrightnessMode) {
    DISPLAY_BRIGHTNESS_MODE.store(mode.as_u8(), Ordering::Relaxed);
    send_command(DisplayCommand::BrightnessChanged);
}

fn to_ssd1306_brightness(level: EffectiveBrightness) -> Brightness {
    // High nibble tags (`1, 3, 5, 15`) are expanded by `BrightnessDi` into full
    // (Pre-Charge 0xD9, VCOMH 0xDB) register pairs, followed by Contrast 0x81 here.
    // Note: Contrast=0x00 blanks SSD1315 panels and Contrast=0x01/PreCharge=0x12 can flicker,
    // so `Dimmest` uses safe `0x06` + `PreCharge=0x22` + `VCOMH=0x00`.
    match level {
        EffectiveBrightness::Dimmest => Brightness::custom(0x1, 0x06),
        EffectiveBrightness::Dim => Brightness::custom(0x3, 0x28),
        EffectiveBrightness::Normal => Brightness::custom(0x5, 0x8F),
        EffectiveBrightness::Brightest => Brightness::custom(0xF, 0xFF),
    }
}

fn build_brightness_context(
    info: &SystemInfo,
    telem: &DisplayTelemetry,
    now_ms: u64,
) -> AutoBrightnessContext {
    let utc_date_time = if info.date_time_valid {
        Some((info.year, info.month, info.day, info.hour, info.minute))
    } else if let Some((anchor_ts, anchor_ms)) = telem.last_utc_anchor {
        let est_ts = anchor_ts.saturating_add(now_ms.saturating_sub(anchor_ms) / 1000);
        chrono::DateTime::from_timestamp(est_ts as i64, 0).map(|dt| {
            (
                dt.year() as u16,
                dt.month() as u8,
                dt.day() as u8,
                dt.hour() as u8,
                dt.minute() as u8,
            )
        })
    } else {
        None
    };

    let coords = if info.location_valid {
        Some((info.latitude, info.longitude))
    } else {
        telem.last_coords
    };

    AutoBrightnessContext {
        utc_date_time,
        coords,
        local_time_fallback: None,
    }
}

fn apply_brightness_if_needed<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    last_applied: &mut Option<EffectiveBrightness>,
    elapsed_ms: u64,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
) {
    let ctx = build_brightness_context(info, telem, Instant::now().as_millis());
    let desired = compute_effective_brightness(get_brightness_mode(), elapsed_ms, &ctx);
    if *last_applied != Some(desired) {
        let _diag = crate::diag::DiagScope::enter(crate::diag::OLED_I2C);
        if display
            .set_brightness(to_ssd1306_brightness(desired))
            .is_ok()
        {
            *last_applied = Some(desired);
            defmt::info!("OLED brightness -> {:?}", defmt::Debug2Format(&desired));
        }
    }
}

async fn sync_brightness_from_globals<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    last_applied: &mut Option<EffectiveBrightness>,
    elapsed_ms: u64,
) {
    let info = { *SYSTEM_INFO.lock().await };
    let telem = { *DISPLAY_TELEM.lock().await };
    apply_brightness_if_needed(display, last_applied, elapsed_ms, &info, &telem);
}

#[cfg(feature = "board-v1")]
#[task]
pub async fn display_task(i2c: SharedI2c) {
    if let Some(saved) = crate::storage::read_display_brightness()
        .await
        .and_then(BrightnessMode::from_u8)
    {
        DISPLAY_BRIGHTNESS_MODE.store(saved.as_u8(), Ordering::Relaxed);
        defmt::info!(
            "Loaded OLED brightness mode: {:?}",
            defmt::Debug2Format(&saved)
        );
    }

    let interface = BrightnessDi(I2CDisplayInterface::new(i2c));
    let mut display: Display = Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0)
        .into_buffered_graphics_mode();

    if display.init().is_err() {
        defmt::warn!("Display init failed");
        return;
    }

    let mut last_applied_brightness: Option<EffectiveBrightness> = None;

    // Show startup logo
    let _ = display.set_display_on(true);
    crate::imu::set_display_on(true);
    sync_brightness_from_globals(&mut display, &mut last_applied_brightness, 0).await;
    render_logo(&mut display);
    Timer::after_millis(LOGO_DISPLAY_MS).await;

    let mut display_on = true;
    let mut last_activity = Instant::now();
    let mut usb_mode = false;
    let mut findmy_addr: Option<[u8; 6]> = None;
    let mut current_page = DisplayPage::Main;
    let mut findmy_time_anchor: Option<DisplayTimeAnchor> = None;
    let mut tz_cache = TzCache::new();

    let text_style = MonoTextStyle::new(&FONT_6X9, BinaryColor::On);
    let text_settings = TextStyleBuilder::new().baseline(Baseline::Top).build();

    // Render first frame after logo
    let mut info = { *SYSTEM_INFO.lock().await };
    info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
    {
        let telem = { *DISPLAY_TELEM.lock().await };
        apply_brightness_if_needed(&mut display, &mut last_applied_brightness, 0, &info, &telem);
    }
    render_current_page(
        &mut display,
        &text_style,
        text_settings,
        &info,
        &mut tz_cache,
        current_page,
        findmy_addr,
        &mut findmy_time_anchor,
    )
    .await;

    loop {
        if display_on {
            let overlay_now = ble_auth::current_overlay();
            let tick_ms = if overlay_now != PairingOverlay::None {
                PAIRING_OVERLAY_UPDATE_INTERVAL_MS
            } else {
                DISPLAY_UPDATE_INTERVAL_MS
            };
            match select(DISPLAY_COMMANDS.receive(), Timer::after_millis(tick_ms)).await {
                Either::First(cmd) => {
                    handle_command(
                        cmd,
                        &mut display,
                        &mut display_on,
                        &mut last_activity,
                        &mut last_applied_brightness,
                        &mut usb_mode,
                        &mut findmy_addr,
                        &mut current_page,
                        &mut findmy_time_anchor,
                        &mut tz_cache,
                        &text_style,
                        text_settings,
                    )
                    .await;
                }
                Either::Second(()) => {
                    let overlay = ble_auth::current_overlay();
                    if overlay != PairingOverlay::None {
                        last_activity = Instant::now();
                        sync_brightness_from_globals(&mut display, &mut last_applied_brightness, 0)
                            .await;
                        render_pairing_overlay(&mut display, &text_style, text_settings, overlay);
                        continue;
                    }
                    let now_ms = Instant::now().as_millis();
                    let elapsed_ms = now_ms.wrapping_sub(last_activity.as_millis());
                    if elapsed_ms > DISPLAY_TIMEOUT_MS {
                        handle_command(
                            DisplayCommand::TurnOff,
                            &mut display,
                            &mut display_on,
                            &mut last_activity,
                            &mut last_applied_brightness,
                            &mut usb_mode,
                            &mut findmy_addr,
                            &mut current_page,
                            &mut findmy_time_anchor,
                            &mut tz_cache,
                            &text_style,
                            text_settings,
                        )
                        .await;
                        continue;
                    }
                    if usb_mode {
                        sync_brightness_from_globals(
                            &mut display,
                            &mut last_applied_brightness,
                            elapsed_ms,
                        )
                        .await;
                        render_usb_mode(&mut display, &text_style, text_settings);
                    } else {
                        let mut info = { *SYSTEM_INFO.lock().await };
                        info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
                        {
                            let telem = { *DISPLAY_TELEM.lock().await };
                            apply_brightness_if_needed(
                                &mut display,
                                &mut last_applied_brightness,
                                elapsed_ms,
                                &info,
                                &telem,
                            );
                        }
                        render_current_page(
                            &mut display,
                            &text_style,
                            text_settings,
                            &info,
                            &mut tz_cache,
                            current_page,
                            findmy_addr,
                            &mut findmy_time_anchor,
                        )
                        .await;
                    }
                }
            }
        } else {
            let cmd = DISPLAY_COMMANDS.receive().await;
            handle_command(
                cmd,
                &mut display,
                &mut display_on,
                &mut last_activity,
                &mut last_applied_brightness,
                &mut usb_mode,
                &mut findmy_addr,
                &mut current_page,
                &mut findmy_time_anchor,
                &mut tz_cache,
                &text_style,
                text_settings,
            )
            .await;
        }

        while let Ok(cmd) = DISPLAY_COMMANDS.try_receive() {
            handle_command(
                cmd,
                &mut display,
                &mut display_on,
                &mut last_activity,
                &mut last_applied_brightness,
                &mut usb_mode,
                &mut findmy_addr,
                &mut current_page,
                &mut findmy_time_anchor,
                &mut tz_cache,
                &text_style,
                text_settings,
            )
            .await;
        }
    }
}

#[cfg(feature = "board-v2")]
#[task]
pub async fn display_task(mut oled_p: crate::board::SwOledPeripherals) {
    use crate::Irqs;
    use crate::board;
    use crate::power::{self, RailLease};

    if let Some(saved) = crate::storage::read_display_brightness()
        .await
        .and_then(BrightnessMode::from_u8)
    {
        DISPLAY_BRIGHTNESS_MODE.store(saved.as_u8(), Ordering::Relaxed);
        defmt::info!(
            "Loaded OLED brightness mode: {:?}",
            defmt::Debug2Format(&saved)
        );
    }

    let text_style = MonoTextStyle::new(&FONT_6X9, BinaryColor::On);
    let text_settings = TextStyleBuilder::new().baseline(Baseline::Top).build();

    let mut findmy_addr: Option<[u8; 6]> = None;
    let mut current_page = DisplayPage::Main;
    let mut findmy_time_anchor: Option<DisplayTimeAnchor> = None;
    let mut tz_cache = TzCache::new();
    let mut show_logo_on_wake = true;
    let mut want_on = true; // Attempt brief boot logo once at startup (graceful if no OLED connected)

    loop {
        if !want_on {
            // 3.3V_SW OLED lease is released; wait for TurnOn/Toggle/PairingOverlay or metadata updates
            loop {
                match DISPLAY_COMMANDS.receive().await {
                    DisplayCommand::TurnOn | DisplayCommand::Toggle => {
                        break;
                    }
                    DisplayCommand::PairingOverlayChanged => {
                        if ble_auth::current_overlay() != PairingOverlay::None {
                            break;
                        }
                    }
                    DisplayCommand::SetFindMyAddress(addr) => {
                        findmy_addr = Some(addr);
                    }
                    DisplayCommand::ClearFindMyAddress => {
                        findmy_addr = None;
                        current_page = DisplayPage::Main;
                    }
                    _ => {}
                }
            }
        }

        let acquire_outcome = match power::acquire(RailLease::Oled).await {
            Ok(o) => o,
            Err(_) => {
                want_on = false;
                continue;
            }
        };

        if matches!(acquire_outcome, power::RailAcquireOutcome::PoweredOn) {
            // Allow SSD1306 module RC reset circuit (~50 ms) to finish releasing before I2C init.
            Timer::after_millis(50).await;
        }

        if crate::battery::is_low_battery() {
            want_on = false;
            board::release_v2_oled_pins_hi_z(&mut oled_p);
            power::release(RailLease::Oled).await;
            continue;
        }

        if !board::i2c_bus_clear_oled(&mut oled_p) {
            want_on = false;
            show_logo_on_wake = false;
            board::release_v2_oled_pins_hi_z(&mut oled_p);
            power::release(RailLease::Oled).await;
            continue;
        }

        let mut cfg = twim::Config::default();
        // External R8/R9 4.7k pull-ups on 3.3V_SW -> internal pull-ups disabled
        cfg.sda_pullup = false;
        cfg.scl_pullup = false;
        let mut tx_buf = [0u8; 256];
        let mut init_failed = false;

        {
            let twi = twim::Twim::new(
                oled_p.twi.reborrow(),
                Irqs,
                oled_p.sda.reborrow(),
                oled_p.scl.reborrow(),
                cfg,
                &mut tx_buf,
            );
            let interface = BrightnessDi(I2CDisplayInterface::new(twi));
            let mut display: Display<BrightnessDi<I2CInterface<twim::Twim<'_>>>> =
                Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0)
                    .into_buffered_graphics_mode();

            let mut init_ok = display.init().is_ok();
            if !init_ok {
                Timer::after_millis(50).await;
                init_ok = display.init().is_ok();
            }

            if !init_ok {
                defmt::warn!(
                    "OLED init failed on TWISPI1 (unpopulated?); releasing rail & backing off 5 s"
                );
                want_on = false;
                show_logo_on_wake = false;
                init_failed = true;
            } else {
                let mut display_on = true;
                let mut last_activity = Instant::now();
                let mut last_applied_brightness: Option<EffectiveBrightness> = None;
                let _ = display.set_display_on(true);
                sync_brightness_from_globals(&mut display, &mut last_applied_brightness, 0).await;
                crate::imu::set_display_on(true);

                if show_logo_on_wake {
                    show_logo_on_wake = false;
                    render_logo(&mut display);
                    let logo_deadline =
                        Instant::now() + embassy_time::Duration::from_millis(LOGO_DISPLAY_MS);
                    while display_on {
                        let now = Instant::now();
                        if now >= logo_deadline {
                            break;
                        }
                        match select(DISPLAY_COMMANDS.receive(), Timer::at(logo_deadline)).await {
                            Either::First(cmd) => match cmd {
                                DisplayCommand::TurnOff => {
                                    turn_display_off(&mut display, &mut display_on);
                                    last_applied_brightness = None;
                                    current_page = DisplayPage::Main;
                                }
                                DisplayCommand::SetFindMyAddress(addr) => {
                                    findmy_addr = Some(addr);
                                }
                                DisplayCommand::ClearFindMyAddress => {
                                    findmy_addr = None;
                                    current_page = DisplayPage::Main;
                                }
                                DisplayCommand::BrightnessChanged => {
                                    sync_brightness_from_globals(
                                        &mut display,
                                        &mut last_applied_brightness,
                                        0,
                                    )
                                    .await;
                                }
                                _ => {}
                            },
                            Either::Second(_) => break,
                        }
                    }
                    last_activity = Instant::now();
                }

                let mut usb_mode = false;

                while display_on {
                    let overlay = ble_auth::current_overlay();
                    if overlay != PairingOverlay::None {
                        last_activity = Instant::now();
                        sync_brightness_from_globals(&mut display, &mut last_applied_brightness, 0)
                            .await;
                        render_pairing_overlay(&mut display, &text_style, text_settings, overlay);
                        match select(
                            DISPLAY_COMMANDS.receive(),
                            Timer::after_millis(PAIRING_OVERLAY_UPDATE_INTERVAL_MS),
                        )
                        .await
                        {
                            Either::First(cmd) => {
                                handle_command(
                                    cmd,
                                    &mut display,
                                    &mut display_on,
                                    &mut last_activity,
                                    &mut last_applied_brightness,
                                    &mut usb_mode,
                                    &mut findmy_addr,
                                    &mut current_page,
                                    &mut findmy_time_anchor,
                                    &mut tz_cache,
                                    &text_style,
                                    text_settings,
                                )
                                .await;
                            }
                            Either::Second(_) => {}
                        }
                        while let Ok(cmd) = DISPLAY_COMMANDS.try_receive() {
                            handle_command(
                                cmd,
                                &mut display,
                                &mut display_on,
                                &mut last_activity,
                                &mut last_applied_brightness,
                                &mut usb_mode,
                                &mut findmy_addr,
                                &mut current_page,
                                &mut findmy_time_anchor,
                                &mut tz_cache,
                                &text_style,
                                text_settings,
                            )
                            .await;
                        }
                        continue;
                    }

                    let elapsed = Instant::now().duration_since(last_activity).as_millis();
                    if elapsed >= DISPLAY_TIMEOUT_MS {
                        turn_display_off(&mut display, &mut display_on);
                        current_page = DisplayPage::Main;
                        break;
                    }

                    {
                        let mut info_snapshot = { *SYSTEM_INFO.lock().await };
                        info_snapshot.keep_alive_remaining_s =
                            crate::gnss::get_keep_alive_remaining_s().await;
                        {
                            let telem = { *DISPLAY_TELEM.lock().await };
                            apply_brightness_if_needed(
                                &mut display,
                                &mut last_applied_brightness,
                                elapsed,
                                &info_snapshot,
                                &telem,
                            );
                        }
                        render_current_page(
                            &mut display,
                            &text_style,
                            text_settings,
                            &info_snapshot,
                            &mut tz_cache,
                            current_page,
                            findmy_addr,
                            &mut findmy_time_anchor,
                        )
                        .await;
                    }

                    let rem_timeout = DISPLAY_TIMEOUT_MS.saturating_sub(elapsed);
                    let wait_ms = rem_timeout.min(DISPLAY_UPDATE_INTERVAL_MS);
                    match select(DISPLAY_COMMANDS.receive(), Timer::after_millis(wait_ms)).await {
                        Either::First(cmd) => {
                            handle_command(
                                cmd,
                                &mut display,
                                &mut display_on,
                                &mut last_activity,
                                &mut last_applied_brightness,
                                &mut usb_mode,
                                &mut findmy_addr,
                                &mut current_page,
                                &mut findmy_time_anchor,
                                &mut tz_cache,
                                &text_style,
                                text_settings,
                            )
                            .await;
                        }
                        Either::Second(_) => {}
                    }

                    while let Ok(cmd) = DISPLAY_COMMANDS.try_receive() {
                        handle_command(
                            cmd,
                            &mut display,
                            &mut display_on,
                            &mut last_activity,
                            &mut last_applied_brightness,
                            &mut usb_mode,
                            &mut findmy_addr,
                            &mut current_page,
                            &mut findmy_time_anchor,
                            &mut tz_cache,
                            &text_style,
                            text_settings,
                        )
                        .await;
                    }
                }
                crate::imu::set_display_on(false);
                want_on = false;
            }
        }

        board::release_v2_oled_pins_hi_z(&mut oled_p);
        power::release(RailLease::Oled).await;
        if init_failed {
            // Back off AFTER dropping TWIM1 and releasing 3.3V_SW so an absent/failing
            // panel never holds the switched rail or EasyDMA active for 5 seconds.
            Timer::after_secs(5).await;
        }
    }
}

// The display pipeline threads the display, its styles and the mutable UI state
// through each step; grouping them into a struct would only rename the same data.
#[allow(clippy::too_many_arguments)]
async fn handle_command<DI: WriteOnlyDataCommand>(
    cmd: DisplayCommand,
    display: &mut Display<DI>,
    display_on: &mut bool,
    last_activity: &mut Instant,
    last_applied_brightness: &mut Option<EffectiveBrightness>,
    usb_mode: &mut bool,
    findmy_addr: &mut Option<[u8; 6]>,
    current_page: &mut DisplayPage,
    findmy_time_anchor: &mut Option<DisplayTimeAnchor>,
    tz_cache: &mut TzCache,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
) {
    match cmd {
        DisplayCommand::Toggle => {
            if !*display_on {
                *current_page = DisplayPage::Main;
                turn_display_on(display, display_on, last_activity);
                sync_brightness_from_globals(display, last_applied_brightness, 0).await;
                if *usb_mode {
                    render_usb_mode(display, text_style, text_settings);
                } else {
                    let mut info = *SYSTEM_INFO.lock().await;
                    info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
                    render_current_page(
                        display,
                        text_style,
                        text_settings,
                        &info,
                        tz_cache,
                        *current_page,
                        *findmy_addr,
                        findmy_time_anchor,
                    )
                    .await;
                }
                return;
            }

            if *usb_mode {
                *current_page = DisplayPage::Main;
                turn_display_off(display, display_on);
                *last_applied_brightness = None;
                return;
            }

            let next_page = match *current_page {
                DisplayPage::Main => Some(DisplayPage::Gnss),
                DisplayPage::Gnss => Some(DisplayPage::Location),
                DisplayPage::Location => Some(DisplayPage::Sun),
                DisplayPage::Sun => Some(DisplayPage::FindMy),
                DisplayPage::FindMy => Some(DisplayPage::Diag),
                DisplayPage::Diag => None,
            };
            if let Some(page) = next_page {
                *current_page = page;
                *last_activity = Instant::now();
                let mut info = *SYSTEM_INFO.lock().await;
                info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
                {
                    let telem = { *DISPLAY_TELEM.lock().await };
                    apply_brightness_if_needed(display, last_applied_brightness, 0, &info, &telem);
                }
                render_current_page(
                    display,
                    text_style,
                    text_settings,
                    &info,
                    tz_cache,
                    *current_page,
                    *findmy_addr,
                    findmy_time_anchor,
                )
                .await;
            } else {
                *current_page = DisplayPage::Main;
                turn_display_off(display, display_on);
                *last_applied_brightness = None;
            }
        }
        DisplayCommand::TurnOn => {
            *current_page = DisplayPage::Main;
            turn_display_on(display, display_on, last_activity);
            sync_brightness_from_globals(display, last_applied_brightness, 0).await;
            if *usb_mode {
                render_usb_mode(display, text_style, text_settings);
            } else {
                let mut info = *SYSTEM_INFO.lock().await;
                info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
                render_current_page(
                    display,
                    text_style,
                    text_settings,
                    &info,
                    tz_cache,
                    *current_page,
                    *findmy_addr,
                    findmy_time_anchor,
                )
                .await;
            }
        }
        DisplayCommand::TurnOff => {
            *current_page = DisplayPage::Main;
            turn_display_off(display, display_on);
            *last_applied_brightness = None;
        }
        DisplayCommand::ResetTimeout => {
            *last_activity = Instant::now();
            if *display_on {
                sync_brightness_from_globals(display, last_applied_brightness, 0).await;
            }
        }
        DisplayCommand::UsbMode => {
            *usb_mode = true;
            turn_display_on(display, display_on, last_activity);
            sync_brightness_from_globals(display, last_applied_brightness, 0).await;
            render_usb_mode(display, text_style, text_settings);
        }
        DisplayCommand::SetFindMyAddress(addr) => {
            *findmy_addr = Some(addr);
            if *display_on && !*usb_mode && *current_page == DisplayPage::FindMy {
                let mut info = *SYSTEM_INFO.lock().await;
                info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
                render_current_page(
                    display,
                    text_style,
                    text_settings,
                    &info,
                    tz_cache,
                    *current_page,
                    *findmy_addr,
                    findmy_time_anchor,
                )
                .await;
            }
        }
        DisplayCommand::ClearFindMyAddress => {
            *findmy_addr = None;
            if *display_on && !*usb_mode && *current_page == DisplayPage::FindMy {
                let mut info = *SYSTEM_INFO.lock().await;
                info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
                render_current_page(
                    display,
                    text_style,
                    text_settings,
                    &info,
                    tz_cache,
                    *current_page,
                    *findmy_addr,
                    findmy_time_anchor,
                )
                .await;
            }
        }
        DisplayCommand::BrightnessChanged => {
            if *display_on {
                *last_activity = Instant::now();
                sync_brightness_from_globals(display, last_applied_brightness, 0).await;
            }
        }
        DisplayCommand::PairingOverlayChanged => {
            let overlay = ble_auth::current_overlay();
            if overlay != PairingOverlay::None {
                turn_display_on(display, display_on, last_activity);
                sync_brightness_from_globals(display, last_applied_brightness, 0).await;
                render_pairing_overlay(display, text_style, text_settings, overlay);
            } else if *display_on {
                *last_activity = Instant::now();
                sync_brightness_from_globals(display, last_applied_brightness, 0).await;
                if *usb_mode {
                    render_usb_mode(display, text_style, text_settings);
                } else {
                    let mut info = *SYSTEM_INFO.lock().await;
                    info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
                    render_current_page(
                        display,
                        text_style,
                        text_settings,
                        &info,
                        tz_cache,
                        *current_page,
                        *findmy_addr,
                        findmy_time_anchor,
                    )
                    .await;
                }
            }
        }
    }
}

fn turn_display_on<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    display_on: &mut bool,
    last_activity: &mut Instant,
) {
    if *display_on {
        *last_activity = Instant::now();
        return;
    }
    let _diag = crate::diag::DiagScope::enter(crate::diag::OLED_I2C);
    let _ = display.set_display_on(true);
    *display_on = true;
    #[cfg(feature = "board-v1")]
    crate::imu::set_display_on(true);
    *last_activity = Instant::now();
}

fn turn_display_off<DI: WriteOnlyDataCommand>(display: &mut Display<DI>, display_on: &mut bool) {
    if !*display_on {
        return;
    }
    let _diag = crate::diag::DiagScope::enter(crate::diag::OLED_I2C);
    let _ = display.clear(BinaryColor::Off);
    let _ = display.flush();
    let _ = display.set_display_on(false);
    *display_on = false;
    #[cfg(feature = "board-v1")]
    crate::imu::set_display_on(false);
}

fn render_logo<DI: WriteOnlyDataCommand>(display: &mut Display<DI>) {
    let _ = display.clear(BinaryColor::Off);

    let text_style = MonoTextStyle::new(&FONT_6X9, BinaryColor::On);
    let text_settings = TextStyleBuilder::new().baseline(Baseline::Top).build();

    // Top text: "MGT GPS Tracker"
    let title = "MGT GPS Tracker";
    let title_width = title.len() as i32 * 6; // FONT_6X9 is 6 pixels wide
    let title_x = (128 - title_width) / 2;
    Text::with_text_style(title, Point::new(title_x, 0), text_style, text_settings)
        .draw(display)
        .ok();

    // Create raw image from bitmap data (MSB first format)
    let raw_image: ImageRaw<BinaryColor> = ImageRaw::new(&FERRIS_LOGO, FERRIS_WIDTH);

    // Center the logo vertically (offset down a bit for title)
    let x = (128 - FERRIS_WIDTH as i32) / 2;
    let y = 10; // Start below title

    let image = Image::new(&raw_image, Point::new(x, y));
    let _ = image.draw(display);

    // Bottom text: "V1-XXXX · Rust" / "V2-XXXX · Rust"
    let id16 = (nrf_pac::FICR.deviceaddr(0).read() & 0xFFFF) as u16;
    let rev = match crate::board::BOARD_CAPS.revision {
        crate::board::BoardRevision::V1 => "V1",
        crate::board::BoardRevision::V2 => "V2",
    };
    let mut bottom: String<24> = String::new();
    let _ = write!(bottom, "{}-{:04X} | Rust", rev, id16);
    let bottom_width = bottom.len() as i32 * 6;
    let bottom_x = (128 - bottom_width) / 2;
    Text::with_text_style(&bottom, Point::new(bottom_x, 55), text_style, text_settings)
        .draw(display)
        .ok();

    {
        let _diag = crate::diag::DiagScope::enter(crate::diag::OLED_I2C);
        let _ = display.flush();
    }
}

#[allow(clippy::too_many_arguments)]
async fn render_current_page<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    tz_cache: &mut TzCache,
    page: DisplayPage,
    findmy_addr: Option<[u8; 6]>,
    findmy_time_anchor: &mut Option<DisplayTimeAnchor>,
) {
    let telem = { *DISPLAY_TELEM.lock().await };
    match page {
        DisplayPage::Main => {
            render_main_page(display, text_style, text_settings, info, &telem, tz_cache)
        }
        DisplayPage::Gnss => render_gnss_page(display, text_style, text_settings, info, &telem),
        DisplayPage::Location => {
            render_location_page(display, text_style, text_settings, info, &telem)
        }
        DisplayPage::Sun => {
            render_sun_page(display, text_style, text_settings, info, &telem, tz_cache)
        }
        DisplayPage::FindMy => {
            let findmy_time = resolve_findmy_display_time(info, findmy_time_anchor);
            render_findmy_page(
                display,
                text_style,
                text_settings,
                info,
                &telem,
                tz_cache,
                findmy_addr,
                findmy_time,
            )
        }
        DisplayPage::Diag => render_diag_page(display, text_style, text_settings, info, &telem),
    }
}

fn gps_badge_label(state: GpsState, fix_coarse: bool) -> (&'static str, bool) {
    match state {
        GpsState::S0Initializing => ("INIT", false),
        GpsState::S1GpsSearchingFix => ("SRCH", false),
        GpsState::S2IdleGpsOff => ("SLP", false),
        GpsState::S3TrackingFixed if fix_coarse => ("~FIX", false),
        GpsState::S3TrackingFixed => ("FIX", true),
        GpsState::S4AnalyzingStillness => ("STL", false),
        GpsState::S5AgnssProcessing => ("AGNS", false),
    }
}

fn compass_dir(course: f32) -> &'static str {
    if !course.is_finite() {
        return "--";
    }
    let idx = ((((course % 360.0) + 360.0) % 360.0 + 22.5) / 45.0) as usize % 8;
    const DIRS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    DIRS[idx]
}

fn snr_bar_level(max_snr: u8) -> u8 {
    if max_snr >= 40 {
        4
    } else if max_snr >= 34 {
        3
    } else if max_snr >= 27 {
        2
    } else if max_snr >= 18 {
        1
    } else {
        0
    }
}

fn draw_px<DI: WriteOnlyDataCommand>(display: &mut Display<DI>, x: i32, y: i32) {
    if (0..SCREEN_WIDTH).contains(&x) && (0..64).contains(&y) {
        let _ = Pixel(Point::new(x, y), BinaryColor::On).draw(display);
    }
}

fn draw_top_bar<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
) {
    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);
    let inv_text = MonoTextStyle::new(&FONT_6X9, BinaryColor::Off);

    // 1. State badge pill (left)
    let (badge, solid) = gps_badge_label(info.gps_state, telem.fix_coarse);
    let bw = (badge.len() as i32) * 6 + 4;
    if solid {
        let _ = Rectangle::new(Point::new(0, 0), Size::new(bw as u32, 11))
            .into_styled(on_fill)
            .draw(display);
        let _ =
            Text::with_text_style(badge, Point::new(2, 1), inv_text, text_settings).draw(display);
    } else {
        let _ = Rectangle::new(Point::new(0, 0), Size::new(bw as u32, 11))
            .into_styled(on_stroke)
            .draw(display);
        let _ = Text::with_text_style(badge, Point::new(2, 1), *text_style, text_settings)
            .draw(display);
    }

    // 2. BLE connected icon (solid when connected, 500ms blink while pairing mode open)
    let show_ble_icon = ble_is_connected()
        || (ble_auth::is_pairing_mode_active()
            && (Instant::now().as_millis() / 500).is_multiple_of(2));
    if show_ble_icon {
        let bx = bw + 4;
        let _ = Rectangle::new(Point::new(bx, 1), Size::new(1, 9))
            .into_styled(on_fill)
            .draw(display);
        draw_px(display, bx + 1, 2);
        draw_px(display, bx + 2, 3);
        draw_px(display, bx + 1, 4);
        draw_px(display, bx + 2, 6);
        draw_px(display, bx + 2, 7);
        draw_px(display, bx + 1, 8);
    }

    // 3. 4-bar SNR indicator + satellite count
    let sx = 48;
    let level = snr_bar_level(telem.sky.max_snr);
    for i in 0..4i32 {
        let bh = 2 + i * 2;
        if (i as u8) < level {
            let _ = Rectangle::new(Point::new(sx + i * 3, 10 - bh), Size::new(2, bh as u32))
                .into_styled(on_fill)
                .draw(display);
        } else {
            let _ = Rectangle::new(Point::new(sx + i * 3, 9), Size::new(2, 1))
                .into_styled(on_fill)
                .draw(display);
        }
    }
    let mut sat_str = String::<8>::new();
    let _ = write!(sat_str, "{:2}", info.satellites.min(99));
    let _ = Text::with_text_style(&sat_str, Point::new(sx + 13, 1), *text_style, text_settings)
        .draw(display);

    // 4. Battery % + graphical battery icon (right)
    let bat_pct: u8 = if info.battery_voltage >= 0.0 {
        estimate_battery_level(info.battery_voltage * 1000.0).clamp(0.0, 100.0) as u8
    } else {
        info.battery_percent.min(100)
    };
    let mut bat_str = String::<8>::new();
    if info.battery_voltage >= 0.0 || info.battery_percent > 0 {
        let _ = write!(bat_str, "{}%", bat_pct);
    } else {
        let _ = bat_str.push_str("--%");
    }
    let bw_txt = text_width(text_style, &bat_str);
    if crate::battery::is_usb_powered() {
        // Subtle 3x7 charging lightning bolt to the left of the battery percentage
        let lx = 110 - bw_txt - 5;
        draw_px(display, lx + 2, 2);
        draw_px(display, lx + 1, 3);
        draw_px(display, lx, 4);
        draw_px(display, lx + 1, 4);
        draw_px(display, lx, 5);
        draw_px(display, lx + 1, 5);
        draw_px(display, lx + 2, 5);
        draw_px(display, lx + 1, 6);
        draw_px(display, lx + 2, 6);
        draw_px(display, lx + 1, 7);
        draw_px(display, lx, 8);
    }
    let _ = Text::with_text_style(
        &bat_str,
        Point::new(110 - bw_txt, 1),
        *text_style,
        text_settings,
    )
    .draw(display);

    let _ = Rectangle::new(Point::new(112, 2), Size::new(14, 7))
        .into_styled(on_stroke)
        .draw(display);
    let _ = Rectangle::new(Point::new(126, 4), Size::new(2, 3))
        .into_styled(on_fill)
        .draw(display);
    let fill_w = ((bat_pct as u32 * 10) / 100).max(if bat_pct > 0 { 1 } else { 0 });
    if fill_w > 0 {
        let _ = Rectangle::new(Point::new(114, 4), Size::new(fill_w, 3))
            .into_styled(on_fill)
            .draw(display);
    }

    // Bottom divider
    let _ = Line::new(Point::new(0, 12), Point::new(SCREEN_WIDTH - 1, 12))
        .into_styled(on_stroke)
        .draw(display);
}

fn draw_page_dots<DI: WriteOnlyDataCommand>(display: &mut Display<DI>, page: DisplayPage) {
    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let active = page.index();
    for i in 0..PAGE_COUNT {
        let x = 97 + (i as i32) * 5;
        if i == active {
            let _ = Rectangle::new(Point::new(x, 58), Size::new(3, 3))
                .into_styled(on_fill)
                .draw(display);
        } else {
            draw_px(display, x + 1, 59);
        }
    }
}

struct LocalClockParts {
    hm: String<8>,
    sec: String<4>,
    hms: String<10>,
    date_tz: String<12>,
}

fn compute_local_clock(
    info: &SystemInfo,
    telem: &DisplayTelemetry,
    tz_cache: &mut TzCache,
) -> LocalClockParts {
    let mut hm = String::<8>::new();
    let mut sec = String::<4>::new();
    let mut hms = String::<10>::new();
    let mut date_tz = String::<12>::new();

    let utc = if info.date_time_valid {
        Some((
            info.year,
            info.month,
            info.day,
            info.hour,
            info.minute,
            info.second,
        ))
    } else if let Some((anchor_ts, anchor_ms)) = telem.last_utc_anchor {
        let now_ms = Instant::now().as_millis();
        let est_ts = anchor_ts.saturating_add(now_ms.saturating_sub(anchor_ms) / 1000);
        chrono::DateTime::from_timestamp(est_ts as i64, 0).map(|dt| {
            (
                dt.year() as u16,
                dt.month() as u8,
                dt.day() as u8,
                dt.hour() as u8,
                dt.minute() as u8,
                dt.second() as u8,
            )
        })
    } else {
        None
    };

    let Some((uy, um, ud, uh, umin, usec)) = utc else {
        let _ = hm.push_str("--:--");
        let _ = sec.push_str(":--");
        let _ = hms.push_str("--:--:--");
        let _ = date_tz.push_str("--/-- UTC");
        return LocalClockParts {
            hm,
            sec,
            hms,
            date_tz,
        };
    };

    let coords = if info.location_valid {
        Some((info.latitude, info.longitude))
    } else {
        telem.last_coords
    };

    let offset = if let Some((lat, lon)) = coords {
        tz_cache.get_offset(lat as f32, lon as f32, uy, um, ud, uh, umin, usec)
    } else {
        crate::timezone::UtcOffset::from_minutes(0)
    };

    let utc_min = uh as i32 * 60 + umin as i32;
    let local_min = utc_min + offset.total_minutes as i32;
    let (day_delta, adj_min) = if local_min < 0 {
        (-1i64, local_min + 24 * 60)
    } else if local_min >= 24 * 60 {
        (1i64, local_min - 24 * 60)
    } else {
        (0i64, local_min)
    };
    let lh = (adj_min / 60) as u8;
    let lm = (adj_min % 60) as u8;

    let _ = write!(hm, "{:02}:{:02}", lh, lm);
    let _ = write!(sec, ":{:02}", usec);
    let _ = write!(hms, "{:02}:{:02}:{:02}", lh, lm, usec);

    let (disp_month, disp_day) = if let Some(d) =
        chrono::NaiveDate::from_ymd_opt(uy as i32, um as u32, ud as u32)
            .and_then(|base| base.checked_add_signed(chrono::Duration::days(day_delta)))
    {
        (d.month() as u8, d.day() as u8)
    } else {
        (um, ud)
    };

    if coords.is_some() {
        let sign = if offset.is_positive() { '+' } else { '-' };
        let oh = offset.hours().unsigned_abs();
        let om = offset.minutes();
        if om == 0 {
            let _ = write!(date_tz, "{:02}/{:02} {}{}", disp_month, disp_day, sign, oh);
        } else {
            let _ = write!(
                date_tz,
                "{:02}/{:02}{}{}.{}",
                disp_month,
                disp_day,
                sign,
                oh,
                om / 6
            );
        }
    } else {
        let _ = write!(date_tz, "{:02}/{:02} UTC", disp_month, disp_day);
    }

    LocalClockParts {
        hm,
        sec,
        hms,
        date_tz,
    }
}

fn flush_display<DI: WriteOnlyDataCommand>(display: &mut Display<DI>) {
    let _diag = crate::diag::DiagScope::enter(crate::diag::OLED_I2C);
    let _ = display.flush();
}

fn render_main_page<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
    tz_cache: &mut TzCache,
) {
    let _ = display.clear(BinaryColor::Off);
    draw_top_bar(display, text_style, text_settings, info, telem);

    let big_style = MonoTextStyle::new(&FONT_10X20, BinaryColor::On);
    let inv_text = MonoTextStyle::new(text_style.font, BinaryColor::Off);
    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);
    let clk = compute_local_clock(info, telem, tz_cache);
    let profile = crate::gnss::get_track_profile();

    if info.gps_state == GpsState::S2IdleGpsOff {
        // Idle / Sleeping hero: large HH:MM + crisp :SS + date/tz + voltage/temp
        let _ = Text::with_text_style(&clk.hm, Point::new(2, 15), big_style, text_settings)
            .draw(display);
        let _ = Text::with_text_style(&clk.sec, Point::new(54, 24), *text_style, text_settings)
            .draw(display);
        let _ = Text::with_text_style(&clk.date_tz, Point::new(2, 38), *text_style, text_settings)
            .draw(display);

        let mut volt = String::<10>::new();
        if info.battery_voltage >= 0.0 {
            let _ = write!(volt, "{:.2}V", info.battery_voltage);
        } else {
            let _ = volt.push_str("--V");
        }
        let _ = Text::with_text_style(&volt, Point::new(92, 16), *text_style, text_settings)
            .draw(display);

        let mut temp = String::<10>::new();
        if info.temperature_c.is_finite() {
            let _ = write!(temp, "{:.1}C", info.temperature_c);
        } else {
            let _ = temp.push_str("--C");
        }
        let _ = Text::with_text_style(&temp, Point::new(92, 28), *text_style, text_settings)
            .draw(display);

        if profile != crate::gnss::TrackProfile::Auto {
            let tag = profile.short_tag();
            let _ = Rectangle::new(Point::new(92, 39), Size::new(20, 10))
                .into_styled(on_fill)
                .draw(display);
            let _ = Text::with_text_style(tag, Point::new(93, 40), inv_text, text_settings)
                .draw(display);
        }

        let _ = Line::new(Point::new(0, 51), Point::new(SCREEN_WIDTH - 1, 51))
            .into_styled(on_stroke)
            .draw(display);
        let mut foot = String::<20>::new();
        let _ = foot.push_str(if info.is_stationary {
            "SLEEP STILL"
        } else {
            "SLEEP MOV"
        });
        if info.keep_alive_remaining_s > 0 {
            let _ = write!(foot, " K{}m", info.keep_alive_remaining_s.div_ceil(60));
        }
        let _ = Text::with_text_style(&foot, Point::new(2, 54), *text_style, text_settings)
            .draw(display);
    } else {
        // Active / Driving / Searching hero: big speed left + HH:MM:SS / date+TZ / EPE right
        let mut spd = String::<8>::new();
        if info.location_valid && info.speed >= 0.0 {
            if info.speed >= 100.0 {
                let _ = write!(spd, "{:.0}", info.speed);
            } else {
                let _ = write!(spd, "{:.1}", info.speed);
            }
        } else {
            let _ = spd.push_str("--.-");
        }
        let _ =
            Text::with_text_style(&spd, Point::new(2, 15), big_style, text_settings).draw(display);

        let mut sub = String::<14>::new();
        if info.location_valid {
            let _ = write!(sub, "km/h {}", compass_dir(info.course));
        } else {
            let _ = sub.push_str("km/h --");
        }
        let _ = Text::with_text_style(&sub, Point::new(2, 38), *text_style, text_settings)
            .draw(display);
        if profile != crate::gnss::TrackProfile::Auto {
            let tag = profile.short_tag();
            let _ = Rectangle::new(Point::new(48, 37), Size::new(20, 10))
                .into_styled(on_fill)
                .draw(display);
            let _ = Text::with_text_style(tag, Point::new(49, 38), inv_text, text_settings)
                .draw(display);
        }

        // Vertical divider at x=70 leaves 55px (9 chars @ 6px = 54px) at x=73..127 -> "12/14 UTC" never clips!
        let _ = Line::new(Point::new(70, 15), Point::new(70, 48))
            .into_styled(on_stroke)
            .draw(display);
        let _ = Text::with_text_style(&clk.hms, Point::new(73, 16), *text_style, text_settings)
            .draw(display);
        let _ = Text::with_text_style(&clk.date_tz, Point::new(73, 28), *text_style, text_settings)
            .draw(display);

        let mut acc = String::<12>::new();
        if let Some(epe) = telem.epe_2d_m {
            if epe >= 100.0 {
                let _ = write!(acc, "E:{:.0}m", epe);
            } else {
                let _ = write!(acc, "E:{:.1}m", epe);
            }
        } else if info.hdop < 99.0 {
            let _ = write!(acc, "H:{:.1}", info.hdop);
        } else {
            let _ = acc.push_str("E:--");
        }
        let _ = Text::with_text_style(&acc, Point::new(73, 40), *text_style, text_settings)
            .draw(display);

        // Bottom summary bar
        let _ = Line::new(Point::new(0, 51), Point::new(SCREEN_WIDTH - 1, 51))
            .into_styled(on_stroke)
            .draw(display);
        let mut foot = String::<20>::new();
        if info.keep_alive_remaining_s > 0 {
            let _ = write!(
                foot,
                "{}dB K:{}m",
                telem.sky.max_snr,
                info.keep_alive_remaining_s.div_ceil(60)
            );
        } else if info.location_valid {
            if info.altitude >= 10_000.0 {
                let _ = write!(
                    foot,
                    "{}dB {:.1}k H:{:.1}",
                    telem.sky.max_snr,
                    info.altitude / 1000.0,
                    info.hdop
                );
            } else {
                let _ = write!(
                    foot,
                    "{}dB {:.0}m H:{:.1}",
                    telem.sky.max_snr, info.altitude, info.hdop
                );
            }
        } else {
            let _ = write!(foot, "{}dB VIS:{}", telem.sky.max_snr, telem.sky.visible);
        }
        let _ = Text::with_text_style(&foot, Point::new(2, 54), *text_style, text_settings)
            .draw(display);
    }

    draw_page_dots(display, DisplayPage::Main);
    flush_display(display);
}

fn render_gnss_page<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
) {
    let _ = display.clear(BinaryColor::Off);
    draw_top_bar(display, text_style, text_settings, info, telem);

    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);

    // Left: Strictly bounded Sky Plot (cx=20, cy=32, r=16 => y=16..48 inside y=13..51)
    const CX: i32 = 20;
    const CY: i32 = 32;
    const R: i32 = 16;
    let _ = Circle::with_center(Point::new(CX, CY), (R * 2) as u32)
        .into_styled(on_stroke)
        .draw(display);
    let _ = Circle::with_center(Point::new(CX, CY), R as u32)
        .into_styled(on_stroke)
        .draw(display);
    // Cardinal ticks & center dot
    let _ = Line::new(Point::new(CX, CY - R), Point::new(CX, CY - R + 2))
        .into_styled(on_stroke)
        .draw(display);
    let _ = Line::new(Point::new(CX, CY + R - 2), Point::new(CX, CY + R))
        .into_styled(on_stroke)
        .draw(display);
    let _ = Line::new(Point::new(CX - R, CY), Point::new(CX - R + 2, CY))
        .into_styled(on_stroke)
        .draw(display);
    let _ = Line::new(Point::new(CX + R - 2, CY), Point::new(CX + R, CY))
        .into_styled(on_stroke)
        .draw(display);
    draw_px(display, CX, CY);
    let _ = Text::with_text_style("N", Point::new(1, 14), *text_style, text_settings).draw(display);

    // Plot live satellites
    for sat in telem.sky.sky_sats.iter().take(telem.sky.sky_count as usize) {
        if sat.elev > 90 || sat.az >= 360 {
            continue;
        }
        let dist = ((90.0 - sat.elev as f32) / 90.0) * ((R - 2) as f32);
        let rad = (sat.az as f32 - 90.0) * (core::f32::consts::PI / 180.0);
        let sx = CX + libm::roundf(libm::cosf(rad) * dist) as i32;
        let sy = CY + libm::roundf(libm::sinf(rad) * dist) as i32;
        let rect = Rectangle::new(Point::new(sx - 1, sy - 1), Size::new(3, 3));
        if sat.snr >= 28 {
            let _ = rect.into_styled(on_fill).draw(display);
        } else {
            let _ = rect.into_styled(on_stroke).draw(display);
        }
    }

    // Vertical divider
    let _ = Line::new(Point::new(42, 14), Point::new(42, 50))
        .into_styled(on_stroke)
        .draw(display);

    // Right top: intuitive SNR max/avg header
    let mut hdr = String::<16>::new();
    if info.gps_state == GpsState::S2IdleGpsOff {
        let _ = hdr.push_str("GNSS SLEEP");
    } else if telem.sky.max_snr > 0 {
        let _ = write!(hdr, "SNR {}/{}dB", telem.sky.max_snr, telem.sky.avg_snr);
    } else {
        let _ = hdr.push_str("SNR --/--dB");
    }
    let _ =
        Text::with_text_style(&hdr, Point::new(46, 14), *text_style, text_settings).draw(display);

    // Top-6 C/N0 bar chart with 30 dB-Hz dashed reference line
    const BX0: i32 = 46;
    const BASE_Y: i32 = 47;
    const MAX_H: i32 = 21;
    let y30 = BASE_Y - (30 * MAX_H) / 50;
    let mut xx = BX0;
    while xx < BX0 + 48 {
        draw_px(display, xx, y30);
        xx += 2;
    }
    let _ = Line::new(Point::new(BX0, BASE_Y), Point::new(BX0 + 47, BASE_Y))
        .into_styled(on_stroke)
        .draw(display);

    for (idx, &v) in telem.sky.top6_snr.iter().enumerate() {
        let bh = (((v as i32).min(50) * MAX_H) / 50).max(0);
        let x = BX0 + 1 + (idx as i32) * 8;
        if bh > 0 {
            let _ = Rectangle::new(Point::new(x, BASE_Y - bh), Size::new(6, bh as u32))
                .into_styled(on_fill)
                .draw(display);
        } else {
            let _ = Rectangle::new(Point::new(x, BASE_Y - 1), Size::new(6, 1))
                .into_styled(on_fill)
                .draw(display);
        }
    }

    // Right-edge SAT used/visible
    let _ =
        Text::with_text_style("SAT", Point::new(98, 26), *text_style, text_settings).draw(display);
    let mut sat_ratio = String::<8>::new();
    let _ = write!(
        sat_ratio,
        "{}/{}",
        info.satellites.min(99),
        telem.sky.visible
    );
    let _ = Text::with_text_style(&sat_ratio, Point::new(98, 37), *text_style, text_settings)
        .draw(display);

    // Bottom full-width accuracy bar: EPE + HDOP
    let _ = Line::new(Point::new(0, 51), Point::new(SCREEN_WIDTH - 1, 51))
        .into_styled(on_stroke)
        .draw(display);
    let mut foot = String::<20>::new();
    if let Some(epe) = telem.epe_2d_m {
        let _ = write!(foot, "EPE:{:.1}m", epe);
    } else {
        let _ = foot.push_str("EPE:--");
    }
    if info.hdop < 99.0 {
        let _ = write!(foot, " H:{:.1}", info.hdop);
    } else {
        let _ = foot.push_str(" H:--");
    }
    let _ =
        Text::with_text_style(&foot, Point::new(2, 54), *text_style, text_settings).draw(display);

    draw_page_dots(display, DisplayPage::Gnss);
    flush_display(display);
}

fn render_location_page<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
) {
    let _ = display.clear(BinaryColor::Off);
    draw_top_bar(display, text_style, text_settings, info, telem);

    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);

    let mut lat_line = String::<20>::new();
    let mut lon_line = String::<20>::new();
    if info.location_valid {
        let ns = if info.latitude >= 0.0 { 'N' } else { 'S' };
        let ew = if info.longitude >= 0.0 { 'E' } else { 'W' };
        let _ = write!(lat_line, "{:.5} {}", libm::fabs(info.latitude), ns);
        let _ = write!(lon_line, "{:.5} {}", libm::fabs(info.longitude), ew);
    } else {
        let _ = lat_line.push_str("NO FIX");
        let _ = write!(lon_line, "VIS {} SATS", telem.sky.visible);
    }
    let _ = Text::with_text_style(&lat_line, Point::new(4, 15), *text_style, text_settings)
        .draw(display);
    let _ = Text::with_text_style(&lon_line, Point::new(4, 26), *text_style, text_settings)
        .draw(display);

    let _ = Line::new(Point::new(0, 37), Point::new(SCREEN_WIDTH - 1, 37))
        .into_styled(on_stroke)
        .draw(display);

    let mut mid = String::<22>::new();
    if let (Some(e2), Some(e3)) = (telem.epe_2d_m, telem.epe_3d_m) {
        let _ = write!(mid, "E2:{:.1}m E3:{:.1}m", e2, e3);
    } else if info.location_valid {
        let _ = write!(mid, "ALT {:.0}m", info.altitude);
        if info.temperature_c.is_finite() {
            let _ = write!(mid, " {:.1}C", info.temperature_c);
        }
    } else if info.temperature_c.is_finite() {
        let _ = write!(mid, "TEMP {:.1}C", info.temperature_c);
    } else {
        let _ = mid.push_str("E2:--  E3:--");
    }
    let _ =
        Text::with_text_style(&mid, Point::new(4, 41), *text_style, text_settings).draw(display);

    // Bottom: Flash capacity progress bar (v2 W25Q128) or voltage/temp fallback
    let (used_kb, total_kb) = flash_usage_kb();
    if total_kb > 0 {
        let _ = Rectangle::new(Point::new(4, 54), Size::new(42, 7))
            .into_styled(on_stroke)
            .draw(display);
        let fill_w = ((used_kb as u64 * 38) / (total_kb as u64)).min(38) as u32;
        if fill_w > 0 {
            let _ = Rectangle::new(Point::new(6, 56), Size::new(fill_w, 3))
                .into_styled(on_fill)
                .draw(display);
        }
        let mut fls = String::<12>::new();
        let used_mb_x10 = (used_kb * 10) / 1024;
        let total_mb = total_kb / 1024;
        let _ = write!(
            fls,
            "{}.{}/{}M",
            used_mb_x10 / 10,
            used_mb_x10 % 10,
            total_mb
        );
        let _ = Text::with_text_style(&fls, Point::new(50, 53), *text_style, text_settings)
            .draw(display);
    } else {
        let mut env = String::<18>::new();
        if info.battery_voltage >= 0.0 {
            let _ = write!(env, "{:.2}V", info.battery_voltage);
        }
        if info.temperature_c.is_finite() {
            let _ = write!(env, " {:.1}C", info.temperature_c);
        }
        let _ = Text::with_text_style(&env, Point::new(4, 53), *text_style, text_settings)
            .draw(display);
    }

    draw_page_dots(display, DisplayPage::Location);
    flush_display(display);
}

fn fmt_opt_hm(min: Option<u16>, out: &mut String<8>) {
    out.clear();
    if let Some(m) = min {
        let _ = write!(out, "{:02}:{:02}", (m / 60) % 24, m % 60);
    } else {
        let _ = out.push_str("--:--");
    }
}

fn draw_degree_mark<DI: WriteOnlyDataCommand>(display: &mut Display<DI>, x: i32, y: i32) {
    draw_px(display, x + 1, y);
    draw_px(display, x, y + 1);
    draw_px(display, x + 2, y + 1);
    draw_px(display, x + 1, y + 2);
}

fn draw_photo_row<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    y: i32,
    tag: &str,
    range: Option<(u16, u16)>,
    highlighted: bool,
) {
    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let inv_text = MonoTextStyle::new(&FONT_6X9, BinaryColor::Off);
    let pill_w = (tag.len() as u32) * 6 + 2;
    if highlighted {
        let _ = Rectangle::new(Point::new(1, y), Size::new(pill_w, 9))
            .into_styled(on_fill)
            .draw(display);
        let _ = Text::with_text_style(tag, Point::new(2, y), inv_text, text_settings).draw(display);
    } else {
        let _ =
            Text::with_text_style(tag, Point::new(2, y), *text_style, text_settings).draw(display);
    }

    let mut s_buf = String::<8>::new();
    let mut e_buf = String::<8>::new();
    fmt_opt_hm(range.map(|r| r.0), &mut s_buf);
    fmt_opt_hm(range.map(|r| r.1), &mut e_buf);

    let mut span = String::<16>::new();
    let _ = write!(span, "{}-{}", s_buf, e_buf);
    // 4-char tag pill occupies x=1..27; starting at x=30 leaves a 3px gap after the pill
    // and keeps the 11-char "HH:MM-HH:MM" span (ends x=95) clear of page dots at x=97.
    let _ =
        Text::with_text_style(&span, Point::new(30, y), *text_style, text_settings).draw(display);
}

fn render_sun_page<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
    tz_cache: &mut TzCache,
) {
    let _ = display.clear(BinaryColor::Off);
    draw_top_bar(display, text_style, text_settings, info, telem);

    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);
    let inv_text = MonoTextStyle::new(&FONT_6X9, BinaryColor::Off);

    // Reuse live GNSS time/coords or cached monotonic anchor so Sun page works during GPS sleep.
    let now_ms = Instant::now().as_millis();
    let utc = if info.date_time_valid {
        Some((info.year, info.month, info.day, info.hour, info.minute))
    } else if let Some((anchor_ts, anchor_ms)) = telem.last_utc_anchor {
        let est_ts = anchor_ts.saturating_add(now_ms.saturating_sub(anchor_ms) / 1000);
        chrono::DateTime::from_timestamp(est_ts as i64, 0).map(|dt| {
            (
                dt.year() as u16,
                dt.month() as u8,
                dt.day() as u8,
                dt.hour() as u8,
                dt.minute() as u8,
            )
        })
    } else {
        None
    };

    let coords = if info.location_valid {
        Some((info.latitude, info.longitude))
    } else {
        telem.last_coords
    };

    let panel = if let (Some((uy, um, ud, uh, umin)), Some((lat, lon))) = (utc, coords) {
        let tz = tz_cache.get_offset(lat as f32, lon as f32, uy, um, ud, uh, umin, 0);
        compute_solar_panel(uy, um, ud, uh, umin, tz.total_minutes, lat, lon)
    } else {
        None
    };

    let Some(sp) = panel else {
        let _ = Text::with_text_style("SUN", Point::new(2, 15), *text_style, text_settings)
            .draw(display);
        let _ = Text::with_text_style(
            "Waiting GPS time",
            Point::new(2, 30),
            *text_style,
            text_settings,
        )
        .draw(display);
        let _ = Text::with_text_style(
            "& location...",
            Point::new(2, 41),
            *text_style,
            text_settings,
        )
        .draw(display);
        draw_page_dots(display, DisplayPage::Sun);
        flush_display(display);
        return;
    };

    // Row 1 (y=14): Window tag + Live solar elevation + Phase pill
    let mut hdr = String::<16>::new();
    let _ = write!(hdr, "SUN {}", sp.window.tag());
    let _ =
        Text::with_text_style(&hdr, Point::new(2, 14), *text_style, text_settings).draw(display);

    let mut elev_str = String::<10>::new();
    let _ = write!(elev_str, "{:+.1}", sp.elevation_deg);
    let elev_x = 48;
    let _ = Text::with_text_style(
        &elev_str,
        Point::new(elev_x, 14),
        *text_style,
        text_settings,
    )
    .draw(display);
    let deg_x = elev_x + text_width(text_style, &elev_str) + 1;
    draw_degree_mark(display, deg_x, 15);

    let badge = sp.phase.badge();
    let bw = (badge.len() as i32) * 6 + 4;
    let bx = SCREEN_WIDTH - bw - 1;
    let highlight_phase = matches!(sp.phase, SolarPhase::GoldenHour | SolarPhase::BlueHour);
    if highlight_phase {
        let _ = Rectangle::new(Point::new(bx, 13), Size::new(bw as u32, 10))
            .into_styled(on_fill)
            .draw(display);
        let _ = Text::with_text_style(badge, Point::new(bx + 2, 14), inv_text, text_settings)
            .draw(display);
    } else {
        let _ = Rectangle::new(Point::new(bx, 13), Size::new(bw as u32, 10))
            .into_styled(on_stroke)
            .draw(display);
        let _ = Text::with_text_style(badge, Point::new(bx + 2, 14), *text_style, text_settings)
            .draw(display);
    }

    // Row 2 (y=23): Twilight group line 1 — Sunrise/Sunset (-0.83 deg) + Civil (-6 deg)
    let mut t1 = String::<8>::new();
    let mut t2 = String::<8>::new();
    fmt_opt_hm(sp.sun_event_min, &mut t1);
    fmt_opt_hm(sp.civil_min, &mut t2);
    let mut row2 = String::<24>::new();
    let sun_lbl = if sp.window.is_morning() {
        "RISE"
    } else {
        "SET "
    };
    let _ = write!(row2, "{} {}  CIV {}", sun_lbl, t1, t2);
    let _ =
        Text::with_text_style(&row2, Point::new(1, 23), *text_style, text_settings).draw(display);

    // Row 3 (y=32): Twilight group line 2 — Nautical (-12 deg) + Astronomical (-18 deg)
    fmt_opt_hm(sp.nautical_min, &mut t1);
    fmt_opt_hm(sp.astro_min, &mut t2);
    let mut row3 = String::<24>::new();
    let _ = write!(row3, "NAU  {}  AST {}", t1, t2);
    let _ =
        Text::with_text_style(&row3, Point::new(1, 32), *text_style, text_settings).draw(display);

    // Divider separating Twilight (top) from Photography Hours (bottom)
    let _ = Line::new(Point::new(0, 41), Point::new(SCREEN_WIDTH - 1, 41))
        .into_styled(on_stroke)
        .draw(display);

    // Rows 4-5 (y=43, y=52): Photography Blue Hour (-6..-4) & Golden Hour (-4..+6)
    // Ordered chronologically for the active half-day (AM: Blue -> Gold; PM: Gold -> Blue).
    let in_blue = sp.phase == SolarPhase::BlueHour;
    let in_gold = sp.phase == SolarPhase::GoldenHour;
    if sp.window.is_morning() {
        draw_photo_row(
            display,
            text_style,
            text_settings,
            43,
            "BLUE",
            sp.blue_hour,
            in_blue,
        );
        draw_photo_row(
            display,
            text_style,
            text_settings,
            52,
            "GOLD",
            sp.golden_hour,
            in_gold,
        );
    } else {
        draw_photo_row(
            display,
            text_style,
            text_settings,
            43,
            "GOLD",
            sp.golden_hour,
            in_gold,
        );
        draw_photo_row(
            display,
            text_style,
            text_settings,
            52,
            "BLUE",
            sp.blue_hour,
            in_blue,
        );
    }

    draw_page_dots(display, DisplayPage::Sun);
    flush_display(display);
}

#[allow(clippy::too_many_arguments)]
fn render_findmy_page<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
    tz_cache: &mut TzCache,
    findmy_addr: Option<[u8; 6]>,
    findmy_time: FindMyDisplayTime,
) {
    let _ = display.clear(BinaryColor::Off);
    draw_top_bar(display, text_style, text_settings, info, telem);

    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);
    let status = findmy_status_text(info, findmy_addr);
    let mut line1 = String::<22>::new();
    let _ = write!(line1, "FM:{}", status);
    let _ =
        Text::with_text_style(&line1, Point::new(2, 15), *text_style, text_settings).draw(display);

    let mac = format_findmy_mac(findmy_addr);
    let _ =
        Text::with_text_style(&mac, Point::new(2, 27), *text_style, text_settings).draw(display);

    let _ = Line::new(Point::new(0, 39), Point::new(SCREEN_WIDTH - 1, 39))
        .into_styled(on_stroke)
        .draw(display);

    let mut time_line = String::<22>::new();
    if info.date_time_valid {
        let clk = compute_local_clock(info, telem, tz_cache);
        let _ = write!(time_line, "T:{}", clk.hms);
    } else if telem.last_utc_anchor.is_some() {
        let clk = compute_local_clock(info, telem, tz_cache);
        let _ = write!(time_line, "T*:{}", clk.hms);
    } else if let Some(unix_ts) = findmy_time.unix_ts {
        let t = format_time_from_unix(unix_ts);
        let _ = write!(
            time_line,
            "{}{}",
            if findmy_time.estimated { "T*:" } else { "T:" },
            t
        );
    } else {
        let _ = time_line.push_str("T:N/A");
    }
    let _ = Text::with_text_style(&time_line, Point::new(2, 42), *text_style, text_settings)
        .draw(display);

    let mut env = String::<18>::new();
    if info.battery_voltage >= 0.0 {
        let _ = write!(env, "{:.2}V", info.battery_voltage);
    } else {
        let _ = env.push_str("--V");
    }
    if info.temperature_c.is_finite() {
        let _ = write!(env, " {:.1}C", info.temperature_c);
    }
    let _ =
        Text::with_text_style(&env, Point::new(2, 54), *text_style, text_settings).draw(display);

    draw_page_dots(display, DisplayPage::FindMy);
    flush_display(display);
}

fn render_diag_page<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    info: &SystemInfo,
    telem: &DisplayTelemetry,
) {
    let _ = display.clear(BinaryColor::Off);
    draw_top_bar(display, text_style, text_settings, info, telem);

    let (diag_code, reset_reas) = crate::diag::last_boot_diag();
    let (crash_pc, crash_lr, trace) = crate::diag::last_boot_crash_info();

    let fault_prefix = if diag_code & crate::diag::FAULT_BIT != 0 {
        "!"
    } else {
        ""
    };
    let mut line1 = String::<24>::new();
    let _ = write!(
        line1,
        "RST:{}({:02X}) {}{:02X}",
        crate::diag::reset_reason_name(reset_reas),
        reset_reas,
        fault_prefix,
        diag_code
    );
    let _ =
        Text::with_text_style(&line1, Point::new(2, 15), *text_style, text_settings).draw(display);

    let mut line2 = String::<24>::new();
    let _ = write!(line2, "PC:0x{:08X}", crash_pc);
    let _ =
        Text::with_text_style(&line2, Point::new(2, 24), *text_style, text_settings).draw(display);

    let mut line3 = String::<24>::new();
    let _ = write!(line3, "LR:0x{:08X}", crash_lr);
    let _ =
        Text::with_text_style(&line3, Point::new(2, 33), *text_style, text_settings).draw(display);

    let mut line4 = String::<24>::new();
    let _ = write!(
        line4,
        "TR:{:02X}-{:02X}-{:02X}-{:02X}",
        trace[0], trace[1], trace[2], trace[3]
    );
    let _ =
        Text::with_text_style(&line4, Point::new(2, 42), *text_style, text_settings).draw(display);

    let up = Instant::now().as_secs();
    let d = up / 86_400;
    let h = (up % 86_400) / 3_600;
    let m = (up % 3_600) / 60;
    let mut line5 = String::<24>::new();
    let _ = write!(
        line5,
        "UP:{}d {:02}:{:02} B:{}/{}",
        d,
        h,
        m,
        ble_auth::bond_count(),
        MAX_BLE_BONDS
    );
    let _ =
        Text::with_text_style(&line5, Point::new(2, 52), *text_style, text_settings).draw(display);

    draw_page_dots(display, DisplayPage::Diag);
    flush_display(display);
}

fn draw_centered_6x9<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text: &str,
    y: i32,
    style: MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
) {
    let w = (text.len() as i32) * 6;
    let x = ((SCREEN_WIDTH - w) / 2).max(0);
    let _ = Text::with_text_style(text, Point::new(x, y), style, text_settings).draw(display);
}

fn draw_progress_bar<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    remaining_ms: u64,
    total_ms: u64,
) {
    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);
    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let _ = Rectangle::new(Point::new(x, y), Size::new(w, h))
        .into_styled(on_stroke)
        .draw(display);
    if total_ms > 0 && w > 2 && h > 2 {
        let inner_w = w - 2;
        let fill_w = ((remaining_ms.min(total_ms) * (inner_w as u64)) / total_ms) as u32;
        if fill_w > 0 {
            let _ = Rectangle::new(Point::new(x + 1, y + 1), Size::new(fill_w, h - 2))
                .into_styled(on_fill)
                .draw(display);
        }
    }
}

fn render_pairing_overlay<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    text_style: &MonoTextStyle<'_, BinaryColor>,
    text_settings: embedded_graphics::text::TextStyle,
    overlay: PairingOverlay,
) {
    let _ = display.clear(BinaryColor::Off);
    let on_fill = PrimitiveStyle::with_fill(BinaryColor::On);
    let on_stroke = PrimitiveStyle::with_stroke(BinaryColor::On, 1);
    let inv_text = MonoTextStyle::new(&FONT_6X9, BinaryColor::Off);
    let big_style = MonoTextStyle::new(&FONT_10X20, BinaryColor::On);
    let now = Instant::now();

    let draw_header = |disp: &mut Display<DI>, badge: &str, solid: bool, right_text: &str| {
        let bw = (badge.len() as i32) * 6 + 6;
        if solid {
            let _ = Rectangle::new(Point::new(0, 0), Size::new(bw as u32, 11))
                .into_styled(on_fill)
                .draw(disp);
            let _ =
                Text::with_text_style(badge, Point::new(3, 1), inv_text, text_settings).draw(disp);
        } else {
            let _ = Rectangle::new(Point::new(0, 0), Size::new(bw as u32, 11))
                .into_styled(on_stroke)
                .draw(disp);
            let _ = Text::with_text_style(badge, Point::new(3, 1), *text_style, text_settings)
                .draw(disp);
        }
        if !right_text.is_empty() {
            let rw = (right_text.len() as i32) * 6;
            let _ = Text::with_text_style(
                right_text,
                Point::new(SCREEN_WIDTH - rw - 2, 1),
                *text_style,
                text_settings,
            )
            .draw(disp);
        }
        let _ = Line::new(Point::new(0, 12), Point::new(SCREEN_WIDTH - 1, 12))
            .into_styled(on_stroke)
            .draw(disp);
    };

    match overlay {
        PairingOverlay::None => {}
        PairingOverlay::Waiting {
            deadline,
            bond_count,
            device_name,
        } => {
            let rem_ms = deadline.saturating_duration_since(now).as_millis();
            let rem_s = rem_ms.div_ceil(1000).min(99) as u8;
            let mut right = String::<8>::new();
            let _ = write!(right, "{}s", rem_s);
            draw_header(display, "BLE PAIR", true, &right);

            draw_centered_6x9(display, "READY TO PAIR", 17, *text_style, text_settings);
            let name_str = core::str::from_utf8(&device_name).unwrap_or("MGT Tracker");
            draw_centered_6x9(display, name_str, 28, *text_style, text_settings);

            let mut bonds_line = String::<24>::new();
            if (bond_count as usize) >= MAX_BLE_BONDS {
                let _ = write!(bonds_line, "BONDS:{}/{} (FIFO)", bond_count, MAX_BLE_BONDS);
            } else {
                let _ = write!(bonds_line, "BONDS: {}/{}", bond_count, MAX_BLE_BONDS);
            }
            draw_centered_6x9(display, &bonds_line, 39, *text_style, text_settings);

            draw_progress_bar(
                display,
                4,
                50,
                120,
                4,
                rem_ms,
                ble_auth::PAIRING_WINDOW_SECS * 1000,
            );
            draw_centered_6x9(display, "HOLD: CANCEL", 55, *text_style, text_settings);
        }
        PairingOverlay::ConfirmPasskey { passkey, deadline } => {
            let rem_ms = deadline.saturating_duration_since(now).as_millis();
            let rem_s = rem_ms.div_ceil(1000).min(99) as u8;
            let mut right = String::<8>::new();
            let _ = write!(right, "{}s", rem_s);
            draw_header(display, "CONFIRM?", true, &right);

            let _ = Rectangle::new(Point::new(12, 16), Size::new(104, 26))
                .into_styled(on_stroke)
                .draw(display);
            let mut code = String::<12>::new();
            let _ = write!(code, "{:03} {:03}", passkey / 1000, passkey % 1000);
            let cw = (code.len() as i32) * 10;
            let cx = (SCREEN_WIDTH - cw) / 2;
            let _ = Text::with_text_style(&code, Point::new(cx, 19), big_style, text_settings)
                .draw(display);

            draw_progress_bar(
                display,
                12,
                46,
                104,
                4,
                rem_ms,
                ble_auth::PASSKEY_CONFIRM_TIMEOUT_SECS * 1000,
            );

            // Bottom action hints: [CLICK] OK    HOLD:NO
            let _ = Rectangle::new(Point::new(2, 53), Size::new(40, 11))
                .into_styled(on_fill)
                .draw(display);
            let _ = Text::with_text_style("CLICK", Point::new(5, 54), inv_text, text_settings)
                .draw(display);
            let _ = Text::with_text_style("OK", Point::new(45, 54), *text_style, text_settings)
                .draw(display);
            let _ =
                Text::with_text_style("HOLD:NO", Point::new(82, 54), *text_style, text_settings)
                    .draw(display);
        }
        PairingOverlay::DisplayPasskey { passkey, deadline } => {
            let rem_ms = deadline.saturating_duration_since(now).as_millis();
            let rem_s = rem_ms.div_ceil(1000).min(99) as u8;
            let mut right = String::<8>::new();
            let _ = write!(right, "{}s", rem_s);
            draw_header(display, "ENTER PIN", true, &right);

            let _ = Rectangle::new(Point::new(12, 16), Size::new(104, 26))
                .into_styled(on_stroke)
                .draw(display);
            let mut code = String::<12>::new();
            let _ = write!(code, "{:03} {:03}", passkey / 1000, passkey % 1000);
            let cw = (code.len() as i32) * 10;
            let cx = (SCREEN_WIDTH - cw) / 2;
            let _ = Text::with_text_style(&code, Point::new(cx, 19), big_style, text_settings)
                .draw(display);

            draw_progress_bar(
                display,
                12,
                46,
                104,
                4,
                rem_ms,
                ble_auth::PASSKEY_CONFIRM_TIMEOUT_SECS * 1000,
            );
            draw_centered_6x9(
                display,
                "TYPE ON HOST  HOLD:NO",
                54,
                *text_style,
                text_settings,
            );
        }
        PairingOverlay::Result {
            success,
            bond_count,
            fifo_evicted,
            reason,
            ..
        } => {
            if success {
                draw_header(display, "PAIRED", true, "");
                draw_centered_6x9(display, "PAIRING OK!", 25, *text_style, text_settings);
                let mut line = String::<24>::new();
                if fifo_evicted {
                    let _ = write!(line, "BONDS: {}/{} (FIFO)", bond_count, MAX_BLE_BONDS);
                } else {
                    let _ = write!(line, "BONDS: {}/{}", bond_count, MAX_BLE_BONDS);
                }
                draw_centered_6x9(display, &line, 39, *text_style, text_settings);
            } else {
                draw_header(display, "FAILED", false, "");
                draw_centered_6x9(display, "PAIR FAILED", 25, *text_style, text_settings);
                let reason_str = match reason {
                    PairingResultReason::Canceled => "(CANCELED)",
                    PairingResultReason::Timeout => "(TIMEOUT)",
                    PairingResultReason::Rejected => "(REJECTED)",
                    PairingResultReason::Failed | PairingResultReason::Ok => "(ERROR)",
                };
                draw_centered_6x9(display, reason_str, 39, *text_style, text_settings);
            }
        }
        PairingOverlay::BondsCleared { .. } => {
            draw_header(display, "BLE AUTH", true, "");
            draw_centered_6x9(display, "BONDS CLEARED", 26, *text_style, text_settings);
            let mut line = String::<16>::new();
            let _ = write!(line, "BONDS: 0/{}", MAX_BLE_BONDS);
            draw_centered_6x9(display, &line, 40, *text_style, text_settings);
        }
    }

    flush_display(display);
}

fn render_usb_mode<DI: WriteOnlyDataCommand>(
    display: &mut Display<DI>,
    _text_style: &MonoTextStyle<'_, BinaryColor>,
    _text_settings: embedded_graphics::text::TextStyle,
) {
    let _ = display.clear(BinaryColor::Off);

    let text_style = MonoTextStyle::new(&FONT_6X9, BinaryColor::On);
    let text_settings = TextStyleBuilder::new().baseline(Baseline::Top).build();

    // Top text: "USB Mass Storage"
    let title = "USB Mass Storage";
    let title_width = title.len() as i32 * 6;
    let title_x = (128 - title_width) / 2;
    Text::with_text_style(title, Point::new(title_x, 2), text_style, text_settings)
        .draw(display)
        .ok();

    // Draw USB icon from bitmap (centered)
    let raw_image: ImageRaw<BinaryColor> = ImageRaw::new(&USB_ICON, USB_ICON_WIDTH);
    let icon_x = (128 - USB_ICON_WIDTH as i32) / 2;
    let icon_y = 14;
    let image = Image::new(&raw_image, Point::new(icon_x, icon_y));
    let _ = image.draw(display);

    // Status text
    let status = "Connected";
    let status_width = status.len() as i32 * 6;
    let status_x = (128 - status_width) / 2;
    Text::with_text_style(status, Point::new(status_x, 48), text_style, text_settings)
        .draw(display)
        .ok();

    // Bottom hint
    let hint = "Safe to transfer";
    let hint_width = hint.len() as i32 * 6;
    let hint_x = (128 - hint_width) / 2;
    Text::with_text_style(hint, Point::new(hint_x, 57), text_style, text_settings)
        .draw(display)
        .ok();

    let _ = display.flush();
}

fn resolve_findmy_display_time(
    info: &SystemInfo,
    anchor: &mut Option<DisplayTimeAnchor>,
) -> FindMyDisplayTime {
    if let Some(unix_ts) = info_unix_ts(info) {
        *anchor = Some(DisplayTimeAnchor {
            unix_ts,
            monotonic_ms: Instant::now().as_millis(),
        });
        return FindMyDisplayTime {
            unix_ts: Some(unix_ts),
            estimated: false,
        };
    }

    if let Some(base) = *anchor {
        let now_ms = Instant::now().as_millis();
        let elapsed_secs = now_ms.saturating_sub(base.monotonic_ms) / 1000;
        return FindMyDisplayTime {
            unix_ts: Some(base.unix_ts.saturating_add(elapsed_secs)),
            estimated: true,
        };
    }

    FindMyDisplayTime {
        unix_ts: None,
        estimated: false,
    }
}

fn format_time_from_unix(unix_ts: u64) -> String<32> {
    let mut out = String::<32>::new();
    if let Some(dt) = chrono::DateTime::from_timestamp(unix_ts as i64, 0) {
        let _ = write!(
            out,
            "{:02}:{:02}:{:02}",
            dt.hour(),
            dt.minute(),
            dt.second()
        );
    } else {
        out.push_str("N/A").ok();
    }
    out
}

fn format_findmy_mac(addr: Option<[u8; 6]>) -> String<32> {
    let mut out = String::<32>::new();
    if let Some(a) = addr {
        let _ = write!(
            out,
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            a[5], a[4], a[3], a[2], a[1], a[0]
        );
    } else {
        out.push_str("N/A").ok();
    }
    out
}

#[cfg(feature = "findmy")]
fn findmy_status_text(info: &SystemInfo, _findmy_addr: Option<[u8; 6]>) -> String<32> {
    let mut out = String::<32>::new();
    match crate::findmy::diag_state() {
        crate::findmy::FindMyDiagState::Disabled => {
            out.push_str("Disabled").ok();
        }
        crate::findmy::FindMyDiagState::WaitingGpsTime => {
            if findmy_waiting_epoch(info) {
                out.push_str("Waiting epoch").ok();
            } else {
                out.push_str("Waiting GPS time").ok();
            }
        }
        crate::findmy::FindMyDiagState::WaitingBleIdle => {
            out.push_str("Waiting BLE idle").ok();
        }
        crate::findmy::FindMyDiagState::AddressReady => {
            out.push_str("Address ready").ok();
        }
        crate::findmy::FindMyDiagState::Advertising => {
            if findmy_is_adv_active() {
                out.push_str("Broadcasting").ok();
            } else if ble_is_connected() {
                out.push_str("Paused").ok();
            } else {
                out.push_str("Waiting BLE idle").ok();
            }
        }
        crate::findmy::FindMyDiagState::SetAddrFailed => {
            out.push_str("Set addr failed").ok();
        }
        crate::findmy::FindMyDiagState::AdvConfigureFailed => {
            out.push_str("Adv cfg failed").ok();
        }
        crate::findmy::FindMyDiagState::AdvStartFailed => {
            out.push_str("Adv start failed").ok();
        }
    }
    out
}

#[cfg(not(feature = "findmy"))]
fn findmy_status_text(_info: &SystemInfo, _findmy_addr: Option<[u8; 6]>) -> String<32> {
    let mut out = String::<32>::new();
    out.push_str("Disabled").ok();
    out
}

#[cfg(feature = "findmy")]
fn findmy_waiting_epoch(info: &SystemInfo) -> bool {
    let Some(unix_ts) = info_unix_ts(info) else {
        return false;
    };
    unix_ts < crate::findmy::epoch_secs()
}

#[cfg(not(feature = "findmy"))]
#[allow(dead_code)]
fn findmy_waiting_epoch(_info: &SystemInfo) -> bool {
    false
}

fn info_unix_ts(info: &SystemInfo) -> Option<u64> {
    if !info.date_time_valid {
        return None;
    }
    let dt = chrono::NaiveDate::from_ymd_opt(info.year as i32, info.month as u32, info.day as u32)?
        .and_hms_opt(info.hour as u32, info.minute as u32, info.second as u32)?;
    Some(dt.and_utc().timestamp() as u64)
}

fn text_width(style: &MonoTextStyle<'_, BinaryColor>, text: &str) -> i32 {
    let metrics = style.measure_string(text, Point::zero(), Baseline::Top);
    metrics.bounding_box.size.width as i32
}

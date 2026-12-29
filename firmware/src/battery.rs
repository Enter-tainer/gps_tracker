//! Battery ADC monitoring, LiPo SoC estimation, and v2.1 low-voltage protection.

/// Pure-Rust calculation and hysteresis module (shared with `tools/firmware_sim`).
pub mod calc {
    /// SAADC 12-bit (0..4096), gain 1/6, 0.6V internal ref => 3600 mV / 4096 = 0.87890625 mV/LSB
    pub const VBAT_MV_PER_LSB: f32 = 0.87890625;

    #[inline]
    pub fn adc_raw_to_mv(raw: i16, divider_num: u32, divider_den: u32) -> f32 {
        let clamped = if raw < 0 { 0.0 } else { raw as f32 };
        clamped * VBAT_MV_PER_LSB * (divider_num as f32) / (divider_den as f32)
    }

    #[derive(Clone, Debug)]
    pub struct BatteryEma {
        alpha: f32,
        value_mv: Option<f32>,
    }

    impl BatteryEma {
        pub const fn new(alpha: f32) -> Self {
            Self {
                alpha,
                value_mv: None,
            }
        }

        pub fn update(&mut self, sample_mv: f32) -> f32 {
            let v = match self.value_mv {
                None => sample_mv,
                Some(prev) => {
                    // Use fast-step alpha when voltage jumps >= 80 mV (e.g. charger plugged/unplugged)
                    let alpha = if (sample_mv - prev).abs() >= 80.0 {
                        0.70
                    } else {
                        self.alpha
                    };
                    prev * (1.0 - alpha) + sample_mv * alpha
                }
            };
            self.value_mv = Some(v);
            v
        }

        #[allow(dead_code)]
        pub fn current(&self) -> Option<f32> {
            self.value_mv
        }
    }

    /// Estimate Li-ion / LiPo percentage (0..100%) from terminal voltage in mV.
    pub fn estimate_battery_level(voltage_mv: f32) -> f32 {
        const TABLE: &[(f32, f32)] = &[
            (4200.0, 100.0),
            (4150.0, 95.0),
            (4110.0, 90.0),
            (4080.0, 85.0),
            (4020.0, 80.0),
            (3980.0, 75.0),
            (3950.0, 70.0),
            (3910.0, 65.0),
            (3870.0, 60.0),
            (3850.0, 55.0),
            (3840.0, 50.0),
            (3820.0, 45.0),
            (3800.0, 40.0),
            (3790.0, 35.0),
            (3770.0, 30.0),
            (3750.0, 25.0),
            (3730.0, 20.0),
            (3710.0, 15.0),
            (3690.0, 10.0),
            (3610.0, 5.0),
            (3270.0, 0.0),
        ];

        if voltage_mv >= TABLE[0].0 {
            return 100.0;
        }
        if voltage_mv <= TABLE[TABLE.len() - 1].0 {
            return 0.0;
        }
        for i in 0..TABLE.len() - 1 {
            let (v_high, p_high) = TABLE[i];
            let (v_low, p_low) = TABLE[i + 1];
            if voltage_mv >= v_low && voltage_mv <= v_high {
                let ratio = (voltage_mv - v_low) / (v_high - v_low);
                return p_low + ratio * (p_high - p_low);
            }
        }
        0.0
    }

    /// Single-threshold low-battery hysteresis guard:
    /// - `< low_mv` (2800 mV on v2): stop GPS/OLED and lock NOR flash writes
    /// - `>= recover_mv` (3050 mV on v2): resume normal operation
    #[derive(Clone, Debug)]
    pub struct LowBatteryGuard {
        low_mv: u16,
        recover_mv: u16,
        low: bool,
    }

    impl LowBatteryGuard {
        pub const fn new(low_mv: u16, recover_mv: u16) -> Self {
            Self {
                low_mv,
                recover_mv,
                low: false,
            }
        }

        #[allow(dead_code)]
        pub fn seed(&mut self, low: bool) {
            self.low = low;
        }

        #[allow(dead_code)]
        pub fn is_low(&self) -> bool {
            self.low
        }

        pub fn update(&mut self, voltage_mv: f32) -> bool {
            self.update_raw_and_filtered(voltage_mv, voltage_mv, false)
        }

        /// Evaluate low-battery lock using instantaneous `raw_mv` for prompt droop tripping
        /// (avoiding 0.2 EMA lag) and `filtered_mv` for clean recovery hysteresis.
        /// While `usb_powered` is true (VBUS detected), never trip or hold low-battery lock.
        pub fn update_raw_and_filtered(
            &mut self,
            raw_mv: f32,
            filtered_mv: f32,
            usb_powered: bool,
        ) -> bool {
            if usb_powered {
                self.low = false;
                return false;
            }
            if self.low_mv > 0 && (raw_mv < self.low_mv as f32 || filtered_mv < self.low_mv as f32)
            {
                self.low = true;
            } else if self.recover_mv == 0 || filtered_mv >= self.recover_mv as f32 {
                self.low = false;
            }
            self.low
        }
    }
}

pub use calc::estimate_battery_level;

#[cfg(not(feature = "host-test"))]
mod runtime {
    use super::calc::{BatteryEma, LowBatteryGuard, adc_raw_to_mv, estimate_battery_level};
    use crate::Irqs;
    use crate::board::BOARD_CAPS;
    use crate::system_info::{GpsState, SYSTEM_INFO};
    use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use embassy_nrf::Peri;
    use embassy_nrf::peripherals;
    use embassy_nrf::saadc::{ChannelConfig, Config, Oversample, Resolution, Saadc, Time};
    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use embassy_sync::signal::Signal;
    use embassy_time::{Duration, Timer};

    /// Minimum plausible LiPo/system voltage (nRF52840 POR floor is ~1.7V). Readings below this
    /// indicate an unpopulated/disconnected divider (e.g. bare ProMicro) rather than a real battery.
    const MIN_VALID_VBAT_MV: f32 = 1500.0;
    const LOW_BATT_POLL_SECS: u32 = 30;

    static LOW_BATTERY: AtomicBool = AtomicBool::new(false);
    static BATTERY_PERCENT: AtomicU8 = AtomicU8::new(0);
    static BATTERY_PERCENT_CHANGED: Signal<CriticalSectionRawMutex, u8> = Signal::new();

    pub fn is_low_battery() -> bool {
        LOW_BATTERY.load(Ordering::Acquire)
    }

    #[allow(dead_code)]
    pub fn latest_battery_percent() -> u8 {
        BATTERY_PERCENT.load(Ordering::Acquire)
    }

    #[allow(dead_code)]
    pub async fn wait_battery_percent_changed() -> u8 {
        BATTERY_PERCENT_CHANGED.wait().await
    }

    fn publish_battery_percent(pct: u8) {
        let prev = BATTERY_PERCENT.swap(pct, Ordering::AcqRel);
        if prev != pct {
            BATTERY_PERCENT_CHANGED.signal(pct);
        }
    }

    /// Detect USB power / charging cleanly via nRF52840 `POWER.USBREGSTATUS.VBUSDETECT`.
    /// On ProMicro nRF52840 (`board-v1` and `board-v2`), `USB+` is wired directly to pin `AD2 (VBUS)`.
    pub fn is_usb_powered() -> bool {
        #[cfg(not(feature = "sim"))]
        {
            embassy_nrf::pac::POWER.usbregstatus().read().vbusdetect()
        }
        #[cfg(feature = "sim")]
        {
            false
        }
    }

    async fn sample_vbat_once(
        saadc_p: &mut Peri<'static, peripherals::SAADC>,
        bat_pin: &mut Peri<'static, peripherals::P0_31>,
    ) -> (i16, f32) {
        let _diag = crate::diag::AsyncDiagScope::enter(crate::diag::BAT_ADC);
        let mut config = Config::default();
        config.resolution = Resolution::_12bit;
        config.oversample = Oversample::Over8x;

        let mut channel_config = ChannelConfig::single_ended(bat_pin.reborrow());
        channel_config.time = Time::_40US;

        let mut saadc = Saadc::new(saadc_p.reborrow(), Irqs, config, [channel_config]);
        let mut buf = [0i16; 1];
        saadc.calibrate().await;
        saadc.sample(&mut buf).await;
        drop(saadc);

        let mv = adc_raw_to_mv(
            buf[0],
            BOARD_CAPS.bat_divider_num,
            BOARD_CAPS.bat_divider_den,
        );
        (buf[0], mv)
    }

    /// Take initial V_BAT measurement at boot before storage mount (`board-v2`).
    /// Prevents `lfs_format`/Flash writes below `low_batt_mv` while ignoring floating ADC `< 1500 mV`.
    #[cfg(feature = "board-v2")]
    pub async fn sample_boot_battery(
        saadc_p: &mut Peri<'static, peripherals::SAADC>,
        bat_pin: &mut Peri<'static, peripherals::P0_31>,
    ) {
        let (_, mv1) = sample_vbat_once(saadc_p, bat_pin).await;
        Timer::after_millis(5).await;
        let (raw2, mv2) = sample_vbat_once(saadc_p, bat_pin).await;
        let avg_mv = 0.5 * (mv1 + mv2);
        if avg_mv < MIN_VALID_VBAT_MV {
            defmt::warn!(
                "Boot VBAT={}mV (raw={}) < {}mV -> bare/unpopulated divider, skipping low-batt lock",
                avg_mv,
                raw2,
                MIN_VALID_VBAT_MV
            );
            let mut info = SYSTEM_INFO.lock().await;
            info.battery_voltage = -1.0;
            info.battery_percent = 0;
            return;
        }
        let mut guard =
            LowBatteryGuard::new(BOARD_CAPS.low_batt_mv, BOARD_CAPS.low_batt_recover_mv);
        let usb = is_usb_powered();
        let low = guard.update_raw_and_filtered(avg_mv, avg_mv, usb);
        LOW_BATTERY.store(low, Ordering::Release);
        let pct = estimate_battery_level(avg_mv).clamp(0.0, 100.0) as u8;
        publish_battery_percent(pct);
        {
            let mut info = SYSTEM_INFO.lock().await;
            info.battery_voltage = avg_mv / 1000.0;
            info.battery_percent = pct;
        }
        defmt::info!(
            "Boot VBAT={}mV ({}%), usb={}, low_batt={}",
            avg_mv,
            pct,
            usb,
            low
        );
    }

    fn notify_low_batt_change(low: bool) {
        if low {
            crate::gnss::notify_low_batt_lock(true);
            crate::display::send_command(crate::display::DisplayCommand::TurnOff);
        } else {
            crate::gnss::notify_low_batt_lock(false);
            crate::storage::trigger_compaction();
        }
    }

    #[embassy_executor::task]
    pub async fn battery_task(
        mut saadc_p: Peri<'static, peripherals::SAADC>,
        mut bat_pin: Peri<'static, peripherals::P0_31>,
    ) {
        let mut ema = BatteryEma::new(0.2);
        let mut guard =
            LowBatteryGuard::new(BOARD_CAPS.low_batt_mv, BOARD_CAPS.low_batt_recover_mv);
        let mut last_low = is_low_battery();
        guard.seed(last_low);
        let mut bare_logged = false;

        loop {
            let (raw, instant_mv) = sample_vbat_once(&mut saadc_p, &mut bat_pin).await;

            if instant_mv < MIN_VALID_VBAT_MV {
                if !bare_logged {
                    bare_logged = true;
                    defmt::warn!(
                        "Battery ADC raw={} ({}mV < {}mV): bare/unpopulated divider -> VBAT=N/A",
                        raw,
                        instant_mv,
                        MIN_VALID_VBAT_MV
                    );
                }
                LOW_BATTERY.store(false, Ordering::Release);
                if last_low {
                    last_low = false;
                    notify_low_batt_change(false);
                }
                let is_sleeping = {
                    let mut info = SYSTEM_INFO.lock().await;
                    info.battery_voltage = -1.0;
                    info.battery_percent = 0;
                    info.gps_state == GpsState::S2IdleGpsOff
                };
                let period_s = if is_sleeping {
                    BOARD_CAPS.bat_idle_sample_secs
                } else {
                    BOARD_CAPS.bat_active_sample_secs
                };
                Timer::after(Duration::from_secs(period_s as u64)).await;
                continue;
            }

            bare_logged = false;
            let filtered_mv = ema.update(instant_mv);
            let pct = estimate_battery_level(filtered_mv);
            let usb = is_usb_powered();
            let low = guard.update_raw_and_filtered(instant_mv, filtered_mv, usb);
            LOW_BATTERY.store(low, Ordering::Release);

            if low != last_low {
                last_low = low;
                notify_low_batt_change(low);
            }

            let pct_u8 = pct.clamp(0.0, 100.0) as u8;
            publish_battery_percent(pct_u8);
            let is_sleeping = {
                let mut info = SYSTEM_INFO.lock().await;
                info.battery_voltage = filtered_mv / 1000.0;
                info.battery_percent = pct_u8;
                info.gps_state == GpsState::S2IdleGpsOff
            };

            defmt::debug!(
                "Battery: raw={}, inst={}mV, filt={}mV, level={}%, low_batt={}",
                raw,
                instant_mv,
                filtered_mv,
                pct,
                low
            );

            let period_s = if low {
                BOARD_CAPS.bat_idle_sample_secs.min(LOW_BATT_POLL_SECS)
            } else if is_sleeping {
                BOARD_CAPS.bat_idle_sample_secs
            } else {
                BOARD_CAPS.bat_active_sample_secs
            };
            Timer::after(Duration::from_secs(period_s as u64)).await;
        }
    }
}

#[cfg(all(not(feature = "host-test"), feature = "board-v2"))]
pub use runtime::sample_boot_battery;
#[cfg(not(feature = "host-test"))]
pub use runtime::{battery_task, is_low_battery, is_usb_powered};
#[cfg(all(not(feature = "host-test"), feature = "ble"))]
pub use runtime::{latest_battery_percent, wait_battery_percent_changed};

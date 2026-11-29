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

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct LowBatteryState {
        pub flash_write_locked: bool,
        pub rail_shutoff_locked: bool,
    }

    /// Low-battery hysteresis guard (`design-v2.1-final.md §9.4`):
    /// - `< flash_write_lock_mv` (2750 mV): prohibit NOR flash writes (SPI Erase/Program)
    /// - `< low_batt_shutoff_mv` (2800 mV): force 3.3V_SW rail shutoff & deep sleep
    /// - `>= low_batt_recover_mv` (3050 mV): release both locks
    #[derive(Clone, Debug)]
    pub struct LowBatteryGuard {
        flash_lock_mv: u16,
        rail_shutoff_mv: u16,
        recover_mv: u16,
        state: LowBatteryState,
    }

    impl LowBatteryGuard {
        pub const fn new(flash_lock_mv: u16, rail_shutoff_mv: u16, recover_mv: u16) -> Self {
            Self {
                flash_lock_mv,
                rail_shutoff_mv,
                recover_mv,
                state: LowBatteryState {
                    flash_write_locked: false,
                    rail_shutoff_locked: false,
                },
            }
        }

        #[allow(dead_code)]
        pub fn seed(&mut self, flash_write_locked: bool, rail_shutoff_locked: bool) {
            self.state.flash_write_locked = flash_write_locked;
            self.state.rail_shutoff_locked = rail_shutoff_locked;
        }

        #[allow(dead_code)]
        pub fn state(&self) -> &LowBatteryState {
            &self.state
        }

        pub fn update(&mut self, voltage_mv: f32) -> &LowBatteryState {
            if self.flash_lock_mv > 0 && voltage_mv < self.flash_lock_mv as f32 {
                self.state.flash_write_locked = true;
            } else if self.recover_mv == 0 || voltage_mv >= self.recover_mv as f32 {
                self.state.flash_write_locked = false;
            }

            if self.rail_shutoff_mv > 0 && voltage_mv < self.rail_shutoff_mv as f32 {
                self.state.rail_shutoff_locked = true;
            } else if self.recover_mv == 0 || voltage_mv >= self.recover_mv as f32 {
                self.state.rail_shutoff_locked = false;
            }

            &self.state
        }
    }
}

pub use calc::estimate_battery_level;

#[cfg(not(feature = "host-test"))]
mod runtime {
    use super::calc::{adc_raw_to_mv, estimate_battery_level, BatteryEma, LowBatteryGuard};
    use crate::board::BOARD_CAPS;
    use crate::power;
    use crate::system_info::{GpsState, SYSTEM_INFO};
    use crate::Irqs;
    use core::sync::atomic::{AtomicBool, Ordering};
    use embassy_nrf::peripherals;
    use embassy_nrf::saadc::{ChannelConfig, Config, Oversample, Resolution, Saadc, Time};
    use embassy_nrf::Peri;
    use embassy_time::{Duration, Timer};

    /// Minimum plausible LiPo/system voltage (nRF52840 POR floor is ~1.7V). Readings below this
    /// indicate an unpopulated/disconnected divider (e.g. bare ProMicro) rather than a real battery.
    const MIN_VALID_VBAT_MV: f32 = 1500.0;
    const LOW_BATT_CONSECUTIVE_SAMPLES: u8 = 2;
    const SHUTOFF_RECOVERY_POLL_SECS: u32 = 30;
    const GRACEFUL_SHUTOFF_WAIT_MS: u32 = 1000;

    static FLASH_WRITE_LOCKED: AtomicBool = AtomicBool::new(false);
    static LOW_BATT_SHUTOFF: AtomicBool = AtomicBool::new(false);

    #[allow(dead_code)]
    pub fn is_flash_write_locked() -> bool {
        FLASH_WRITE_LOCKED.load(Ordering::Acquire)
    }

    #[allow(dead_code)]
    pub fn is_low_batt_shutoff() -> bool {
        LOW_BATT_SHUTOFF.load(Ordering::Acquire)
    }

    async fn sample_vbat_once(
        saadc_p: &mut Peri<'static, peripherals::SAADC>,
        bat_pin: &mut Peri<'static, peripherals::P0_31>,
    ) -> (i16, f32) {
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
    /// Prevents `lfs_format`/Flash writes below 2.75V while ignoring bare-board floating ADC `< 1500 mV`.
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
        let mut guard = LowBatteryGuard::new(
            BOARD_CAPS.flash_write_lock_mv,
            BOARD_CAPS.low_batt_shutoff_mv,
            BOARD_CAPS.low_batt_recover_mv,
        );
        let prot = guard.update(avg_mv);
        FLASH_WRITE_LOCKED.store(prot.flash_write_locked, Ordering::Release);
        LOW_BATT_SHUTOFF.store(prot.rail_shutoff_locked, Ordering::Release);
        power::set_low_batt_lock_gate(prot.rail_shutoff_locked);
        let pct = estimate_battery_level(avg_mv).clamp(0.0, 100.0) as u8;
        {
            let mut info = SYSTEM_INFO.lock().await;
            info.battery_voltage = avg_mv / 1000.0;
            info.battery_percent = pct;
        }
        defmt::info!(
            "Boot VBAT={}mV ({}%), flash_lock={}, shutoff={}",
            avg_mv,
            pct,
            prot.flash_write_locked,
            prot.rail_shutoff_locked
        );
    }

    async fn apply_shutoff_transition(locked: bool) {
        if locked {
            // Block any new rail acquisitions immediately, notify tasks so UARTE0/TWIM1
            // close cleanly while 3.3V_SW is still powered, then force-cut only after grace timeout.
            power::set_low_batt_lock_gate(true);
            crate::gnss::notify_low_batt_lock(true);
            crate::display::send_command(crate::display::DisplayCommand::TurnOff);

            let mut elapsed_ms = 0u32;
            while power::is_rail_on() && elapsed_ms < GRACEFUL_SHUTOFF_WAIT_MS {
                Timer::after_millis(25).await;
                elapsed_ms += 25;
            }
            power::sync_low_batt_lock(true, power::is_rail_on()).await;
        } else {
            power::sync_low_batt_lock(false, false).await;
            crate::gnss::notify_low_batt_lock(false);
        }
    }

    #[embassy_executor::task]
    pub async fn battery_task(
        mut saadc_p: Peri<'static, peripherals::SAADC>,
        mut bat_pin: Peri<'static, peripherals::P0_31>,
    ) {
        let mut ema = BatteryEma::new(0.2);
        let mut guard = LowBatteryGuard::new(
            BOARD_CAPS.flash_write_lock_mv,
            BOARD_CAPS.low_batt_shutoff_mv,
            BOARD_CAPS.low_batt_recover_mv,
        );

        let mut last_shutoff = is_low_batt_shutoff();
        let mut last_flash_lock = is_flash_write_locked();
        guard.seed(last_flash_lock, last_shutoff);
        let mut low_streak: u8 = if last_shutoff || last_flash_lock {
            LOW_BATT_CONSECUTIVE_SAMPLES
        } else {
            0
        };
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
                low_streak = 0;
                FLASH_WRITE_LOCKED.store(false, Ordering::Release);
                LOW_BATT_SHUTOFF.store(false, Ordering::Release);
                if last_shutoff {
                    last_shutoff = false;
                    apply_shutoff_transition(false).await;
                }
                last_flash_lock = false;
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

            let above_shutoff = BOARD_CAPS.low_batt_shutoff_mv == 0
                || filtered_mv >= BOARD_CAPS.low_batt_shutoff_mv as f32;
            let above_flash_lock = BOARD_CAPS.flash_write_lock_mv == 0
                || filtered_mv >= BOARD_CAPS.flash_write_lock_mv as f32;

            if above_shutoff && above_flash_lock {
                low_streak = 0;
            } else {
                low_streak = low_streak.saturating_add(1);
            }

            // Debounce brief load-sag transients with LOW_BATT_CONSECUTIVE_SAMPLES before tripping locks;
            // recovery hysteresis >= low_batt_recover_mv is handled inside LowBatteryGuard.
            let prev_flash = last_flash_lock;
            let prev_shutoff = last_shutoff;
            let (flash_locked, rail_locked) = if low_streak >= LOW_BATT_CONSECUTIVE_SAMPLES
                || (above_shutoff && above_flash_lock)
            {
                let prot = guard.update(filtered_mv);
                (prot.flash_write_locked, prot.rail_shutoff_locked)
            } else {
                (prev_flash, prev_shutoff)
            };

            FLASH_WRITE_LOCKED.store(flash_locked, Ordering::Release);
            LOW_BATT_SHUTOFF.store(rail_locked, Ordering::Release);

            if prev_flash && !flash_locked {
                crate::storage::trigger_compaction();
            }
            last_flash_lock = flash_locked;

            if rail_locked != last_shutoff {
                last_shutoff = rail_locked;
                apply_shutoff_transition(rail_locked).await;
            }

            let is_sleeping = {
                let mut info = SYSTEM_INFO.lock().await;
                info.battery_voltage = filtered_mv / 1000.0;
                info.battery_percent = pct.clamp(0.0, 100.0) as u8;
                info.gps_state == GpsState::S2IdleGpsOff
            };

            defmt::debug!(
                "Battery: raw={}, inst={}mV, filt={}mV, level={}%, flash_lock={}",
                raw,
                instant_mv,
                filtered_mv,
                pct,
                flash_locked
            );

            let period_s = if rail_locked {
                BOARD_CAPS.bat_idle_sample_secs.min(SHUTOFF_RECOVERY_POLL_SECS)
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
#[allow(unused_imports)]
pub use runtime::{battery_task, is_flash_write_locked, is_low_batt_shutoff};

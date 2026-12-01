//! Pure-Rust GNSS state machine core (`SmCore`) with 8s `$xxGSV` SNR sniffing and capped backoff.
//!
//! Shared directly with `tools/firmware_sim`.

use super::caps::GnssCaps;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmState {
    S0Boot,
    S1Sniffing,
    S1Acquiring,
    S2Sleep,
    S3Tracking,
    S4Reacquire,
    S5HighSpeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepReason {
    Stillness,
    IndoorNoSky,
    AcquireTimeout,
    ReacquireTimeout,
    LowBattery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmAction {
    None,
    /// Power on GPS / acquire `3.3V_SW` + wake UART.
    PowerOnGps { warm_restart: bool },
    /// Run sleep protocol (`$PAIR650,0` / drop UART / release `3.3V_SW` / enter IMU sleep).
    PowerOffGps {
        reason: SleepReason,
        next_sniff_in_s: Option<u32>,
    },
    /// Request fix rate change (e.g. `1` Hz in S3 vs `5` Hz in S5 if module supports it).
    SetFixRateHz(u8),
}

#[derive(Clone, Debug)]
pub struct SmCore {
    pub caps: &'static GnssCaps,
    pub state: SmState,
    pub moving: bool,
    pub keep_alive_s: u32,
    pub low_batt_locked: bool,

    pub phase_elapsed_s: u32,
    pub stillness_elapsed_s: u32,
    pub fix_lost_elapsed_s: u32,
    pub consecutive_failed_acquires: u16,

    /// Index into `caps.backoff_schedule_s` (`[20, 40, 60]`): 0 -> 20s, 1 -> 40s, 2 -> 60s (capped).
    pub backoff_stage: usize,
    /// Countdown while in `S2Sleep` (when moving indoors); `None` means stillness sleep (wake on motion/button).
    pub sleep_sniff_countdown_s: Option<u32>,
    /// True if currently awake due to indoor periodic sniff check while moving.
    pub indoor_backoff_active: bool,
    pub fix_valid: bool,
    pub avg_speed_kmh: f32,
}

pub const STILLNESS_SLEEP_SECS: u32 = 60;
pub const REACQUIRE_TIMEOUT_SECS: u32 = 30;
pub const HIGH_SPEED_ENTER_KMH: f32 = 20.0;
pub const HIGH_SPEED_EXIT_KMH: f32 = 15.0;

impl SmCore {
    pub const fn new(caps: &'static GnssCaps) -> Self {
        Self {
            caps,
            state: SmState::S0Boot,
            moving: true,
            keep_alive_s: 0,
            low_batt_locked: false,
            phase_elapsed_s: 0,
            stillness_elapsed_s: 0,
            fix_lost_elapsed_s: 0,
            consecutive_failed_acquires: 0,
            backoff_stage: 0,
            sleep_sniff_countdown_s: None,
            indoor_backoff_active: false,
            fix_valid: false,
            avg_speed_kmh: 0.0,
        }
    }

    pub fn is_awake(&self) -> bool {
        self.state != SmState::S2Sleep
    }

    /// Update motion flag from IMU. Rising edge while in `S2Sleep` wakes immediately (unless low-battery locked).
    pub fn on_motion_change(&mut self, moving: bool) -> SmAction {
        let was_moving = self.moving;
        self.moving = moving;
        if moving {
            self.stillness_elapsed_s = 0;
            if self.state == SmState::S2Sleep && !self.low_batt_locked && !was_moving {
                // Waking on motion from stillness: reset indoor backoff if this is fresh motion
                self.backoff_stage = 0;
                return self.wake_into_sniff(false);
            }
        }
        SmAction::None
    }

    /// Explicit user wake (button press, LIS2DW12 double-tap, or BLE wake):
    /// clears backoff timer immediately and starts sniffing sky right away.
    pub fn on_user_wake(&mut self) -> SmAction {
        if self.low_batt_locked {
            return SmAction::None;
        }
        self.backoff_stage = 0;
        self.sleep_sniff_countdown_s = None;
        self.stillness_elapsed_s = 0;
        if self.state == SmState::S2Sleep {
            self.wake_into_sniff(false)
        } else {
            SmAction::None
        }
    }

    /// Set keep-alive window in seconds (`0` cancels keep-alive).
    pub fn set_keep_alive_secs(&mut self, secs: u32) -> SmAction {
        self.keep_alive_s = secs;
        if secs > 0 && self.state == SmState::S2Sleep && !self.low_batt_locked {
            self.backoff_stage = 0;
            self.wake_into_sniff(false)
        } else {
            SmAction::None
        }
    }

    pub fn on_low_battery_lock(&mut self, locked: bool) -> SmAction {
        self.low_batt_locked = locked;
        if locked && self.state != SmState::S2Sleep {
            self.state = SmState::S2Sleep;
            self.sleep_sniff_countdown_s = None;
            self.fix_valid = false;
            SmAction::PowerOffGps {
                reason: SleepReason::LowBattery,
                next_sniff_in_s: None,
            }
        } else if !locked
            && self.state == SmState::S2Sleep
            && (self.moving || self.keep_alive_s > 0)
        {
            // Battery recovered above 3.05V: wake right away if moving or keep-alive active
            self.backoff_stage = 0;
            self.wake_into_sniff(false)
        } else {
            SmAction::None
        }
    }

    /// Wake for pending AGNSS upload while preserving indoor backoff reset.
    #[allow(dead_code)]
    pub fn on_agnss_wake(&mut self) -> SmAction {
        if self.low_batt_locked || self.state != SmState::S2Sleep {
            return SmAction::None;
        }
        self.backoff_stage = 0;
        self.sleep_sniff_countdown_s = None;
        self.wake_into_sniff(false)
    }

    /// Advance wall-clock elapsed seconds while asleep in `S2Sleep`.
    /// Keeps `keep_alive_s` and `sleep_sniff_countdown_s` accurate across long sleep waits.
    #[allow(dead_code)]
    pub fn advance_sleep_elapsed_s(&mut self, elapsed_s: u32) -> SmAction {
        if elapsed_s == 0 {
            return SmAction::None;
        }
        self.keep_alive_s = self.keep_alive_s.saturating_sub(elapsed_s);
        if self.low_batt_locked || self.state != SmState::S2Sleep {
            return SmAction::None;
        }
        if let Some(rem) = self.sleep_sniff_countdown_s {
            if elapsed_s >= rem {
                if self.moving || self.keep_alive_s > 0 {
                    return self.wake_into_sniff(true);
                } else {
                    self.sleep_sniff_countdown_s = None;
                }
            } else {
                self.sleep_sniff_countdown_s = Some(rem - elapsed_s);
            }
        }
        SmAction::None
    }

    fn wake_into_sniff(&mut self, from_backoff: bool) -> SmAction {
        self.state = if self.caps.gsv_sniff_enabled {
            SmState::S1Sniffing
        } else {
            SmState::S1Acquiring
        };
        self.phase_elapsed_s = 0;
        self.sleep_sniff_countdown_s = None;
        self.indoor_backoff_active = from_backoff;
        self.fix_valid = false;
        SmAction::PowerOnGps {
            warm_restart: false,
        }
    }

    fn current_backoff_s(&self) -> u32 {
        let idx = self
            .backoff_stage
            .min(self.caps.backoff_schedule_s.len() - 1);
        self.caps.backoff_schedule_s[idx]
    }

    fn advance_backoff(&mut self) -> u32 {
        let s = self.current_backoff_s();
        if self.backoff_stage + 1 < self.caps.backoff_schedule_s.len() {
            self.backoff_stage += 1;
        }
        s
    }

    fn enter_sleep(&mut self, reason: SleepReason, schedule_backoff: bool) -> SmAction {
        self.state = SmState::S2Sleep;
        self.phase_elapsed_s = 0;
        self.fix_valid = false;
        let next = if schedule_backoff && (self.moving || self.keep_alive_s > 0) {
            let s = self.advance_backoff();
            self.sleep_sniff_countdown_s = Some(s);
            Some(s)
        } else {
            self.sleep_sniff_countdown_s = None;
            None
        };
        SmAction::PowerOffGps {
            reason,
            next_sniff_in_s: next,
        }
    }

    /// Advance 1 second. Callers supply latest fix validity, average speed, and GSV sky check.
    #[allow(dead_code)]
    pub fn tick_1s(
        &mut self,
        has_valid_fix: bool,
        avg_speed_kmh: f32,
        gsv_saw_sky: bool,
    ) -> SmAction {
        self.tick_1s_ex(has_valid_fix, avg_speed_kmh, gsv_saw_sky, false)
    }

    /// Advance 1 second, optionally guarding against sleep transitions during active AGNSS upload.
    pub fn tick_1s_ex(
        &mut self,
        has_valid_fix: bool,
        avg_speed_kmh: f32,
        gsv_saw_sky: bool,
        agnss_active: bool,
    ) -> SmAction {
        self.fix_valid = has_valid_fix;
        self.avg_speed_kmh = avg_speed_kmh;

        if self.keep_alive_s > 0 {
            self.keep_alive_s -= 1;
        }

        if self.low_batt_locked {
            if self.state != SmState::S2Sleep {
                return self.enter_sleep(SleepReason::LowBattery, false);
            }
            return SmAction::None;
        }

        // Stillness tracking (ignored while keep_alive_s > 0 or agnss_active)
        if !self.moving && self.keep_alive_s == 0 && !agnss_active {
            self.stillness_elapsed_s = self.stillness_elapsed_s.saturating_add(1);
        } else {
            self.stillness_elapsed_s = 0;
        }

        let keep_awake = self.keep_alive_s > 0 || agnss_active;

        match self.state {
            SmState::S2Sleep => {
                if let Some(rem) = self.sleep_sniff_countdown_s {
                    if rem <= 1 {
                        if self.moving || keep_awake {
                            return self.wake_into_sniff(true);
                        } else {
                            self.sleep_sniff_countdown_s = None;
                            return SmAction::None;
                        }
                    } else {
                        self.sleep_sniff_countdown_s = Some(rem - 1);
                    }
                }
                SmAction::None
            }

            SmState::S0Boot => {
                if has_valid_fix {
                    self.backoff_stage = 0;
                    self.consecutive_failed_acquires = 0;
                    self.state = SmState::S3Tracking;
                    self.phase_elapsed_s = 0;
                    return SmAction::None;
                }
                self.phase_elapsed_s += 1;
                if !self.moving && self.stillness_elapsed_s >= STILLNESS_SLEEP_SECS && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                if self.phase_elapsed_s >= 1 {
                    self.state = if self.caps.gsv_sniff_enabled {
                        SmState::S1Sniffing
                    } else {
                        SmState::S1Acquiring
                    };
                    self.phase_elapsed_s = 0;
                }
                SmAction::None
            }

            SmState::S1Sniffing => {
                if has_valid_fix {
                    self.backoff_stage = 0;
                    self.consecutive_failed_acquires = 0;
                    self.state = SmState::S3Tracking;
                    self.phase_elapsed_s = 0;
                    return SmAction::None;
                }
                if !self.moving && self.stillness_elapsed_s >= STILLNESS_SLEEP_SECS && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                self.phase_elapsed_s += 1;
                if gsv_saw_sky || keep_awake {
                    // Sky visible or keep-alive/AGNSS active: promote to full acquisition window
                    self.state = SmState::S1Acquiring;
                    self.phase_elapsed_s = 0;
                    return SmAction::None;
                }
                if self.caps.gsv_sniff_enabled
                    && self.phase_elapsed_s >= self.caps.gsv_sniff_window_s
                {
                    // Still < 3 strong sats >= 22 dB after 8s -> indoor/underground -> sleep with capped backoff
                    self.consecutive_failed_acquires =
                        self.consecutive_failed_acquires.saturating_add(1);
                    return self.enter_sleep(SleepReason::IndoorNoSky, true);
                }
                SmAction::None
            }

            SmState::S1Acquiring => {
                if has_valid_fix {
                    self.backoff_stage = 0;
                    self.consecutive_failed_acquires = 0;
                    self.state = SmState::S3Tracking;
                    self.phase_elapsed_s = 0;
                    return SmAction::None;
                }
                if !self.moving && self.stillness_elapsed_s >= STILLNESS_SLEEP_SECS && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                self.phase_elapsed_s += 1;
                if !keep_awake && self.phase_elapsed_s >= self.caps.acquire_window_s {
                    self.consecutive_failed_acquires =
                        self.consecutive_failed_acquires.saturating_add(1);
                    return self.enter_sleep(SleepReason::AcquireTimeout, true);
                }
                SmAction::None
            }

            SmState::S3Tracking => {
                if !self.moving && self.stillness_elapsed_s >= STILLNESS_SLEEP_SECS && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                if !has_valid_fix {
                    self.fix_lost_elapsed_s = 1;
                    self.state = SmState::S4Reacquire;
                    self.phase_elapsed_s = 0;
                    return SmAction::None;
                }
                self.phase_elapsed_s += 1;
                if avg_speed_kmh >= HIGH_SPEED_ENTER_KMH {
                    self.state = SmState::S5HighSpeed;
                    self.phase_elapsed_s = 0;
                    if self.caps.max_fix_rate_hz > 1 {
                        return SmAction::SetFixRateHz(self.caps.max_fix_rate_hz);
                    }
                }
                SmAction::None
            }

            SmState::S5HighSpeed => {
                if !self.moving && self.stillness_elapsed_s >= STILLNESS_SLEEP_SECS && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                if !has_valid_fix {
                    self.fix_lost_elapsed_s = 1;
                    self.state = SmState::S4Reacquire;
                    self.phase_elapsed_s = 0;
                    if self.caps.max_fix_rate_hz > 1 {
                        return SmAction::SetFixRateHz(1);
                    }
                    return SmAction::None;
                }
                self.phase_elapsed_s += 1;
                if avg_speed_kmh <= HIGH_SPEED_EXIT_KMH {
                    self.state = SmState::S3Tracking;
                    self.phase_elapsed_s = 0;
                    if self.caps.max_fix_rate_hz > 1 {
                        return SmAction::SetFixRateHz(1);
                    }
                }
                SmAction::None
            }

            SmState::S4Reacquire => {
                if has_valid_fix {
                    self.fix_lost_elapsed_s = 0;
                    self.backoff_stage = 0;
                    self.state = SmState::S3Tracking;
                    self.phase_elapsed_s = 0;
                    return SmAction::None;
                }
                if !self.moving && self.stillness_elapsed_s >= STILLNESS_SLEEP_SECS && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                if keep_awake {
                    // Stay acquiring instead of sleeping while keep-alive or AGNSS is active
                    return SmAction::None;
                }
                self.fix_lost_elapsed_s += 1;
                if self.fix_lost_elapsed_s >= REACQUIRE_TIMEOUT_SECS {
                    return self.enter_sleep(SleepReason::ReacquireTimeout, true);
                }
                SmAction::None
            }
        }
    }
}

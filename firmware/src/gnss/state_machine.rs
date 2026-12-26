//! Pure-Rust GNSS state machine core (`SmCore`) with 8s `$xxGSV` SNR sniffing and capped backoff.
//!
//! Shared directly with `tools/firmware_sim`.

use super::caps::{GnssCaps, TrackProfile};
use super::nmea_stream::{
    FixQuality, HIGH_SPEED_RELAX_KMH, MAX_EPE_2D_FOR_VALID_FIX_M, MAX_EPE_2D_TO_HOLD_FIX_M,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmState {
    S0Boot,
    S1Sniffing,
    S1Acquiring,
    S2Sleep,
    S3Tracking,
    S4Reacquire,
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
    PowerOnGps {
        warm_restart: bool,
    },
    /// Run sleep protocol (`$PAIR650,0` / drop UART / release `3.3V_SW` / enter IMU sleep).
    PowerOffGps {
        reason: SleepReason,
        next_sniff_in_s: Option<u32>,
    },
}

#[derive(Clone, Debug)]
pub struct SmCore {
    pub caps: &'static GnssCaps,
    pub profile: TrackProfile,
    pub state: SmState,
    pub moving: bool,
    pub keep_alive_s: u32,
    pub low_batt_locked: bool,
    /// Diagnostic NMEA tap is armed (`CMD_NMEA_STREAM`): counts as "keep awake"
    /// exactly like `keep_alive_s`, but is owned by its own window so turning the
    /// tap off cannot shorten a user keep-alive. The GNSS task refreshes it from
    /// the tap's own expiry on every tick.
    pub tap_awake: bool,

    pub phase_elapsed_s: u32,
    pub stillness_elapsed_s: u32,
    pub fix_lost_elapsed_s: u32,
    /// Consecutive seconds without a tracked satellite. Sky-visible seconds reset it,
    /// so the acquisition budget only counts time when the sky is actually empty.
    pub no_signal_elapsed_s: u32,
    pub consecutive_failed_acquires: u16,

    /// Index into `caps.backoff_schedule_s` (`[20, 40, 60]`): 0 -> 20s, 1 -> 40s, 2 -> 60s (capped).
    pub backoff_stage: usize,
    /// Countdown while in `S2Sleep` (when moving indoors); `None` means stillness sleep (wake on motion/button).
    pub sleep_sniff_countdown_s: Option<u32>,
    /// True if currently awake due to indoor periodic sniff check while moving.
    pub indoor_backoff_active: bool,
    pub fix_valid: bool,
    /// Current tick's fix quality (`None`, `Coarse`, or `Fine`).
    pub fix_quality: FixQuality,
    /// Last accepted fix quality while in `S3Tracking` (preserved across 1-second debounce
    /// glitches so hysteresis does not unexpectedly snap back to strict acquisition).
    pub tracked_quality: FixQuality,
    pub avg_speed_kmh: f32,
    /// Continuous seconds spent in `S3Tracking` with a stable `Fine` fix (low/moderate speed,
    /// or high speed with tight EPE). Adaptive Low Power is only allowed past
    /// `caps.alp_after_track_s` of these, so it can never slow down acquisition, reacquisition,
    /// or urban-canyon `Coarse` convergence.
    pub stable_track_s: u32,
}

pub const STILLNESS_SLEEP_SECS: u32 = 60;
pub const TRACKING_FIX_LOSS_DEBOUNCE_SECS: u32 = 2;
pub const STILLNESS_VEHICLE_SPEED_KMH: f32 = 5.0;

impl SmCore {
    pub const fn new(caps: &'static GnssCaps) -> Self {
        Self {
            caps,
            profile: TrackProfile::Auto,
            state: SmState::S0Boot,
            moving: true,
            keep_alive_s: 0,
            low_batt_locked: false,
            tap_awake: false,
            phase_elapsed_s: 0,
            stillness_elapsed_s: 0,
            fix_lost_elapsed_s: 0,
            no_signal_elapsed_s: 0,
            consecutive_failed_acquires: 0,
            backoff_stage: 0,
            sleep_sniff_countdown_s: None,
            indoor_backoff_active: false,
            fix_valid: false,
            fix_quality: FixQuality::None,
            tracked_quality: FixQuality::None,
            avg_speed_kmh: 0.0,
            stable_track_s: 0,
        }
    }

    pub fn is_awake(&self) -> bool {
        self.state != SmState::S2Sleep
    }

    /// Current motion classification (`true` = moving). Motion is a level owned
    /// by the IMU; the caller re-samples it every tick.
    pub fn is_moving(&self) -> bool {
        self.moving
    }

    /// Quality level currently held in `S3Tracking` (`FixQuality::None` when not tracking).
    pub fn hold_quality(&self) -> FixQuality {
        if self.state == SmState::S3Tracking {
            self.tracked_quality
        } else {
            FixQuality::None
        }
    }

    /// Switch tracking profile (updates stillness timeout, ALP policy, and fix gate).
    pub fn set_profile(&mut self, profile: TrackProfile) {
        self.profile = profile;
        if !profile.allow_alp() {
            self.stable_track_s = 0;
        }
    }

    /// Whether Adaptive Low Power (`$PAIR732,1`) should be on right now.
    ///
    /// ALP duty-cycles the fix engine (~5.5 mA instead of ~10 mA) during active 1 Hz
    /// tracking as well as stationary tracking, but it slows convergence and drops SBAS,
    /// so it is only allowed after `caps.alp_after_track_s` continuous seconds of `Fine`
    /// tracking (and only in profiles that allow ALP). Search (S1), reacquisition (S4),
    /// and `Coarse` fallback always run at full power.
    pub fn alp_desired(&self) -> bool {
        self.profile.allow_alp()
            && self.caps.alp_after_track_s > 0
            && self.stable_track_s >= self.caps.alp_after_track_s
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

    /// Diagnostic NMEA tap armed: hold the receiver awake for its window.
    ///
    /// Wakes from `S2Sleep` immediately, like a user wake, so the host sees the
    /// receiver's own sentences from the first second of the measurement.
    pub fn on_tap_wake(&mut self) -> SmAction {
        self.tap_awake = true;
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

    /// Tap window closed: the receiver falls back to its normal sleep schedule
    /// (a user keep-alive running alongside it is left untouched).
    pub fn on_tap_off(&mut self) {
        self.tap_awake = false;
    }

    pub fn on_low_battery_lock(&mut self, locked: bool) -> SmAction {
        self.low_batt_locked = locked;
        if locked && self.state != SmState::S2Sleep {
            self.state = SmState::S2Sleep;
            self.sleep_sniff_countdown_s = None;
            self.fix_valid = false;
            self.fix_quality = FixQuality::None;
            self.tracked_quality = FixQuality::None;
            SmAction::PowerOffGps {
                reason: SleepReason::LowBattery,
                next_sniff_in_s: None,
            }
        } else if !locked
            && self.state == SmState::S2Sleep
            && (self.moving || self.keep_alive_s > 0 || self.tap_awake)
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
                if self.moving || self.keep_alive_s > 0 || self.tap_awake {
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
        self.no_signal_elapsed_s = 0;
        self.sleep_sniff_countdown_s = None;
        self.indoor_backoff_active = from_backoff;
        self.fix_valid = false;
        self.fix_quality = FixQuality::None;
        self.tracked_quality = FixQuality::None;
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
        self.no_signal_elapsed_s = 0;
        self.stable_track_s = 0;
        self.fix_valid = false;
        self.fix_quality = FixQuality::None;
        self.tracked_quality = FixQuality::None;
        let next = if schedule_backoff && (self.moving || self.keep_alive_s > 0 || self.tap_awake) {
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

    /// Retire from a search that is not going to produce a fix.
    ///
    /// A still device sleeps until motion or a BLE wake (`next_sniff_in_s: None`);
    /// a moving one keeps the periodic sniff backoff so an indoor walk-through
    /// still retries, just at the capped 20/40/60 s cadence.
    fn enter_no_fix_sleep(&mut self, moving_reason: SleepReason) -> SmAction {
        let reason = if self.moving {
            moving_reason
        } else {
            SleepReason::Stillness
        };
        self.enter_sleep(reason, true)
    }

    /// Advance 1 second. Callers supply latest fix validity, average speed, and GSV sky check.
    #[allow(dead_code)]
    pub fn tick_1s(
        &mut self,
        has_valid_fix: bool,
        avg_speed_kmh: f32,
        gsv_saw_sky: bool,
    ) -> SmAction {
        self.tick_1s_ex(
            has_valid_fix,
            avg_speed_kmh,
            gsv_saw_sky,
            gsv_saw_sky,
            false,
        )
    }

    /// Advance 1 second, optionally guarding against sleep transitions during active AGNSS upload.
    ///
    /// `saw_sky` decides the short sniff promotion; `saw_signal` decides whether the
    /// acquisition budget advances. They are the same measurement with their own
    /// thresholds, so the window can be tuned without moving the sniff gate.
    #[allow(dead_code)]
    pub fn tick_1s_ex(
        &mut self,
        has_valid_fix: bool,
        avg_speed_kmh: f32,
        gsv_saw_sky: bool,
        saw_signal: bool,
        agnss_active: bool,
    ) -> SmAction {
        let quality = if has_valid_fix {
            FixQuality::Fine
        } else {
            FixQuality::None
        };
        self.tick_1s_quality(
            quality,
            avg_speed_kmh,
            None,
            gsv_saw_sky,
            saw_signal,
            agnss_active,
        )
    }

    /// Tiered variant of `tick_1s_ex` accepting `FixQuality` (`None`, `Coarse`, or `Fine`)
    /// and optional receiver-reported 2D EPE.
    ///
    /// Both `Coarse` and `Fine` keep the state machine in `S3Tracking`, but Adaptive Low Power
    /// (`stable_track_s`) only advances on a `Fine` fix that is either `<= 20 km/h` (where the
    /// Fine gate already enforces tight EPE) or backed by a tight EPE (`<= 20 m` to engage,
    /// `<= 30 m` to hold) at higher speeds.
    pub fn tick_1s_quality(
        &mut self,
        fix_quality: FixQuality,
        avg_speed_kmh: f32,
        epe_2d_m: Option<f32>,
        gsv_saw_sky: bool,
        saw_signal: bool,
        agnss_active: bool,
    ) -> SmAction {
        let has_valid_fix = fix_quality.is_valid();
        self.fix_quality = fix_quality;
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

        // Stillness tracking (ignored while keep_alive_s > 0, agnss_active,
        // or moving in a smooth vehicle with a valid fix > 5 km/h)
        let vehicle_moving = has_valid_fix && avg_speed_kmh > STILLNESS_VEHICLE_SPEED_KMH;
        if !self.moving
            && !vehicle_moving
            && self.keep_alive_s == 0
            && !agnss_active
            && !self.tap_awake
        {
            self.stillness_elapsed_s = self.stillness_elapsed_s.saturating_add(1);
        } else {
            self.stillness_elapsed_s = 0;
        }

        let keep_awake = self.keep_alive_s > 0 || agnss_active || self.tap_awake;
        let stillness_limit_s = self.profile.stillness_sleep_s();

        // Acquisition budget: only seconds the receiver saw *no* satellite count
        // toward giving up. Seconds with sky visible leave the budget untouched, so a
        // fix that is still converging is never cut off mid-convergence.
        if saw_signal {
            self.no_signal_elapsed_s = 0;
        } else {
            self.no_signal_elapsed_s = self.no_signal_elapsed_s.saturating_add(1);
        }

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
                    self.tracked_quality = fix_quality;
                    self.phase_elapsed_s = 0;
                    self.stable_track_s = 0;
                    return SmAction::None;
                }
                self.phase_elapsed_s += 1;
                if !self.moving && self.stillness_elapsed_s >= stillness_limit_s && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                self.phase_elapsed_s = 0;
                self.no_signal_elapsed_s = 0;
                self.state = if self.caps.gsv_sniff_enabled {
                    SmState::S1Sniffing
                } else {
                    SmState::S1Acquiring
                };
                SmAction::None
            }

            SmState::S1Sniffing => {
                if has_valid_fix {
                    self.backoff_stage = 0;
                    self.consecutive_failed_acquires = 0;
                    self.state = SmState::S3Tracking;
                    self.tracked_quality = fix_quality;
                    self.phase_elapsed_s = 0;
                    self.stable_track_s = 0;
                    return SmAction::None;
                }
                if !self.moving && self.stillness_elapsed_s >= stillness_limit_s && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                self.phase_elapsed_s += 1;
                if gsv_saw_sky || keep_awake {
                    // Sky visible or keep-alive/AGNSS active: promote to full acquisition window
                    self.state = SmState::S1Acquiring;
                    self.phase_elapsed_s = 0;
                    self.no_signal_elapsed_s = 0;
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
                    self.tracked_quality = fix_quality;
                    self.phase_elapsed_s = 0;
                    self.stable_track_s = 0;
                    return SmAction::None;
                }
                if !self.moving && self.stillness_elapsed_s >= stillness_limit_s && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                self.phase_elapsed_s += 1;
                // Give up when the sky stayed empty for the whole budget, or when the
                // hard ceiling is reached even though satellites were visible (a window
                // with three weak satellites that never converges).
                if !keep_awake
                    && (self.no_signal_elapsed_s >= self.caps.acquire_no_signal_s
                        || self.phase_elapsed_s >= self.caps.acquire_hard_cap_s)
                {
                    self.consecutive_failed_acquires =
                        self.consecutive_failed_acquires.saturating_add(1);
                    return self.enter_no_fix_sleep(SleepReason::AcquireTimeout);
                }
                SmAction::None
            }

            SmState::S3Tracking => {
                if !self.moving && self.stillness_elapsed_s >= stillness_limit_s && !keep_awake {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                if !has_valid_fix {
                    self.fix_lost_elapsed_s = self.fix_lost_elapsed_s.saturating_add(1);
                    if self.fix_lost_elapsed_s >= TRACKING_FIX_LOSS_DEBOUNCE_SECS {
                        self.state = SmState::S4Reacquire;
                        self.tracked_quality = FixQuality::None;
                        self.phase_elapsed_s = 0;
                        self.no_signal_elapsed_s = 0;
                        self.stable_track_s = 0;
                    }
                    return SmAction::None;
                }
                self.fix_lost_elapsed_s = 0;
                self.tracked_quality = fix_quality;
                self.phase_elapsed_s += 1;
                // Adaptive Low Power engages during active or still `Fine` tracking once stable:
                // <= 20 km/h already passed the Fine EPE/HDOP gate; above 20 km/h (where high-speed
                // relaxation bypasses EPE) require tight EPE (20 m acquire / 30 m hold) so ALP
                // backs off immediately in degraded highway/urban corridors.
                let epe_tight = match epe_2d_m {
                    Some(epe) => {
                        let limit = if self.alp_desired() {
                            MAX_EPE_2D_TO_HOLD_FIX_M
                        } else {
                            MAX_EPE_2D_FOR_VALID_FIX_M
                        };
                        epe.is_finite() && epe >= 0.0 && epe <= limit
                    }
                    None => false,
                };
                if fix_quality.is_fine() && (avg_speed_kmh <= HIGH_SPEED_RELAX_KMH || epe_tight) {
                    self.stable_track_s = self.stable_track_s.saturating_add(1);
                } else {
                    self.stable_track_s = 0;
                }
                SmAction::None
            }

            SmState::S4Reacquire => {
                if has_valid_fix {
                    self.fix_lost_elapsed_s = 0;
                    self.backoff_stage = 0;
                    self.state = SmState::S3Tracking;
                    self.tracked_quality = fix_quality;
                    self.phase_elapsed_s = 0;
                    self.stable_track_s = 0;
                    return SmAction::None;
                }
                if keep_awake {
                    // Stay acquiring instead of sleeping while keep-alive or AGNSS is active
                    return SmAction::None;
                }
                if !self.moving && self.stillness_elapsed_s >= stillness_limit_s {
                    return self.enter_sleep(SleepReason::Stillness, false);
                }
                self.phase_elapsed_s += 1;
                if self.no_signal_elapsed_s >= self.caps.reacquire_no_signal_s
                    || self.phase_elapsed_s >= self.caps.reacquire_hard_cap_s
                {
                    return self.enter_no_fix_sleep(SleepReason::ReacquireTimeout);
                }
                SmAction::None
            }
        }
    }
}

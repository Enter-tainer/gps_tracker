//! Pure-Rust `3.3V_SW` dynamic rail arbitration core.
//!
//! Shared directly with `tools/firmware_sim` without hardware dependencies.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailLease {
    Gps,
    Oled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquirePlan {
    /// Rail is already ON (or arbitration is disabled on v1).
    AlreadyOn,
    /// Rail is OFF and may be turned ON after `wait_ms` (for LC76G >= 1000 ms off-time rule).
    PowerOnAfterWait { wait_ms: u32 },
    /// Denied because battery is in low-voltage shutoff lock (< 2.80 V, recovers >= 3.05 V).
    DeniedLowBattery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleasePlan {
    /// Another lease is still active (or arbitration is disabled), keep rail ON.
    KeepOn,
    /// No leases remain; shut down `3.3V_SW` and discharge capacitive loads.
    PowerOff,
}

#[derive(Clone, Debug)]
pub struct RailCore {
    pub arbitration_enabled: bool,
    pub min_off_ms: u32,
    gps_held: bool,
    oled_held: bool,
    rail_on: bool,
    low_batt_locked: bool,
    last_off_ms: Option<u64>,
}

impl RailCore {
    pub const fn new(arbitration_enabled: bool, min_off_ms: u32, initially_on: bool) -> Self {
        Self {
            arbitration_enabled,
            min_off_ms,
            gps_held: false,
            oled_held: false,
            rail_on: initially_on,
            low_batt_locked: false,
            last_off_ms: None,
        }
    }

    pub const fn is_rail_on(&self) -> bool {
        self.rail_on
    }

    #[allow(dead_code)]
    pub const fn is_gps_held(&self) -> bool {
        self.gps_held
    }

    #[allow(dead_code)]
    pub const fn is_oled_held(&self) -> bool {
        self.oled_held
    }

    #[allow(dead_code)]
    pub const fn any_lease_held(&self) -> bool {
        self.gps_held || self.oled_held
    }

    #[allow(dead_code)]
    pub const fn is_low_batt_locked(&self) -> bool {
        self.low_batt_locked
    }

    /// Compute the plan for acquiring `lease` at `now_ms`.
    /// Call `commit_acquire(lease)` once waiting & pin power-on finish.
    pub fn plan_acquire(&self, lease: RailLease, now_ms: u64) -> AcquirePlan {
        if !self.arbitration_enabled {
            return AcquirePlan::AlreadyOn;
        }
        if self.low_batt_locked {
            return AcquirePlan::DeniedLowBattery;
        }
        if self.rail_on {
            return AcquirePlan::AlreadyOn;
        }
        let wait_ms = match self.last_off_ms {
            Some(off_at) if self.min_off_ms > 0 => {
                let elapsed = now_ms.saturating_sub(off_at);
                if elapsed < self.min_off_ms as u64 {
                    (self.min_off_ms as u64 - elapsed) as u32
                } else {
                    0
                }
            }
            _ => 0,
        };
        let _ = lease;
        AcquirePlan::PowerOnAfterWait { wait_ms }
    }

    pub fn commit_acquire(&mut self, lease: RailLease) {
        match lease {
            RailLease::Gps => self.gps_held = true,
            RailLease::Oled => self.oled_held = true,
        }
        if self.arbitration_enabled {
            self.rail_on = true;
        }
    }

    /// Release `lease` and decide whether `3.3V_SW` can now be shut down.
    pub fn release(&mut self, lease: RailLease, now_ms: u64) -> ReleasePlan {
        match lease {
            RailLease::Gps => self.gps_held = false,
            RailLease::Oled => self.oled_held = false,
        }
        if !self.arbitration_enabled {
            return ReleasePlan::KeepOn;
        }
        if !self.gps_held && !self.oled_held && self.rail_on {
            self.rail_on = false;
            self.last_off_ms = Some(now_ms);
            ReleasePlan::PowerOff
        } else {
            ReleasePlan::KeepOn
        }
    }

    /// Record final `last_off_ms` timestamp (called after discharge delay completes).
    pub fn record_off_timestamp(&mut self, now_ms: u64) {
        self.last_off_ms = Some(now_ms);
    }

    /// Gate future `plan_acquire` calls without tearing down active leases yet.
    pub fn set_low_batt_gate(&mut self, locked: bool) {
        self.low_batt_locked = locked;
    }

    /// Update low-battery lock state. Returns `true` if the rail must be shut off immediately.
    pub fn set_low_batt_locked(&mut self, locked: bool, now_ms: u64) -> bool {
        self.low_batt_locked = locked;
        if locked && self.arbitration_enabled && self.rail_on {
            self.gps_held = false;
            self.oled_held = false;
            self.rail_on = false;
            self.last_off_ms = Some(now_ms);
            true
        } else {
            false
        }
    }
}

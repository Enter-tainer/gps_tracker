//! Pure-Rust IMU motion filter (stationary vs moving + freefall detection).
//!
//! Shared directly with `tools/firmware_sim`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionEvent {
    None,
    StartedMoving,
    StoppedMoving,
    FreefallDetected,
}

#[derive(Clone, Debug)]
pub struct MotionFilter {
    lp: [f32; 3],
    initialized: bool,
    e_ema: f32,
    planar_ema: f32,
    still_cnt: u16,
    move_cnt: u16,
    planar_move_cnt: u16,
    moving: bool,
    freefall_cnt: u8,
    freefall_cooldown: u8,
}

impl Default for MotionFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionFilter {
    pub const STILL_COUNT_THRESHOLD: u16 = 120; // ~6 s at 50 ms
    pub const MOVE_COUNT_THRESHOLD: u16 = 8;
    pub const PLANAR_MOVE_COUNT_THRESHOLD: u16 = 15;
    pub const STILL_ENTER_THRESHOLD_G: f32 = 0.040;
    pub const MOVE_EXIT_THRESHOLD_G: f32 = 0.080;
    pub const PLANAR_MOVE_THRESHOLD_G: f32 = 0.025;
    pub const FREEFALL_THRESHOLD_G: f32 = 0.45;
    pub const FREEFALL_MIN_SAMPLES: u8 = 2;
    pub const FREEFALL_COOLDOWN_SAMPLES: u8 = 40; // ~2 s at 50 ms

    pub const fn new() -> Self {
        Self {
            lp: [0.0, 0.0, 0.0],
            initialized: false,
            e_ema: 0.0,
            planar_ema: 0.0,
            still_cnt: 0,
            move_cnt: 0,
            planar_move_cnt: 0,
            // Match initial SmCore::moving = true so sitting still from boot emits StoppedMoving.
            moving: true,
            freefall_cnt: 0,
            freefall_cooldown: 0,
        }
    }

    /// Construct a stationary filter seeded with a resting gravity baseline
    /// so a wake-up shock sample does not skew the gravity low-pass estimate.
    #[allow(dead_code)]
    pub const fn new_stationary_with_baseline(bx: f32, by: f32, bz: f32) -> Self {
        Self {
            lp: [bx, by, bz],
            initialized: true,
            e_ema: 0.0,
            planar_ema: 0.0,
            still_cnt: 0,
            move_cnt: 0,
            planar_move_cnt: 0,
            moving: false,
            freefall_cnt: 0,
            freefall_cooldown: 0,
        }
    }

    #[allow(dead_code)]
    pub const fn is_quiet(&self) -> bool {
        self.e_ema < Self::STILL_ENTER_THRESHOLD_G
            && self.planar_ema < Self::PLANAR_MOVE_THRESHOLD_G
    }

    #[allow(dead_code)]
    pub const fn is_moving(&self) -> bool {
        self.moving
    }

    #[allow(dead_code)]
    pub fn force_moving(&mut self, moving: bool) {
        self.moving = moving;
        self.still_cnt = 0;
        self.move_cnt = 0;
        self.planar_move_cnt = 0;
    }

    /// Feed one `(ax, ay, az)` sample in `g`. Returns whether motion state changed or freefall occurred.
    pub fn update(&mut self, ax: f32, ay: f32, az: f32) -> MotionEvent {
        if !self.initialized {
            self.lp = [ax, ay, az];
            self.initialized = true;
            return MotionEvent::None;
        }

        self.freefall_cooldown = self.freefall_cooldown.saturating_sub(1);

        // Gravity low-pass (alpha = 0.05 at 20 Hz)
        const LP_ALPHA: f32 = 0.05;
        self.lp[0] += LP_ALPHA * (ax - self.lp[0]);
        self.lp[1] += LP_ALPHA * (ay - self.lp[1]);
        self.lp[2] += LP_ALPHA * (az - self.lp[2]);

        let dx = ax - self.lp[0];
        let dy = ay - self.lp[1];
        let dz = az - self.lp[2];

        let mag = libm::sqrtf(ax * ax + ay * ay + az * az);
        if mag < Self::FREEFALL_THRESHOLD_G {
            self.freefall_cnt = self.freefall_cnt.saturating_add(1);
            if self.freefall_cnt >= Self::FREEFALL_MIN_SAMPLES && self.freefall_cooldown == 0 {
                self.freefall_cnt = 0;
                self.freefall_cooldown = Self::FREEFALL_COOLDOWN_SAMPLES;
                return MotionEvent::FreefallDetected;
            }
        } else {
            self.freefall_cnt = 0;
        }

        let energy = libm::sqrtf(dx * dx + dy * dy + dz * dz);
        // Orientation-independent planar projection perpendicular to estimated gravity vector g_hat
        let g_norm = libm::sqrtf(
            self.lp[0] * self.lp[0] + self.lp[1] * self.lp[1] + self.lp[2] * self.lp[2],
        );
        let planar = if g_norm > 0.1 {
            let gx = self.lp[0] / g_norm;
            let gy = self.lp[1] / g_norm;
            let gz = self.lp[2] / g_norm;
            let proj = dx * gx + dy * gy + dz * gz;
            let px = dx - proj * gx;
            let py = dy - proj * gy;
            let pz = dz - proj * gz;
            libm::sqrtf(px * px + py * py + pz * pz)
        } else {
            energy
        };

        self.e_ema = self.e_ema * 0.85 + energy * 0.15;
        self.planar_ema = self.planar_ema * 0.85 + planar * 0.15;

        if self.moving {
            if self.e_ema < Self::STILL_ENTER_THRESHOLD_G {
                self.still_cnt = self.still_cnt.saturating_add(1);
            } else {
                self.still_cnt = 0;
            }
            if self.still_cnt >= Self::STILL_COUNT_THRESHOLD {
                self.moving = false;
                self.still_cnt = 0;
                self.move_cnt = 0;
                self.planar_move_cnt = 0;
                return MotionEvent::StoppedMoving;
            }
        } else {
            if self.e_ema > Self::MOVE_EXIT_THRESHOLD_G {
                self.move_cnt = self.move_cnt.saturating_add(1);
            } else {
                self.move_cnt = 0;
            }
            if self.planar_ema > Self::PLANAR_MOVE_THRESHOLD_G {
                self.planar_move_cnt = self.planar_move_cnt.saturating_add(1);
            } else {
                self.planar_move_cnt = 0;
            }
            if self.move_cnt >= Self::MOVE_COUNT_THRESHOLD
                || self.planar_move_cnt >= Self::PLANAR_MOVE_COUNT_THRESHOLD
            {
                self.moving = true;
                self.still_cnt = 0;
                self.move_cnt = 0;
                self.planar_move_cnt = 0;
                return MotionEvent::StartedMoving;
            }
        }

        MotionEvent::None
    }
}

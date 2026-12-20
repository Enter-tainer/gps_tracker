//! Blocking `LIS3DHTR` driver (ST DS8655 / AN3308) over `embedded_hal::i2c::I2c`.
//!
//! Used directly by both the `board-v1` nRF52840 firmware (shared `TWISPI0` bus)
//! and `tools/firmware_sim`.

use embedded_hal::i2c::I2c;

pub const LIS3DH_ADDR_HIGH: u8 = 0x19; // SA0 -> VCC (v1 carrier wiring)
pub const LIS3DH_ADDR_LOW: u8 = 0x18; // SA0 -> GND
pub const LIS3DH_WHO_AM_I: u8 = 0x33;

/// Verified register addresses (ST DS8655 Table 21).
#[allow(dead_code)]
pub mod reg {
    pub const WHO_AM_I: u8 = 0x0F;
    pub const CTRL_REG1: u8 = 0x20;
    pub const CTRL_REG2: u8 = 0x21;
    pub const CTRL_REG3: u8 = 0x22;
    pub const CTRL_REG4: u8 = 0x23;
    pub const CTRL_REG5: u8 = 0x24;
    pub const CTRL_REG6: u8 = 0x25;
    pub const REFERENCE: u8 = 0x26;
    pub const STATUS_REG: u8 = 0x27;
    pub const OUT_X_L: u8 = 0x28;
    pub const CLICK_CFG: u8 = 0x38;
    pub const CLICK_SRC: u8 = 0x39;
    pub const CLICK_THS: u8 = 0x3A;
    pub const TIME_LIMIT: u8 = 0x3B;
    pub const TIME_LATENCY: u8 = 0x3C;
    pub const TIME_WINDOW: u8 = 0x3D;
}

/// Verified register bitmasks and timing constants (ST DS8655 / AN3308).
#[allow(dead_code)]
pub mod bits {
    /// I2C sub-address MSB: enables multi-byte auto-increment reads (DS8655 §6.1.1).
    pub const I2C_AUTO_INCREMENT: u8 = 0x80;

    // CTRL_REG1 (0x20): ODR[3:0] | LPen | Zen | Yen | Xen
    pub const ODR_50HZ: u8 = 0x40;
    pub const ODR_400HZ: u8 = 0x70;
    pub const XYZ_EN: u8 = 0x07;

    // CTRL_REG2 (0x21): HPM[1:0] | HPCF[1:0] | FDS | HPCLICK | HP_IA2 | HP_IA1
    // HPM=00 (Normal, reset by reading REFERENCE), HPCF=00 (ODR/50 = 8 Hz @ 400 Hz, ST AN3308),
    // FDS=0 (keep raw 1 g gravity on OUT_X/Y/Z for MotionFilter), HPCLICK=1.
    pub const CTRL2_HPCLICK: u8 = 0x04;

    // CTRL_REG3 (0x22): I1_CLICK on bit 7 (INT1 is unconnected on v1, keeps click IRQ pipeline active).
    pub const CTRL3_I1_CLICK: u8 = 0x80;

    // CTRL_REG4 (0x23): BDU | BLE | FS[1:0] | HR | ST[1:0] | SIM
    // BDU=1, FS=01 (±4 g so firm finger taps do not clip), HR=1 (12-bit High-Resolution, 2 mg/LSB).
    pub const CTRL4_BDU: u8 = 0x80;
    pub const CTRL4_FS_4G: u8 = 0x10;
    pub const CTRL4_HR: u8 = 0x08;

    // CLICK_CFG (0x38): 0 | 0 | ZD | ZS | YD | YS | XD | XS
    // Use hardware single-click detection on all 3 axes (`ZS | YS | XS`) and pair two clicks
    // in software (`DoubleTapDetector`). Polling `CLICK_SRC` every 50 ms on a board without INT1
    // clears/resets LIS3DH's internal click state machine between tap 1 and tap 2 if hardware
    // double-click (`0x2A`) is used directly.
    pub const CLICK_SINGLE_XYZ: u8 = 0x15; // ZS (4) | YS (2) | XS (0)

    // CLICK_SRC (0x39): 0 | IA | DCLICK | SCLICK | Sign | Z | Y | X
    pub const CLICK_SRC_RESERVED_MSB: u8 = 0x80;
    pub const CLICK_SRC_IA: u8 = 0x40;
    pub const CLICK_SRC_DCLICK: u8 = 0x20;
    pub const CLICK_SRC_SCLICK: u8 = 0x10;

    // CLICK_THS (0x3A): LIR_Click | Ths[6:0] (FS/128 = 31.25 mg/LSB @ ±4 g)
    pub const CLICK_THS_LIR: u8 = 0x80;
    /// 20 * 31.25 mg = 625 mg @ ±4 g: catches light and firm finger taps cleanly while clearing
    /// the 8 Hz HPF tail and 2 Hz walking motion.
    pub const TAP_THS_625MG: u8 = 20;

    // Timing @ 400 Hz (1 LSB = 1/400 s = 2.5 ms):
    /// Max single-tap pulse duration: 32 * 2.5 ms = 80 ms (allows firm hand-held taps through
    /// the 8 Hz HPF without exceeding TIME_LIMIT).
    pub const TAP_TIME_LIMIT_80MS: u8 = 32;
    /// Post-tap hardware blanking window: 12 * 2.5 ms = 30 ms (matches v2 QUIET = 30 ms).
    pub const TAP_TIME_LATENCY_30MS: u8 = 12;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccelSample {
    pub x_g: f32,
    pub y_g: f32,
    pub z_g: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClickStatus {
    pub ia: bool,
    pub double_click: bool,
    pub single_click: bool,
    pub raw: u8,
}

impl ClickStatus {
    #[inline]
    pub fn from_raw(raw: u8) -> Self {
        Self {
            ia: (raw & bits::CLICK_SRC_IA) != 0,
            double_click: (raw & bits::CLICK_SRC_DCLICK) != 0,
            single_click: (raw & bits::CLICK_SRC_SCLICK) != 0,
            raw,
        }
    }

    /// True iff `CLICK_SRC` reports an active single-click interrupt and passes the
    /// reserved-MSB sanity check (rejecting `0xFF` floating/stuck-high I2C reads).
    ///
    /// Note: on LIS3DH silicon, `SCLICK` (bit 4) echoes the single-click enable bit even
    /// when no tap occurred; `IA` (bit 6) MUST be checked alongside `SCLICK`.
    #[inline]
    pub fn is_valid_single_tap(self) -> bool {
        (self.raw & bits::CLICK_SRC_RESERVED_MSB) == 0 && self.ia && self.single_click
    }
}

/// Software double-tap pairing + rising-edge latch guard for polled `LIS3DH` single-clicks.
///
/// Why single-click HW + double-tap SW on `board-v1`:
/// - `INT1` is unconnected on v1, so `CLICK_SRC` must be polled every 50 ms.
/// - Polling `CLICK_SRC` mid-gesture resets LIS3DH's internal double-click window between
///   tap 1 and tap 2, whereas pairing latched single-clicks in firmware is immune to polling.
/// - Rising-edge tracking on `IA` guarantees a stuck/non-clearing latch can never loop-trigger.
#[derive(Clone, Copy, Debug, Default)]
pub struct DoubleTapDetector {
    prev_ia: bool,
    first_tap_ms: Option<u32>,
    last_double_tap_ms: Option<u32>,
}

impl DoubleTapDetector {
    /// Rejects mechanical bounce / HPF ringing landing on the adjacent 50 ms poll tick.
    pub const MIN_GAP_MS: u32 = 80;
    /// Aligned with v2 LIS2DW12 `LATENCY = 560 ms` plus 40 ms margin for 50 ms poll quantization.
    pub const MAX_GAP_MS: u32 = 600;
    /// Aligned with v2 `IMU_DOUBLE_TAP_COOLDOWN_MS = 700 ms` so a stray 3rd tap does not arm.
    pub const COOLDOWN_MS: u32 = 700;

    pub const fn new() -> Self {
        Self {
            prev_ia: false,
            first_tap_ms: None,
            last_double_tap_ms: None,
        }
    }

    pub fn reset(&mut self) {
        self.prev_ia = false;
        self.first_tap_ms = None;
    }

    /// Seed the latch edge state from the post-arm `CLICK_SRC` read so a stuck-high `IA`
    /// cannot register a spurious first tap on the first poll after arming.
    pub fn seed_post_arm(&mut self, status: ClickStatus) {
        self.first_tap_ms = None;
        self.prev_ia = (status.raw & bits::CLICK_SRC_RESERVED_MSB) == 0 && status.ia;
    }

    /// Feed a `CLICK_SRC` read taken at `now_ms`. Returns `true` when a valid double-tap completes.
    pub fn observe(&mut self, status: ClickStatus, now_ms: u32) -> bool {
        let valid_ia = (status.raw & bits::CLICK_SRC_RESERVED_MSB) == 0 && status.ia;
        let single_edge = valid_ia && status.single_click && !self.prev_ia;
        self.prev_ia = valid_ia;

        if !single_edge {
            return false;
        }

        if let Some(last_dt) = self.last_double_tap_ms
            && now_ms.wrapping_sub(last_dt) < Self::COOLDOWN_MS
        {
            self.first_tap_ms = None;
            return false;
        }

        if let Some(t1) = self.first_tap_ms {
            let dt = now_ms.wrapping_sub(t1);
            if dt < Self::MIN_GAP_MS {
                // Bounce right after tap 1; keep t1 armed for the real second tap.
                return false;
            }
            if dt <= Self::MAX_GAP_MS {
                self.first_tap_ms = None;
                self.last_double_tap_ms = Some(now_ms);
                return true;
            }
        }

        self.first_tap_ms = Some(now_ms);
        false
    }
}

pub struct Lis3dh<I2C> {
    i2c: I2C,
    addr: u8,
}

impl<I2C: I2c> Lis3dh<I2C> {
    pub fn new(i2c: I2C, addr: u8) -> Self {
        Self { i2c, addr }
    }

    #[allow(dead_code)]
    pub fn release(self) -> I2C {
        self.i2c
    }

    pub fn read_reg(&mut self, r: u8) -> Result<u8, I2C::Error> {
        let mut out = [0u8; 1];
        self.i2c.write_read(self.addr, &[r], &mut out)?;
        Ok(out[0])
    }

    pub fn write_reg(&mut self, r: u8, val: u8) -> Result<(), I2C::Error> {
        self.i2c.write(self.addr, &[r, val])
    }

    pub fn who_am_i(&mut self) -> Result<u8, I2C::Error> {
        self.read_reg(reg::WHO_AM_I)
    }

    /// Configure LIS3DH at 50 Hz High-Resolution (±4 g, BDU, ~11 uA) with click detection
    /// and click HPF disabled (used while GPS is sleeping and OLED display is off).
    pub fn configure_sleep_50hz(&mut self) -> Result<(), I2C::Error> {
        self.write_reg(reg::CLICK_CFG, 0x00)?;
        self.write_reg(reg::CLICK_THS, 0x00)?;
        self.write_reg(reg::CTRL_REG2, 0x00)?;
        let _ = self.read_reg(reg::CLICK_SRC)?;
        self.write_reg(reg::CTRL_REG3, 0x00)?;
        self.write_reg(reg::CTRL_REG5, 0x00)?;
        self.write_reg(reg::CTRL_REG6, 0x00)?;
        self.write_reg(
            reg::CTRL_REG4,
            bits::CTRL4_BDU | bits::CTRL4_FS_4G | bits::CTRL4_HR,
        )?;
        self.write_reg(reg::CTRL_REG1, bits::ODR_50HZ | bits::XYZ_EN)?;
        Ok(())
    }

    /// Stage 1 of entering active 400 Hz High-Resolution tap mode (±4 g, BDU, `HPCLICK = 1`,
    /// `FDS = 0`, `LIR_Click = 1`, 625 mg threshold / 80 ms limit / 30 ms latency).
    ///
    /// Keeps `CLICK_CFG = 0x00` initially so ODR turn-on and HPF settling transients cannot
    /// latch a spurious tap; wait ~30 ms and call [`Self::arm_active_tap`].
    pub fn configure_active_tap(&mut self) -> Result<(), I2C::Error> {
        self.write_reg(reg::CLICK_CFG, 0x00)?;
        self.write_reg(reg::CLICK_THS, 0x00)?;
        let _ = self.read_reg(reg::CLICK_SRC)?;

        self.write_reg(reg::CTRL_REG3, bits::CTRL3_I1_CLICK)?;
        self.write_reg(reg::CTRL_REG5, 0x00)?;
        self.write_reg(reg::CTRL_REG6, 0x00)?;
        self.write_reg(
            reg::CTRL_REG4,
            bits::CTRL4_BDU | bits::CTRL4_FS_4G | bits::CTRL4_HR,
        )?;
        self.write_reg(reg::CTRL_REG1, bits::ODR_400HZ | bits::XYZ_EN)?;
        self.write_reg(reg::CTRL_REG2, bits::CTRL2_HPCLICK)?;
        // Reading REFERENCE resets the internal HPF baseline to current static gravity.
        let _ = self.read_reg(reg::REFERENCE)?;

        self.write_reg(reg::CLICK_THS, bits::CLICK_THS_LIR | bits::TAP_THS_625MG)?;
        self.write_reg(reg::TIME_LIMIT, bits::TAP_TIME_LIMIT_80MS)?;
        self.write_reg(reg::TIME_LATENCY, bits::TAP_TIME_LATENCY_30MS)?;
        self.write_reg(reg::TIME_WINDOW, 0x00)?;
        Ok(())
    }

    /// Stage 2 (after ~30 ms settling): refresh HPF reference, arm XYZ single-click
    /// detection, and clear any pre-existing `CLICK_SRC` latch.
    pub fn arm_active_tap(&mut self) -> Result<ClickStatus, I2C::Error> {
        let _ = self.read_reg(reg::REFERENCE)?;
        let _ = self.read_reg(reg::CLICK_SRC)?;
        self.write_reg(reg::CLICK_CFG, bits::CLICK_SINGLE_XYZ)?;
        self.read_click_status()
    }

    /// Read `CLICK_SRC` (which also clears a latched `IA` flag when `LIR_Click = 1`).
    pub fn read_click_status(&mut self) -> Result<ClickStatus, I2C::Error> {
        Ok(ClickStatus::from_raw(self.read_reg(reg::CLICK_SRC)?))
    }

    /// Read 3-axis acceleration in `g` (±4 g, 12-bit HR left-justified, 2 mg/LSB).
    pub fn read_accel_g(&mut self) -> Result<AccelSample, I2C::Error> {
        let mut raw = [0u8; 6];
        self.i2c.write_read(
            self.addr,
            &[reg::OUT_X_L | bits::I2C_AUTO_INCREMENT],
            &mut raw,
        )?;
        // DS8655 Table 4: ±4 g High-Resolution (12-bit left-aligned) => 2 mg/LSB.
        const G_PER_LSB: f32 = 0.002;
        let x = (i16::from_le_bytes([raw[0], raw[1]]) >> 4) as f32 * G_PER_LSB;
        let y = (i16::from_le_bytes([raw[2], raw[3]]) >> 4) as f32 * G_PER_LSB;
        let z = (i16::from_le_bytes([raw[4], raw[5]]) >> 4) as f32 * G_PER_LSB;
        Ok(AccelSample {
            x_g: x,
            y_g: y,
            z_g: z,
        })
    }
}

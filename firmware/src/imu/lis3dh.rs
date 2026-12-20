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

    // CTRL_REG4 (0x23): BDU | BLE | FS[1:0] | HR | ST[1:0] | SIM
    // BDU=1, FS=00 (±2 g), HR=1 (12-bit High-Resolution, 1 mg/LSB).
    pub const CTRL4_BDU: u8 = 0x80;
    pub const CTRL4_HR: u8 = 0x08;

    // CLICK_CFG (0x38): 0 | 0 | ZD | ZS | YD | YS | XD | XS
    pub const CLICK_DOUBLE_XYZ: u8 = 0x2A; // ZD (5) | YD (3) | XD (1)

    // CLICK_SRC (0x39): 0 | IA | DCLICK | SCLICK | Sign | Z | Y | X
    pub const CLICK_SRC_RESERVED_MSB: u8 = 0x80;
    pub const CLICK_SRC_IA: u8 = 0x40;
    pub const CLICK_SRC_DCLICK: u8 = 0x20;
    pub const CLICK_SRC_SCLICK: u8 = 0x10;

    // CLICK_THS (0x3A): LIR_Click | Ths[6:0] (FS/128 = 15.625 mg/LSB @ ±2 g)
    pub const CLICK_THS_LIR: u8 = 0x80;
    /// 32 * 15.625 mg = 500 mg @ ±2 g (aligned with v2 LIS2DW12 TAP_THS = 8 * 62.5 mg = 500 mg).
    pub const DOUBLE_TAP_THS_500MG: u8 = 32;

    // Timing @ 400 Hz (1 LSB = 1/400 s = 2.5 ms), aligned with v2 LIS2DW12 INT_DUR = 0x7F
    // (SHOCK = 60 ms, QUIET = 30 ms, LATENCY = 560 ms):
    /// Max single-tap pulse duration: 24 * 2.5 ms = 60 ms (matches v2 SHOCK = 60 ms).
    pub const DOUBLE_TAP_TIME_LIMIT_60MS: u8 = 24;
    /// Post-tap quiet/blanking window: 12 * 2.5 ms = 30 ms (matches v2 QUIET = 30 ms).
    pub const DOUBLE_TAP_TIME_LATENCY_30MS: u8 = 12;
    /// Max window after TIME_LATENCY for 2nd tap: 212 * 2.5 ms = 530 ms
    /// (TIME_LATENCY + TIME_WINDOW = 30 + 530 = 560 ms, matches v2 LATENCY = 560 ms).
    pub const DOUBLE_TAP_TIME_WINDOW_530MS: u8 = 212;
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

    /// True iff `CLICK_SRC` reports an active double-click interrupt and passes the
    /// reserved-MSB sanity check (rejecting `0xFF` floating/stuck-high I2C reads).
    ///
    /// Note: on LIS3DH silicon, `DCLICK` (bit 5) echoes the double-click enable bit even
    /// when no tap occurred; `IA` (bit 6) MUST be checked alongside `DCLICK`.
    #[inline]
    pub fn is_valid_double_tap(self) -> bool {
        (self.raw & bits::CLICK_SRC_RESERVED_MSB) == 0 && self.ia && self.double_click
    }
}

/// Rising-edge guard on `CLICK_SRC.IA`.
///
/// With `LIR_Click = 1`, genuine LIS3DH hardware clears `IA` as soon as `CLICK_SRC` is read.
/// Tracking `prev_ia` guarantees that even if a bus glitch or non-clearing clone leaves `IA`
/// asserted across consecutive 50 ms polls, a single latch can never keep re-triggering.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClickLatchEdge {
    prev_ia: bool,
}

impl ClickLatchEdge {
    pub const fn new() -> Self {
        Self { prev_ia: false }
    }

    pub fn reset(&mut self) {
        self.prev_ia = false;
    }

    pub fn observe(&mut self, status: ClickStatus) -> bool {
        let valid_ia = (status.raw & bits::CLICK_SRC_RESERVED_MSB) == 0 && status.ia;
        let fired = valid_ia && status.double_click && !self.prev_ia;
        self.prev_ia = valid_ia;
        fired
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

    /// Configure LIS3DH at 50 Hz High-Resolution (±2 g, BDU, ~11 uA) with click detection
    /// and click HPF disabled (used while GPS is sleeping and OLED display is off).
    pub fn configure_sleep_50hz(&mut self) -> Result<(), I2C::Error> {
        self.write_reg(reg::CLICK_CFG, 0x00)?;
        self.write_reg(reg::CLICK_THS, 0x00)?;
        self.write_reg(reg::CTRL_REG2, 0x00)?;
        let _ = self.read_reg(reg::CLICK_SRC)?;
        self.write_reg(reg::CTRL_REG3, 0x00)?;
        self.write_reg(reg::CTRL_REG5, 0x00)?;
        self.write_reg(reg::CTRL_REG6, 0x00)?;
        self.write_reg(reg::CTRL_REG4, bits::CTRL4_BDU | bits::CTRL4_HR)?;
        self.write_reg(reg::CTRL_REG1, bits::ODR_50HZ | bits::XYZ_EN)?;
        Ok(())
    }

    /// Stage 1 of entering active 400 Hz High-Resolution double-tap mode (±2 g, BDU,
    /// `HPCLICK = 1`, `FDS = 0`, `LIR_Click = 1`, 500 mg / 60 ms / 30 ms / 560 ms total).
    ///
    /// Keeps `CLICK_CFG = 0x00` initially so ODR turn-on and HPF settling transients cannot
    /// latch a spurious tap; wait ~30 ms and call [`Self::arm_active_double_tap`].
    pub fn configure_active_double_tap(&mut self) -> Result<(), I2C::Error> {
        self.write_reg(reg::CLICK_CFG, 0x00)?;
        self.write_reg(reg::CLICK_THS, 0x00)?;
        let _ = self.read_reg(reg::CLICK_SRC)?;

        self.write_reg(reg::CTRL_REG3, 0x00)?;
        self.write_reg(reg::CTRL_REG5, 0x00)?;
        self.write_reg(reg::CTRL_REG6, 0x00)?;
        self.write_reg(reg::CTRL_REG4, bits::CTRL4_BDU | bits::CTRL4_HR)?;
        self.write_reg(reg::CTRL_REG1, bits::ODR_400HZ | bits::XYZ_EN)?;
        self.write_reg(reg::CTRL_REG2, bits::CTRL2_HPCLICK)?;
        // Reading REFERENCE resets the internal HPF baseline to current static gravity.
        let _ = self.read_reg(reg::REFERENCE)?;

        self.write_reg(
            reg::CLICK_THS,
            bits::CLICK_THS_LIR | bits::DOUBLE_TAP_THS_500MG,
        )?;
        self.write_reg(reg::TIME_LIMIT, bits::DOUBLE_TAP_TIME_LIMIT_60MS)?;
        self.write_reg(reg::TIME_LATENCY, bits::DOUBLE_TAP_TIME_LATENCY_30MS)?;
        self.write_reg(reg::TIME_WINDOW, bits::DOUBLE_TAP_TIME_WINDOW_530MS)?;
        Ok(())
    }

    /// Stage 2 (after ~30 ms settling): refresh HPF reference, arm XYZ double-click
    /// detection, and clear any pre-existing `CLICK_SRC` latch.
    pub fn arm_active_double_tap(&mut self) -> Result<ClickStatus, I2C::Error> {
        let _ = self.read_reg(reg::REFERENCE)?;
        let _ = self.read_reg(reg::CLICK_SRC)?;
        self.write_reg(reg::CLICK_CFG, bits::CLICK_DOUBLE_XYZ)?;
        self.read_click_status()
    }

    /// Read `CLICK_SRC` (which also clears a latched `IA` flag when `LIR_Click = 1`).
    pub fn read_click_status(&mut self) -> Result<ClickStatus, I2C::Error> {
        Ok(ClickStatus::from_raw(self.read_reg(reg::CLICK_SRC)?))
    }

    /// Read 3-axis acceleration in `g` (±2 g, 12-bit HR left-justified, 1 mg/LSB).
    pub fn read_accel_g(&mut self) -> Result<AccelSample, I2C::Error> {
        let mut raw = [0u8; 6];
        self.i2c.write_read(
            self.addr,
            &[reg::OUT_X_L | bits::I2C_AUTO_INCREMENT],
            &mut raw,
        )?;
        // DS8655 Table 4: ±2 g High-Resolution (12-bit left-aligned) => 1 mg/LSB.
        const G_PER_LSB: f32 = 0.001;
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

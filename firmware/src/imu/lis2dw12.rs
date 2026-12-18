//! Async `LIS2DW12TR` driver (ST DS11811) over `embedded_hal_async::i2c::I2c`.
//!
//! Used directly by both the nRF52840 firmware (`TWISPI0`) and `tools/firmware_sim`.

use embedded_hal_async::i2c::I2c;

pub const LIS2DW12_ADDR_HIGH: u8 = 0x19; // SA0 -> 3.3V_AON (v2.1 wiring)
pub const LIS2DW12_ADDR_LOW: u8 = 0x18;
pub const LIS2DW12_WHO_AM_I: u8 = 0x44;

#[allow(dead_code)]
pub mod reg {
    pub const OUT_T_L: u8 = 0x0D;
    pub const OUT_T_H: u8 = 0x0E;
    pub const WHO_AM_I: u8 = 0x0F;
    pub const CTRL1: u8 = 0x20;
    pub const CTRL2: u8 = 0x21;
    pub const CTRL3: u8 = 0x22;
    pub const CTRL4_INT1_PAD_CTRL: u8 = 0x23;
    pub const CTRL5_INT2_PAD_CTRL: u8 = 0x24;
    pub const CTRL6: u8 = 0x25;
    pub const OUT_T: u8 = 0x26;
    pub const STATUS: u8 = 0x27;
    pub const OUT_X_L: u8 = 0x28;
    pub const OUT_X_H: u8 = 0x29;
    pub const OUT_Y_L: u8 = 0x2A;
    pub const OUT_Y_H: u8 = 0x2B;
    pub const OUT_Z_L: u8 = 0x2C;
    pub const OUT_Z_H: u8 = 0x2D;
    pub const TAP_THS_X: u8 = 0x30;
    pub const TAP_THS_Y: u8 = 0x31;
    pub const TAP_THS_Z: u8 = 0x32;
    pub const INT_DUR: u8 = 0x33;
    pub const WAKE_UP_THS: u8 = 0x34;
    pub const WAKE_UP_DUR: u8 = 0x35;
    pub const FREE_FALL: u8 = 0x36;
    pub const STATUS_DUP: u8 = 0x37;
    pub const WAKE_UP_SRC: u8 = 0x38;
    pub const TAP_SRC: u8 = 0x39;
    pub const SIXD_SRC: u8 = 0x3A;
    pub const ALL_INT_SRC: u8 = 0x3B;
    pub const X_OFS_USR: u8 = 0x3C;
    pub const Y_OFS_USR: u8 = 0x3D;
    pub const Z_OFS_USR: u8 = 0x3E;
    pub const CTRL7: u8 = 0x3F;
}

/// Verified register bitmasks (DS11811).
#[allow(dead_code)]
pub mod bits {
    // CTRL1: ODR[3:0] | MODE[1:0] | LP_MODE[1:0]
    pub const ODR_25HZ: u8 = 0x30;
    pub const ODR_50HZ: u8 = 0x40;
    pub const ODR_400HZ: u8 = 0x70;
    pub const MODE_LP: u8 = 0x00;
    pub const MODE_HP: u8 = 0x04;
    pub const LP_MODE_1_12BIT: u8 = 0x00;
    pub const LP_MODE_2_14BIT: u8 = 0x01;

    // CTRL2
    pub const CTRL2_SOFT_RESET: u8 = 0x40;
    pub const CTRL2_BDU: u8 = 0x08;
    pub const CTRL2_IF_ADD_INC: u8 = 0x04;

    // CTRL3
    pub const CTRL3_LIR: u8 = 0x10;

    // CTRL4_INT1_PAD_CTRL (INT1 only: WU, FF, TAP, 6D)
    pub const INT1_WU: u8 = 0x20;
    pub const INT1_FF: u8 = 0x10;
    pub const INT1_TAP: u8 = 0x08; // Double tap

    // CTRL5_INT2_PAD_CTRL (INT2 only: SLEEP_STATE, SLEEP_CHG)
    pub const INT2_SLEEP_STATE: u8 = 0x80;
    pub const INT2_SLEEP_CHG: u8 = 0x40;

    // WAKE_UP_THS
    pub const WAKE_UP_SINGLE_DOUBLE_TAP: u8 = 0x80;
    pub const WAKE_UP_SLEEP_ON: u8 = 0x40;

    // CTRL6
    pub const CTRL6_BW_FILT_ODR_20: u8 = 0xC0; // ODR/20 filter bandwidth
    pub const CTRL6_FDS: u8 = 0x08;            // High-pass filter path (strips 1g DC gravity for Wake-Up)
    pub const CTRL6_LOW_NOISE: u8 = 0x04;      // Low-noise enable (DS11811 Table 38)

    // CTRL7 (0x3F, DS11811 Table 57)
    pub const CTRL7_INTERRUPTS_ENABLE: u8 = 0x20;
    pub const CTRL7_USR_OFF_ON_WU: u8 = 0x08;  // Subtract X/Y/Z_OFS_USR on Wake-Up data path (no HPF)
    pub const CTRL7_USR_OFF_W: u8 = 0x04;      // 1 = 15.625 mg/LSB coarse offset (±2g range)

    // ALL_INT_SRC (0x3B) bits
    pub const SRC_SLEEP_CHANGE: u8 = 0x20;
    pub const SRC_6D: u8 = 0x10;
    pub const SRC_DOUBLE_TAP: u8 = 0x08;
    pub const SRC_SINGLE_TAP: u8 = 0x04;
    pub const SRC_WU: u8 = 0x02;
    pub const SRC_FF: u8 = 0x01;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImuInterrupts {
    pub wakeup: bool,
    pub freefall: bool,
    pub double_tap: bool,
    pub sleep_changed: bool,
    pub raw_all_int_src: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccelSample {
    pub x_g: f32,
    pub y_g: f32,
    pub z_g: f32,
}

pub struct Lis2dw12<I2C> {
    i2c: I2C,
    addr: u8,
}

impl<I2C: I2c> Lis2dw12<I2C> {
    pub fn new(i2c: I2C, addr: u8) -> Self {
        Self { i2c, addr }
    }

    #[allow(dead_code)]
    pub fn release(self) -> I2C {
        self.i2c
    }

    pub async fn read_reg(&mut self, r: u8) -> Result<u8, I2C::Error> {
        let mut out = [0u8; 1];
        self.i2c.write_read(self.addr, &[r], &mut out).await?;
        Ok(out[0])
    }

    pub async fn write_reg(&mut self, r: u8, val: u8) -> Result<(), I2C::Error> {
        self.i2c.write(self.addr, &[r, val]).await
    }

    #[allow(dead_code)]
    pub async fn who_am_i(&mut self) -> Result<u8, I2C::Error> {
        self.read_reg(reg::WHO_AM_I).await
    }

    /// Issue soft-reset (`CTRL2.SOFT_RESET`) to clear stale configuration across warm MCU resets.
    #[allow(dead_code)]
    pub async fn soft_reset(&mut self) -> Result<(), I2C::Error> {
        self.write_reg(reg::CTRL2, bits::CTRL2_SOFT_RESET).await
    }

    /// Initialize `LIS2DW12` at 400 Hz High-Performance Mode (`CTRL1 = 0x74`, 14-bit, ±2 g, ~90 uA)
    /// with latched `INT1` (`Double-Tap + Free-fall`). True 400 Hz HP mode matches ST AN5038 §5.7.2
    /// (`INT_DUR = 0x7F`: `SHOCK=60ms`, `QUIET=30ms`, `LATENCY=560ms`) so short finger taps are not
    /// undersampled and bounce does not double-trigger. Sleep mode still drops to 50 Hz LP2 (~6.5 uA).
    pub async fn configure_low_power_interrupts(&mut self) -> Result<(), I2C::Error> {
        // BDU + auto-increment register address
        self.write_reg(reg::CTRL2, bits::CTRL2_BDU | bits::CTRL2_IF_ADD_INC)
            .await?;
        // 400 Hz High-Performance Mode (14-bit, CTRL1 = 0x74 per ST AN5038)
        self.write_reg(reg::CTRL1, bits::ODR_400HZ | bits::MODE_HP)
            .await?;
        // CTRL3: active-HIGH push-pull, latched INT1 (`LIR = 1`) so short tap/FF pulses are never missed
        self.write_reg(reg::CTRL3, bits::CTRL3_LIR).await?;
        // CTRL6: ±2g full scale, low-noise enabled, LPF path (FDS=0)
        self.write_reg(reg::CTRL6, bits::CTRL6_LOW_NOISE).await?;

        // Wake-up + Double-tap (keep SLEEP_ON=0 so ODR stays 400 Hz for double-tap & LIR=1 remains valid)
        // WAKE_UP_THS: DOUBLE_TAP=1, WK_THS=3 (~94 mg)
        self.write_reg(
            reg::WAKE_UP_THS,
            bits::WAKE_UP_SINGLE_DOUBLE_TAP | 3,
        )
        .await?;
        // WAKE_UP_DUR: FF_DUR5=0, WAKE_DUR=0, STATIONARY=0, SLEEP_DUR=0
        self.write_reg(reg::WAKE_UP_DUR, 0x00).await?;
        // TAP_THS_X/Y/Z: threshold 8 (500 mg @ ±2g), all 3 axes enabled in TAP_THS_Z
        self.write_reg(reg::TAP_THS_X, 8).await?;
        self.write_reg(reg::TAP_THS_Y, 8).await?;
        self.write_reg(reg::TAP_THS_Z, 0xE0 | 8).await?;
        // INT_DUR: ST AN5038 §5.7.2 at 400 Hz -> LATENCY=7 (560ms), QUIET=3 (30ms), SHOCK=3 (60ms)
        self.write_reg(reg::INT_DUR, 0x7F).await?;
        // FREE_FALL: FF_DUR=31 (~77.5ms at 400Hz), FF_THS=3 (~312 mg)
        self.write_reg(reg::FREE_FALL, (31 << 3) | 3).await?;

        // Route Double-Tap + Free-fall to INT1 in active mode (do NOT route INT1_WU while
        // CTRL6.FDS=0 LPF is active for raw 1g XYZ polling, otherwise 1g gravity fires INT1_WU
        // continuously at 400 Hz; active motion is tracked by 20 Hz MotionFilter polling).
        self.write_reg(
            reg::CTRL4_INT1_PAD_CTRL,
            bits::INT1_FF | bits::INT1_TAP,
        )
        .await?;
        self.write_reg(reg::CTRL5_INT2_PAD_CTRL, 0x00).await?;
        // Clear any sleep-mode user gravity offsets before restoring active interrupts
        self.write_reg(reg::X_OFS_USR, 0x00).await?;
        self.write_reg(reg::Y_OFS_USR, 0x00).await?;
        self.write_reg(reg::Z_OFS_USR, 0x00).await?;
        // Master interrupt enable (USR_OFF_ON_WU = 0)
        self.write_reg(reg::CTRL7, bits::CTRL7_INTERRUPTS_ENABLE)
            .await?;
        Ok(())
    }

    /// Quantize a static gravity axis reading in `g` into LIS2DW12 coarse user offset
    /// (`CTRL7.USR_OFF_W = 1` => `15.625 mg/LSB`, signed two's complement `-127..=+127`).
    /// Hardware computes `data_wu = data_measured - ofs_usr`, so writing the resting
    /// gravity vector cancels static 1 g DC in any mounting orientation without HPF attenuation.
    #[inline]
    pub fn g_to_coarse_offset(g: f32) -> i8 {
        const G_PER_LSB: f32 = 2.0 / 128.0; // 15.625 mg/LSB
        let q = libm::roundf(g / G_PER_LSB) as i32;
        q.clamp(-127, 127) as i8
    }

    /// Ultra-low-power hardware-INT1 sleep mode tuned for vehicle & pocket wake-up:
    /// - **50 Hz Low-Power Mode 2 (14-bit, ~6.5 uA typ)**: captures 20–50 Hz gasoline engine
    ///   crank/idle vibration that 25 Hz LP1 aliased out, while keeping MCU completely asleep.
    /// - **`USR_OFF_ON_WU = 1` + `USR_OFF_W = 1`** (when a valid ~1 g resting baseline is given):
    ///   subtracts the resting gravity vector directly on the low-pass path (`CTRL6.FDS = 0`),
    ///   giving **zero high-pass attenuation** on smooth 0.2–1.5 Hz car pull-aways!
    /// - Falls back to `ODR/20` (2.5 Hz) HPF if baseline is unavailable/out-of-range.
    /// - **`WK_THS = 2` (62.5 mg)** + **`WAKE_DUR = 1` (2 consecutive samples = 40 ms @ 50 Hz)**.
    ///
    /// Keeps `CTRL4_INT1_PAD_CTRL = 0x00` initially so filter settling transients do not assert
    /// `INT1`; call [`Self::arm_sleep_int1`] after waiting for settling (~100 ms at 50 Hz).
    #[allow(dead_code)]
    pub async fn configure_sleep_interrupts_with_baseline(
        &mut self,
        gravity_baseline: Option<AccelSample>,
    ) -> Result<bool, I2C::Error> {
        // Mask INT1 routing before switching ODR/filter path (ST AN5038)
        self.write_reg(reg::CTRL4_INT1_PAD_CTRL, 0x00).await?;
        self.write_reg(reg::CTRL5_INT2_PAD_CTRL, 0x00).await?;
        self.write_reg(reg::CTRL2, bits::CTRL2_BDU | bits::CTRL2_IF_ADD_INC)
            .await?;
        // 50 Hz, LP Mode 2 (14-bit low noise, ~6.5 uA typ)
        self.write_reg(
            reg::CTRL1,
            bits::ODR_50HZ | bits::MODE_LP | bits::LP_MODE_2_14BIT,
        )
        .await?;
        self.write_reg(reg::CTRL3, bits::CTRL3_LIR).await?;

        let valid_baseline = gravity_baseline.filter(|b| {
            let mag2 = b.x_g * b.x_g + b.y_g * b.y_g + b.z_g * b.z_g;
            mag2 > 0.25 && mag2 < 2.25 // 0.5 g < |g| < 1.5 g
        });

        let used_static_offset = if let Some(b) = valid_baseline {
            // Cancel static 1 g gravity via coarse user offset (15.625 mg/LSB) on LPF path
            self.write_reg(reg::X_OFS_USR, Self::g_to_coarse_offset(b.x_g) as u8)
                .await?;
            self.write_reg(reg::Y_OFS_USR, Self::g_to_coarse_offset(b.y_g) as u8)
                .await?;
            self.write_reg(reg::Z_OFS_USR, Self::g_to_coarse_offset(b.z_g) as u8)
                .await?;
            // CTRL6: ±2g, FDS=0 (LPF path -> zero low-freq attenuation), LOW_NOISE=1
            self.write_reg(reg::CTRL6, bits::CTRL6_LOW_NOISE).await?;
            true
        } else {
            // Fallback when baseline unavailable: ODR/20 (2.5 Hz) HPF path
            self.write_reg(reg::X_OFS_USR, 0x00).await?;
            self.write_reg(reg::Y_OFS_USR, 0x00).await?;
            self.write_reg(reg::Z_OFS_USR, 0x00).await?;
            self.write_reg(
                reg::CTRL6,
                bits::CTRL6_BW_FILT_ODR_20 | bits::CTRL6_FDS | bits::CTRL6_LOW_NOISE,
            )
            .await?;
            false
        };

        // WAKE_UP_THS: DOUBLE_TAP=0, WK_THS=2 (~62.5 mg @ ±2g; safely above ±7.8 mg offset step)
        self.write_reg(reg::WAKE_UP_THS, 2).await?;
        // WAKE_UP_DUR: WAKE_DUR=1 (bit 5 -> 2 consecutive samples = 40 ms @ 50 Hz)
        self.write_reg(reg::WAKE_UP_DUR, 0x20).await?;
        // Disable tap recognition axes in sleep
        self.write_reg(reg::TAP_THS_X, 0x00).await?;
        self.write_reg(reg::TAP_THS_Y, 0x00).await?;
        self.write_reg(reg::TAP_THS_Z, 0x00).await?;
        // FREE_FALL: FF_DUR=6 (~120 ms at 50 Hz), FF_THS=3 (~312 mg)
        self.write_reg(reg::FREE_FALL, (6 << 3) | 3).await?;
        // Master interrupt enable (+ USR_OFF_ON_WU & USR_OFF_W when static baseline locked)
        let ctrl7 = if used_static_offset {
            bits::CTRL7_INTERRUPTS_ENABLE | bits::CTRL7_USR_OFF_ON_WU | bits::CTRL7_USR_OFF_W
        } else {
            bits::CTRL7_INTERRUPTS_ENABLE
        };
        self.write_reg(reg::CTRL7, ctrl7).await?;
        Ok(used_static_offset)
    }

    /// Convenience wrapper that reads current resting gravity and configures sleep interrupts.
    #[allow(dead_code)]
    pub async fn configure_sleep_interrupts(&mut self) -> Result<bool, I2C::Error> {
        let baseline = self.read_accel_g().await.ok();
        self.configure_sleep_interrupts_with_baseline(baseline).await
    }

    /// Clear post-settling interrupt latches and route `Wake-up + Free-fall` to `INT1`.
    #[allow(dead_code)]
    pub async fn arm_sleep_int1(&mut self) -> Result<ImuInterrupts, I2C::Error> {
        let cleared = self.read_interrupt_sources().await?;
        self.write_reg(reg::CTRL4_INT1_PAD_CTRL, bits::INT1_WU | bits::INT1_FF)
            .await?;
        let _ = self.read_interrupt_sources().await?;
        Ok(cleared)
    }

    /// Put `LIS2DW12` into full Power-Down (~50 nA) with interrupts disabled.
    #[allow(dead_code)]
    pub async fn power_down(&mut self) -> Result<(), I2C::Error> {
        self.write_reg(reg::CTRL7, 0x00).await?;
        self.write_reg(reg::CTRL4_INT1_PAD_CTRL, 0x00).await?;
        self.write_reg(reg::CTRL5_INT2_PAD_CTRL, 0x00).await?;
        self.write_reg(reg::CTRL1, 0x00).await?;
        Ok(())
    }

    /// Read 3-axis acceleration in `g` (±2g, 12-bit left-justified in 16-bit two's complement).
    pub async fn read_accel_g(&mut self) -> Result<AccelSample, I2C::Error> {
        let mut raw = [0u8; 6];
        self.i2c
            .write_read(self.addr, &[reg::OUT_X_L], &mut raw)
            .await?;
        // 12-bit left-aligned: (i16 >> 4) has range -2048..+2047; at ±2g, 1 LSB = 2/2048 = 1/1024 g (~0.976 mg)
        const G_PER_LSB: f32 = 2.0 / 2048.0;
        let x = (i16::from_le_bytes([raw[0], raw[1]]) >> 4) as f32 * G_PER_LSB;
        let y = (i16::from_le_bytes([raw[2], raw[3]]) >> 4) as f32 * G_PER_LSB;
        let z = (i16::from_le_bytes([raw[4], raw[5]]) >> 4) as f32 * G_PER_LSB;
        Ok(AccelSample {
            x_g: x,
            y_g: y,
            z_g: z,
        })
    }

    /// Read 12-bit internal temperature in Celsius (`25.0 + (raw_12bit / 16.0)`).
    pub async fn read_temperature_c(&mut self) -> Result<f32, I2C::Error> {
        let mut raw = [0u8; 2];
        self.i2c
            .write_read(self.addr, &[reg::OUT_T_L], &mut raw)
            .await?;
        let val = i16::from_le_bytes(raw) >> 4;
        Ok(25.0 + (val as f32) / 16.0)
    }

    /// Read `ALL_INT_SRC` (and `WAKE_UP_SRC` / `TAP_SRC` to clear status).
    pub async fn read_interrupt_sources(&mut self) -> Result<ImuInterrupts, I2C::Error> {
        let all = self.read_reg(reg::ALL_INT_SRC).await?;
        let _ = self.read_reg(reg::WAKE_UP_SRC).await?;
        let _ = self.read_reg(reg::TAP_SRC).await?;
        Ok(ImuInterrupts {
            wakeup: (all & bits::SRC_WU) != 0,
            freefall: (all & bits::SRC_FF) != 0,
            double_tap: (all & bits::SRC_DOUBLE_TAP) != 0,
            sleep_changed: (all & bits::SRC_SLEEP_CHANGE) != 0,
            raw_all_int_src: all,
        })
    }
}

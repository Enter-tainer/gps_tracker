pub mod filter;
#[cfg(feature = "board-v2")]
pub mod lis2dw12;

use core::sync::atomic::{AtomicBool, Ordering};
use embassy_time::Timer;

use crate::gnss;
use crate::system_info::SYSTEM_INFO;
use filter::{MotionEvent, MotionFilter};

static GPS_SLEEPING: AtomicBool = AtomicBool::new(false);

pub fn set_gps_sleeping(sleeping: bool) {
    GPS_SLEEPING.store(sleeping, Ordering::Relaxed);
}

#[cfg(feature = "board-v2")]
pub fn is_gps_sleeping() -> bool {
    GPS_SLEEPING.load(Ordering::Relaxed)
}

#[cfg(feature = "board-v1")]
mod v1_imu {
    use super::*;
    use crate::ble;
    use embassy_embedded_hal::shared_bus::blocking::i2c::I2cDevice;
    use embassy_nrf::twim;
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;
    use lis3dh::accelerometer::Accelerometer;
    use lis3dh::{Lis3dh, Range, SlaveAddr};

    type SharedI2c = I2cDevice<'static, NoopRawMutex, twim::Twim<'static>>;

    #[embassy_executor::task]
    pub async fn imu_task(i2c: SharedI2c) {
        let mut lis = match Lis3dh::new_i2c_with_config(
            i2c,
            SlaveAddr::Alternate,
            lis3dh::Configuration {
                mode: lis3dh::Mode::HighResolution,
                datarate: lis3dh::DataRate::Hz_50,
                ..lis3dh::Configuration::default()
            },
        ) {
            Ok(mut dev) => {
                let _ = dev.set_range(Range::G2);
                Some(dev)
            }
            Err(_) => {
                defmt::warn!("v1 LIS3DH not found at 0x19; IMU degraded");
                None
            }
        };

        let mut filter = MotionFilter::new();
        gnss::notify_motion_state(true);

        let Some(mut dev) = lis.take() else {
            loop {
                Timer::after_secs(60).await;
            }
        };

        loop {
            if let Ok(sample) = dev.accel_norm() {
                match filter.update(sample.x, sample.y, sample.z) {
                    MotionEvent::StartedMoving => {
                        gnss::notify_motion_state(true);
                        let mut info = SYSTEM_INFO.lock().await;
                        info.is_stationary = false;
                    }
                    MotionEvent::StoppedMoving => {
                        gnss::notify_motion_state(false);
                        let mut info = SYSTEM_INFO.lock().await;
                        info.is_stationary = true;
                    }
                    MotionEvent::FreefallDetected => {
                        defmt::info!("v1 freefall detected -> fast BLE adv");
                        ble::request_fast_advertising();
                    }
                    MotionEvent::None => {}
                }
            }
            Timer::after_millis(50).await;
        }
    }
}

#[cfg(feature = "board-v2")]
mod v2_imu {
    use super::*;
    use crate::ble;
    use crate::board::{self, AonImuPeripherals};
    use crate::display;
    use crate::Irqs;
    use embassy_futures::select::{select, Either};
    use embassy_nrf::gpio::{Input, Pull};
    use embassy_nrf::twim;
    use embassy_time::{Duration, Instant};
    use lis2dw12::{
        Lis2dw12, LIS2DW12_ADDR_HIGH, LIS2DW12_ADDR_LOW, LIS2DW12_WHO_AM_I, LIS3DH_WHO_AM_I,
    };

    enum DetectedImu {
        Lis2dw12(u8),
        Lis3dh(u8),
    }

    async fn probe_imu(twi: &mut twim::Twim<'_>) -> Option<DetectedImu> {
        for addr in [LIS2DW12_ADDR_HIGH, LIS2DW12_ADDR_LOW] {
            let mut who = [0u8; 1];
            if twi
                .write_read(addr, &[lis2dw12::reg::WHO_AM_I], &mut who)
                .await
                .is_ok()
            {
                if who[0] == LIS2DW12_WHO_AM_I {
                    defmt::info!("IMU detected: LIS2DW12 (WHO_AM_I=0x44) at 0x{:02X}", addr);
                    return Some(DetectedImu::Lis2dw12(addr));
                }
                if who[0] == LIS3DH_WHO_AM_I {
                    defmt::info!("IMU detected: LIS3DH fallback (WHO_AM_I=0x33) at 0x{:02X}", addr);
                    return Some(DetectedImu::Lis3dh(addr));
                }
                defmt::warn!("Unknown IMU WHO_AM_I=0x{:02X} at 0x{:02X}", who[0], addr);
            }
        }
        None
    }

    fn park_imu_pins_hi_z(imu_p: &mut AonImuPeripherals) {
        board::set_pin_hi_z(&mut imu_p.sda);
        board::set_pin_hi_z(&mut imu_p.scl);
        board::set_pin_hi_z(&mut imu_p.int1);
        board::set_pin_hi_z(&mut imu_p.int2);
    }

    #[embassy_executor::task]
    pub async fn imu_task(mut imu_p: AonImuPeripherals) {
        if !board::i2c_bus_clear_imu(&mut imu_p) {
            defmt::warn!("TWISPI0 stuck/unpopulated (bare board); parking IMU pins Hi-Z");
            park_imu_pins_hi_z(&mut imu_p);
            gnss::notify_motion_state(true);
            {
                let mut info = SYSTEM_INFO.lock().await;
                info.is_stationary = false;
            }
            loop {
                Timer::after_secs(60).await;
            }
        }

        fn imu_twim_config() -> twim::Config {
            let mut cfg = twim::Config::default();
            // External R2/R3 4.7kOhm pull-ups on 3.3V_AON -> internal pull-ups MUST stay disabled
            cfg.sda_pullup = false;
            cfg.scl_pullup = false;
            cfg
        }

        let mut tx_buf = [0u8; 16];
        let detected = {
            let mut twi = twim::Twim::new(
                imu_p.twi.reborrow(),
                Irqs,
                imu_p.sda.reborrow(),
                imu_p.scl.reborrow(),
                imu_twim_config(),
                &mut tx_buf,
            );
            probe_imu(&mut twi).await
        };

        let Some(kind) = detected else {
            defmt::warn!("No IMU on TWISPI0 (bare board / unpopulated); parking IMU pins Hi-Z");
            park_imu_pins_hi_z(&mut imu_p);
            gnss::notify_motion_state(true);
            {
                let mut info = SYSTEM_INFO.lock().await;
                info.is_stationary = false;
            }
            loop {
                Timer::after_secs(60).await;
            }
        };

        let twi = twim::Twim::new(
            imu_p.twi,
            Irqs,
            imu_p.sda,
            imu_p.scl,
            imu_twim_config(),
            &mut tx_buf,
        );
        let mut int1 = Input::new(imu_p.int1, Pull::None);
        let _int2 = imu_p.int2; // Keep INT2 unused & disconnected when LIR=1

        let mut filter = MotionFilter::new();

        match kind {
            DetectedImu::Lis2dw12(addr) => {
                let mut dev = Lis2dw12::new(twi, addr);
                let _ = dev.soft_reset().await;
                Timer::after_millis(5).await;
                if let Err(e) = dev.configure_low_power_interrupts().await {
                    defmt::warn!("LIS2DW12 init error: {:?}", defmt::Debug2Format(&e));
                }
                let _ = dev.read_interrupt_sources().await;
                if let Ok(temp_c) = dev.read_temperature_c().await {
                    let mut info = SYSTEM_INFO.lock().await;
                    info.temperature_c = temp_c;
                }

                let mut temp_div: u16 = 0;
                let mut was_sleeping = false;
                let mut next_sample_at = Instant::now();

                loop {
                    let sleeping = is_gps_sleeping();
                    if sleeping {
                        if !was_sleeping {
                            // Clear any stale latch once before waiting on INT1.
                            let _ = dev.read_interrupt_sources().await;
                            was_sleeping = true;
                        }
                        match select(int1.wait_for_high(), Timer::after_secs(60)).await {
                            Either::First(_) => {
                                if let Ok(src) = dev.read_interrupt_sources().await {
                                    if src.freefall {
                                        defmt::info!("LIS2DW12 freefall IRQ -> fast BLE adv");
                                        ble::request_fast_advertising();
                                    }
                                    if src.double_tap {
                                        defmt::info!("LIS2DW12 double-tap -> wake display + GPS sniff");
                                        display::wake_from_imu();
                                        gnss::trigger_user_wake().await;
                                    }
                                    if src.wakeup {
                                        filter.force_moving(true);
                                        gnss::notify_motion_state(true);
                                        let mut info = SYSTEM_INFO.lock().await;
                                        info.is_stationary = false;
                                    }
                                }
                                // Cooldown prevents tight busy-loop under continuous vibration or low-batt lock.
                                Timer::after_millis(250).await;
                            }
                            Either::Second(_) => {}
                        }
                        continue;
                    }

                    if was_sleeping {
                        was_sleeping = false;
                        next_sample_at = Instant::now();
                    }

                    if int1.is_high() {
                        if let Ok(src) = dev.read_interrupt_sources().await {
                            if src.double_tap {
                                display::wake_from_imu();
                                gnss::trigger_user_wake().await;
                            }
                            if src.freefall {
                                ble::request_fast_advertising();
                            }
                        }
                    }

                    let now = Instant::now();
                    if now >= next_sample_at {
                        next_sample_at = now + Duration::from_millis(50);
                        if let Ok(s) = dev.read_accel_g().await {
                            match filter.update(s.x_g, s.y_g, s.z_g) {
                                MotionEvent::StartedMoving => {
                                    gnss::notify_motion_state(true);
                                    let mut info = SYSTEM_INFO.lock().await;
                                    info.is_stationary = false;
                                }
                                MotionEvent::StoppedMoving => {
                                    gnss::notify_motion_state(false);
                                    let mut info = SYSTEM_INFO.lock().await;
                                    info.is_stationary = true;
                                }
                                MotionEvent::FreefallDetected => {
                                    ble::request_fast_advertising();
                                }
                                MotionEvent::None => {}
                            }
                        }

                        temp_div = temp_div.wrapping_add(1);
                        if temp_div % 200 == 0 {
                            if let Ok(temp_c) = dev.read_temperature_c().await {
                                let mut info = SYSTEM_INFO.lock().await;
                                info.temperature_c = temp_c;
                            }
                        }
                    }

                    let _ = select(int1.wait_for_high(), Timer::at(next_sample_at)).await;
                }
            }

            DetectedImu::Lis3dh(addr) => {
                use lis3dh::accelerometer::Accelerometer;
                use lis3dh::{Lis3dh, Range, SlaveAddr};
                let slave = if addr == 0x19 {
                    SlaveAddr::Alternate
                } else {
                    SlaveAddr::Default
                };
                match Lis3dh::new_i2c_with_config(
                    twi,
                    slave,
                    lis3dh::Configuration {
                        mode: lis3dh::Mode::HighResolution,
                        datarate: lis3dh::DataRate::Hz_50,
                        ..lis3dh::Configuration::default()
                    },
                ) {
                    Ok(mut lis) => {
                        let _ = lis.set_range(Range::G2);
                        loop {
                            if let Ok(s) = lis.accel_norm() {
                                match filter.update(s.x, s.y, s.z) {
                                    MotionEvent::StartedMoving => {
                                        gnss::notify_motion_state(true);
                                        let mut info = SYSTEM_INFO.lock().await;
                                        info.is_stationary = false;
                                    }
                                    MotionEvent::StoppedMoving => {
                                        gnss::notify_motion_state(false);
                                        let mut info = SYSTEM_INFO.lock().await;
                                        info.is_stationary = true;
                                    }
                                    MotionEvent::FreefallDetected => {
                                        ble::request_fast_advertising();
                                    }
                                    MotionEvent::None => {}
                                }
                            }
                            let period_ms = if is_gps_sleeping() { 250 } else { 50 };
                            Timer::after_millis(period_ms).await;
                        }
                    }
                    Err(_) => {
                        gnss::notify_motion_state(true);
                        loop {
                            Timer::after_secs(60).await;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(feature = "board-v1")]
pub use v1_imu::imu_task;

#[cfg(feature = "board-v2")]
pub use v2_imu::imu_task;

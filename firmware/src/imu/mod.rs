pub mod filter;
#[cfg(feature = "board-v2")]
pub mod lis2dw12;
#[cfg(feature = "board-v1")]
pub mod lis3dh;

use core::sync::atomic::{AtomicBool, Ordering};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::Timer;

use crate::gnss;
use crate::system_info::SYSTEM_INFO;
use filter::{MotionEvent, MotionFilter};

static GPS_SLEEPING: AtomicBool = AtomicBool::new(false);
static DISPLAY_ON: AtomicBool = AtomicBool::new(false);
static IMU_MODE_CHANGE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn set_gps_sleeping(sleeping: bool) {
    let prev = GPS_SLEEPING.swap(sleeping, Ordering::AcqRel);
    if prev != sleeping {
        IMU_MODE_CHANGE.signal(());
    }
}

#[allow(dead_code)]
pub fn set_display_on(on: bool) {
    let prev = DISPLAY_ON.swap(on, Ordering::AcqRel);
    if prev != on {
        IMU_MODE_CHANGE.signal(());
    }
}

#[allow(dead_code)]
fn should_sleep() -> bool {
    GPS_SLEEPING.load(Ordering::Acquire) && !DISPLAY_ON.load(Ordering::Acquire)
}

#[cfg(feature = "board-v1")]
mod v1_imu {
    use super::*;
    use crate::ble;
    use crate::button;
    use embassy_embedded_hal::shared_bus::blocking::i2c::I2cDevice;
    use embassy_futures::select::select;
    use embassy_nrf::twim;
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;
    use embassy_time::{Duration, Instant};
    use lis3dh::{DoubleTapDetector, LIS3DH_ADDR_HIGH, LIS3DH_ADDR_LOW, LIS3DH_WHO_AM_I, Lis3dh};

    type SharedI2c = I2cDevice<'static, NoopRawMutex, twim::Twim<'static>>;

    fn probe_imu(i2c: &mut SharedI2c) -> Option<u8> {
        for addr in [LIS3DH_ADDR_HIGH, LIS3DH_ADDR_LOW] {
            let _diag = crate::diag::DiagScope::enter(crate::diag::IMU_I2C);
            let mut dev = Lis3dh::new(&mut *i2c, addr);
            if let Ok(who) = dev.who_am_i() {
                if who == LIS3DH_WHO_AM_I {
                    defmt::info!("v1 IMU detected: LIS3DH (WHO_AM_I=0x33) at 0x{:02X}", addr);
                    return Some(addr);
                }
                defmt::warn!("v1 unknown IMU WHO_AM_I=0x{:02X} at 0x{:02X}", who, addr);
            }
        }
        None
    }

    #[embassy_executor::task]
    pub async fn imu_task(mut i2c: SharedI2c) {
        let mut filter = MotionFilter::new();
        gnss::set_motion(true);

        let Some(addr) = probe_imu(&mut i2c) else {
            defmt::warn!("v1 LIS3DH not found at 0x19/0x18; IMU degraded");
            loop {
                Timer::after_secs(60).await;
            }
        };

        let mut dev = Lis3dh::new(i2c, addr);
        let mut tap_detector = DoubleTapDetector::new();
        let mut sleep_mode: Option<bool> = None;
        let mut tap_armed = false;
        let mut next_sample_at = Instant::now();

        loop {
            let want_sleep = should_sleep();
            if sleep_mode != Some(want_sleep) {
                if want_sleep {
                    let _diag = crate::diag::DiagScope::enter(crate::diag::IMU_I2C);
                    if let Err(e) = dev.configure_sleep_50hz() {
                        defmt::warn!("v1 LIS3DH sleep cfg error: {:?}", defmt::Debug2Format(&e));
                    }
                    tap_detector.reset();
                    tap_armed = false;
                    sleep_mode = Some(true);
                } else {
                    {
                        let _diag = crate::diag::DiagScope::enter(crate::diag::IMU_I2C);
                        if let Err(e) = dev.configure_active_tap() {
                            defmt::warn!(
                                "v1 LIS3DH active cfg error: {:?}",
                                defmt::Debug2Format(&e)
                            );
                        }
                    }
                    // Wait for 400 Hz HR turn-on (7/ODR = 17.5 ms) and click HPF settling.
                    Timer::after_millis(30).await;
                    if should_sleep() {
                        let _diag = crate::diag::DiagScope::enter(crate::diag::IMU_I2C);
                        if let Err(e) = dev.configure_sleep_50hz() {
                            defmt::warn!(
                                "v1 LIS3DH sleep cfg error: {:?}",
                                defmt::Debug2Format(&e)
                            );
                        }
                        tap_detector.reset();
                        tap_armed = false;
                        sleep_mode = Some(true);
                    } else {
                        let _diag = crate::diag::DiagScope::enter(crate::diag::IMU_I2C);
                        match dev.arm_active_tap() {
                            Ok(status) => {
                                tap_detector.seed_post_arm(status);
                                tap_armed = true;
                            }
                            Err(e) => {
                                defmt::warn!("v1 LIS3DH arm error: {:?}", defmt::Debug2Format(&e));
                                tap_armed = false;
                            }
                        }
                        sleep_mode = Some(false);
                    }
                    next_sample_at = Instant::now();
                }
            }

            let now = Instant::now();
            if now >= next_sample_at {
                next_sample_at = now + Duration::from_millis(50);

                if tap_armed {
                    let click_res = {
                        let _diag = crate::diag::DiagScope::enter(crate::diag::IMU_I2C);
                        dev.read_click_status()
                    };
                    if let Ok(status) = click_res
                        && tap_detector.observe(status, now.as_millis() as u32)
                    {
                        defmt::info!("v1 LIS3DH double-tap -> short press");
                        button::trigger_short_press_from_imu().await;
                    }
                }

                let accel_res = {
                    let _diag = crate::diag::DiagScope::enter(crate::diag::IMU_I2C);
                    dev.read_accel_g()
                };
                if let Ok(sample) = accel_res {
                    let event = filter.update(sample.x_g, sample.y_g, sample.z_g);
                    // Publish the level on every sample. The GNSS task re-reads it each
                    // tick, so a single lost edge cannot latch `moving` at true forever.
                    gnss::set_motion(filter.is_moving());
                    match event {
                        MotionEvent::StartedMoving => {
                            let mut info = SYSTEM_INFO.lock().await;
                            info.is_stationary = false;
                        }
                        MotionEvent::StoppedMoving => {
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
            }

            IMU_MODE_CHANGE.reset();
            if sleep_mode != Some(should_sleep()) {
                continue;
            }
            let _ = select(IMU_MODE_CHANGE.wait(), Timer::at(next_sample_at)).await;
        }
    }
}

#[cfg(feature = "board-v2")]
mod v2_imu {
    use super::*;
    use crate::Irqs;
    use crate::ble;
    use crate::board::{self, AonImuPeripherals};
    use crate::button;
    use embassy_futures::select::{Either3, select, select3};
    use embassy_nrf::gpio::{Input, Pull};
    use embassy_nrf::twim;
    use embassy_time::{Duration, Instant};
    use lis2dw12::{LIS2DW12_ADDR_HIGH, LIS2DW12_ADDR_LOW, LIS2DW12_WHO_AM_I, Lis2dw12};

    async fn probe_imu(twi: &mut twim::Twim<'_>) -> Option<u8> {
        for addr in [LIS2DW12_ADDR_HIGH, LIS2DW12_ADDR_LOW] {
            let mut who = [0u8; 1];
            if twi
                .write_read(addr, &[lis2dw12::reg::WHO_AM_I], &mut who)
                .await
                .is_ok()
            {
                if who[0] == LIS2DW12_WHO_AM_I {
                    defmt::info!("IMU detected: LIS2DW12 (WHO_AM_I=0x44) at 0x{:02X}", addr);
                    return Some(addr);
                }
                defmt::warn!("Unknown IMU WHO_AM_I=0x{:02X} at 0x{:02X}", who[0], addr);
            }
        }
        None
    }

    fn park_imu_pins_hi_z(imu_p: &mut AonImuPeripherals) {
        board::power_cycle_twim0();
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
            gnss::set_motion(true);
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

        let Some(addr) = detected else {
            defmt::warn!("No IMU on TWISPI0 (bare board / unpopulated); parking IMU pins Hi-Z");
            park_imu_pins_hi_z(&mut imu_p);
            gnss::set_motion(true);
            {
                let mut info = SYSTEM_INFO.lock().await;
                info.is_stationary = false;
            }
            loop {
                Timer::after_secs(60).await;
            }
        };

        let mut int1 = Input::new(imu_p.int1, Pull::None);
        let _int2 = imu_p.int2; // Keep INT2 unused & disconnected when LIR=1

        let mut twi_p = imu_p.twi;
        let mut sda_p = imu_p.sda;
        let mut scl_p = imu_p.scl;
        let mut filter = MotionFilter::new();

        // Initial reset, active interrupt config, and boot temperature read.
        {
            let twi = twim::Twim::new(
                twi_p.reborrow(),
                Irqs,
                sda_p.reborrow(),
                scl_p.reborrow(),
                imu_twim_config(),
                &mut tx_buf,
            );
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
        }
        board::power_cycle_twim0();
        board::set_pin_hi_z(&mut sda_p);
        board::set_pin_hi_z(&mut scl_p);

        let mut temp_div: u16 = 0;

        loop {
            if should_sleep() {
                // Switch LIS2DW12 to 50 Hz LP2 (14-bit, hardware INT1 Wake-up + Free-fall) with
                // locked static gravity offset (`USR_OFF_ON_WU`), then drop TWIM0 completely +
                // Errata 89 power-cycle so TWIM0 draws 0 uA while MCU sleeps on WFI.
                let (mut sleep_baseline, used_offset) = {
                    let twi = twim::Twim::new(
                        twi_p.reborrow(),
                        Irqs,
                        sda_p.reborrow(),
                        scl_p.reborrow(),
                        imu_twim_config(),
                        &mut tx_buf,
                    );
                    let mut dev = Lis2dw12::new(twi, addr);
                    // Average 4 quick samples from active 400 Hz mode for a clean resting gravity baseline.
                    let mut sum = [0.0f32; 3];
                    let mut n_ok = 0u8;
                    for _ in 0..4 {
                        if let Ok(s) = dev.read_accel_g().await {
                            sum[0] += s.x_g;
                            sum[1] += s.y_g;
                            sum[2] += s.z_g;
                            n_ok += 1;
                        }
                        Timer::after_millis(3).await;
                    }
                    let sleep_baseline = if n_ok > 0 {
                        let inv = 1.0 / (n_ok as f32);
                        Some(lis2dw12::AccelSample {
                            x_g: sum[0] * inv,
                            y_g: sum[1] * inv,
                            z_g: sum[2] * inv,
                        })
                    } else {
                        None
                    };
                    let used_offset = match dev
                        .configure_sleep_interrupts_with_baseline(sleep_baseline)
                        .await
                    {
                        Ok(flag) => flag,
                        Err(e) => {
                            defmt::warn!("LIS2DW12 sleep cfg error: {:?}", defmt::Debug2Format(&e));
                            false
                        }
                    };
                    // Wait for filter settling: ~100 ms (5 samples @ 50 Hz) in LPF+offset mode,
                    // or ~300 ms if HPF fallback was used, then clear latches and arm INT1.
                    Timer::after_millis(if used_offset { 100 } else { 300 }).await;
                    if let Ok(cleared) = dev.arm_sleep_int1().await {
                        defmt::debug!(
                            "LIS2DW12 sleep armed (50Hz LP2, static_ofs={}): cleared=0x{:02x} int1_high={}",
                            used_offset,
                            cleared.raw_all_int_src,
                            int1.is_high()
                        );
                    }
                    (sleep_baseline, used_offset)
                };
                board::power_cycle_twim0();
                board::set_pin_hi_z(&mut sda_p);
                board::set_pin_hi_z(&mut scl_p);

                const SLEEP_CONFIRM_MAX_SAMPLES: usize = 40; // 40 * 50 ms = 2.0 s
                const SLEEP_REJECT_COOLDOWN_MS: u64 = 1000;

                while should_sleep() {
                    IMU_MODE_CHANGE.reset();
                    if !should_sleep() {
                        break;
                    }
                    match select3(
                        int1.wait_for_high(),
                        IMU_MODE_CHANGE.wait(),
                        Timer::after_secs(60),
                    )
                    .await
                    {
                        Either3::First(_) => {
                            enum WakeOutcome {
                                Confirmed(Option<MotionFilter>),
                                Rejected,
                                Aborted,
                            }

                            let outcome = {
                                let twi = twim::Twim::new(
                                    twi_p.reborrow(),
                                    Irqs,
                                    sda_p.reborrow(),
                                    scl_p.reborrow(),
                                    imu_twim_config(),
                                    &mut tx_buf,
                                );
                                let mut dev = Lis2dw12::new(twi, addr);
                                match dev.read_interrupt_sources().await {
                                    Ok(src) => {
                                        if src.freefall {
                                            defmt::info!("LIS2DW12 freefall IRQ -> fast BLE adv");
                                            ble::request_fast_advertising();
                                        }
                                        if src.wakeup {
                                            if !used_offset {
                                                // HPF fallback (FDS=1) strips DC gravity from OUT_X/Y/Z,
                                                // so confirm immediately rather than feeding filtered samples
                                                // to MotionFilter.
                                                WakeOutcome::Confirmed(None)
                                            } else {
                                                let mut confirm_filter = match sleep_baseline {
                                                    Some(b) => {
                                                        MotionFilter::new_stationary_with_baseline(
                                                            b.x_g, b.y_g, b.z_g,
                                                        )
                                                    }
                                                    None => {
                                                        MotionFilter::new_stationary_with_baseline(
                                                            0.0, 0.0, 1.0,
                                                        )
                                                    }
                                                };
                                                let mut confirmed = false;
                                                let mut aborted = false;
                                                let mut tail = [lis2dw12::AccelSample {
                                                    x_g: 0.0,
                                                    y_g: 0.0,
                                                    z_g: 0.0,
                                                };
                                                    4];
                                                let mut n_samples: usize = 0;
                                                let mut next_at = Instant::now();

                                                for _ in 0..SLEEP_CONFIRM_MAX_SAMPLES {
                                                    if !should_sleep() {
                                                        aborted = true;
                                                        break;
                                                    }
                                                    if let Ok(s) = dev.read_accel_g().await {
                                                        tail[n_samples % 4] = s;
                                                        n_samples += 1;
                                                        match confirm_filter
                                                            .update(s.x_g, s.y_g, s.z_g)
                                                        {
                                                            MotionEvent::StartedMoving => {
                                                                confirmed = true;
                                                                break;
                                                            }
                                                            MotionEvent::FreefallDetected => {
                                                                ble::request_fast_advertising();
                                                            }
                                                            MotionEvent::None
                                                            | MotionEvent::StoppedMoving => {}
                                                        }
                                                    }
                                                    next_at += Duration::from_millis(50);
                                                    IMU_MODE_CHANGE.reset();
                                                    if !should_sleep() {
                                                        aborted = true;
                                                        break;
                                                    }
                                                    let _ = select(
                                                        IMU_MODE_CHANGE.wait(),
                                                        Timer::at(next_at),
                                                    )
                                                    .await;
                                                }

                                                if aborted {
                                                    WakeOutcome::Aborted
                                                } else if confirmed {
                                                    WakeOutcome::Confirmed(Some(confirm_filter))
                                                } else {
                                                    // Transient shock rejected; refresh coarse offset
                                                    // if the device settled at a slightly shifted angle.
                                                    if n_samples >= 4 && confirm_filter.is_quiet() {
                                                        let new_b = lis2dw12::AccelSample {
                                                            x_g: (tail[0].x_g
                                                                + tail[1].x_g
                                                                + tail[2].x_g
                                                                + tail[3].x_g)
                                                                * 0.25,
                                                            y_g: (tail[0].y_g
                                                                + tail[1].y_g
                                                                + tail[2].y_g
                                                                + tail[3].y_g)
                                                                * 0.25,
                                                            z_g: (tail[0].z_g
                                                                + tail[1].z_g
                                                                + tail[2].z_g
                                                                + tail[3].z_g)
                                                                * 0.25,
                                                        };
                                                        let mag2 = new_b.x_g * new_b.x_g
                                                            + new_b.y_g * new_b.y_g
                                                            + new_b.z_g * new_b.z_g;
                                                        let offset_changed = match sleep_baseline {
                                                            Some(old) => {
                                                                Lis2dw12::<twim::Twim<'_>>::g_to_coarse_offset(new_b.x_g)
                                                                    != Lis2dw12::<twim::Twim<'_>>::g_to_coarse_offset(old.x_g)
                                                                    || Lis2dw12::<twim::Twim<'_>>::g_to_coarse_offset(new_b.y_g)
                                                                        != Lis2dw12::<twim::Twim<'_>>::g_to_coarse_offset(old.y_g)
                                                                    || Lis2dw12::<twim::Twim<'_>>::g_to_coarse_offset(new_b.z_g)
                                                                        != Lis2dw12::<twim::Twim<'_>>::g_to_coarse_offset(old.z_g)
                                                            }
                                                            None => true,
                                                        };
                                                        if mag2 > 0.25
                                                            && mag2 < 2.25
                                                            && offset_changed
                                                            && let Ok(true) = dev
                                                                .configure_sleep_interrupts_with_baseline(
                                                                    Some(new_b),
                                                                )
                                                                .await
                                                        {
                                                            sleep_baseline = Some(new_b);
                                                            Timer::after_millis(100).await;
                                                            let _ = dev.arm_sleep_int1().await;
                                                            defmt::debug!("LIS2DW12 sleep baseline refreshed after rejected wakeup");
                                                        }
                                                    }
                                                    let _ = dev.read_interrupt_sources().await;
                                                    WakeOutcome::Rejected
                                                }
                                            }
                                        } else {
                                            WakeOutcome::Aborted
                                        }
                                    }
                                    Err(_) => WakeOutcome::Aborted,
                                }
                            };
                            board::power_cycle_twim0();
                            board::set_pin_hi_z(&mut sda_p);
                            board::set_pin_hi_z(&mut scl_p);

                            match outcome {
                                WakeOutcome::Confirmed(confirmed_filter) => {
                                    defmt::info!("LIS2DW12 wakeup confirmed -> motion active");
                                    if let Some(cf) = confirmed_filter {
                                        filter = cf;
                                    } else {
                                        filter.force_moving(true);
                                    }
                                    gnss::set_motion(true);
                                    {
                                        let mut info = SYSTEM_INFO.lock().await;
                                        info.is_stationary = false;
                                    }
                                    Timer::after_millis(250).await;
                                }
                                WakeOutcome::Rejected => {
                                    defmt::debug!("LIS2DW12 wakeup rejected (transient shock)");
                                    IMU_MODE_CHANGE.reset();
                                    if should_sleep() {
                                        let _ = select(
                                            IMU_MODE_CHANGE.wait(),
                                            Timer::after_millis(SLEEP_REJECT_COOLDOWN_MS),
                                        )
                                        .await;
                                    }
                                }
                                WakeOutcome::Aborted => {
                                    // Cooldown prevents tight busy-loop under continuous vibration or freefall.
                                    if should_sleep() {
                                        Timer::after_millis(250).await;
                                    }
                                }
                            }
                        }
                        Either3::Second(()) | Either3::Third(()) => {}
                    }
                }
                continue;
            }

            // Active GPS session: keep TWIM0 open for 20 Hz polling and run LIS2DW12 at 400 Hz LP1
            // (Wake-up + Double-tap + Free-fall). Drop & power-cycle TWIM0 as soon as GPS sleeps.
            {
                let twi = twim::Twim::new(
                    twi_p.reborrow(),
                    Irqs,
                    sda_p.reborrow(),
                    scl_p.reborrow(),
                    imu_twim_config(),
                    &mut tx_buf,
                );
                let mut dev = Lis2dw12::new(twi, addr);
                if let Err(e) = dev.configure_low_power_interrupts().await {
                    defmt::warn!("LIS2DW12 active cfg error: {:?}", defmt::Debug2Format(&e));
                }
                let _ = dev.read_interrupt_sources().await;
                let mut next_sample_at = Instant::now();

                while !should_sleep() {
                    let mut int1_stuck = false;
                    if int1.is_high() {
                        match dev.read_interrupt_sources().await {
                            Ok(src) => {
                                if src.double_tap {
                                    defmt::info!("LIS2DW12 double-tap IRQ -> short press");
                                    button::trigger_short_press_from_imu().await;
                                }
                                if src.freefall {
                                    defmt::info!("LIS2DW12 freefall IRQ -> fast BLE adv");
                                    ble::request_fast_advertising();
                                }
                                if int1.is_high() {
                                    // INT1 stayed high after clearing latches (e.g. persistent
                                    // condition or bus glitch); back off instead of busy-looping.
                                    int1_stuck = true;
                                }
                            }
                            Err(_) => {
                                defmt::warn!("LIS2DW12 active IRQ read error; backing off INT1");
                                int1_stuck = true;
                            }
                        }
                    }

                    let now = Instant::now();
                    if now >= next_sample_at {
                        next_sample_at = now + Duration::from_millis(50);
                        if let Ok(s) = dev.read_accel_g().await {
                            let event = filter.update(s.x_g, s.y_g, s.z_g);
                            gnss::set_motion(filter.is_moving());
                            match event {
                                MotionEvent::StartedMoving => {
                                    let mut info = SYSTEM_INFO.lock().await;
                                    info.is_stationary = false;
                                }
                                MotionEvent::StoppedMoving => {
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
                        if temp_div.is_multiple_of(200)
                            && let Ok(temp_c) = dev.read_temperature_c().await
                        {
                            let mut info = SYSTEM_INFO.lock().await;
                            info.temperature_c = temp_c;
                        }
                    }

                    IMU_MODE_CHANGE.reset();
                    if should_sleep() {
                        break;
                    }
                    if int1_stuck {
                        let backoff_until =
                            next_sample_at.max(Instant::now() + Duration::from_millis(20));
                        let _ = select(IMU_MODE_CHANGE.wait(), Timer::at(backoff_until)).await;
                    } else {
                        let _ = select3(
                            int1.wait_for_high(),
                            IMU_MODE_CHANGE.wait(),
                            Timer::at(next_sample_at),
                        )
                        .await;
                    }
                }
            }
            board::power_cycle_twim0();
            board::set_pin_hi_z(&mut sda_p);
            board::set_pin_hi_z(&mut scl_p);
        }
    }
}

#[cfg(feature = "board-v1")]
pub use v1_imu::imu_task;

#[cfg(feature = "board-v2")]
pub use v2_imu::imu_task;

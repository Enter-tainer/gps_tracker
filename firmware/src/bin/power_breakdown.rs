//! 3-stage hardware sleep-floor isolation firmware for Traceveil v2.1 (`board-v2`).
//!
//! **Unplug SWD and power-cycle at 3.7 V** (use multimeter **µA range** for accurate readings;
//! bypass multimeter when flashing). Press the onboard button (`P1.11`) to step through:
//!
//! - **Stage 1 (1 blink)**: `W25Q128` in **Standby (NO DPD)** + `SCK/MOSI = LOW` + `LIS2DW12`
//!   Power-Down + `3.3V_SW = OFF` + all other pins Hi-Z + `TWIM0/SPIM2` disabled/reset.
//! - **Stage 2 (2 blinks)**: Issue `W25Q128` **`0xB9` Deep Power-Down** (same pin state).
//!   Delta `Stage1 - Stage2` directly measures `W25Q128` `ICC1 -> ICC2` DPD savings.
//! - **Stage 3 (3 blinks)**: True **`nRF52840 System OFF`** (`POWER.SYSTEMOFF = 1`, MCU `< 1 µA`,
//!   `P0.13 / P0.15 / P0.17 / P0.20` latched LOW, all other pins Hi-Z). Power-cycle or press
//!   RESET to exit System OFF.
//!
//! Build:
//! ```powershell
//! cargo build --release --no-default-features --features "board-v2,ble" --bin power-breakdown
//! ```

#![no_std]
#![no_main]

use cortex_m::peripheral::SCB;
use defmt::info;
use embassy_executor::Spawner;
use embassy_nrf::gpio::{Flex, Input, Level, Output, OutputDrive, Pin, Pull};
use embassy_nrf::interrupt::{self, InterruptExt, Priority};
use embassy_nrf::spim::{self, Frequency, MODE_0};
use embassy_nrf::{bind_interrupts, peripherals, twim, Peri};
use embassy_time::Timer;
use nrf_mpsl as _;
use nrf_pac::gpio::vals::{Dir, Drive, Input as PacInput, Pull as PacPull, Sense};
use {defmt_rtt as _, panic_probe as _};

#[cortex_m_rt::pre_init]
unsafe fn relocate_vtor() {
    unsafe extern "C" {
        static __vector_table: u32;
    }
    unsafe {
        let scb = &*SCB::PTR;
        scb.vtor.write(&__vector_table as *const u32 as u32);
        cortex_m::asm::dsb();
        cortex_m::asm::isb();
    }
}

bind_interrupts!(struct Irqs {
    TWISPI0 => twim::InterruptHandler<peripherals::TWISPI0>;
    SPI2 => embassy_nrf::spim::InterruptHandler<peripherals::SPI2>;
});

const UARTE0_POWER_REG: usize = 0x4000_2FFC;
const TWIM0_POWER_REG: usize = 0x4000_3FFC;
const TWIM1_POWER_REG: usize = 0x4000_4FFC;
const SPIM2_POWER_REG: usize = 0x4002_3FFC;

const LIS2DW12_ADDR: u8 = 0x19;
const CMD_RELEASE_POWER_DOWN: u8 = 0xAB;
const CMD_DEEP_POWER_DOWN: u8 = 0xB9;
const CMD_JEDEC_ID: u8 = 0x9F;

#[inline]
fn r32(addr: usize) -> u32 {
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}

#[inline]
fn w32(addr: usize, val: u32) {
    unsafe { core::ptr::write_volatile(addr as *mut u32, val) }
}

#[inline]
fn power_cycle_easydma(addr: usize) {
    w32(addr, 0);
    let _ = r32(addr);
    w32(addr, 1);
}

fn park_hi_z<P: Pin>(p: &mut Peri<'_, P>) {
    let mut flex = Flex::new(p.reborrow());
    flex.set_as_disconnected();
}

fn drive_pin_output_low(port1: bool, pin: usize) {
    let g = if port1 { nrf_pac::P1 } else { nrf_pac::P0 };
    g.outclr().write(|w| w.set_pin(pin, true));
    g.pin_cnf(pin).write(|w| {
        w.set_dir(Dir::Output);
        w.set_input(PacInput::Disconnect);
        w.set_pull(PacPull::Disabled);
        w.set_drive(Drive::S0s1);
        w.set_sense(Sense::Disabled);
    });
    g.outclr().write(|w| w.set_pin(pin, true));
}

fn disconnect_all_gpio_pins() {
    for n in 0..32 {
        nrf_pac::P0.pin_cnf(n).write(|w| {
            w.set_dir(Dir::Input);
            w.set_input(PacInput::Disconnect);
            w.set_pull(PacPull::Disabled);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });
    }
    for n in 0..16 {
        nrf_pac::P1.pin_cnf(n).write(|w| {
            w.set_dir(Dir::Input);
            w.set_input(PacInput::Disconnect);
            w.set_pull(PacPull::Disabled);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });
    }
}

fn disable_bootloader_peripherals() {
    nrf_pac::USBD.usbpullup().write(|w| w.set_connect(false));
    nrf_pac::USBD.enable().write(|w| w.set_enable(false));
    nrf_pac::USBD.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
    interrupt::USBD.unpend();

    for addr in [
        0x4000_2500usize,
        0x4002_8500,
        0x4000_3500,
        0x4000_4500,
        0x4000_7500,
        0x4001_C500,
        0x4002_1500,
        0x4002_2500,
        0x4002_D500,
        0x4001_D500,
        0x4002_9500,
        0x4002_3500,
        0x4002_F500,
    ] {
        w32(addr, 0);
    }
    for base in [
        0x4000_8000usize,
        0x4000_9000,
        0x4000_A000,
        0x4001_A000,
        0x4001_B000,
    ] {
        w32(base + 0x004, 1);
        w32(base + 0x00C, 1);
    }
    w32(0x4000_1010, 1);
    w32(0x4000_1304, 0);

    let pwr = nrf_pac::POWER;
    pwr.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
    pwr.events_pofwarn().write_value(0);
    pwr.events_sleepenter().write_value(0);
    pwr.events_sleepexit().write_value(0);
    pwr.events_usbdetected().write_value(0);
    pwr.events_usbremoved().write_value(0);
    pwr.events_usbpwrrdy().write_value(0);

    let clk = nrf_pac::CLOCK;
    clk.tasks_hfclkstop().write_value(1);
    clk.events_ctto().write_value(0);
    clk.events_ctstarted().write_value(0);
    clk.events_ctstopped().write_value(0);
    interrupt::CLOCK_POWER.unpend();
}

fn imu_twim_cfg() -> twim::Config {
    let mut cfg = twim::Config::default();
    cfg.sda_pullup = false;
    cfg.scl_pullup = false;
    cfg
}

async fn imu_set_power_down(twi: &mut twim::Twim<'_>) {
    let mut who = [0u8; 1];
    let ok = twi.write_read(LIS2DW12_ADDR, &[0x0F], &mut who).await.is_ok();
    info!("LIS2DW12 probe ok={} WHO_AM_I=0x{:02x}", ok, who[0]);
    let _ = twi.write(LIS2DW12_ADDR, &[0x21, 0x40]).await;
    Timer::after_millis(5).await;
    let _ = twi.write(LIS2DW12_ADDR, &[0x3F, 0x00]).await;
    let _ = twi.write(LIS2DW12_ADDR, &[0x23, 0x00]).await;
    let _ = twi.write(LIS2DW12_ADDR, &[0x24, 0x00]).await;
    let _ = twi.write(LIS2DW12_ADDR, &[0x20, 0x00]).await;
    let mut dummy = [0u8; 1];
    for reg in [0x3Bu8, 0x38, 0x39] {
        let _ = twi.write_read(LIS2DW12_ADDR, &[reg], &mut dummy).await;
    }
}

fn configure_w25q128(
    spi_p: &mut Peri<'static, peripherals::SPI2>,
    sck: &mut Peri<'static, peripherals::P0_17>,
    miso: &mut Peri<'static, peripherals::P0_22>,
    mosi: &mut Peri<'static, peripherals::P0_20>,
    cs_p: &mut Peri<'static, peripherals::P1_06>,
    enter_dpd: bool,
) {
    let mut jedec = [0u8; 3];
    {
        let mut cfg = spim::Config::default();
        cfg.frequency = Frequency::M8;
        cfg.mode = MODE_0;
        cfg.orc = 0xFF;
        let mut spi = spim::Spim::new(
            spi_p.reborrow(),
            Irqs,
            sck.reborrow(),
            miso.reborrow(),
            mosi.reborrow(),
            cfg,
        );
        let mut cs = Output::new(cs_p.reborrow(), Level::High, OutputDrive::Standard);
        cs.set_low();
        let _ = spi.blocking_write(&[CMD_RELEASE_POWER_DOWN]);
        cs.set_high();
        cortex_m::asm::delay(640);

        cs.set_low();
        let _ = spi.blocking_write(&[CMD_JEDEC_ID]);
        let _ = spi.blocking_read(&mut jedec);
        cs.set_high();
        cortex_m::asm::delay(320);

        if enter_dpd {
            cs.set_low();
            let _ = spi.blocking_write(&[CMD_DEEP_POWER_DOWN]);
            cs.set_high();
            cortex_m::asm::delay(640);
        }
    }
    info!(
        "W25Q128 JEDEC={:02x} {:02x} {:02x} dpd={}",
        jedec[0], jedec[1], jedec[2], enter_dpd
    );
    power_cycle_easydma(SPIM2_POWER_REG);
    drive_pin_output_low(false, 17); // SCK = LOW
    drive_pin_output_low(false, 20); // MOSI = LOW
    park_hi_z(miso);
    park_hi_z(cs_p);
}

async fn blink_stage(led: &mut Output<'_>, count: u8) {
    for _ in 0..count {
        led.set_high();
        Timer::after_millis(80).await;
        led.set_low();
        Timer::after_millis(140).await;
    }
}

async fn wait_button_click(btn: &mut Input<'_>) {
    btn.wait_for_falling_edge().await;
    Timer::after_millis(40).await;
    btn.wait_for_high().await;
    Timer::after_millis(80).await;
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut config = embassy_nrf::config::Config::default();
    config.lfclk_source = embassy_nrf::config::LfclkSource::ExternalXtal;
    config.gpiote_interrupt_priority = Priority::P2;
    config.time_interrupt_priority = Priority::P2;

    let mut p = embassy_nrf::init(config);
    disable_bootloader_peripherals();
    disconnect_all_gpio_pins();

    interrupt::TWISPI0.set_priority(Priority::P3);
    interrupt::SPI2.set_priority(Priority::P3);

    nrf_pac::POWER.dcdcen0().write(|w| w.set_dcdcen(true));
    nrf_pac::POWER.dcdcen().write(|w| w.set_dcdcen(false));

    power_cycle_easydma(UARTE0_POWER_REG);
    power_cycle_easydma(TWIM1_POWER_REG);

    let _v3v3_sw_en = Output::new(p.P0_13, Level::Low, OutputDrive::Standard);
    let mut led = Output::new(p.P0_15, Level::Low, OutputDrive::Standard);
    let mut btn = Input::new(p.P1_11, Pull::Up);

    // Put LIS2DW12 into Power-Down
    let mut tx_buf = [0u8; 16];
    {
        let mut twi = twim::Twim::new(
            p.TWISPI0.reborrow(),
            Irqs,
            p.P1_00.reborrow(),
            p.P0_24.reborrow(),
            imu_twim_cfg(),
            &mut tx_buf,
        );
        imu_set_power_down(&mut twi).await;
    }
    power_cycle_easydma(TWIM0_POWER_REG);
    park_hi_z(&mut p.P1_00);
    park_hi_z(&mut p.P0_24);

    // -------------------------------------------------------------------------
    // Stage 1: W25Q128 in Standby (NO DPD), SCK/MOSI = LOW, IMU Power-Down
    // -------------------------------------------------------------------------
    configure_w25q128(
        &mut p.SPI2,
        &mut p.P0_17,
        &mut p.P0_22,
        &mut p.P0_20,
        &mut p.P1_06,
        false,
    );
    nrf_pac::CLOCK.tasks_hfclkstop().write_value(1);

    info!("=== STAGE 1 (1 blink): W25Q128 STANDBY (NO DPD) + SCK/MOSI=LOW ===");
    blink_stage(&mut led, 1).await;
    wait_button_click(&mut btn).await;

    // -------------------------------------------------------------------------
    // Stage 2: W25Q128 in Deep Power-Down (0xB9), SCK/MOSI = LOW
    // -------------------------------------------------------------------------
    configure_w25q128(
        &mut p.SPI2,
        &mut p.P0_17,
        &mut p.P0_22,
        &mut p.P0_20,
        &mut p.P1_06,
        true,
    );
    nrf_pac::CLOCK.tasks_hfclkstop().write_value(1);

    info!("=== STAGE 2 (2 blinks): W25Q128 DPD (0xB9) + SCK/MOSI=LOW ===");
    blink_stage(&mut led, 2).await;
    wait_button_click(&mut btn).await;

    // -------------------------------------------------------------------------
    // Stage 3: True nRF52840 System OFF (POWER.SYSTEMOFF = 1, GPIO latched LOW)
    // -------------------------------------------------------------------------
    info!("=== STAGE 3 (3 blinks): Entering nRF52840 System OFF (power-cycle to exit) ===");
    blink_stage(&mut led, 3).await;

    disable_bootloader_peripherals();
    disconnect_all_gpio_pins();
    drive_pin_output_low(false, 13); // 3.3V_SW OFF (latched in System OFF)
    drive_pin_output_low(false, 15); // LED OFF
    drive_pin_output_low(false, 17); // W25Q128 SCK LOW (latched in System OFF)
    drive_pin_output_low(false, 20); // W25Q128 MOSI LOW (latched in System OFF)

    nrf_pac::RTC1.tasks_stop().write_value(1);
    nrf_pac::RTC1.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
    nrf_pac::CLOCK.tasks_hfclkstop().write_value(1);
    nrf_pac::CLOCK.tasks_lfclkstop().write_value(1);

    cortex_m::asm::dsb();
    nrf_pac::POWER.systemoff().write(|w| w.set_systemoff(true));
    loop {
        cortex_m::asm::wfi();
    }
}

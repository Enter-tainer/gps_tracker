//! 5-stage sleep-power breakdown & REG1 DCDC A/B diagnostic firmware for Traceveil v2.1 (`board-v2`).
//!
//! **Unplug SWD and power-cycle at 3.7 V** (use multimeter **µA range** for accurate readings;
//! bypass multimeter when flashing). Press the onboard button (`P1.11`) to advance through stages;
//! the onboard LED (`P0.15`) blinks `N` times for Stage `N`, then turns OFF:
//!
//! - **Stage 1 (1 blink)**: Pure hardware + Embassy idle floor — `3.3V_SW` OFF, `W25Q128` DPD
//!   (`0xB9`) + `SCK/MOSI = LOW`, `LIS2DW12` Power-Down, `TWIM0/SPIM2` OFF + reset, `REG0=DCDC`,
//!   `REG1=DCDC`, no WDT/BLE.
//! - **Stage 2 (2 blinks)**: + Sleep IMU (`LIS2DW12` 25 Hz LP1, `CTRL6.FDS=1` HPF, `TWIM0` OFF) +
//!   WDT (5 s pet) + MPSL/SDC initialized, **BLE adv OFF**, `REG1_DCDC = true`.
//! - **Stage 3 (3 blinks)**: + **BLE Dual Extended Advertising** (`NUS 1285 ms` + `FindMy 2000 ms`)
//!   with **`REG1_DCDC = true`** (matches latest `master` `V2_CAPS` sleep state).
//! - **Stage 4 (4 blinks)**: Same **BLE Dual Extended Advertising** with **`REG1_DCDC = false`**
//!   (LDO) — direct A/B comparison of `REG1` DC/DC savings under live BLE TX.
//! - **Stage 5 (5 blinks)**: True **`nRF52840 System OFF`** (`POWER.SYSTEMOFF = 1`, BLE stopped,
//!   `LIS2DW12` Power-Down, `P0.13 / P0.15 / P0.17 / P0.20` latched LOW, all other pins Hi-Z).
//!   Power-cycle or press RESET to exit System OFF.
//!
//! Build:
//! ```powershell
//! cargo build --release --no-default-features --features "board-v2,ble" --bin power-breakdown
//! ```

#![no_std]
#![no_main]

use bt_hci::cmd::le::LeSetExtAdvEnable;
use bt_hci::param::{AddrKind, BdAddr};
use cortex_m::peripheral::{NVIC, SCB, SYST};
use defmt::{info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_nrf::gpio::{Flex, Input, Level, Output, OutputDrive, Pin, Pull};
use embassy_nrf::interrupt::{self, InterruptExt, Priority};
use embassy_nrf::rng::Rng;
use embassy_nrf::spim::{self, Frequency, MODE_0};
use embassy_nrf::{bind_interrupts, peripherals, twim, Peri};
use embassy_time::{Duration, Timer};
use nrf_mpsl::{raw as mpsl_raw, MultiprotocolServiceLayer, Peripherals as MpslPeripherals};
use nrf_pac::gpio::vals::{Dir, Drive, Input as PacInput, Pull as PacPull, Sense};
use nrf_sdc::{self as sdc, Peripherals as SdcPeripherals};
use static_cell::StaticCell;
use trouble_host::prelude::*;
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
    EGU0_SWI0 => nrf_mpsl::LowPrioInterruptHandler;
    CLOCK_POWER => nrf_mpsl::ClockInterruptHandler;
    RADIO => nrf_mpsl::HighPrioInterruptHandler;
    TIMER0 => nrf_mpsl::HighPrioInterruptHandler;
    RTC0 => nrf_mpsl::HighPrioInterruptHandler;
    RNG => embassy_nrf::rng::InterruptHandler<peripherals::RNG>;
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

const DEVICE_NAME: &str = "MGT GPS Tracker";
const NUS_SERVICE_UUID_BYTES: [u8; 16] = 0x6e400001_b5a3_f393_e0a9_e50e24dcca9e_u128.to_le_bytes();
const NUS_ADV_SLOW_INTERVAL_MS: u64 = 1285;
const FINDMY_ADV_INTERVAL_MS: u64 = 2000;
const SDC_MEM_SIZE: usize = 7168;

type BleController = sdc::SoftdeviceController<'static>;
type BleResources = HostResources<DefaultPacketPool, 1, 2, 2>;
type BleStack = Stack<'static, BleController, DefaultPacketPool>;

static MPSL: StaticCell<MultiprotocolServiceLayer<'static>> = StaticCell::new();
static RNG_CELL: StaticCell<Rng<'static, embassy_nrf::mode::Async>> = StaticCell::new();
static SDC_MEM: StaticCell<sdc::Mem<SDC_MEM_SIZE>> = StaticCell::new();
static BLE_RESOURCES: StaticCell<BleResources> = StaticCell::new();
static BLE_STACK: StaticCell<BleStack> = StaticCell::new();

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

async fn imu_set_sleep_25hz_hpf(twi: &mut twim::Twim<'_>) {
    let _ = twi.write(LIS2DW12_ADDR, &[0x23, 0x00]).await; // mask INT1
    let _ = twi.write(LIS2DW12_ADDR, &[0x24, 0x00]).await; // mask INT2
    let _ = twi.write(LIS2DW12_ADDR, &[0x21, 0x0C]).await; // BDU + IF_ADD_INC
    let _ = twi.write(LIS2DW12_ADDR, &[0x20, 0x30]).await; // 25 Hz LP1 (~3.0 uA)
    let _ = twi.write(LIS2DW12_ADDR, &[0x22, 0x10]).await; // LIR=1
    let _ = twi.write(LIS2DW12_ADDR, &[0x25, 0x08]).await; // +/-2g + FDS=1 (HPF)
    let _ = twi.write(LIS2DW12_ADDR, &[0x34, 0x05]).await; // WK_THS=5, DOUBLE_TAP=0
    let _ = twi.write(LIS2DW12_ADDR, &[0x35, 0x20]).await; // WAKE_DUR=1
    let _ = twi.write(LIS2DW12_ADDR, &[0x30, 0x00]).await;
    let _ = twi.write(LIS2DW12_ADDR, &[0x31, 0x00]).await;
    let _ = twi.write(LIS2DW12_ADDR, &[0x32, 0x00]).await;
    let _ = twi.write(LIS2DW12_ADDR, &[0x36, (3 << 3) | 3]).await; // FF_DUR=3
    let _ = twi.write(LIS2DW12_ADDR, &[0x3F, 0x20]).await; // INTERRUPTS_ENABLE
    Timer::after_millis(450).await;
    let mut dummy = [0u8; 1];
    for reg in [0x3Bu8, 0x38, 0x39] {
        let _ = twi.write_read(LIS2DW12_ADDR, &[reg], &mut dummy).await;
    }
    let _ = twi.write(LIS2DW12_ADDR, &[0x23, 0x30]).await; // INT1_WU | INT1_FF
    for reg in [0x3Bu8, 0x38, 0x39] {
        let _ = twi.write_read(LIS2DW12_ADDR, &[reg], &mut dummy).await;
    }
}

fn put_w25q128_dpd(
    spi_p: &mut Peri<'static, peripherals::SPI2>,
    sck: &mut Peri<'static, peripherals::P0_17>,
    miso: &mut Peri<'static, peripherals::P0_22>,
    mosi: &mut Peri<'static, peripherals::P0_20>,
    cs_p: &mut Peri<'static, peripherals::P1_06>,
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

        cs.set_low();
        let _ = spi.blocking_write(&[CMD_DEEP_POWER_DOWN]);
        cs.set_high();
        cortex_m::asm::delay(640);
    }
    info!(
        "W25Q128 JEDEC={:02x} {:02x} {:02x} -> DPD (0xB9)",
        jedec[0], jedec[1], jedec[2]
    );
    power_cycle_easydma(SPIM2_POWER_REG);
    drive_pin_output_low(false, 17); // SCK = LOW
    drive_pin_output_low(false, 20); // MOSI = LOW
    park_hi_z(miso);
    park_hi_z(cs_p);
}

fn read_ficr_static_random_addr() -> [u8; 6] {
    let low = nrf_pac::FICR.deviceaddr(0).read();
    let high = nrf_pac::FICR.deviceaddr(1).read();
    let mut addr = [
        (low & 0xFF) as u8,
        ((low >> 8) & 0xFF) as u8,
        ((low >> 16) & 0xFF) as u8,
        ((low >> 24) & 0xFF) as u8,
        (high & 0xFF) as u8,
        ((high >> 8) & 0xFF) as u8,
    ];
    addr[5] |= 0xC0;
    addr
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

#[embassy_executor::task]
async fn mpsl_task(mpsl: &'static MultiprotocolServiceLayer<'static>) -> ! {
    mpsl.run().await
}

#[embassy_executor::task]
async fn ble_runner_task(mut runner: Runner<'static, BleController, DefaultPacketPool>) -> ! {
    loop {
        if let Err(err) = runner.run().await {
            warn!("BLE runner error: {:?}", err);
        }
    }
}

#[embassy_executor::task]
async fn wdt_task(mut handle: embassy_nrf::wdt::WatchdogHandle) -> ! {
    loop {
        handle.pet();
        Timer::after_secs(5).await;
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut config = embassy_nrf::config::Config::default();
    config.lfclk_source = embassy_nrf::config::LfclkSource::ExternalXtal;
    config.gpiote_interrupt_priority = Priority::P2;
    config.time_interrupt_priority = Priority::P2;

    let mut p = embassy_nrf::init(config);
    disable_bootloader_peripherals();
    disconnect_all_gpio_pins();

    interrupt::RNG.set_priority(Priority::P3);
    interrupt::TWISPI0.set_priority(Priority::P3);
    interrupt::SPI2.set_priority(Priority::P3);

    // Enable BOTH REG0 and REG1 DC/DC (matching latest master V2_CAPS) and read back.
    nrf_pac::POWER.dcdcen0().write(|w| w.set_dcdcen(true));
    nrf_pac::POWER.dcdcen().write(|w| w.set_dcdcen(true));
    let regout0 = r32(0x1000_1304);
    let mainreg = r32(0x4000_0640);
    let dcdcen0 = r32(0x4000_0580);
    let dcdcen1 = r32(0x4000_0578);
    info!(
        "Power regs: REGOUT0=0x{:08x} MAINREG={} DCDCEN0={} DCDCEN1={}",
        regout0, mainreg, dcdcen0, dcdcen1
    );

    power_cycle_easydma(UARTE0_POWER_REG);
    power_cycle_easydma(TWIM1_POWER_REG);

    let _v3v3_sw_en = Output::new(p.P0_13, Level::Low, OutputDrive::Standard);
    let mut led = Output::new(p.P0_15, Level::Low, OutputDrive::Standard);
    let mut btn = Input::new(p.P1_11, Pull::Up);

    // Put W25Q128 into Deep Power-Down (SCK/MOSI = LOW)
    put_w25q128_dpd(
        &mut p.SPI2,
        &mut p.P0_17,
        &mut p.P0_22,
        &mut p.P0_20,
        &mut p.P1_06,
    );

    // Put LIS2DW12 into Power-Down for Stage 1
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
    nrf_pac::CLOCK.tasks_hfclkstop().write_value(1);

    // -------------------------------------------------------------------------
    // Stage 1: Pure hardware + Embassy idle floor (Flash DPD, IMU PD, REG0+REG1 DCDC)
    // -------------------------------------------------------------------------
    info!("=== STAGE 1 (1 blink): Pure floor (Flash DPD + IMU PD + REG0/REG1 DCDC, no BLE) ===");
    blink_stage(&mut led, 1).await;
    wait_button_click(&mut btn).await;

    // -------------------------------------------------------------------------
    // Stage 2: + Sleep IMU (25 Hz HPF, TWIM0 OFF) + WDT + MPSL/SDC idle (BLE adv OFF)
    // -------------------------------------------------------------------------
    {
        let mut twi = twim::Twim::new(
            p.TWISPI0.reborrow(),
            Irqs,
            p.P1_00.reborrow(),
            p.P0_24.reborrow(),
            imu_twim_cfg(),
            &mut tx_buf,
        );
        imu_set_sleep_25hz_hpf(&mut twi).await;
    }
    power_cycle_easydma(TWIM0_POWER_REG);
    park_hi_z(&mut p.P1_00);
    park_hi_z(&mut p.P0_24);
    let _int1 = Input::new(p.P1_15, Pull::None);

    let mut wdt_cfg = embassy_nrf::wdt::Config::default();
    wdt_cfg.timeout_ticks = 32_768 * 30;
    wdt_cfg.action_during_sleep = embassy_nrf::wdt::SleepConfig::Run;
    wdt_cfg.action_during_debug_halt = embassy_nrf::wdt::HaltConfig::Pause;
    let (_wdt, [wdt_handle]) = unwrap!(embassy_nrf::wdt::Watchdog::try_new::<_, 1>(p.WDT, wdt_cfg));
    spawner.spawn(unwrap!(wdt_task(wdt_handle)));

    let mpsl_p = MpslPeripherals::new(
        p.RTC0,
        p.TIMER0,
        p.TEMP,
        p.PPI_CH19,
        p.PPI_CH30,
        p.PPI_CH31,
    );
    let lfclk_cfg = mpsl_raw::mpsl_clock_lfclk_cfg_t {
        source: mpsl_raw::MPSL_CLOCK_LF_SRC_XTAL as u8,
        rc_ctiv: 0,
        rc_temp_ctiv: 0,
        accuracy_ppm: 50,
        skip_wait_lfclk_started: false,
    };
    let mpsl = MPSL.init(unwrap!(MultiprotocolServiceLayer::new(
        mpsl_p, Irqs, lfclk_cfg
    )));
    spawner.spawn(unwrap!(mpsl_task(mpsl)));

    let sdc_p = SdcPeripherals::new(
        p.PPI_CH17, p.PPI_CH18, p.PPI_CH20, p.PPI_CH21, p.PPI_CH22, p.PPI_CH23, p.PPI_CH24,
        p.PPI_CH25, p.PPI_CH26, p.PPI_CH27, p.PPI_CH28, p.PPI_CH29,
    );
    let rng = RNG_CELL.init(Rng::new(p.RNG, Irqs));
    let builder = unwrap!(sdc::Builder::new())
        .support_adv()
        .support_ext_adv()
        .support_peripheral()
        .support_dle_peripheral()
        .support_le_2m_phy()
        .support_phy_update_peripheral();
    let builder = unwrap!(builder.central_count(0));
    let builder = unwrap!(builder.peripheral_count(1));
    let builder = unwrap!(builder.adv_count(2));
    let builder = unwrap!(builder.adv_buffer_cfg(64));
    let builder = unwrap!(builder.buffer_cfg(251, 251, 8, 8));
    let sdc = unwrap!(builder.build(sdc_p, rng, mpsl, SDC_MEM.init(sdc::Mem::new())));

    let device_mac = read_ficr_static_random_addr();
    let resources = BLE_RESOURCES.init(HostResources::new());
    let stack = BLE_STACK.init(
        trouble_host::new(sdc, resources)
            .set_random_address(Address::random(device_mac))
            .build(),
    );
    spawner.spawn(unwrap!(ble_runner_task(stack.runner())));
    let mut peripheral = stack.peripheral();

    let mut adv_buf = [0u8; 31];
    let adv_len = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::CompleteServiceUuids128(&[NUS_SERVICE_UUID_BYTES]),
        ],
        &mut adv_buf,
    )
    .expect("NUS adv encode");
    let mut scan_buf = [0u8; 31];
    let scan_len = AdStructure::encode_slice(
        &[AdStructure::CompleteLocalName(DEVICE_NAME.as_bytes())],
        &mut scan_buf,
    )
    .expect("NUS scan encode");
    let fm_payload: [u8; 31] = [
        0x1E, 0xFF, 0x4C, 0x00, 0x12, 0x19, 0x10, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x11, 0x22,
        0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x01,
        0x00,
    ];
    let fm_addr: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0xC1];

    info!("=== STAGE 2 (2 blinks): + Sleep IMU 25Hz HPF + WDT + MPSL idle (BLE adv OFF, REG1=DCDC) ===");
    blink_stage(&mut led, 2).await;
    wait_button_click(&mut btn).await;

    // -------------------------------------------------------------------------
    // Stage 3: + BLE Dual Adv (NUS 1285ms + FindMy 2000ms) with REG1_DCDC = true
    // -------------------------------------------------------------------------
    let nus_params = AdvertisementParameters {
        interval_min: Duration::from_millis(NUS_ADV_SLOW_INTERVAL_MS),
        interval_max: Duration::from_millis(NUS_ADV_SLOW_INTERVAL_MS),
        own_addr_kind: Some(AddrKind::RANDOM),
        ..Default::default()
    };
    let findmy_params = AdvertisementParameters {
        interval_min: Duration::from_millis(FINDMY_ADV_INTERVAL_MS),
        interval_max: Duration::from_millis(FINDMY_ADV_INTERVAL_MS),
        own_addr_kind: Some(AddrKind::RANDOM),
        ..Default::default()
    };
    let sets = [
        AdvertisementSet {
            params: nus_params,
            data: Advertisement::ConnectableScannableUndirected {
                adv_data: &adv_buf[..adv_len],
                scan_data: &scan_buf[..scan_len],
            },
            address: None,
        },
        AdvertisementSet {
            params: findmy_params,
            data: Advertisement::NonconnectableNonscannableUndirected {
                adv_data: &fm_payload,
            },
            address: Some(BdAddr::new(fm_addr)),
        },
    ];
    let mut handles = AdvertisementSet::handles(&sets);
    let _adv = match peripheral.advertise_ext(&sets, &mut handles).await {
        Ok(adv) => Some(adv),
        Err(err) => {
            warn!("advertise_ext error: {:?}", err);
            None
        }
    };

    info!(
        "=== STAGE 3 (3 blinks): + BLE Dual Adv (REG1_DCDC=1, readback={}) ===",
        r32(0x4000_0578)
    );
    blink_stage(&mut led, 3).await;
    wait_button_click(&mut btn).await;

    // -------------------------------------------------------------------------
    // Stage 4: Same BLE Dual Adv with REG1_DCDC = false (LDO A/B comparison)
    // -------------------------------------------------------------------------
    nrf_pac::POWER.dcdcen().write(|w| w.set_dcdcen(false));
    info!(
        "=== STAGE 4 (4 blinks): Same BLE Dual Adv (REG1_DCDC=0 LDO, readback={}) ===",
        r32(0x4000_0578)
    );
    blink_stage(&mut led, 4).await;
    wait_button_click(&mut btn).await;

    // -------------------------------------------------------------------------
    // Stage 5: Stop BLE + IMU Power-Down + True nRF52840 System OFF
    // -------------------------------------------------------------------------
    let _ = stack.command(LeSetExtAdvEnable::new(false, &[])).await;
    nrf_pac::POWER.dcdcen().write(|w| w.set_dcdcen(true));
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

    info!("=== STAGE 5 (5 blinks): Entering nRF52840 System OFF (power-cycle to exit) ===");
    blink_stage(&mut led, 5).await;

    cortex_m::interrupt::disable();
    unsafe {
        let nvic = &*NVIC::PTR;
        let syst = &*SYST::PTR;
        syst.csr.write(0);
        for reg in nvic.icer.iter() {
            reg.write(0xFFFF_FFFF);
        }
        for reg in nvic.icpr.iter() {
            reg.write(0xFFFF_FFFF);
        }
    }
    disable_bootloader_peripherals();
    disconnect_all_gpio_pins();
    drive_pin_output_low(false, 13); // 3.3V_SW OFF
    drive_pin_output_low(false, 15); // LED OFF
    drive_pin_output_low(false, 17); // W25Q128 SCK LOW
    drive_pin_output_low(false, 20); // W25Q128 MOSI LOW

    nrf_pac::RTC0.tasks_stop().write_value(1);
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

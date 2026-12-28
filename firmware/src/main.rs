#![no_std]
#![no_main]
// The firmware is one crate built for several boards and feature sets (v1/v2,
// L76K/LC76G-PA, BLE on/off, simulator). A module compiled for one combination
// is legitimately unused in another, so dead-code analysis on a single build
// only reports that matrix, not real leftovers.
#![allow(dead_code)]

mod battery;
#[cfg(feature = "ble")]
mod ble;
mod ble_auth;
mod ble_mux;
#[cfg(feature = "ble")]
mod ble_tx;
/// Simulator build: the BLE stack is not linked (`ble` feature off). The only
/// surface the rest of the firmware uses when BLE is absent is the advertising
/// hint from button/GNSS state changes, which is a no-op without a radio.
#[cfg(not(feature = "ble"))]
mod ble {
    pub fn request_fast_advertising() {}
}
#[cfg(feature = "board-v1")]
mod bmp280;
mod board;
mod button;
mod casic;
mod diag;
mod display;
mod display_brightness;
#[cfg(feature = "findmy")]
mod findmy;
mod gnss;
mod imu;
mod nmea_tap_link;
mod power;
mod protocol;
mod storage;
mod system_info;
mod timezone;
#[cfg(all(not(feature = "sim"), feature = "ble"))]
mod usb_cdc;
#[cfg(feature = "board-v1")]
mod usb_msc;

#[cfg(feature = "board-v1")]
use core::cell::RefCell;
#[cfg(feature = "board-v1")]
use core::sync::atomic::{AtomicBool, Ordering};

use cortex_m::peripheral::SCB;
use defmt::unwrap;
#[cfg(all(feature = "board-v1", feature = "i2c-spi"))]
use embassy_embedded_hal::shared_bus::blocking::i2c::I2cDevice;
use embassy_executor::Spawner;
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::interrupt::{self, InterruptExt, Priority};
#[cfg(feature = "ble")]
use embassy_nrf::rng::Rng;
#[cfg(feature = "board-v1")]
use embassy_nrf::spim;
#[cfg(feature = "board-v1")]
use embassy_nrf::usb::vbus_detect::SoftwareVbusDetect;
use embassy_nrf::{bind_interrupts, peripherals, twim};
#[cfg(feature = "board-v1")]
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
#[cfg(feature = "board-v1")]
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
#[cfg(feature = "board-v1")]
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
#[cfg(feature = "board-v1")]
use embassy_sync::signal::Signal;
#[cfg(feature = "board-v1")]
use embassy_time::Timer;
#[cfg(feature = "ble")]
use nrf_mpsl::{MultiprotocolServiceLayer, raw as mpsl_raw};
#[cfg(feature = "ble")]
use nrf_sdc as sdc;
use static_cell::StaticCell;
#[cfg(feature = "ble")]
use trouble_host::prelude::{Address, HostResources};
use {defmt_rtt as _, panic_probe as _};

use crate::board::{BOARD_CAPS, LfclkMode};
use crate::gnss::GNSS_CAPS;

/// Relocate VTOR to our vector table at 0x0000_1000 (`nosd`, right after MBR) before RAM init
/// so Nordic MBR forwarding (Adafruit UF2 bootloader) does not fault `nrf-mpsl`.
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

#[cfg(all(feature = "board-v1", feature = "ble"))]
bind_interrupts!(struct Irqs {
    EGU0_SWI0 => nrf_mpsl::LowPrioInterruptHandler;
    CLOCK_POWER => nrf_mpsl::ClockInterruptHandler;
    RADIO => nrf_mpsl::HighPrioInterruptHandler;
    TIMER0 => nrf_mpsl::HighPrioInterruptHandler;
    RTC0 => nrf_mpsl::HighPrioInterruptHandler;
    RNG => embassy_nrf::rng::InterruptHandler<peripherals::RNG>;
    UARTE0 => gnss::UartInterruptHandler;
    TWISPI0 => twim::InterruptHandler<peripherals::TWISPI0>;
    SPI2 => embassy_nrf::spim::InterruptHandler<peripherals::SPI2>;
    SAADC => embassy_nrf::saadc::InterruptHandler;
});

/// Simulator build (no BLE): the radio-owned interrupts (MPSL's RTC0/TIMER0/RADIO/
/// EGU0/CLOCK_POWER) are not routed anywhere, because nothing claims them.
#[cfg(all(feature = "board-v1", not(feature = "ble"), not(feature = "sim")))]
bind_interrupts!(struct Irqs {
    RNG => embassy_nrf::rng::InterruptHandler<peripherals::RNG>;
    UARTE0 => gnss::UartInterruptHandler;
    TWISPI0 => twim::InterruptHandler<peripherals::TWISPI0>;
    SPI2 => embassy_nrf::spim::InterruptHandler<peripherals::SPI2>;
    SAADC => embassy_nrf::saadc::InterruptHandler;
});

#[cfg(all(feature = "board-v1", not(feature = "ble"), feature = "sim"))]
bind_interrupts!(struct Irqs {
    RNG => embassy_nrf::rng::InterruptHandler<peripherals::RNG>;
    UARTE0 => gnss::UartInterruptHandler;
    TWISPI0 => twim::InterruptHandler<peripherals::TWISPI0>;
    SPIM3 => embassy_nrf::spim::InterruptHandler<peripherals::SPI3>;
    SAADC => embassy_nrf::saadc::InterruptHandler;
});

#[cfg(all(feature = "board-v2", feature = "ble"))]
bind_interrupts!(struct Irqs {
    EGU0_SWI0 => nrf_mpsl::LowPrioInterruptHandler;
    CLOCK_POWER => nrf_mpsl::ClockInterruptHandler;
    RADIO => nrf_mpsl::HighPrioInterruptHandler;
    TIMER0 => nrf_mpsl::HighPrioInterruptHandler;
    RTC0 => nrf_mpsl::HighPrioInterruptHandler;
    RNG => embassy_nrf::rng::InterruptHandler<peripherals::RNG>;
    UARTE0 => gnss::UartInterruptHandler;
    TWISPI0 => twim::InterruptHandler<peripherals::TWISPI0>;
    TWISPI1 => twim::InterruptHandler<peripherals::TWISPI1>;
    SPI2 => embassy_nrf::spim::InterruptHandler<peripherals::SPI2>;
    SAADC => embassy_nrf::saadc::InterruptHandler;
});

#[cfg(all(feature = "board-v2", not(feature = "ble")))]
bind_interrupts!(struct Irqs {
    RNG => embassy_nrf::rng::InterruptHandler<peripherals::RNG>;
    UARTE0 => gnss::UartInterruptHandler;
    TWISPI0 => twim::InterruptHandler<peripherals::TWISPI0>;
    TWISPI1 => twim::InterruptHandler<peripherals::TWISPI1>;
    SPI2 => embassy_nrf::spim::InterruptHandler<peripherals::SPI2>;
    SAADC => embassy_nrf::saadc::InterruptHandler;
});

#[cfg(feature = "ble")]
// `multirole` enables `central_count = 1` by default, so `.central_count(0)` drops the unused central link.
// 1 peripheral link with `buffer_cfg(251, 251, 8, 8)` + ext-adv sets + LE Privacy resolving list.
const SDC_MEM_SIZE: usize = 7168;

#[cfg(feature = "board-v1")]
const SD_SPI_INIT_FREQ: spim::Frequency = spim::Frequency::K250;
#[cfg(feature = "board-v1")]
const SD_SPI_RUN_FREQ: spim::Frequency = spim::Frequency::M8;
#[cfg(feature = "board-v1")]
const USB_BOOT_FLAG: u8 = 0x01;

#[cfg(feature = "board-v1")]
static I2C_TX_BUF: StaticCell<[u8; 32]> = StaticCell::new();
#[cfg(feature = "board-v1")]
static I2C_BUS: StaticCell<BlockingMutex<NoopRawMutex, RefCell<twim::Twim<'static>>>> =
    StaticCell::new();

#[cfg(feature = "ble")]
static MPSL_SESSION_MEM: StaticCell<nrf_mpsl::SessionMem<1>> = StaticCell::new();
#[cfg(feature = "ble")]
static MPSL: StaticCell<MultiprotocolServiceLayer<'static>> = StaticCell::new();
#[cfg(feature = "ble")]
static RNG_CELL: StaticCell<Rng<'static, embassy_nrf::mode::Async>> = StaticCell::new();
#[cfg(feature = "ble")]
static SDC_MEM: StaticCell<sdc::Mem<SDC_MEM_SIZE>> = StaticCell::new();
#[cfg(feature = "ble")]
static BLE_RESOURCES: StaticCell<ble::BleResources> = StaticCell::new();
#[cfg(feature = "ble")]
static BLE_STACK: StaticCell<ble::BleStack> = StaticCell::new();
#[cfg(feature = "ble")]
static BLE_SERVER: StaticCell<ble::Server<'static>> = StaticCell::new();

#[cfg(feature = "board-v1")]
static USB_MODE_SIGNAL: Signal<CriticalSectionRawMutex, ()> = Signal::new();
#[cfg(feature = "board-v1")]
static USB_MODE_REQUESTED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "board-v1")]
static USB_CONNECTED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "board-v1")]
pub(crate) fn request_usb_mode_transition() {
    if !USB_MODE_REQUESTED.swap(true, Ordering::AcqRel) {
        defmt::info!("USB mode requested");
        USB_MODE_SIGNAL.signal(());
    }
}

#[cfg(feature = "board-v1")]
pub(crate) fn usb_connected() -> bool {
    USB_CONNECTED.load(Ordering::Acquire)
}

#[cfg(feature = "board-v1")]
fn set_usb_boot_flag() {
    nrf_pac::POWER.gpregret().modify(|w| {
        let cur = w.gpregret();
        w.set_gpregret(cur | USB_BOOT_FLAG);
    });
}

#[cfg(feature = "board-v1")]
fn take_usb_boot_flag() -> bool {
    let current = nrf_pac::POWER.gpregret().read().gpregret();
    if (current & USB_BOOT_FLAG) == 0 {
        return false;
    }
    nrf_pac::POWER.gpregret().modify(|w| {
        let cur = w.gpregret();
        w.set_gpregret(cur & !USB_BOOT_FLAG);
    });
    true
}

#[cfg(feature = "board-v1")]
fn read_usb_power_status() -> (bool, bool) {
    let status = nrf_pac::POWER.usbregstatus().read();
    (status.vbusdetect(), status.outputrdy())
}

#[cfg(not(feature = "sim"))]
#[cortex_m_rt::exception]
unsafe fn HardFault(ef: &cortex_m_rt::ExceptionFrame) -> ! {
    diag::mark_fault_and_reset(ef.pc(), ef.lr());
}

#[cfg(not(feature = "sim"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
/// Watchdog interrupt entry.
///
/// # Safety
/// Installed by the Cortex-M vector table as an exception handler: it must keep
/// the naked-function shape and the `extern "C"` ABI, and is never called
/// directly from Rust.
pub unsafe extern "C" fn WDT() {
    core::arch::naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "b {handler}",
        handler = sym diag::on_wdt_timeout,
    );
}

#[cfg(not(feature = "sim"))]
#[embassy_executor::task]
async fn wdt_task(mut handle: embassy_nrf::wdt::WatchdogHandle) -> ! {
    loop {
        handle.pet();
        embassy_time::Timer::after_secs(5).await;
    }
}

/// Clear stale POWER/CLOCK interrupts and events left enabled by the Adafruit UF2
/// Bootloader (notably USBDETECTED/USBREMOVED/USBPWRRDY). `MPSL_IRQ_CLOCK_Handler`
/// only handles CLOCK bits (0x0B) and never clears POWER events, so any leftover
/// POWER.INTENSET bit triggers an infinite CLOCK_POWER (IRQ 0, P4) interrupt storm.
/// Do NOT clear CLOCK.EVENTS_HFCLKSTARTED or EVENTS_LFCLKSTARTED here, since
/// `embassy_nrf::init` already started LFCLK and MPSL inspects those flags.
fn clear_bootloader_power_clock_irqs() {
    #[cfg(not(feature = "sim"))]
    {
        let pwr = nrf_pac::POWER;
        pwr.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
        pwr.events_pofwarn().write_value(0);
        pwr.events_sleepenter().write_value(0);
        pwr.events_sleepexit().write_value(0);
        pwr.events_usbdetected().write_value(0);
        pwr.events_usbremoved().write_value(0);
        pwr.events_usbpwrrdy().write_value(0);
        let clk = nrf_pac::CLOCK;
        clk.events_ctto().write_value(0);
        clk.events_ctstarted().write_value(0);
        clk.events_ctstopped().write_value(0);
        interrupt::CLOCK_POWER.unpend();
    }
}

/// Explicitly disable USBD peripheral, pull-up, and pending interrupts after UF2
/// bootloader handoff when running in normal (non-USB-MSC) mode.
fn disable_usbd_after_bootloader() {
    nrf_pac::USBD.usbpullup().write(|w| w.set_connect(false));
    nrf_pac::USBD.enable().write(|w| w.set_enable(false));
    #[cfg(not(feature = "sim"))]
    {
        nrf_pac::USBD.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
        interrupt::USBD.unpend();
    }
}

/// Configure and start the 30s hardware watchdog (with Priority-0 timeout IRQ
/// capturing PC/LR 61 us before reset), and spawn `wdt_task` to pet every 5s.
fn start_watchdog(spawner: &Spawner, wdt: embassy_nrf::Peri<'static, peripherals::WDT>) {
    #[cfg(not(feature = "sim"))]
    {
        let mut wdt_cfg = embassy_nrf::wdt::Config::default();
        wdt_cfg.timeout_ticks = 32_768 * 30;
        wdt_cfg.action_during_sleep = embassy_nrf::wdt::SleepConfig::Run;
        wdt_cfg.action_during_debug_halt = embassy_nrf::wdt::HaltConfig::Pause;
        let (mut wdt_drv, [wdt_handle]) =
            unwrap!(embassy_nrf::wdt::Watchdog::try_new::<_, 1>(wdt, wdt_cfg));
        wdt_drv.enable_interrupt();
        nrf_pac::WDT.events_timeout().write_value(0);
        interrupt::WDT.set_priority(Priority::P0);
        unsafe {
            interrupt::WDT.enable();
        }
        spawner.spawn(unwrap!(wdt_task(wdt_handle)));
    }
    #[cfg(feature = "sim")]
    let _ = (spawner, wdt);
}

#[cfg(feature = "ble")]
#[embassy_executor::task]
async fn mpsl_task(mpsl: &'static MultiprotocolServiceLayer<'static>) -> ! {
    mpsl.run().await
}

#[cfg(all(feature = "board-v1", feature = "ble"))]
#[embassy_executor::task]
async fn usb_power_monitor_task(
    mpsl: &'static MultiprotocolServiceLayer<'static>,
    vbus: &'static SoftwareVbusDetect,
    usb_only: bool,
) -> ! {
    let (mut prev_detected, mut prev_ready) = read_usb_power_status();
    USB_CONNECTED.store(prev_detected, Ordering::Release);
    vbus.detected(prev_detected);
    if prev_detected && prev_ready {
        vbus.ready();
    }

    // In normal mode (`!usb_only`), `usb_cdc_task` owns the single MPSL `Hfclk` guard
    // while VBUS is present. Only hold `hfclk` here in `usb_only` (USB MSC) mode.
    let mut hfclk: Option<nrf_mpsl::Hfclk> = if usb_only && prev_detected {
        mpsl.request_hfclk().await.ok()
    } else {
        None
    };

    let poll_ms = if usb_only { 50 } else { 1000 };
    loop {
        Timer::after_millis(poll_ms).await;
        let (detected, ready) = {
            let _diag = diag::DiagScope::enter(diag::USB_MON);
            read_usb_power_status()
        };
        if detected != prev_detected {
            USB_CONNECTED.store(detected, Ordering::Release);
            vbus.detected(detected);
            if detected {
                if usb_only && hfclk.is_none() {
                    hfclk = mpsl.request_hfclk().await.ok();
                }
            } else {
                drop(hfclk.take());
                if usb_only {
                    SCB::sys_reset();
                }
            }
            prev_detected = detected;
        }
        if detected && ready && !prev_ready {
            vbus.ready();
        }
        prev_ready = ready;
    }
}

/// Simulator build (no MPSL): VBUS still drives the USB-MSC state machine, but
/// there is no HFCLK request to make because there is no radio.
#[cfg(all(feature = "board-v1", not(feature = "ble")))]
#[embassy_executor::task]
async fn usb_power_monitor_task(vbus: &'static SoftwareVbusDetect, usb_only: bool) -> ! {
    let (mut prev_detected, mut prev_ready) = read_usb_power_status();
    USB_CONNECTED.store(prev_detected, Ordering::Release);
    vbus.detected(prev_detected);
    if prev_detected && prev_ready {
        vbus.ready();
    }

    let poll_ms = if usb_only { 50 } else { 1000 };
    loop {
        Timer::after_millis(poll_ms).await;
        let (detected, ready) = {
            let _diag = diag::DiagScope::enter(diag::USB_MON);
            read_usb_power_status()
        };
        if detected != prev_detected {
            USB_CONNECTED.store(detected, Ordering::Release);
            vbus.detected(detected);
            if !detected && usb_only {
                SCB::sys_reset();
            }
            prev_detected = detected;
        }
        if detected && ready && !prev_ready {
            vbus.ready();
        }
        prev_ready = ready;
    }
}

#[cfg(feature = "board-v1")]
#[embassy_executor::task]
async fn usb_mode_task() {
    loop {
        USB_MODE_SIGNAL.wait().await;
        if !usb_connected() {
            USB_MODE_REQUESTED.store(false, Ordering::Release);
            continue;
        }

        display::send_command(display::DisplayCommand::UsbMode);
        #[cfg(feature = "i2c-spi")]
        let prep_ok = storage::enter_usb_mode().await;
        #[cfg(not(feature = "i2c-spi"))]
        let prep_ok = true;

        if prep_ok {
            set_usb_boot_flag();
            Timer::after_millis(100).await;
            SCB::sys_reset();
        } else {
            USB_MODE_REQUESTED.store(false, Ordering::Release);
        }
    }
}

#[cfg(feature = "ble")]
#[inline]
fn build_mpsl_lfclk_cfg() -> mpsl_raw::mpsl_clock_lfclk_cfg_t {
    match BOARD_CAPS.lfclk {
        LfclkMode::InternalRc => mpsl_raw::mpsl_clock_lfclk_cfg_t {
            source: mpsl_raw::MPSL_CLOCK_LF_SRC_RC as u8,
            rc_ctiv: 16,
            rc_temp_ctiv: 2,
            accuracy_ppm: 500,
            skip_wait_lfclk_started: false,
        },
        LfclkMode::ExternalXtal => mpsl_raw::mpsl_clock_lfclk_cfg_t {
            source: mpsl_raw::MPSL_CLOCK_LF_SRC_XTAL as u8,
            rc_ctiv: 0,
            rc_temp_ctiv: 0,
            // Generic ProMicro 32.768 kHz crystal across temp swings (~40-50 ppm per design-v2.1 §5.16)
            accuracy_ppm: 50,
            skip_wait_lfclk_started: false,
        },
    }
}

#[cfg(feature = "ble")]
async fn init_ble_and_findmy(
    spawner: &Spawner,
    mpsl: &'static MultiprotocolServiceLayer<'static>,
    rng_peripheral: embassy_nrf::Peri<'static, peripherals::RNG>,
    sdc_p: sdc::Peripherals<'static>,
) {
    let rng = RNG_CELL.init(Rng::new(rng_peripheral, Irqs));

    let builder = unwrap!(sdc::Builder::new())
        .support_adv()
        .support_ext_adv()
        .support_peripheral()
        .support_dle_peripheral()
        .support_le_2m_phy()
        .support_phy_update_peripheral()
        .support_le_privacy();
    let builder = unwrap!(builder.central_count(0));
    let builder = unwrap!(builder.peripheral_count(1));
    let builder = unwrap!(builder.adv_count(2));
    let builder = unwrap!(builder.adv_buffer_cfg(64));
    let builder = unwrap!(builder.buffer_cfg(251, 251, 8, 8));
    let req_mem = unwrap!(builder.required_memory());
    defmt::info!("SDC required_memory={} bytes", req_mem);
    let sdc = unwrap!(builder.build(sdc_p, rng, mpsl, SDC_MEM.init(sdc::Mem::new())));

    let device_mac = ble::read_ficr_static_random_addr();
    defmt::info!(
        "BLE NUS MAC (BE): {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        device_mac[5],
        device_mac[4],
        device_mac[3],
        device_mac[2],
        device_mac[1],
        device_mac[0]
    );

    let resources = BLE_RESOURCES.init(HostResources::new());
    let stack = BLE_STACK.init(
        trouble_host::new(sdc, resources)
            .set_random_address(Address::random(device_mac))
            .set_io_capabilities(trouble_host::IoCapabilities::DisplayYesNo)
            .build(),
    );
    let server = BLE_SERVER.init(ble::init_server());
    spawner.spawn(unwrap!(ble::ble_runner_task(stack.runner())));
    spawner.spawn(unwrap!(ble::ble_task(stack, server)));

    #[cfg(feature = "findmy")]
    {
        if let Some(keys) = storage::read_findmy_keys().await {
            let mut pk = [0u8; 28];
            let mut sk = [0u8; 32];
            pk.copy_from_slice(&keys[..28]);
            sk.copy_from_slice(&keys[28..60]);
            let epoch = u64::from_le_bytes({
                let mut b = [0u8; 8];
                b.copy_from_slice(&keys[60..68]);
                b
            });
            findmy::init(&pk, &sk, epoch);
            findmy::load_sk_cache().await;
            findmy::set_enabled(true);
            defmt::info!("FindMy: loaded keys, epoch={}", epoch);
        } else {
            defmt::info!("FindMy: no keys in storage, waiting for provisioning via BLE");
        }
        spawner.spawn(unwrap!(findmy::findmy_task()));
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut config = embassy_nrf::config::Config::default();
    config.lfclk_source = match BOARD_CAPS.lfclk {
        LfclkMode::InternalRc => embassy_nrf::config::LfclkSource::InternalRC,
        LfclkMode::ExternalXtal => embassy_nrf::config::LfclkSource::ExternalXtal,
    };
    // App interrupts use P2/P3 (lower priority than MPSL P0 high-prio; above P4 low-prio SWI).
    config.gpiote_interrupt_priority = Priority::P2;
    config.time_interrupt_priority = Priority::P2;

    let p = embassy_nrf::init(config);
    diag::init_at_boot();
    let (prev_diag, prev_reas) = diag::last_boot_diag();
    let (crash_pc, crash_lr, trace) = diag::last_boot_crash_info();
    defmt::info!(
        "Diag boot: prev=0x{:02x} resetreas=0x{:02x} pc=0x{:08x} lr=0x{:08x} trace=[{:02x},{:02x},{:02x},{:02x}]",
        prev_diag,
        prev_reas,
        crash_pc,
        crash_lr,
        trace[0],
        trace[1],
        trace[2],
        trace[3],
    );

    clear_bootloader_power_clock_irqs();

    interrupt::RNG.set_priority(Priority::P3);
    interrupt::UARTE0.set_priority(Priority::P3);
    interrupt::TWISPI0.set_priority(Priority::P3);
    interrupt::SAADC.set_priority(Priority::P3);
    #[cfg(all(feature = "board-v1", not(feature = "sim")))]
    interrupt::SPI2.set_priority(Priority::P3);
    #[cfg(all(feature = "board-v1", feature = "sim"))]
    interrupt::SPIM3.set_priority(Priority::P3);
    #[cfg(feature = "board-v2")]
    {
        interrupt::TWISPI1.set_priority(Priority::P3);
        interrupt::SPI2.set_priority(Priority::P3);
    }

    // ProMicro High-Voltage mode: REG0 has 3.3uH (NL1, DCCH↔VDD) and REG1 has 15nH + 10uH
    // (NL3/NL4, DCC↔DEC4) — both DC/DC networks are populated on the module.
    nrf_pac::POWER
        .dcdcen0()
        .write(|w| w.set_dcdcen(BOARD_CAPS.reg0_dcdc));
    nrf_pac::POWER
        .dcdcen()
        .write(|w| w.set_dcdcen(BOARD_CAPS.reg1_dcdc));

    let vtor = unsafe { (*SCB::PTR).vtor.read() };
    defmt::info!(
        "Traceveil boot VTOR=0x{:08x} Board={:?} GNSS={:?} REG0_DCDC={} REG1_DCDC={} LFCLK={:?}",
        vtor,
        defmt::Debug2Format(&BOARD_CAPS.revision),
        defmt::Debug2Format(&GNSS_CAPS.chip),
        BOARD_CAPS.reg0_dcdc,
        BOARD_CAPS.reg1_dcdc,
        defmt::Debug2Format(&BOARD_CAPS.lfclk),
    );

    #[cfg(feature = "board-v1")]
    run_v1(spawner, p).await;

    #[cfg(feature = "board-v2")]
    run_v2(spawner, p).await;
}

#[cfg(feature = "board-v1")]
async fn run_v1(spawner: Spawner, p: embassy_nrf::Peripherals) {
    let board = board::Board::new(p);
    #[cfg(feature = "ble")]
    let lfclk_cfg = build_mpsl_lfclk_cfg();
    #[cfg(feature = "ble")]
    let mpsl = MPSL.init(unwrap!(MultiprotocolServiceLayer::with_timeslots(
        board.mpsl,
        Irqs,
        lfclk_cfg,
        MPSL_SESSION_MEM.init(nrf_mpsl::SessionMem::new()),
    )));
    #[cfg(feature = "ble")]
    spawner.spawn(unwrap!(mpsl_task(mpsl)));

    let vbus = usb_msc::init_vbus();
    let (usb_present, _) = read_usb_power_status();
    USB_CONNECTED.store(usb_present, Ordering::Release);
    let usb_only = take_usb_boot_flag();
    #[cfg(feature = "ble")]
    spawner.spawn(unwrap!(usb_power_monitor_task(mpsl, vbus, usb_only)));
    #[cfg(not(feature = "ble"))]
    spawner.spawn(unwrap!(usb_power_monitor_task(vbus, usb_only)));
    spawner.spawn(unwrap!(usb_mode_task()));

    let _led = Output::new(board.led, Level::Low, OutputDrive::Standard);
    power::init(board.v3v3_en);

    start_watchdog(&spawner, board.wdt);

    if usb_only {
        #[cfg(feature = "ble")]
        let _ = (board.sdc, board.rng, board.nvmc);
        #[cfg(feature = "i2c-spi")]
        {
            let mut sd_spi_config = spim::Config::default();
            sd_spi_config.frequency = SD_SPI_INIT_FREQ;
            sd_spi_config.orc = 0xFF;
            let sd_spi = spim::Spim::new(
                board.sd_spi,
                Irqs,
                board.spi_sck,
                board.spi_miso,
                board.spi_mosi,
                sd_spi_config.clone(),
            );
            let sd_cs = Output::new(board.spi_cs, Level::High, OutputDrive::Standard);
            let _ = storage::init_sd_logger(sd_spi, sd_cs, sd_spi_config, SD_SPI_RUN_FREQ);
            spawner.spawn(unwrap!(usb_msc::usb_msc_task(board.usbd, vbus)));
        }
        #[cfg(not(feature = "i2c-spi"))]
        {
            let _ = board.usbd;
            let _ = (
                board.sd_spi,
                board.spi_sck,
                board.spi_miso,
                board.spi_mosi,
                board.spi_cs,
            );
        }

        let _ = (
            board.gps_en,
            board.uarte0,
            board.timer1,
            board.ppi_ch8,
            board.ppi_ch9,
            board.ppi_group1,
            board.gps_uart_rx,
            board.gps_uart_tx,
            board.saadc,
            board.battery_adc,
            board.twispi0,
            board.i2c_sda,
            board.i2c_scl,
            board.serial2_rx,
            board.serial2_tx,
        );
        let button = Input::new(board.button, Pull::Up);
        spawner.spawn(unwrap!(button::usb_only_button_task(button)));
    } else {
        disable_usbd_after_bootloader();
        #[cfg(all(not(feature = "sim"), feature = "ble"))]
        spawner.spawn(unwrap!(usb_cdc::usb_cdc_task(board.usbd, mpsl)));
        #[cfg(any(feature = "sim", not(feature = "ble")))]
        let _ = board.usbd;
        #[cfg(feature = "ble")]
        storage::init_internal_kv(nrf_mpsl::Flash::take(mpsl, board.nvmc));
        #[cfg(feature = "i2c-spi")]
        {
            let mut sd_spi_config = spim::Config::default();
            sd_spi_config.frequency = SD_SPI_INIT_FREQ;
            sd_spi_config.orc = 0xFF;
            let sd_spi = spim::Spim::new(
                board.sd_spi,
                Irqs,
                board.spi_sck,
                board.spi_miso,
                board.spi_mosi,
                sd_spi_config.clone(),
            );
            let sd_cs = Output::new(board.spi_cs, Level::High, OutputDrive::Standard);
            let sd_ok = {
                let _diag = diag::DiagScope::enter(diag::BOOT_SD);
                storage::init_sd_logger(sd_spi, sd_cs, sd_spi_config, SD_SPI_RUN_FREQ)
            };
            if !sd_ok {
                defmt::warn!("SD logger init failed");
            }
        }
        #[cfg(not(feature = "i2c-spi"))]
        drop((
            board.sd_spi,
            board.spi_sck,
            board.spi_miso,
            board.spi_mosi,
            board.spi_cs,
        ));

        #[cfg(feature = "ble")]
        {
            let _diag = diag::AsyncDiagScope::enter(diag::BOOT_BLE);
            init_ble_and_findmy(&spawner, mpsl, board.rng, board.sdc).await;
        }
        // No BLE stack in this build: the RNG peripheral and the SDC/MPSL resource
        // bundles do not exist, so there is nothing to hand over.
        #[cfg(not(feature = "ble"))]
        let _ = &spawner;

        let gps_hw = gnss::GnssHw {
            uarte: board.uarte0,
            rx: board.gps_uart_rx,
            tx: board.gps_uart_tx,
            en: board.gps_en,
            timer1: board.timer1,
            ppi_ch8: board.ppi_ch8,
            ppi_ch9: board.ppi_ch9,
            ppi_group1: board.ppi_group1,
        };
        // Simulator-only stand-in for the host's `CMD_NMEA_STREAM` request: the
        // emulator has no BLE link, so the harness arms the tap at boot instead.
        #[cfg(feature = "sim-nmea-tap")]
        gnss::set_nmea_tap(
            gnss::nmea_tap::TAP_MASK_DEFAULT,
            gnss::nmea_tap::TAP_DEFAULT_SECONDS,
        )
        .await;
        spawner.spawn(unwrap!(gnss::gnss_task(gps_hw)));
        spawner.spawn(unwrap!(battery::battery_task(
            board.saadc,
            board.battery_adc
        )));

        let button = Input::new(board.button, Pull::Up);
        spawner.spawn(unwrap!(button::button_task(button)));

        #[cfg(feature = "i2c-spi")]
        {
            let i2c = {
                let mut cfg = twim::Config::default();
                cfg.sda_pullup = true;
                cfg.scl_pullup = true;
                let tx_buf = I2C_TX_BUF.init([0; 32]);
                twim::Twim::new(
                    board.twispi0,
                    Irqs,
                    board.i2c_sda,
                    board.i2c_scl,
                    cfg,
                    tx_buf,
                )
            };
            let i2c_bus = I2C_BUS.init(BlockingMutex::new(RefCell::new(i2c)));
            spawner.spawn(unwrap!(imu::imu_task(I2cDevice::new(i2c_bus))));
            spawner.spawn(unwrap!(bmp280::bmp280_task(I2cDevice::new(i2c_bus))));
            spawner.spawn(unwrap!(display::display_task(I2cDevice::new(i2c_bus))));
            spawner.spawn(unwrap!(storage::compaction_task()));
        }
        #[cfg(not(feature = "i2c-spi"))]
        let _ = (board.twispi0, board.i2c_sda, board.i2c_scl);

        let _ = (board.serial2_rx, board.serial2_tx);
    }

    core::future::pending::<()>().await
}

/// Clean up unused GPIOs and bootloader-touched peripherals on `board-v2` before
/// configuring active board pins and starting MPSL / Embassy tasks.
/// Carefully avoids touching `RTC0` (MPSL), `RTC1` (Embassy time driver), `LFCLK`, or `POWER.DCDC`.
#[cfg(feature = "board-v2")]
fn cleanup_v2_bootloader_state() {
    #[cfg(not(feature = "sim"))]
    {
        use nrf_pac::gpio::vals::{Dir, Drive, Input as PacInput, Pull as PacPull, Sense};

        // Disable bootloader-touched & unused peripherals (QSPI, PWM0..3, PDM, SPIM3, UARTE1,
        // and not-yet-started board peripherals) before tasks claim them.
        for addr in [
            0x4000_2500usize, // UARTE0
            0x4002_8500,      // UARTE1
            0x4000_3500,      // TWIM0/SPIM0
            0x4000_4500,      // TWIM1/SPIM1
            0x4000_7500,      // SAADC
            0x4001_C500,      // PWM0 (bootloader RGB/LED)
            0x4002_1500,      // PWM1
            0x4002_2500,      // PWM2
            0x4002_D500,      // PWM3
            0x4001_D500,      // PDM
            0x4002_9500,      // QSPI (bootloader external flash)
            0x4002_3500,      // SPIM2
            0x4002_F500,      // SPIM3
        ] {
            unsafe {
                core::ptr::write_volatile(addr as *mut u32, 0);
            }
        }
        // Stop/shutdown TIMER0..4 before MPSL and GNSS start (never touch RTC0/RTC1).
        for base in [
            0x4000_8000usize,
            0x4000_9000,
            0x4000_A000,
            0x4001_A000,
            0x4001_B000,
        ] {
            unsafe {
                core::ptr::write_volatile((base + 0x004) as *mut u32, 1); // TASKS_STOP
                core::ptr::write_volatile((base + 0x00C) as *mut u32, 1); // TASKS_SHUTDOWN
            }
        }
        // Disconnect all GPIOs to analog Hi-Z before `configure_safe_boot_pins()` sets active
        // v2 pins, preventing floating/driven leakage on unused pins left over from UF2 bootloader.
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
        // Clear Errata 89 EasyDMA latches on UARTE0 & TWIM0 (TWIM1/SPIM2 cleared by safe boot pins).
        board::power_cycle_easydma_reg(0x4000_2FFC);
        board::power_cycle_twim0();
    }
}

#[cfg(feature = "board-v2")]
async fn run_v2(spawner: Spawner, p: embassy_nrf::Peripherals) {
    disable_usbd_after_bootloader();
    cleanup_v2_bootloader_state();

    let mut board = board::Board::new(p);
    board::configure_safe_boot_pins(&mut board);
    let audit_pins = board::V2AuditPins::from_board(&board);

    let _led = Output::new(board.led, Level::Low, OutputDrive::Standard);
    power::init(board.v3v3_sw_en, audit_pins);

    start_watchdog(&spawner, board.wdt);

    // Sample V_BAT before LittleFS mount so <2.75V write-lock protects W25Q128 at boot
    battery::sample_boot_battery(&mut board.saadc, &mut board.bat_adc).await;

    // Initialize W25Q128 LittleFS before FindMy keys & BLE stack
    storage::init_nor_flash(board.flash);
    board::audit_v2_sleep_pins(&audit_pins);

    #[cfg(feature = "ble")]
    let lfclk_cfg = build_mpsl_lfclk_cfg();
    #[cfg(feature = "ble")]
    let mpsl = MPSL.init(unwrap!(MultiprotocolServiceLayer::with_timeslots(
        board.mpsl,
        Irqs,
        lfclk_cfg,
        MPSL_SESSION_MEM.init(nrf_mpsl::SessionMem::new()),
    )));
    #[cfg(feature = "ble")]
    spawner.spawn(unwrap!(mpsl_task(mpsl)));

    #[cfg(feature = "ble")]
    storage::init_internal_kv(nrf_mpsl::Flash::take(mpsl, board.nvmc));

    #[cfg(feature = "ble")]
    init_ble_and_findmy(&spawner, mpsl, board.rng, board.sdc).await;

    #[cfg(all(not(feature = "sim"), feature = "ble"))]
    spawner.spawn(unwrap!(usb_cdc::usb_cdc_task(board.usbd, mpsl)));
    #[cfg(any(feature = "sim", not(feature = "ble")))]
    let _ = board.usbd;

    let button = Input::new(board.button, Pull::Up);
    spawner.spawn(unwrap!(button::button_task(button)));
    spawner.spawn(unwrap!(battery::battery_task(board.saadc, board.bat_adc)));
    spawner.spawn(unwrap!(imu::imu_task(board.imu)));
    spawner.spawn(unwrap!(display::display_task(board.oled)));
    #[cfg(feature = "sim-nmea-tap")]
    gnss::set_nmea_tap(
        gnss::nmea_tap::TAP_MASK_DEFAULT,
        gnss::nmea_tap::TAP_DEFAULT_SECONDS,
    )
    .await;
    spawner.spawn(unwrap!(gnss::gnss_task(board.gps)));
    spawner.spawn(unwrap!(storage::compaction_task()));

    let _ = (board.unused_p0_29, board.unused_p0_09);

    core::future::pending::<()>().await
}

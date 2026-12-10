//! EasyDMA `BufferedUarte` wrapper with bounded, hang-free `Drop` cleanup.
//!
//! `embassy_nrf::buffered_uarte::BufferedUarte` uses `UARTE0` EasyDMA + `TIMER1` + `PPI` for
//! glitch-free burst TX/RX (needed so multi-byte CASIC binary AGNSS frames go out without
//! inter-byte gaps). However, `embassy-nrf 0.11.0`'s `BufferedUarteRx::drop` and
//! `BufferedUarteTx::drop` spin forever in `while r.events_rxto().read() == 0 {}` /
//! `events_txstopped` if EasyDMA had already halted before sleep.
//!
//! This wrapper delegates all normal I/O to `BufferedUarte` backed by `'static` `.bss` buffers
//! and replaces `Drop` with a bounded DMA stop, PPI/TIMER1 shutdown, Nordic `0x4000_2FFC`
//! power-cycle workaround, Hi-Z pin parking, and `core::mem::forget(uart)`.

#![cfg(not(feature = "sim"))]

use core::cell::UnsafeCell;
use core::ptr::{read_volatile, write_volatile};

use embassy_futures::select::{select, Either};
use embassy_nrf::buffered_uarte::{self, BufferedUarte};
use embassy_nrf::gpio::{Pin as GpioPin, Port};
use embassy_nrf::interrupt::typelevel::Binding;
use embassy_nrf::interrupt::{self, InterruptExt};
use embassy_nrf::ppi::{ConfigurableChannel, Group};
use embassy_nrf::timer::Instance as TimerInstance;
use embassy_nrf::{peripherals, uarte, Peri};
use embassy_time::Timer;
use nrf_pac::gpio::vals::{Dir, Drive, Input as GpioInput, Pull as GpioPull, Sense};
use nrf_pac::shared::vals::Connect;
use nrf_pac::uarte::vals::Enable;

const RX_DMA_BUF_LEN: usize = 2048;
const TX_DMA_BUF_LEN: usize = 640;
const UARTE0_POWER_REG: usize = 0x4000_2FFC;
const DMA_STOP_BOUNDED_NOPS: u32 = 100_000;
const TX_OP_TIMEOUT_MS: u64 = 200;

struct DmaBuf<const N: usize>(UnsafeCell<[u8; N]>);
unsafe impl<const N: usize> Sync for DmaBuf<N> {}

static RX_DMA_BUF: DmaBuf<RX_DMA_BUF_LEN> = DmaBuf(UnsafeCell::new([0u8; RX_DMA_BUF_LEN]));
static TX_DMA_BUF: DmaBuf<TX_DMA_BUF_LEN> = DmaBuf(UnsafeCell::new([0u8; TX_DMA_BUF_LEN]));

pub type InterruptHandler = buffered_uarte::InterruptHandler<peripherals::UARTE0>;

#[inline]
fn gpio_regs(port_is_1: bool) -> nrf_pac::gpio::Gpio {
    if port_is_1 {
        nrf_pac::P1
    } else {
        nrf_pac::P0
    }
}

#[inline]
fn park_pin_hi_z(port_is_1: bool, pin: u8) {
    gpio_regs(port_is_1).pin_cnf(pin as usize).write(|w| {
        w.set_dir(Dir::Input);
        w.set_input(GpioInput::Disconnect);
        w.set_pull(GpioPull::Disabled);
        w.set_drive(Drive::S0s1);
        w.set_sense(Sense::Disabled);
    });
}

#[inline]
fn baud_to_nrf(baud: u32) -> uarte::Baudrate {
    match baud {
        115200 => uarte::Baudrate::Baud115200,
        230400 => uarte::Baudrate::Baud230400,
        460800 => uarte::Baudrate::Baud460800,
        921600 => uarte::Baudrate::Baud921600,
        _ => uarte::Baudrate::Baud9600,
    }
}

pub struct GnssUart<'d> {
    inner: Option<BufferedUarte<'d>>,
    rx_port1: bool,
    rx_pin: u8,
    tx_port1: bool,
    tx_pin: u8,
}

impl<'d> GnssUart<'d> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        uarte: Peri<'d, peripherals::UARTE0>,
        timer1: Peri<'d, impl TimerInstance>,
        ppi_ch8: Peri<'d, impl ConfigurableChannel>,
        ppi_ch9: Peri<'d, impl ConfigurableChannel>,
        ppi_group1: Peri<'d, impl Group>,
        rx: Peri<'d, impl GpioPin>,
        tx: Peri<'d, impl GpioPin>,
        irq: impl Binding<embassy_nrf::interrupt::typelevel::UARTE0, InterruptHandler> + 'd,
        baud: u32,
    ) -> Self {
        let _diag = crate::diag::DiagScope::enter(crate::diag::GNSS_NEW);
        let rx_port1 = matches!(rx.port(), Port::Port1);
        let rx_pin = rx.pin();
        let tx_port1 = matches!(tx.port(), Port::Port1);
        let tx_pin = tx.pin();

        let mut cfg = uarte::Config::default();
        cfg.baudrate = baud_to_nrf(baud);

        // Safety: `GnssUart` uniquely owns `UARTE0`, and `Drop` stops EasyDMA and disables
        // `UARTE0` interrupts before another `GnssUart` can be constructed.
        let rx_buf: &'static mut [u8] = unsafe { &mut *RX_DMA_BUF.0.get() };
        let tx_buf: &'static mut [u8] = unsafe { &mut *TX_DMA_BUF.0.get() };

        let inner = BufferedUarte::new(
            uarte,
            timer1,
            ppi_ch8,
            ppi_ch9,
            ppi_group1,
            rx,
            tx,
            irq,
            cfg,
            rx_buf,
            tx_buf,
        );

        Self {
            inner: Some(inner),
            rx_port1,
            rx_pin,
            tx_port1,
            tx_pin,
        }
    }

    pub fn set_baudrate(&mut self, baud: u32) {
        if let Some(uart) = self.inner.as_mut() {
            uart.set_baudrate(baud_to_nrf(baud));
        }
    }

    /// Cancellation-safe read from the EasyDMA RX ring buffer.
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        let Some(uart) = self.inner.as_mut() else {
            return Err(());
        };
        uart.read(buf).await.map_err(|_| ())
    }

    /// Write and flush an entire frame with bounded waits.
    pub async fn write_all(&mut self, mut buf: &[u8]) {
        let Some(uart) = self.inner.as_mut() else {
            return;
        };
        while !buf.is_empty() {
            match select(uart.write(buf), Timer::after_millis(TX_OP_TIMEOUT_MS)).await {
                Either::First(Ok(0)) | Either::First(Err(_)) | Either::Second(()) => break,
                Either::First(Ok(n)) => buf = &buf[n..],
            }
        }
        let _ = select(uart.flush(), Timer::after_millis(TX_OP_TIMEOUT_MS)).await;
    }
}

impl Drop for GnssUart<'_> {
    fn drop(&mut self) {
        let _diag = crate::diag::DiagScope::enter(crate::diag::GNSS_DROP);
        let Some(uart) = self.inner.take() else {
            return;
        };

        interrupt::UARTE0.disable();

        // Stop EasyDMA PPI channels & TIMER1 byte counter used by BufferedUarte.
        nrf_pac::PPI.tasks_chg(1).dis().write_value(1);
        nrf_pac::PPI.chenclr().write(|w| w.0 = (1 << 8) | (1 << 9));
        nrf_pac::TIMER1.tasks_stop().write_value(1);
        nrf_pac::TIMER1.tasks_clear().write_value(1);

        let r = nrf_pac::UARTE0;
        r.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
        r.events_rxto().write_value(0);
        r.events_txstopped().write_value(0);
        r.tasks_dma().rx().stop().write_value(1);
        r.tasks_dma().tx().stop().write_value(1);

        // Wait briefly for in-flight EasyDMA transfers to stop without risking an infinite hang
        // when RX/TX had already stopped before drop.
        for _ in 0..DMA_STOP_BOUNDED_NOPS {
            if r.events_rxto().read() != 0 && r.events_txstopped().read() != 0 {
                break;
            }
            cortex_m::asm::nop();
        }

        r.enable().write(|w| w.set_enable(Enable::Disabled));
        r.psel()
            .txd()
            .write(|w| w.set_connect(Connect::Disconnected));
        r.psel()
            .rxd()
            .write(|w| w.set_connect(Connect::Disconnected));
        r.psel()
            .rts()
            .write(|w| w.set_connect(Connect::Disconnected));
        r.psel()
            .cts()
            .write(|w| w.set_connect(Connect::Disconnected));

        // nRF52840 UARTE0 sleep-current workaround: power-cycle internal logic at offset 0xFFC.
        unsafe {
            write_volatile(UARTE0_POWER_REG as *mut u32, 0);
            let _ = read_volatile(UARTE0_POWER_REG as *const u32);
            write_volatile(UARTE0_POWER_REG as *mut u32, 1);
        }

        park_pin_hi_z(self.tx_port1, self.tx_pin);
        park_pin_hi_z(self.rx_port1, self.rx_pin);
        interrupt::UARTE0.unpend();

        // Bypass embassy-nrf's unbounded `while events_rxto/txstopped == 0 {}` Drop.
        core::mem::forget(uart);
    }
}

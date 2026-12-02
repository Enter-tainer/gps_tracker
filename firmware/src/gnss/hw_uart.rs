//! Hang-free interrupt-driven `UART0` driver for GNSS.
//!
//! Replaces `embassy_nrf::buffered_uarte::BufferedUarte`, whose `Drop` busy-waits
//! forever in `while r.events_rxto().read() == 0 {}` / `events_txstopped` if EasyDMA
//! RX halted after a ring overrun before sleep. Uses nRF52840 legacy `UART0`
//! (`ENABLE = 4`, 6-byte hardware FIFO) with a lock-free SPSC ring buffer, bounded
//! per-byte TX waits, and an immediate lock-free `Drop` cleanup (plus Nordic's
//! `0x4000_2FFC` power-cycle workaround and Hi-Z pin parking).

#![cfg(not(feature = "sim"))]

use core::cell::UnsafeCell;
use core::future::poll_fn;
use core::marker::PhantomData;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{compiler_fence, AtomicUsize, Ordering};
use core::task::Poll;

use embassy_futures::select::select;
use embassy_nrf::gpio::{Pin, Port};
use embassy_nrf::interrupt::typelevel::Binding;
use embassy_nrf::interrupt::{self, InterruptExt};
use embassy_nrf::{peripherals, Peri};
use embassy_sync::waitqueue::AtomicWaker;
use embassy_time::Timer;
use nrf_pac::gpio::vals::{Dir, Drive, Input as GpioInput, Pull as GpioPull, Sense};
use nrf_pac::shared::vals::Connect;
use nrf_pac::uart::vals::{Baudrate, Enable};

const RX_BUF_SIZE: usize = 1024;
const RX_BUF_MASK: usize = RX_BUF_SIZE - 1;
const UART0_POWER_REG: usize = 0x4000_2FFC;
const TX_BYTE_TIMEOUT_MS: u64 = 20;

struct RxRing(UnsafeCell<[u8; RX_BUF_SIZE]>);
unsafe impl Sync for RxRing {}

static RX_BUF: RxRing = RxRing(UnsafeCell::new([0u8; RX_BUF_SIZE]));
static RX_HEAD: AtomicUsize = AtomicUsize::new(0);
static RX_TAIL: AtomicUsize = AtomicUsize::new(0);
static RX_WAKER: AtomicWaker = AtomicWaker::new();
static TX_WAKER: AtomicWaker = AtomicWaker::new();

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
fn baud_to_pac(baud: u32) -> Baudrate {
    match baud {
        115200 => Baudrate::Baud115200,
        _ => Baudrate::Baud9600,
    }
}

/// NVIC `UARTE0` (UART0 shared address `0x4000_2000`) interrupt handler.
pub struct InterruptHandler;

impl embassy_nrf::interrupt::typelevel::Handler<embassy_nrf::interrupt::typelevel::UARTE0>
    for InterruptHandler
{
    unsafe fn on_interrupt() {
        let r = nrf_pac::UART0;

        if r.events_error().read() != 0 {
            r.events_error().write_value(0);
            let err = r.errorsrc().read();
            r.errorsrc().write_value(err);
        }

        let mut pushed = false;
        let mut head = RX_HEAD.load(Ordering::Relaxed);
        let tail = RX_TAIL.load(Ordering::Acquire);
        let buf_ptr = unsafe { (*RX_BUF.0.get()).as_mut_ptr() };

        // Bounded drain of the 6-byte hardware RX FIFO + shift register.
        for _ in 0..32 {
            if r.events_rxdrdy().read() == 0 {
                break;
            }
            // PS §6.33: clear EVENTS_RXDRDY before reading RXD to pop the next FIFO byte cleanly.
            r.events_rxdrdy().write_value(0);
            let byte = r.rxd().read().rxd();
            if head.wrapping_sub(tail) < RX_BUF_SIZE {
                unsafe {
                    buf_ptr.add(head & RX_BUF_MASK).write(byte);
                }
                head = head.wrapping_add(1);
                pushed = true;
            }
        }

        if pushed {
            RX_HEAD.store(head, Ordering::Release);
            RX_WAKER.wake();
        }

        if r.intenset().read().txdrdy() && r.events_txdrdy().read() != 0 {
            r.intenclr().write(|w| w.set_txdrdy(true));
            TX_WAKER.wake();
        }
    }
}

pub struct GnssUart<'d> {
    _uarte: PhantomData<&'d ()>,
    rx_port1: bool,
    rx_pin: u8,
    tx_port1: bool,
    tx_pin: u8,
}

impl<'d> GnssUart<'d> {
    pub fn new(
        _uarte: Peri<'d, peripherals::UARTE0>,
        rx: Peri<'d, impl Pin>,
        tx: Peri<'d, impl Pin>,
        _irq: impl Binding<embassy_nrf::interrupt::typelevel::UARTE0, InterruptHandler> + 'd,
        baud: u32,
    ) -> Self {
        let rx_port1 = matches!(rx.port(), Port::Port1);
        let rx_pin = rx.pin();
        let tx_port1 = matches!(tx.port(), Port::Port1);
        let tx_pin = tx.pin();

        interrupt::UARTE0.disable();

        let r = nrf_pac::UART0;
        r.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
        r.tasks_stoprx().write_value(1);
        r.tasks_stoptx().write_value(1);
        r.enable().write(|w| w.set_enable(Enable::Disabled));

        RX_HEAD.store(0, Ordering::Release);
        RX_TAIL.store(0, Ordering::Release);

        // Configure TX HIGH output and RX input before attaching UART0 PSEL registers.
        let tx_gpio = gpio_regs(tx_port1);
        tx_gpio.outset().write(|w| w.set_pin(tx_pin as usize, true));
        tx_gpio.pin_cnf(tx_pin as usize).write(|w| {
            w.set_dir(Dir::Output);
            w.set_input(GpioInput::Disconnect);
            w.set_pull(GpioPull::Disabled);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });

        let rx_gpio = gpio_regs(rx_port1);
        rx_gpio.pin_cnf(rx_pin as usize).write(|w| {
            w.set_dir(Dir::Input);
            w.set_input(GpioInput::Connect);
            w.set_pull(GpioPull::Disabled);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });

        r.psel().txd().write(|w| {
            w.set_pin(tx_pin);
            w.set_port(tx_port1);
            w.set_connect(Connect::Connected);
        });
        r.psel().rxd().write(|w| {
            w.set_pin(rx_pin);
            w.set_port(rx_port1);
            w.set_connect(Connect::Connected);
        });
        r.psel()
            .rts()
            .write(|w| w.set_connect(Connect::Disconnected));
        r.psel()
            .cts()
            .write(|w| w.set_connect(Connect::Disconnected));

        r.config().write(|_| {}); // 8N1, no HW flow control
        r.baudrate().write(|w| w.set_baudrate(baud_to_pac(baud)));

        r.events_rxdrdy().write_value(0);
        r.events_txdrdy().write_value(0);
        r.events_error().write_value(0);
        r.events_rxto().write_value(0);
        let errs = r.errorsrc().read();
        r.errorsrc().write_value(errs);

        r.enable().write(|w| w.set_enable(Enable::Enabled));
        r.intenset().write(|w| w.set_rxdrdy(true));

        interrupt::UARTE0.unpend();
        unsafe { interrupt::UARTE0.enable() };
        r.tasks_startrx().write_value(1);

        Self {
            _uarte: PhantomData,
            rx_port1,
            rx_pin,
            tx_port1,
            tx_pin,
        }
    }

    pub fn set_baudrate(&mut self, baud: u32) {
        interrupt::UARTE0.disable();
        let r = nrf_pac::UART0;
        r.tasks_stoprx().write_value(1);
        for _ in 0..8 {
            if r.events_rxdrdy().read() == 0 {
                break;
            }
            r.events_rxdrdy().write_value(0);
            let _ = r.rxd().read();
        }
        r.baudrate().write(|w| w.set_baudrate(baud_to_pac(baud)));
        let head = RX_HEAD.load(Ordering::Acquire);
        RX_TAIL.store(head, Ordering::Release);
        r.events_error().write_value(0);
        let errs = r.errorsrc().read();
        r.errorsrc().write_value(errs);
        r.events_rxdrdy().write_value(0);
        interrupt::UARTE0.unpend();
        unsafe { interrupt::UARTE0.enable() };
        r.tasks_startrx().write_value(1);
    }

    /// Cancellation-safe read from the RX ring buffer.
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        if buf.is_empty() {
            return Ok(0);
        }
        poll_fn(|cx| {
            RX_WAKER.register(cx.waker());
            let head = RX_HEAD.load(Ordering::Acquire);
            let tail = RX_TAIL.load(Ordering::Relaxed);
            let avail = head.wrapping_sub(tail);
            if avail == 0 {
                return Poll::Pending;
            }
            let take = avail.min(buf.len());
            let ring_ptr = unsafe { (*RX_BUF.0.get()).as_ptr() };
            for (i, dst) in buf[..take].iter_mut().enumerate() {
                *dst = unsafe { *ring_ptr.add(tail.wrapping_add(i) & RX_BUF_MASK) };
            }
            RX_TAIL.store(tail.wrapping_add(take), Ordering::Release);
            Poll::Ready(Ok(take))
        })
        .await
    }

    /// Write all bytes with a bounded per-byte timeout (no unbounded hardware waits).
    pub async fn write_all(&mut self, buf: &[u8]) {
        if buf.is_empty() {
            return;
        }
        let r = nrf_pac::UART0;
        r.tasks_starttx().write_value(1);
        for &b in buf {
            r.events_txdrdy().write_value(0);
            compiler_fence(Ordering::SeqCst);
            r.txd().write(|w| w.set_txd(b));

            let tx_done = poll_fn(|cx| {
                TX_WAKER.register(cx.waker());
                r.intenset().write(|w| w.set_txdrdy(true));
                compiler_fence(Ordering::SeqCst);
                if r.events_txdrdy().read() != 0 {
                    r.intenclr().write(|w| w.set_txdrdy(true));
                    return Poll::Ready(());
                }
                Poll::Pending
            });
            let _ = select(tx_done, Timer::after_millis(TX_BYTE_TIMEOUT_MS)).await;
            r.intenclr().write(|w| w.set_txdrdy(true));
            r.events_txdrdy().write_value(0);
        }
        r.tasks_stoptx().write_value(1);
    }
}

impl Drop for GnssUart<'_> {
    fn drop(&mut self) {
        interrupt::UARTE0.disable();
        let r = nrf_pac::UART0;
        r.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
        r.tasks_stoprx().write_value(1);
        r.tasks_stoptx().write_value(1);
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

        // nRF52840 UART0 sleep-current workaround: power-cycle internal logic at offset 0xFFC.
        unsafe {
            write_volatile(UART0_POWER_REG as *mut u32, 0);
            let _ = read_volatile(UART0_POWER_REG as *const u32);
            write_volatile(UART0_POWER_REG as *mut u32, 1);
        }

        park_pin_hi_z(self.tx_port1, self.tx_pin);
        park_pin_hi_z(self.rx_port1, self.rx_pin);
        interrupt::UARTE0.unpend();
    }
}

//! Simulator-only polled UART for the GNSS port.
//!
//! LabWired's nRF52840 model does not reproduce the UARTE EasyDMA + PPI +
//! TIMER1 chain that `embassy_nrf::buffered_uarte::BufferedUarte` depends on
//! (see `tools/firmware_sim/labwired/README.md`), and debugging that model is
//! not the point of running the firmware in an emulator. Under
//! `feature = "sim"` the GNSS session therefore talks to the same peripheral in
//! its legacy UART personality: `ENABLE = UART`, poll `EVENTS_RXDRDY`, read
//! `RXD`; write `TXD` and wait for `EVENTS_TXDRDY`.
//!
//! Everything above the byte stream — NMEA framing, the fix/GSV trackers, the
//! state machine, storage — is the same code the board runs. Only this module
//! is sim-gated, and the log line says so when it is picked.
#![cfg(feature = "sim")]

use core::future::poll_fn;
use core::ptr::{read_volatile, write_volatile};
use core::task::Poll;

const BASE: usize = 0x4000_2000;
const TASKS_STARTRX: usize = 0x000;
const EVENTS_RXDRDY: usize = 0x108;
const EVENTS_TXDRDY: usize = 0x11C;
const ENABLE: usize = 0x500;
const PSEL_TXD: usize = 0x50C;
const PSEL_RXD: usize = 0x514;
const BAUDRATE: usize = 0x524;
const CONFIG: usize = 0x56C;
const RXD: usize = 0x518;
const TXD: usize = 0x51C;

const ENABLE_UART: u32 = 4;
/// nRF `BAUDRATE` encodings: `bits = 2^32 / (baud * 16)`.
pub const BAUDRATE_9600: u32 = 0x0A00_0000;
pub const BAUDRATE_115200: u32 = 0x01D7_E000;

fn wr(offset: usize, value: u32) {
    unsafe { write_volatile((BASE + offset) as *mut u32, value) }
}

fn rd(offset: usize) -> u32 {
    unsafe { read_volatile((BASE + offset) as *const u32) }
}

/// A handle to the GNSS UARTE0 in its legacy UART personality.
#[derive(Clone, Copy)]
pub struct SimUart;

impl SimUart {
    /// Configure UARTE0 as a legacy UART on the board-v1 GNSS pins.
    pub fn new() -> Self {
        const CONNECT: u32 = 1 << 31;
        wr(ENABLE, 0);
        wr(PSEL_TXD, CONNECT | 20); // P0.20 TXD
        wr(PSEL_RXD, CONNECT | 22); // P0.22 RXD
        wr(CONFIG, 0);
        wr(BAUDRATE, BAUDRATE_115200);
        wr(EVENTS_RXDRDY, 0);
        wr(ENABLE, ENABLE_UART);
        wr(TASKS_STARTRX, 1); // arms legacy TX and the RX pull path
        Self
    }

    fn poll_read(&self, buf: &mut [u8]) -> usize {
        let mut n = 0;
        while n < buf.len() && rd(EVENTS_RXDRDY) != 0 {
            // The model returns the queued byte from RXD and keeps RXDRDY
            // asserted while more bytes wait.
            buf[n] = rd(RXD) as u8;
            n += 1;
        }
        n
    }

    fn write_blocking(&self, mut buf: &[u8]) {
        while !buf.is_empty() {
            wr(TXD, buf[0] as u32);
            let mut spins = 0u32;
            while rd(EVENTS_TXDRDY) == 0 && spins < 64 {
                spins += 1;
                core::hint::spin_loop();
            }
            wr(EVENTS_TXDRDY, 0);
            buf = &buf[1..];
        }
    }
}

/// Receive half, shaped like the `BufferedUarteRx` calls the session makes.
pub struct SimRx {
    uart: SimUart,
}

/// Transmit half, shaped like the `BufferedUarteTx` calls the session makes.
pub struct SimTx {
    uart: SimUart,
}

impl SimRx {
    /// Non-blocking drain of whatever the host has already put on the wire.
    pub fn try_read(&self, buf: &mut [u8]) -> usize {
        self.uart.poll_read(buf)
    }

    /// Resolves once at least one byte is on the wire. Returns `Pending`
    /// otherwise; the session's 1 Hz tick and command channel drive the next
    /// poll, which is all the emulator test needs.
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        poll_fn(|_| {
            let n = self.uart.poll_read(buf);
            if n == 0 {
                Poll::Pending
            } else {
                Poll::Ready(Ok(n))
            }
        })
        .await
    }
}

impl SimTx {
    pub async fn write(&mut self, buf: &[u8]) -> Result<usize, ()> {
        self.uart.write_blocking(buf);
        Ok(buf.len())
    }

    pub async fn flush(&mut self) -> Result<(), ()> {
        Ok(())
    }
}

impl SimUart {
    pub fn split(self) -> (SimRx, SimTx) {
        (SimRx { uart: self }, SimTx { uart: self })
    }
}

pub fn log_selected() {
    defmt::info!("GNSS UART: simulator build uses the polled legacy UART path");
}


//! Low-power USB CDC-ACM serial console for BLE auth/bond management & recovery.
//!
//! Power discipline (critical on `board-v2` battery life):
//! - While USB is unplugged (`POWER.USBREGSTATUS.VBUSDETECT == 0`), this task sleeps
//!   on a 1 Hz poll with `USBD` disabled and NO `Hfclk` lease held (zero added sleep current).
//! - Only when VBUS is detected does it request MPSL HFCLK, wait for `OUTPUTRDY`, and
//!   enumerate a lightweight CDC-ACM virtual serial port.
//! - On unplug, `USBD` pull-up & peripheral are explicitly disabled and `Hfclk` is dropped.

use core::fmt::Write;

use cortex_m::peripheral::SCB;
use embassy_executor::task;
use embassy_nrf::{Peri, peripherals};
use embassy_time::Timer;
use heapless::String;
use nrf_pac as pac;
use nrf_usbd::Usbd;
use static_cell::StaticCell;
use usb_device::class_prelude::UsbBusAllocator;
use usb_device::prelude::*;
use usbd_serial::{SerialPort, USB_CLASS_CDC};

use crate::ble_auth;
use crate::board::{BOARD_CAPS, BoardRevision};
use crate::storage::{self, MAX_BLE_BONDS};

const USB_VID: u16 = 0xCAFE;
const USB_PID: u16 = 0x4002;
const MAX_LINE_LEN: usize = 96;
const UF2_BOOTLOADER_MAGIC: u8 = 0x57;

static CDC_USB_BUS: StaticCell<UsbBusAllocator<Usbd<CdcUsbdPeripheral>>> = StaticCell::new();
static SERIAL_STR_BUF: StaticCell<[u8; 8]> = StaticCell::new();

struct CdcUsbdPeripheral {
    _periph: Peri<'static, peripherals::USBD>,
}

impl CdcUsbdPeripheral {
    fn new(periph: Peri<'static, peripherals::USBD>) -> Self {
        Self { _periph: periph }
    }
}

unsafe impl nrf_usbd::UsbPeripheral for CdcUsbdPeripheral {
    const REGISTERS: *const () = pac::USBD.as_ptr() as *const ();
}

fn is_vbus_detected() -> bool {
    pac::POWER.usbregstatus().read().vbusdetect()
}

fn disable_usbd_hw() {
    pac::USBD.usbpullup().write(|w| w.set_connect(false));
    pac::USBD.enable().write(|w| w.set_enable(false));
    pac::USBD.intenclr().write(|w| w.0 = 0xFFFF_FFFF);
}

/// Re-enable `USBD` after a previous `disable_usbd_hw()` (mirrors `nrf-usbd`'s
/// `UsbBus::enable()` including Errata 171 & 187 workarounds) so unplug -> re-plug
/// enumerates cleanly without rebuilding `UsbDevice`.
fn reenable_usbd_hw() {
    unsafe fn poke(addr: u32, val: u32) {
        unsafe { (addr as *mut u32).write_volatile(val) };
    }
    unsafe fn peek(addr: u32) -> u32 {
        unsafe { (addr as *const u32).read_volatile() }
    }
    critical_section::with(|_| unsafe {
        // Erratum 187 + 171 pre-enable
        poke(0x4006_EC00, 0x0000_9375);
        poke(0x4006_ED14, 0x0000_0003);
        poke(0x4006_EC00, 0x0000_9375);
        if peek(0x4006_EC00) == 0 {
            poke(0x4006_EC00, 0x0000_9375);
        }
        poke(0x4006_EC14, 0x0000_00C0);
        poke(0x4006_EC00, 0x0000_9375);

        pac::USBD.enable().write(|w| w.set_enable(true));
        while !pac::USBD.eventcause().read().ready() {}
        pac::USBD.eventcause().write(|w| w.set_ready(true));

        // Erratum 171 + 187 post-enable
        if peek(0x4006_EC00) == 0 {
            poke(0x4006_EC00, 0x0000_9375);
        }
        poke(0x4006_EC14, 0x0000_0000);
        poke(0x4006_EC00, 0x0000_9375);
        poke(0x4006_EC00, 0x0000_9375);
        poke(0x4006_ED14, 0x0000_0000);
        poke(0x4006_EC00, 0x0000_9375);

        pac::USBD.usbpullup().write(|w| w.set_connect(true));
    });
}

fn format_serial_number() -> &'static str {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let id16 = (pac::FICR.deviceaddr(0).read() & 0xFFFF) as u16;
    let rev = match BOARD_CAPS.revision {
        BoardRevision::V1 => b'1',
        BoardRevision::V2 => b'2',
    };
    let buf = SERIAL_STR_BUF.init([
        b'T',
        b'V',
        rev,
        b'-',
        HEX[((id16 >> 12) & 0xF) as usize],
        HEX[((id16 >> 8) & 0xF) as usize],
        HEX[((id16 >> 4) & 0xF) as usize],
        HEX[(id16 & 0xF) as usize],
    ]);
    core::str::from_utf8(buf).unwrap_or("TV-0000")
}

#[cfg(feature = "ble")]
#[task]
pub async fn usb_cdc_task(
    usbd: Peri<'static, peripherals::USBD>,
    mpsl: &'static nrf_mpsl::MultiprotocolServiceLayer<'static>,
) -> ! {
    defmt::info!("USB CDC console task started (idle until VBUS)");
    let usb_bus = CDC_USB_BUS.init(UsbBusAllocator::new(Usbd::new(CdcUsbdPeripheral::new(
        usbd,
    ))));
    let serial_num = format_serial_number();
    let mut serial: Option<SerialPort<'static, Usbd<CdcUsbdPeripheral>>> = None;
    let mut usb_dev: Option<UsbDevice<'static, Usbd<CdcUsbdPeripheral>>> = None;

    let mut line_buf = [0u8; MAX_LINE_LEN];
    let mut line_len: usize;

    loop {
        // Park at 1 Hz with zero HFCLK / USBD power while unplugged.
        if !is_vbus_detected() {
            Timer::after_millis(1000).await;
            continue;
        }
        // Brief VBUS debounce before bringing up HFCLK & USBD.
        Timer::after_millis(20).await;
        if !is_vbus_detected() {
            continue;
        }

        defmt::info!("USB CDC: VBUS detected, bringing up console");
        let _hfclk = match mpsl.request_hfclk().await {
            Ok(h) => Some(h),
            Err(err) => {
                defmt::warn!("USB CDC: HFCLK request failed: {:?}", err);
                Timer::after_millis(200).await;
                continue;
            }
        };

        if usb_dev.is_none() {
            let port = SerialPort::new(usb_bus);
            let dev = UsbDeviceBuilder::new(usb_bus, UsbVidPid(USB_VID, USB_PID))
                .strings(&[StringDescriptors::new(LangID::EN_US)
                    .manufacturer("MGT Tracker")
                    .product("Traceveil Console")
                    .serial_number(serial_num)])
                .unwrap()
                .device_class(USB_CLASS_CDC)
                .max_packet_size_0(64)
                .unwrap()
                .build();
            serial = Some(port);
            usb_dev = Some(dev);
        } else {
            reenable_usbd_hw();
        }

        let port = serial.as_mut().unwrap();
        let dev = usb_dev.as_mut().unwrap();
        let _ = dev.force_reset();
        line_len = 0;

        let mut rx_chunk = [0u8; 64];
        while is_vbus_detected() {
            if dev.poll(&mut [port]) {
                match port.read(&mut rx_chunk) {
                    Ok(n) if n > 0 => {
                        for &b in &rx_chunk[..n] {
                            if b == b'\r' || b == b'\n' {
                                if line_len > 0 {
                                    handle_console_line(&line_buf[..line_len], port, dev).await;
                                    line_len = 0;
                                }
                            } else if b == 0x08 || b == 0x7F {
                                line_len = line_len.saturating_sub(1);
                            } else if line_len < MAX_LINE_LEN {
                                line_buf[line_len] = b;
                                line_len += 1;
                            }
                        }
                    }
                    _ => {}
                }
            } else if dev.state() == UsbDeviceState::Configured {
                Timer::after_micros(200).await;
            } else {
                // Fast poll during USB enumeration so EP0 SETUP/STATUS never stalls.
                Timer::after_micros(50).await;
            }
        }

        defmt::info!("USB CDC: VBUS removed, shutting down USBD & releasing HFCLK");
        disable_usbd_hw();
        drop(_hfclk);
    }
}

async fn write_all_cdc(
    port: &mut SerialPort<'static, Usbd<CdcUsbdPeripheral>>,
    dev: &mut UsbDevice<'static, Usbd<CdcUsbdPeripheral>>,
    data: &[u8],
) {
    let mut offset = 0usize;
    let mut retries = 0u16;
    while offset < data.len() && retries < 250 && is_vbus_detected() {
        let _ = dev.poll(&mut [port]);
        match port.write(&data[offset..]) {
            Ok(n) if n > 0 => {
                offset += n;
                retries = 0;
            }
            Ok(_) | Err(UsbError::WouldBlock) => {
                retries += 1;
                Timer::after_millis(1).await;
            }
            Err(_) => break,
        }
    }
    let _ = dev.poll(&mut [port]);
}

async fn write_line_cdc(
    port: &mut SerialPort<'static, Usbd<CdcUsbdPeripheral>>,
    dev: &mut UsbDevice<'static, Usbd<CdcUsbdPeripheral>>,
    line: &str,
) {
    write_all_cdc(port, dev, line.as_bytes()).await;
    write_all_cdc(port, dev, b"\r\n").await;
}

fn eq_ignore_ascii(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

async fn handle_console_line(
    raw: &[u8],
    port: &mut SerialPort<'static, Usbd<CdcUsbdPeripheral>>,
    dev: &mut UsbDevice<'static, Usbd<CdcUsbdPeripheral>>,
) {
    let Ok(text) = core::str::from_utf8(raw) else {
        write_line_cdc(port, dev, "ERR INVALID_UTF8").await;
        return;
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }

    let mut parts = trimmed.split_ascii_whitespace();
    let cmd = parts.next().unwrap_or("");
    let arg1 = parts.next();
    let arg2 = parts.next();

    if eq_ignore_ascii(cmd, "HELP") || cmd == "?" {
        write_line_cdc(port, dev, "COMMANDS:").await;
        write_line_cdc(port, dev, "  INFO").await;
        write_line_cdc(port, dev, "  PAIR [CANCEL]").await;
        write_line_cdc(port, dev, "  BOND LIST").await;
        write_line_cdc(port, dev, "  BOND DEL <idx>").await;
        write_line_cdc(port, dev, "  BOND CLEAR").await;
        write_line_cdc(port, dev, "  REBOOT [UF2]").await;
        write_line_cdc(port, dev, "OK").await;
        return;
    }

    if eq_ignore_ascii(cmd, "INFO") {
        let rev = match BOARD_CAPS.revision {
            BoardRevision::V1 => "v1",
            BoardRevision::V2 => "v2",
        };
        let name_bytes = ble_auth::device_name();
        let name = core::str::from_utf8(&name_bytes).unwrap_or("MGT Tracker");
        let mut out = String::<128>::new();
        let _ = write!(
            out,
            "OK INFO board={} name=\"{}\" bonds={}/{} pairing={} ble_conn={} ble_auth={}",
            rev,
            name,
            ble_auth::bond_count(),
            MAX_BLE_BONDS,
            if ble_auth::is_pairing_mode_active() {
                1
            } else {
                0
            },
            if crate::ble::is_connected() { 1 } else { 0 },
            if crate::ble::is_authenticated() { 1 } else { 0 },
        );
        write_line_cdc(port, dev, &out).await;
        return;
    }

    if eq_ignore_ascii(cmd, "PAIR") {
        if let Some(sub) = arg1 {
            if eq_ignore_ascii(sub, "CANCEL") {
                ble_auth::request_cancel_pairing();
                write_line_cdc(port, dev, "OK PAIRING CANCELED").await;
            } else {
                write_line_cdc(port, dev, "ERR USAGE: PAIR [CANCEL]").await;
            }
        } else {
            ble_auth::request_enter_pairing();
            let mut out = String::<48>::new();
            let _ = write!(out, "OK PAIRING {}s", ble_auth::PAIRING_WINDOW_SECS);
            write_line_cdc(port, dev, &out).await;
        }
        return;
    }

    if eq_ignore_ascii(cmd, "BOND") {
        match arg1 {
            Some(sub) if eq_ignore_ascii(sub, "LIST") => {
                let (bonds, count) = storage::read_ble_bonds().await;
                for (idx, rec) in bonds.iter().take(count).flatten().enumerate() {
                    let kind = match rec.addr_kind {
                        0 => "pub",
                        1 => "rnd",
                        _ => "oth",
                    };
                    let mut line = String::<96>::new();
                    let _ = write!(
                        line,
                        "BOND {} seq={} kind={} addr={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} irk={} sec={}",
                        idx,
                        rec.seq,
                        kind,
                        rec.addr[5],
                        rec.addr[4],
                        rec.addr[3],
                        rec.addr[2],
                        rec.addr[1],
                        rec.addr[0],
                        if rec.has_irk { 1 } else { 0 },
                        rec.security_level
                    );
                    write_line_cdc(port, dev, &line).await;
                }
                let mut summary = String::<40>::new();
                let _ = write!(summary, "OK BONDS {}/{}", count, MAX_BLE_BONDS);
                write_line_cdc(port, dev, &summary).await;
            }
            Some(sub) if eq_ignore_ascii(sub, "CLEAR") => {
                ble_auth::request_clear_bonds();
                write_line_cdc(port, dev, "OK BOND CLEAR").await;
            }
            Some(sub) if eq_ignore_ascii(sub, "DEL") => {
                if let Some(idx_str) = arg2
                    && let Ok(idx) = idx_str.parse::<usize>()
                    && idx < MAX_BLE_BONDS
                {
                    ble_auth::request_delete_bond(idx);
                    let mut out = String::<32>::new();
                    let _ = write!(out, "OK BOND DEL {}", idx);
                    write_line_cdc(port, dev, &out).await;
                } else {
                    write_line_cdc(port, dev, "ERR USAGE: BOND DEL <0..7>").await;
                }
            }
            _ => {
                write_line_cdc(port, dev, "ERR USAGE: BOND LIST|DEL <idx>|CLEAR").await;
            }
        }
        return;
    }

    if eq_ignore_ascii(cmd, "REBOOT") {
        if let Some(sub) = arg1 {
            if eq_ignore_ascii(sub, "UF2") {
                write_line_cdc(port, dev, "OK REBOOT UF2").await;
                Timer::after_millis(100).await;
                pac::POWER
                    .gpregret()
                    .write(|w| w.set_gpregret(UF2_BOOTLOADER_MAGIC));
                SCB::sys_reset();
            } else {
                write_line_cdc(port, dev, "ERR USAGE: REBOOT [UF2]").await;
                return;
            }
        }
        write_line_cdc(port, dev, "OK REBOOT").await;
        Timer::after_millis(100).await;
        SCB::sys_reset();
    }

    write_line_cdc(port, dev, "ERR UNKNOWN_CMD (try HELP)").await;
}

#![allow(dead_code)]

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

pub const IDLE: u8 = 0x01;
pub const BOOT_SD: u8 = 0x02;
pub const BOOT_BLE: u8 = 0x03;

pub const SD_FLUSH: u8 = 0x10;
pub const SD_OPEN: u8 = 0x11;
pub const SD_WRITE: u8 = 0x12;
pub const SD_SPI_TX: u8 = 0x13;
pub const SD_IDLE_CLK: u8 = 0x14;
pub const SD_BLE_IO: u8 = 0x15;
pub const SD_FM_RW: u8 = 0x16;
pub const SD_CMP_FIND: u8 = 0x17;
pub const SD_CMP_STEP: u8 = 0x18;

pub const IMU_I2C: u8 = 0x20;
pub const OLED_I2C: u8 = 0x21;
pub const GNSS_NEW: u8 = 0x22;
pub const GNSS_DROP: u8 = 0x23;
pub const GNSS_SLEEP: u8 = 0x24;
pub const BAT_ADC: u8 = 0x25;
pub const BLE_ADV: u8 = 0x26;
pub const FM_KDF: u8 = 0x27;
pub const USB_MON: u8 = 0x28;

pub const FAULT_BIT: u8 = 0x80;

const ASYNC_BIT_BOOT_BLE: u8 = 1 << 0;
const ASYNC_BIT_GNSS_SLEEP: u8 = 1 << 1;
const ASYNC_BIT_BAT_ADC: u8 = 1 << 2;
const ASYNC_BIT_BLE_ADV: u8 = 1 << 3;
const ASYNC_BIT_FM_KDF: u8 = 1 << 4;

#[cfg(not(feature = "sim"))]
const DIAG_RAM_ADDR: usize = 0x2000_0400;
#[cfg(not(feature = "sim"))]
const DIAG_MAGIC: u32 = 0xD1A6_5A5A;

#[cfg(not(feature = "sim"))]
#[repr(C)]
#[derive(Clone, Copy)]
struct DiagRam {
    magic: u32,
    cur_code: u8,
    trace_idx: u8,
    crash_flag: u8,
    _pad: u8,
    trace: [u8; 4],
    crash_pc: u32,
    crash_lr: u32,
}

static LAST_DIAG_CODE: AtomicU8 = AtomicU8::new(0);
static LAST_RESETREAS: AtomicU8 = AtomicU8::new(0);
static LAST_CRASH_PC: AtomicU32 = AtomicU32::new(0);
static LAST_CRASH_LR: AtomicU32 = AtomicU32::new(0);
static LAST_TRACE: [AtomicU8; 4] = [
    AtomicU8::new(0),
    AtomicU8::new(0),
    AtomicU8::new(0),
    AtomicU8::new(0),
];

/// Current synchronous breadcrumb (`0` when no sync `DiagScope` is active).
static CURRENT_SYNC_CODE: AtomicU8 = AtomicU8::new(0);
/// Bitmask of currently active `.await`-spanning `AsyncDiagScope`s.
static ACTIVE_ASYNC_MASK: AtomicU8 = AtomicU8::new(0);

#[inline(always)]
fn write_gpregret2(val: u8) {
    #[cfg(not(feature = "sim"))]
    {
        embassy_nrf::pac::POWER
            .gpregret2()
            .write(|w| w.set_gpregret(val));
    }
    #[cfg(feature = "sim")]
    {
        let _ = val;
    }
}

#[inline(always)]
fn read_gpregret2() -> u8 {
    #[cfg(not(feature = "sim"))]
    {
        embassy_nrf::pac::POWER.gpregret2().read().gpregret()
    }
    #[cfg(feature = "sim")]
    {
        0
    }
}

#[inline(always)]
fn async_mask_bit(code: u8) -> u8 {
    match code {
        BOOT_BLE => ASYNC_BIT_BOOT_BLE,
        GNSS_SLEEP => ASYNC_BIT_GNSS_SLEEP,
        BAT_ADC => ASYNC_BIT_BAT_ADC,
        BLE_ADV => ASYNC_BIT_BLE_ADV,
        FM_KDF => ASYNC_BIT_FM_KDF,
        _ => 0,
    }
}

#[inline(always)]
fn active_async_or_idle() -> u8 {
    let mask = ACTIVE_ASYNC_MASK.load(Ordering::Relaxed);
    if mask & ASYNC_BIT_BLE_ADV != 0 {
        BLE_ADV
    } else if mask & ASYNC_BIT_GNSS_SLEEP != 0 {
        GNSS_SLEEP
    } else if mask & ASYNC_BIT_BAT_ADC != 0 {
        BAT_ADC
    } else if mask & ASYNC_BIT_FM_KDF != 0 {
        FM_KDF
    } else if mask & ASYNC_BIT_BOOT_BLE != 0 {
        BOOT_BLE
    } else {
        IDLE
    }
}

#[cfg(not(feature = "sim"))]
#[inline(always)]
unsafe fn push_trace(ptr: *mut DiagRam, code: u8) {
    let idx = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*ptr).trace_idx)) };
    let prev_slot = (idx.wrapping_sub(1) & 3) as usize;
    let prev = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*ptr).trace[prev_slot])) };
    if prev != code {
        let slot = (idx & 3) as usize;
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).trace[slot]), code);
            core::ptr::write_volatile(
                core::ptr::addr_of_mut!((*ptr).trace_idx),
                idx.wrapping_add(1) & 3,
            );
        }
    }
}

#[inline(always)]
fn record_diag_code(code: u8, push_trace_entry: bool) {
    write_gpregret2(code);
    #[cfg(not(feature = "sim"))]
    unsafe {
        let ptr = DIAG_RAM_ADDR as *mut DiagRam;
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).cur_code), code);
        if push_trace_entry {
            push_trace(ptr, code);
        }
    }
    #[cfg(feature = "sim")]
    let _ = push_trace_entry;
}

#[inline(always)]
fn refresh_active_code() {
    let sync = CURRENT_SYNC_CODE.load(Ordering::Relaxed);
    let code = if sync != 0 {
        sync
    } else {
        active_async_or_idle()
    };
    record_diag_code(code, false);
}

/// Call at early boot right after `embassy_nrf::init`.
/// Captures retained diagnostic RAM (with `GPREGRET2` fallback) and `RESETREAS`
/// from the previous boot, clears `RESETREAS`, and re-initializes the retained block.
pub fn init_at_boot() {
    #[cfg(not(feature = "sim"))]
    {
        let ram = unsafe { core::ptr::read_volatile(DIAG_RAM_ADDR as *const DiagRam) };
        if ram.magic == DIAG_MAGIC {
            LAST_DIAG_CODE.store(ram.cur_code, Ordering::Relaxed);
            LAST_CRASH_PC.store(ram.crash_pc, Ordering::Relaxed);
            LAST_CRASH_LR.store(ram.crash_lr, Ordering::Relaxed);
            let base = ram.trace_idx as usize;
            for (i, slot) in LAST_TRACE.iter().enumerate() {
                slot.store(ram.trace[(base + i) & 3], Ordering::Relaxed);
            }
        } else {
            LAST_DIAG_CODE.store(read_gpregret2(), Ordering::Relaxed);
            LAST_CRASH_PC.store(0, Ordering::Relaxed);
            LAST_CRASH_LR.store(0, Ordering::Relaxed);
            for slot in &LAST_TRACE {
                slot.store(0, Ordering::Relaxed);
            }
        }

        let raw = nrf_pac::POWER.resetreas().read().0;
        let compact = ((raw & 0x0F) | (((raw >> 16) & 0x0F) << 4)) as u8;
        LAST_RESETREAS.store(compact, Ordering::Relaxed);
        if raw != 0 {
            nrf_pac::POWER.resetreas().write(|w| w.0 = raw);
        }

        let fresh = DiagRam {
            magic: DIAG_MAGIC,
            cur_code: IDLE,
            trace_idx: 1,
            crash_flag: 0,
            _pad: 0,
            trace: [IDLE, 0, 0, 0],
            crash_pc: 0,
            crash_lr: 0,
        };
        unsafe {
            core::ptr::write_volatile(DIAG_RAM_ADDR as *mut DiagRam, fresh);
        }
    }
    #[cfg(feature = "sim")]
    {
        LAST_DIAG_CODE.store(0, Ordering::Relaxed);
        LAST_RESETREAS.store(0, Ordering::Relaxed);
        LAST_CRASH_PC.store(0, Ordering::Relaxed);
        LAST_CRASH_LR.store(0, Ordering::Relaxed);
        for slot in &LAST_TRACE {
            slot.store(0, Ordering::Relaxed);
        }
    }

    CURRENT_SYNC_CODE.store(0, Ordering::Relaxed);
    ACTIVE_ASYNC_MASK.store(0, Ordering::Relaxed);
    write_gpregret2(IDLE);
}

/// Returns `(last_diag_code, last_resetreas)` captured at boot.
pub fn last_boot_diag() -> (u8, u8) {
    (
        LAST_DIAG_CODE.load(Ordering::Relaxed),
        LAST_RESETREAS.load(Ordering::Relaxed),
    )
}

/// Returns `(crash_pc, crash_lr, trace_oldest_to_newest)` captured at boot.
pub fn last_boot_crash_info() -> (u32, u32, [u8; 4]) {
    (
        LAST_CRASH_PC.load(Ordering::Relaxed),
        LAST_CRASH_LR.load(Ordering::Relaxed),
        [
            LAST_TRACE[0].load(Ordering::Relaxed),
            LAST_TRACE[1].load(Ordering::Relaxed),
            LAST_TRACE[2].load(Ordering::Relaxed),
            LAST_TRACE[3].load(Ordering::Relaxed),
        ],
    )
}

/// Human-readable reset cause label for OLED diagnostics.
pub fn reset_reason_name(reas: u8) -> &'static str {
    match reas {
        0x00 => "POR",
        r if r & 0x02 != 0 => "WDT",
        r if r & 0x04 != 0 => "SOFT",
        r if r & 0x08 != 0 => "LOCK",
        r if r & 0x01 != 0 => "PIN",
        _ => "OTHER",
    }
}

/// Human-readable diagnostic breadcrumb label for OLED diagnostics.
pub fn code_name(code: u8) -> &'static str {
    match code & !FAULT_BIT {
        0x00 => "NONE",
        IDLE => "IDLE",
        BOOT_SD => "BOOT_SD",
        BOOT_BLE => "BOOT_BLE",
        SD_FLUSH => "SD_FLSH",
        SD_OPEN => "SD_OPEN",
        SD_WRITE => "SD_WR",
        SD_SPI_TX => "SD_TX",
        SD_IDLE_CLK => "SD_IDLE",
        SD_BLE_IO => "SD_BLE",
        SD_FM_RW => "SD_FM",
        SD_CMP_FIND => "SD_CFND",
        SD_CMP_STEP => "SD_CMP",
        IMU_I2C => "IMU",
        OLED_I2C => "OLED",
        GNSS_NEW => "GPS_NEW",
        GNSS_DROP => "GPS_DRP",
        GNSS_SLEEP => "GPS_SLP",
        BAT_ADC => "BAT_ADC",
        BLE_ADV => "BLE_ADV",
        FM_KDF => "FM_KDF",
        USB_MON => "USB_MON",
        _ => "UNK",
    }
}

/// RAII scope guard for synchronous (non-`.await`) operations.
/// Supports arbitrary nesting within a single task.
pub struct DiagScope {
    prev_sync: u8,
}

impl DiagScope {
    #[inline(always)]
    pub fn enter(code: u8) -> Self {
        let prev_sync = CURRENT_SYNC_CODE.swap(code, Ordering::Relaxed);
        record_diag_code(code, true);
        Self { prev_sync }
    }
}

impl Drop for DiagScope {
    #[inline(always)]
    fn drop(&mut self) {
        CURRENT_SYNC_CODE.store(self.prev_sync, Ordering::Relaxed);
        if self.prev_sync != 0 {
            record_diag_code(self.prev_sync, false);
        } else {
            record_diag_code(active_async_or_idle(), false);
        }
    }
}

/// RAII scope guard for `.await`-spanning operations that may interleave
/// across tasks without corrupting each other's exit state.
pub struct AsyncDiagScope {
    bit: u8,
}

impl AsyncDiagScope {
    #[inline(always)]
    pub fn enter(code: u8) -> Self {
        let bit = async_mask_bit(code);
        if bit != 0 {
            ACTIVE_ASYNC_MASK.fetch_or(bit, Ordering::Relaxed);
            if CURRENT_SYNC_CODE.load(Ordering::Relaxed) == 0 {
                record_diag_code(code, true);
            } else {
                #[cfg(not(feature = "sim"))]
                unsafe {
                    push_trace(DIAG_RAM_ADDR as *mut DiagRam, code);
                }
            }
        }
        Self { bit }
    }
}

impl Drop for AsyncDiagScope {
    #[inline(always)]
    fn drop(&mut self) {
        if self.bit != 0 {
            ACTIVE_ASYNC_MASK.fetch_and(!self.bit, Ordering::Relaxed);
            refresh_active_code();
        }
    }
}

#[cfg(not(feature = "sim"))]
pub fn mark_fault_and_reset(pc: u32, lr: u32) -> ! {
    let ptr = DIAG_RAM_ADDR as *mut DiagRam;
    let cur = unsafe {
        let magic = core::ptr::read_volatile(core::ptr::addr_of!((*ptr).magic));
        if magic == DIAG_MAGIC {
            core::ptr::read_volatile(core::ptr::addr_of!((*ptr).cur_code))
        } else {
            read_gpregret2()
        }
    };
    let marked = if cur == 0 {
        FAULT_BIT
    } else {
        (cur & !FAULT_BIT) | FAULT_BIT
    };
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).magic), DIAG_MAGIC);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).cur_code), marked);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).crash_flag), 2);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).crash_pc), pc);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).crash_lr), lr);
    }
    // Ensure marked code never collides with Adafruit UF2 bootloader magic bytes
    // (0x4E, 0x57, 0xA8, 0xB1).
    let safe_marked = if marked == 0xA8 { 0xAF } else { marked };
    write_gpregret2(safe_marked);
    cortex_m::asm::dsb();
    cortex_m::peripheral::SCB::sys_reset();
}

/// Called from the naked `WDT` Priority-0 interrupt handler (~61 us before
/// the hardware watchdog forces the chip reset). Captures the interrupted
/// `PC` and `LR` into retained diagnostic RAM.
#[cfg(not(feature = "sim"))]
#[unsafe(no_mangle)]
pub extern "C" fn on_wdt_timeout(frame: *const u32) -> ! {
    let lr = unsafe { core::ptr::read_volatile(frame.add(5)) };
    let pc = unsafe { core::ptr::read_volatile(frame.add(6)) };
    let ptr = DIAG_RAM_ADDR as *mut DiagRam;
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).magic), DIAG_MAGIC);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).crash_flag), 1);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).crash_pc), pc);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*ptr).crash_lr), lr);
    }
    cortex_m::asm::dsb();
    loop {
        cortex_m::asm::nop();
    }
}

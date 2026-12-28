//! Shared BLE authentication / pairing state machine coordinating `ble.rs`,
//! `button.rs`, `display.rs`, and `usb_cdc.rs`.
//!
//! Works in both `ble` and non-`ble` (`sim`) builds without pulling `trouble-host` types
//! into display/button modules.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};

use crate::storage::MAX_BLE_BONDS;

/// Default duration of the pairing window (60 seconds).
pub const PAIRING_WINDOW_SECS: u64 = 60;
/// Timeout for user passkey confirmation / PIN entry (30 seconds).
pub const PASSKEY_CONFIRM_TIMEOUT_SECS: u64 = 30;
/// Duration to display pairing result / clear toast before returning to normal UI.
pub const PAIRING_RESULT_TOAST_MS: u64 = 2500;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PairingResultReason {
    Ok,
    Canceled,
    Timeout,
    Rejected,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PairingOverlay {
    None,
    Waiting {
        deadline: Instant,
        bond_count: u8,
        device_name: [u8; 19],
    },
    ConfirmPasskey {
        passkey: u32,
        deadline: Instant,
    },
    DisplayPasskey {
        passkey: u32,
        deadline: Instant,
    },
    Result {
        success: bool,
        bond_count: u8,
        fifo_evicted: bool,
        reason: PairingResultReason,
        until: Instant,
    },
    BondsCleared {
        until: Instant,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PairingUserAction {
    Confirm,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PairingControlCmd {
    EnterPairing,
    CancelPairing,
    ClearBonds,
    DeleteBond(usize),
}

static BOND_COUNT: AtomicU8 = AtomicU8::new(0);
static PAIRING_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);
static CONFIRM_PENDING: AtomicBool = AtomicBool::new(false);

static PAIRING_DEADLINE: BlockingMutex<CriticalSectionRawMutex, RefCell<Option<Instant>>> =
    BlockingMutex::new(RefCell::new(None));

static OVERLAY_STATE: BlockingMutex<CriticalSectionRawMutex, RefCell<PairingOverlay>> =
    BlockingMutex::new(RefCell::new(PairingOverlay::None));

static DEVICE_NAME_CACHE: BlockingMutex<CriticalSectionRawMutex, RefCell<[u8; 19]>> =
    BlockingMutex::new(RefCell::new(*b"MGT Tracker V0-0000"));

pub static PAIRING_USER_ACTION: Signal<CriticalSectionRawMutex, PairingUserAction> = Signal::new();
pub static PAIRING_CTRL: Signal<CriticalSectionRawMutex, PairingControlCmd> = Signal::new();

pub fn set_device_name(name: [u8; 19]) {
    DEVICE_NAME_CACHE.lock(|cell| *cell.borrow_mut() = name);
}

pub fn device_name() -> [u8; 19] {
    DEVICE_NAME_CACHE.lock(|cell| *cell.borrow())
}

pub fn bond_count() -> u8 {
    BOND_COUNT.load(Ordering::Acquire)
}

pub fn set_bond_count(count: usize) {
    BOND_COUNT.store(count.min(MAX_BLE_BONDS) as u8, Ordering::Release);
}

pub fn is_pairing_mode_active() -> bool {
    if !PAIRING_MODE_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let expired = PAIRING_DEADLINE.lock(|cell| {
        if let Some(dl) = *cell.borrow() {
            Instant::now() >= dl
        } else {
            true
        }
    });
    if expired {
        exit_pairing_mode();
        return false;
    }
    true
}

pub fn pairing_deadline() -> Option<Instant> {
    if !is_pairing_mode_active() {
        return None;
    }
    PAIRING_DEADLINE.lock(|cell| *cell.borrow())
}

pub fn is_confirm_pending() -> bool {
    CONFIRM_PENDING.load(Ordering::Acquire)
}

pub fn is_pairing_waiting_overlay() -> bool {
    matches!(current_overlay(), PairingOverlay::Waiting { .. })
}

pub fn current_overlay() -> PairingOverlay {
    let mut state = OVERLAY_STATE.lock(|cell| *cell.borrow());
    let now = Instant::now();
    let expired = match state {
        PairingOverlay::None => false,
        PairingOverlay::Waiting { deadline, .. } => now >= deadline,
        PairingOverlay::ConfirmPasskey { deadline, .. } => now >= deadline,
        PairingOverlay::DisplayPasskey { deadline, .. } => now >= deadline,
        PairingOverlay::Result { until, .. } => now >= until,
        PairingOverlay::BondsCleared { until } => now >= until,
    };
    if expired {
        OVERLAY_STATE.lock(|cell| *cell.borrow_mut() = PairingOverlay::None);
        state = PairingOverlay::None;
    }
    state
}

pub fn enter_pairing_mode(duration_secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(duration_secs);
    PAIRING_DEADLINE.lock(|cell| *cell.borrow_mut() = Some(deadline));
    PAIRING_MODE_ACTIVE.store(true, Ordering::Release);
    CONFIRM_PENDING.store(false, Ordering::Release);
    let overlay = PairingOverlay::Waiting {
        deadline,
        bond_count: bond_count(),
        device_name: device_name(),
    };
    OVERLAY_STATE.lock(|cell| *cell.borrow_mut() = overlay);
    crate::display::send_command(crate::display::DisplayCommand::PairingOverlayChanged);
}

pub fn exit_pairing_mode() {
    PAIRING_MODE_ACTIVE.store(false, Ordering::Release);
    CONFIRM_PENDING.store(false, Ordering::Release);
    PAIRING_DEADLINE.lock(|cell| *cell.borrow_mut() = None);
    let was_waiting_or_confirm = OVERLAY_STATE.lock(|cell| {
        let mut st = cell.borrow_mut();
        match *st {
            PairingOverlay::Waiting { .. }
            | PairingOverlay::ConfirmPasskey { .. }
            | PairingOverlay::DisplayPasskey { .. } => {
                *st = PairingOverlay::None;
                true
            }
            _ => false,
        }
    });
    if was_waiting_or_confirm {
        crate::display::send_command(crate::display::DisplayCommand::PairingOverlayChanged);
    }
}

pub fn show_passkey_confirm(passkey: u32) -> Instant {
    let deadline = Instant::now() + Duration::from_secs(PASSKEY_CONFIRM_TIMEOUT_SECS);
    PAIRING_USER_ACTION.reset();
    CONFIRM_PENDING.store(true, Ordering::Release);
    OVERLAY_STATE.lock(|cell| {
        *cell.borrow_mut() = PairingOverlay::ConfirmPasskey { passkey, deadline };
    });
    crate::display::send_command(crate::display::DisplayCommand::PairingOverlayChanged);
    deadline
}

pub fn show_passkey_display(passkey: u32) -> Instant {
    let deadline = Instant::now() + Duration::from_secs(PASSKEY_CONFIRM_TIMEOUT_SECS);
    PAIRING_USER_ACTION.reset();
    CONFIRM_PENDING.store(true, Ordering::Release);
    OVERLAY_STATE.lock(|cell| {
        *cell.borrow_mut() = PairingOverlay::DisplayPasskey { passkey, deadline };
    });
    crate::display::send_command(crate::display::DisplayCommand::PairingOverlayChanged);
    deadline
}

pub fn clear_confirm_pending() {
    CONFIRM_PENDING.store(false, Ordering::Release);
}

pub fn show_pairing_result(
    success: bool,
    new_bond_count: usize,
    fifo_evicted: bool,
    reason: PairingResultReason,
) {
    PAIRING_MODE_ACTIVE.store(false, Ordering::Release);
    CONFIRM_PENDING.store(false, Ordering::Release);
    PAIRING_DEADLINE.lock(|cell| *cell.borrow_mut() = None);
    set_bond_count(new_bond_count);
    let until = Instant::now() + Duration::from_millis(PAIRING_RESULT_TOAST_MS);
    OVERLAY_STATE.lock(|cell| {
        *cell.borrow_mut() = PairingOverlay::Result {
            success,
            bond_count: bond_count(),
            fifo_evicted,
            reason,
            until,
        };
    });
    crate::display::send_command(crate::display::DisplayCommand::PairingOverlayChanged);
}

pub fn show_bonds_cleared_toast() {
    set_bond_count(0);
    let until = Instant::now() + Duration::from_millis(PAIRING_RESULT_TOAST_MS);
    OVERLAY_STATE.lock(|cell| {
        *cell.borrow_mut() = PairingOverlay::BondsCleared { until };
    });
    crate::display::send_command(crate::display::DisplayCommand::PairingOverlayChanged);
}

/// Called from `button.rs` (physical button only!) when user confirms passkey.
pub fn user_confirm_passkey() {
    if CONFIRM_PENDING.load(Ordering::Acquire) {
        PAIRING_USER_ACTION.signal(PairingUserAction::Confirm);
    }
}

/// Called from `button.rs` (physical button only!) when user cancels passkey.
pub fn user_cancel_passkey() {
    if CONFIRM_PENDING.load(Ordering::Acquire) {
        PAIRING_USER_ACTION.signal(PairingUserAction::Cancel);
    }
}

/// Request entering pairing mode (from physical triple-click or USB serial `PAIR`).
pub fn request_enter_pairing() {
    enter_pairing_mode(PAIRING_WINDOW_SECS);
    PAIRING_CTRL.signal(PairingControlCmd::EnterPairing);
    crate::ble::request_fast_advertising();
}

/// Request exiting pairing mode (from physical long-press during waiting overlay).
pub fn request_cancel_pairing() {
    exit_pairing_mode();
    PAIRING_CTRL.signal(PairingControlCmd::CancelPairing);
}

/// Request clearing all BLE bonds (from USB serial `BOND CLEAR`).
pub fn request_clear_bonds() {
    PAIRING_CTRL.signal(PairingControlCmd::ClearBonds);
}

/// Request deleting one BLE bond by FIFO index (from USB serial `BOND DEL <idx>`).
pub fn request_delete_bond(fifo_index: usize) {
    PAIRING_CTRL.signal(PairingControlCmd::DeleteBond(fifo_index));
}

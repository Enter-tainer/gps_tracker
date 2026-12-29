use core::cell::RefCell;
use core::cmp;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use bt_hci::cmd::le::LeSetExtAdvEnable;
use bt_hci::param::{AddrKind, AdvFilterPolicy, BdAddr};
use embassy_executor::task;
use embassy_futures::select::{Either, Either4, select, select3, select4};
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use heapless::{String, Vec};
use nrf_sdc::SoftdeviceController;
use static_cell::StaticCell;
use trouble_host::prelude::*;

use crate::ble_auth::{self, PairingControlCmd, PairingResultReason, PairingUserAction};
use crate::ble_mux::{
    self, BulkDownState, CH_BULK_DOWN, CH_BULK_UP, CH_RPC, CH_TELEM, DOWN_ABORT, DOWN_CREDIT,
    DOWN_DATA, DOWN_FLAG_PREFER_COMPRESSED, DOWN_FRAME_OVERHEAD, DOWN_MAX_CHUNK_DATA, DOWN_OPEN,
    ERR_BUSY, ERR_INVALID_ARG, ERR_NOT_FOUND, ERR_STORAGE, ERR_UNSUPPORTED, FLAG_FIN, FLAG_MORE,
    FLAG_RESP, FrameHeader, MAX_GATT_PAYLOAD, MUX_HDR_LEN, ReassembleOutcome, RpcReassembler,
    TELEM_NMEA, TELEM_SYS_INFO, decode_frame, effective_max_gatt_payload, encode_down_data_frame,
    encode_err_frame, encode_frame, parse_down_credit, parse_down_open,
};
use crate::board::{BOARD_CAPS, BoardRevision};
use crate::protocol::{ProtocolState, RpcEffect, snapshot_sys_info};
use crate::storage::{BleBondRecord, MAX_BLE_BONDS};
use crate::system_info::SYSTEM_INFO_SERIALIZED_LEN;

// trouble-host `Server::new_default` enforces a hard 22-byte GAP Device Name limit.
const DEVICE_NAME_LEN: usize = 19; // "MGT Tracker V1-XXXX" (19 B <= 22 B)
const _: () = assert!(DEVICE_NAME_LEN <= 22);
static DEVICE_NAME_STORAGE: StaticCell<[u8; DEVICE_NAME_LEN]> = StaticCell::new();

fn format_device_name_bytes() -> [u8; DEVICE_NAME_LEN] {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let id16 = (nrf_pac::FICR.deviceaddr(0).read() & 0xFFFF) as u16;
    let rev = match BOARD_CAPS.revision {
        BoardRevision::V1 => b'1',
        BoardRevision::V2 => b'2',
    };
    let mut buf = *b"MGT Tracker V0-0000";
    buf[13] = rev;
    buf[15] = HEX[((id16 >> 12) & 0xF) as usize];
    buf[16] = HEX[((id16 >> 8) & 0xF) as usize];
    buf[17] = HEX[((id16 >> 4) & 0xF) as usize];
    buf[18] = HEX[(id16 & 0xF) as usize];
    buf
}
const NUS_SERVICE_UUID_BYTES: [u8; 16] = 0x6e400001_b5a3_f393_e0a9_e50e24dcca9e_u128.to_le_bytes();
const NUS_ADV_FAST_INTERVAL_MS: u64 = 40;
const NUS_ADV_SLOW_INTERVAL_MS: u64 = 1285;
const FINDMY_ADV_INTERVAL_MS: u64 = 2000;
const FAST_ADV_BOOT_SECS: u64 = 30;
const FAST_ADV_TRIGGER_SECS: u64 = 10;

pub type BleController = SoftdeviceController<'static>;
pub type BleResources = HostResources<DefaultPacketPool, 1, 2, 2, MAX_BLE_BONDS>;
pub type BleStack = Stack<'static, BleController, DefaultPacketPool>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FindMyAdvData {
    pub payload: [u8; 31],
    pub addr: [u8; 6],
}

static RX_CHANNEL: Channel<CriticalSectionRawMutex, Vec<u8, MAX_GATT_PAYLOAD>, 40> = Channel::new();
static TX_CTRL_CH: Channel<CriticalSectionRawMutex, Vec<u8, MAX_GATT_PAYLOAD>, 8> = Channel::new();
static TX_BULK_CH: Channel<CriticalSectionRawMutex, Vec<u8, MAX_GATT_PAYLOAD>, 4> = Channel::new();

static FINDMY_ADV: BlockingMutex<CriticalSectionRawMutex, RefCell<Option<FindMyAdvData>>> =
    BlockingMutex::new(RefCell::new(None));
static BLE_RECONFIG_SIGNAL: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static BLE_RUNNER_RESET_SIGNAL: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static FAST_ADV_REQUESTED: AtomicBool = AtomicBool::new(false);
static BLE_CONNECTED: AtomicBool = AtomicBool::new(false);
static LINK_AUTHENTICATED: AtomicBool = AtomicBool::new(false);
static FINDMY_ADV_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn is_connected() -> bool {
    BLE_CONNECTED.load(Ordering::Relaxed)
}

pub fn is_authenticated() -> bool {
    LINK_AUTHENTICATED.load(Ordering::Acquire)
}

#[allow(dead_code)]
pub fn is_findmy_adv_active() -> bool {
    FINDMY_ADV_ACTIVE.load(Ordering::Acquire)
}

// Kept in .bss so large protocol / download buffers never touch the task call stack.
static PROTOCOL: Mutex<CriticalSectionRawMutex, ProtocolState> = Mutex::new(ProtocolState::new());
static RPC_REASM: Mutex<CriticalSectionRawMutex, RpcReassembler<256>> =
    Mutex::new(RpcReassembler::new());
static READ_WINDOW_BUF: Mutex<CriticalSectionRawMutex, [u8; 4096]> = Mutex::new([0u8; 4096]);

#[derive(Clone, Copy)]
struct PendingDownOpen {
    xfer_id: u8,
    path: [u8; crate::storage::MAX_PATH_LENGTH],
    path_len: usize,
    start_offset: u32,
    initial_credit: u32,
    prefer_compressed: bool,
    aborted: bool,
}

static DOWN_STATE: BlockingMutex<CriticalSectionRawMutex, RefCell<BulkDownState>> =
    BlockingMutex::new(RefCell::new(BulkDownState::idle()));
static DOWN_PENDING_OPEN: BlockingMutex<CriticalSectionRawMutex, RefCell<Option<PendingDownOpen>>> =
    BlockingMutex::new(RefCell::new(None));
static DOWN_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

static SYSINFO_INTERVAL_DS: AtomicU8 = AtomicU8::new(0);
static TELEM_CFG_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static LATEST_SYSINFO: BlockingMutex<
    CriticalSectionRawMutex,
    RefCell<Option<[u8; SYSTEM_INFO_SERIALIZED_LEN]>>,
> = BlockingMutex::new(RefCell::new(None));
static SYSINFO_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();

static BULK_DOWN_ACTIVE: AtomicBool = AtomicBool::new(false);
static BULK_UP_ACTIVE: AtomicBool = AtomicBool::new(false);
static NMEA_RESUME_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static CONN_PROFILE_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static CONN_PARAMS_UPDATED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnProfile {
    /// High-throughput mode for bulk file download / upload (7.5–15 ms, latency 0).
    Fast,
    /// Low-power idle / telemetry mode (30–45 ms, slave latency 15, timeout 4 s).
    ///
    /// - Peripheral -> Central notifications (`TELEM_SYS_INFO`, `TELEM_NMEA`, RPC responses)
    ///   ignore slave latency and fire on the next 30–45 ms event (zero extra latency).
    /// - Central -> Peripheral writes wait at most 480–720 ms (avg ~240–360 ms).
    /// - Complies with Apple BLE Accessory Design Guidelines:
    ///   `Interval Min >= 15 ms`, `Interval Min + 15 ms <= Interval Max`,
    ///   `Slave Latency <= 30`, `Interval Max * (Latency + 1) <= 2 s`,
    ///   `Interval Max * (Latency + 1) * 3 < Supervision Timeout <= 6 s`.
    PowerSave,
}

impl ConnProfile {
    fn params(self) -> RequestedConnParams {
        match self {
            ConnProfile::Fast => RequestedConnParams {
                min_connection_interval: Duration::from_micros(7500),
                max_connection_interval: Duration::from_millis(15),
                max_latency: 0,
                min_event_length: Duration::from_secs(0),
                max_event_length: Duration::from_secs(0),
                supervision_timeout: Duration::from_secs(4),
            },
            ConnProfile::PowerSave => RequestedConnParams {
                min_connection_interval: Duration::from_millis(30),
                max_connection_interval: Duration::from_millis(45),
                max_latency: 15,
                min_event_length: Duration::from_secs(0),
                max_event_length: Duration::from_secs(0),
                supervision_timeout: Duration::from_secs(4),
            },
        }
    }

    /// Check whether the actual negotiated BLE connection parameters (`raw_conn.params()`)
    /// satisfy this profile (instead of assuming a sent L2CAP/HCI request was accepted).
    fn matches(self, actual: &ConnParams) -> bool {
        match self {
            ConnProfile::Fast => {
                actual.conn_interval > Duration::from_ticks(0)
                    && actual.conn_interval <= Duration::from_millis(20)
                    && actual.peripheral_latency == 0
            }
            ConnProfile::PowerSave => {
                actual.conn_interval >= Duration::from_millis(30) && actual.peripheral_latency >= 4
            }
        }
    }
}

const FAST_PROFILE_COOLDOWN: Duration = Duration::from_secs(3);
const INITIAL_HANDSHAKE_GRACE: Duration = Duration::from_secs(2);
const CONN_PARAMS_RETRY_BACKOFF_SECS: [u64; 4] = [2, 5, 15, 30];

/// Single GATT service (Nordic UART Service). All logical channels (RPC,
/// bulk download, bulk upload, SysInfo/NMEA telemetry) multiplex over `rx`/`tx`
/// using the 3-byte `ble_mux` header so the GATT table never changes across
/// firmware versions (avoiding iOS CoreBluetooth GATT cache & Bluefy quirks).
#[gatt_service(uuid = "6e400001-b5a3-f393-e0a9-e50e24dcca9e")]
pub(crate) struct NusService {
    #[characteristic(
        uuid = "6e400002-b5a3-f393-e0a9-e50e24dcca9e",
        write,
        write_without_response,
        permissions(authenticated)
    )]
    rx: Vec<u8, MAX_GATT_PAYLOAD>,
    #[characteristic(
        uuid = "6e400003-b5a3-f393-e0a9-e50e24dcca9e",
        notify,
        permissions(authenticated)
    )]
    tx: Vec<u8, MAX_GATT_PAYLOAD>,
}

/// Standard Battery Service (0x180F) for native OS battery indicator (iOS / Windows / Android).
#[gatt_service(uuid = service::BATTERY)]
pub(crate) struct BatteryService {
    #[characteristic(uuid = characteristic::BATTERY_LEVEL, read, notify)]
    level: u8,
}

/// Standard Device Information Service (0x180A) for OS device metadata.
#[gatt_service(uuid = service::DEVICE_INFORMATION)]
pub(crate) struct DeviceInformationService {
    #[characteristic(uuid = characteristic::MANUFACTURER_NAME_STRING, read)]
    manufacturer_name: String<16>,
    #[characteristic(uuid = characteristic::MODEL_NUMBER_STRING, read)]
    model_number: String<16>,
    #[characteristic(uuid = characteristic::HARDWARE_REVISION_STRING, read)]
    hardware_revision: String<8>,
    #[characteristic(uuid = characteristic::FIRMWARE_REVISION_STRING, read)]
    firmware_revision: String<16>,
}

#[gatt_server]
pub(crate) struct Server {
    nus: NusService,
    bas: BatteryService,
    dis: DeviceInformationService,
}

pub fn init_server() -> Server<'static> {
    let name_bytes = DEVICE_NAME_STORAGE.init(format_device_name_bytes());
    ble_auth::set_device_name(*name_bytes);
    let name = core::str::from_utf8(name_bytes).unwrap_or("MGT GPS Tracker");
    defmt::info!("BLE device name: {}", name);
    let server = Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name,
        appearance: &appearance::outdoor_sports_activity::LOCATION_DISPLAY,
    }))
    .expect("GATT server init");

    let mut mfg: String<16> = String::new();
    let _ = mfg.push_str("MGT Tracker");
    let mut model: String<16> = String::new();
    let mut hw_rev: String<8> = String::new();
    match BOARD_CAPS.revision {
        BoardRevision::V1 => {
            let _ = model.push_str("Traceveil V1");
            let _ = hw_rev.push_str("v1");
        }
        BoardRevision::V2 => {
            let _ = model.push_str("Traceveil V2");
            let _ = hw_rev.push_str("v2.1");
        }
    }
    let mut fw_rev: String<16> = String::new();
    let _ = fw_rev.push_str(env!("CARGO_PKG_VERSION"));

    let _ = server.dis.manufacturer_name.set(&server, &mfg);
    let _ = server.dis.model_number.set(&server, &model);
    let _ = server.dis.hardware_revision.set(&server, &hw_rev);
    let _ = server.dis.firmware_revision.set(&server, &fw_rev);
    let initial_batt = crate::battery::latest_battery_percent();
    let _ = server.bas.level.set(&server, &initial_batt);
    server
}

fn bond_info_to_record(bond: &BondInformation) -> BleBondRecord {
    let sec_u8 = match bond.security_level {
        SecurityLevel::NoEncryption => 0,
        SecurityLevel::Encrypted => 1,
        SecurityLevel::EncryptedAuthenticated => 2,
    };
    let (has_irk, irk) = match bond.identity.irk {
        Some(k) => (true, k.to_le_bytes()),
        None => (false, [0u8; 16]),
    };
    BleBondRecord {
        addr_kind: bond.identity.addr.kind.as_raw(),
        addr: bond.identity.addr.addr.into_inner(),
        has_irk,
        irk,
        ltk: bond.ltk.to_le_bytes(),
        security_level: sec_u8,
        is_bonded: bond.is_bonded,
        seq: 0,
    }
}

fn record_to_identity(rec: &BleBondRecord) -> Identity {
    let addr = Address {
        kind: AddrKind::new(rec.addr_kind),
        addr: BdAddr::new(rec.addr),
    };
    let irk = if rec.has_irk {
        IdentityResolvingKey::from_le_bytes(rec.irk)
    } else {
        None
    };
    Identity { addr, irk }
}

fn record_to_bond_info(rec: &BleBondRecord) -> BondInformation {
    let sec = match rec.security_level {
        2 => SecurityLevel::EncryptedAuthenticated,
        1 => SecurityLevel::Encrypted,
        _ => SecurityLevel::NoEncryption,
    };
    BondInformation::new(
        record_to_identity(rec),
        LongTermKey::from_le_bytes(rec.ltk),
        sec,
        rec.is_bonded,
    )
}

async fn apply_control_cmd_idle(stack: &'static BleStack, cmd: PairingControlCmd) {
    match cmd {
        PairingControlCmd::EnterPairing => {
            // `enter_pairing_mode` already updated overlay/deadline; fast adv handled by loop.
            defmt::info!("BLE auth: entered pairing mode");
        }
        PairingControlCmd::CancelPairing => {
            ble_auth::exit_pairing_mode();
            defmt::info!("BLE auth: exited pairing mode");
        }
        PairingControlCmd::ClearBonds => {
            let (bonds, count) = crate::storage::read_ble_bonds().await;
            for rec in bonds.into_iter().take(count).flatten() {
                let _ = stack.remove_bond_information(record_to_identity(&rec));
            }
            let cleared = crate::storage::clear_ble_bonds().await;
            ble_auth::set_bond_count(0);
            ble_auth::show_bonds_cleared_toast();
            defmt::info!("BLE auth: cleared {} bonds", cleared);
        }
        PairingControlCmd::DeleteBond(idx) => {
            if let Some(removed) = crate::storage::delete_ble_bond_at(idx).await {
                let _ = stack.remove_bond_information(record_to_identity(&removed));
                let (_, count) = crate::storage::read_ble_bonds().await;
                ble_auth::set_bond_count(count);
                defmt::info!("BLE auth: deleted bond idx={}, remaining={}", idx, count);
            } else {
                defmt::warn!("BLE auth: delete bond idx={} out of range", idx);
            }
        }
    }
}

/// Load persisted FIFO bonds into `trouble-host` before advertising begins.
/// If 0 bonds exist, automatically opens the 60s boot pairing window.
pub async fn load_bonds_at_boot(stack: &'static BleStack) -> usize {
    let (bonds, count) = crate::storage::read_ble_bonds().await;
    let mut loaded = 0usize;
    for rec in bonds.into_iter().take(count).flatten() {
        let info = record_to_bond_info(&rec);
        match stack.add_bond_information(info) {
            Ok(()) => loaded += 1,
            Err(err) => defmt::warn!("BLE auth: add_bond_information failed: {:?}", err),
        }
    }
    ble_auth::set_bond_count(loaded);
    defmt::info!(
        "BLE auth: loaded {}/{} bonds from internal KV",
        loaded,
        MAX_BLE_BONDS
    );
    if loaded == 0 {
        defmt::info!(
            "BLE auth: bond table empty -> auto pairing window for {}s",
            ble_auth::PAIRING_WINDOW_SECS
        );
        ble_auth::enter_pairing_mode(ble_auth::PAIRING_WINDOW_SECS);
    }
    loaded
}

pub fn read_ficr_static_random_addr() -> [u8; 6] {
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

#[allow(dead_code)]
pub fn set_findmy_adv(data: Option<FindMyAdvData>) {
    FINDMY_ADV.lock(|cell| {
        *cell.borrow_mut() = data;
    });
    BLE_RECONFIG_SIGNAL.signal(());
}

pub fn request_fast_advertising() {
    FAST_ADV_REQUESTED.store(true, Ordering::Release);
    BLE_RECONFIG_SIGNAL.signal(());
}

#[inline]
fn is_any_bulk_active() -> bool {
    BULK_DOWN_ACTIVE.load(Ordering::Acquire) || BULK_UP_ACTIVE.load(Ordering::Acquire)
}

fn set_bulk_down_active(active: bool) {
    let was = BULK_DOWN_ACTIVE.swap(active, Ordering::AcqRel);
    if was != active {
        CONN_PROFILE_WAKE.signal(());
    }
    if was && !active && !BULK_UP_ACTIVE.load(Ordering::Acquire) {
        crate::nmea_tap_link::clear_queue();
        NMEA_RESUME_WAKE.signal(());
    }
}

fn set_bulk_up_active(active: bool) {
    let was = BULK_UP_ACTIVE.swap(active, Ordering::AcqRel);
    if was != active {
        CONN_PROFILE_WAKE.signal(());
    }
    if was && !active && !BULK_DOWN_ACTIVE.load(Ordering::Acquire) {
        crate::nmea_tap_link::clear_queue();
        NMEA_RESUME_WAKE.signal(());
    }
}

async fn push_ctrl(frame: &[u8]) {
    let mut vec: Vec<u8, MAX_GATT_PAYLOAD> = Vec::new();
    if vec.extend_from_slice(frame).is_ok() {
        TX_CTRL_CH.send(vec).await;
    }
}

async fn push_bulk(frame: &[u8]) {
    let mut vec: Vec<u8, MAX_GATT_PAYLOAD> = Vec::new();
    if vec.extend_from_slice(frame).is_ok() {
        TX_BULK_CH.send(vec).await;
    }
}

#[task]
pub async fn ble_runner_task(mut runner: Runner<'static, BleController, DefaultPacketPool>) -> ! {
    loop {
        if let Err(err) = runner.run().await {
            defmt::warn!("BLE runner error: {:?}", err);
            BLE_RUNNER_RESET_SIGNAL.signal(());
        }
    }
}

#[task]
pub async fn ble_task(stack: &'static BleStack, server: &'static Server<'static>) -> ! {
    // GAP Appearance 0x1441 (Outdoor Sports Activity | Location Display), little-endian.
    const ADV_APPEARANCE_LE: [u8; 2] = [0x41, 0x14];
    // Pairing/discoverable ADV payload: Flags = 0x06 (LE General Discoverable | BR/EDR Not Supported).
    let mut adv_buf_disc = [0u8; 31];
    let adv_len_disc = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::Unknown {
                ty: 0x19,
                data: &ADV_APPEARANCE_LE,
            },
            AdStructure::CompleteServiceUuids128(&[NUS_SERVICE_UUID_BYTES]),
        ],
        &mut adv_buf_disc,
    )
    .expect("NUS discoverable adv encode");
    // Idle non-discoverable ADV payload: Flags = 0x04 (BR/EDR Not Supported only).
    // Hides the tracker from OS Bluetooth Settings ("Add a device") while staying visible to
    // native CoreBluetooth / Android BluetoothLeScanner apps and Chrome Web BLE service filters.
    let mut adv_buf_hidden = [0u8; 31];
    let adv_len_hidden = AdStructure::encode_slice(
        &[
            AdStructure::Flags(BR_EDR_NOT_SUPPORTED),
            AdStructure::Unknown {
                ty: 0x19,
                data: &ADV_APPEARANCE_LE,
            },
            AdStructure::CompleteServiceUuids128(&[NUS_SERVICE_UUID_BYTES]),
        ],
        &mut adv_buf_hidden,
    )
    .expect("NUS non-discoverable adv encode");
    let name_bytes = format_device_name_bytes();
    let mut scan_buf = [0u8; 31];
    let scan_len = AdStructure::encode_slice(
        &[AdStructure::CompleteLocalName(&name_bytes)],
        &mut scan_buf,
    )
    .expect("NUS scan encode");

    let mut peripheral = stack.peripheral();
    let rx_handle = server.nus.rx.handle;
    let findmy_params = AdvertisementParameters {
        interval_min: Duration::from_millis(FINDMY_ADV_INTERVAL_MS),
        interval_max: Duration::from_millis(FINDMY_ADV_INTERVAL_MS),
        own_addr_kind: Some(AddrKind::RANDOM),
        ..Default::default()
    };

    let mut fast_deadline = Some(Instant::now() + Duration::from_secs(FAST_ADV_BOOT_SECS));
    load_bonds_at_boot(stack).await;

    loop {
        BLE_RECONFIG_SIGNAL.reset();
        if let Some(cmd) = ble_auth::PAIRING_CTRL.try_take() {
            apply_control_cmd_idle(stack, cmd).await;
        }
        if FAST_ADV_REQUESTED.swap(false, Ordering::AcqRel) {
            fast_deadline = Some(Instant::now() + Duration::from_secs(FAST_ADV_TRIGGER_SECS));
        }
        if let Some(pair_dl) = ble_auth::pairing_deadline() {
            fast_deadline = Some(match fast_deadline {
                Some(existing) if existing > pair_dl => existing,
                _ => pair_dl,
            });
        }

        let in_fast = match fast_deadline {
            Some(deadline) if Instant::now() < deadline => true,
            _ => {
                fast_deadline = None;
                false
            }
        };

        let nus_interval_ms = if in_fast {
            NUS_ADV_FAST_INTERVAL_MS
        } else {
            NUS_ADV_SLOW_INTERVAL_MS
        };
        let nus_tx_power = if in_fast {
            TxPower::ZerodBm
        } else {
            TxPower::Minus4dBm
        };

        let findmy_opt = FINDMY_ADV.lock(|cell| *cell.borrow());

        let (advertiser, hw_whitelist_active, discoverable_active) = {
            let _diag = crate::diag::AsyncDiagScope::enter(crate::diag::BLE_ADV);
            match stack.command(LeSetExtAdvEnable::new(false, &[])).await {
                Ok(_) => FINDMY_ADV_ACTIVE.store(false, Ordering::Release),
                Err(err) => defmt::warn!("BLE disable ext adv before reconfig failed: {:?}", err),
            }

            let pairing_mode = ble_auth::is_pairing_mode_active();
            // Hardware Filter Accept List: outside pairing mode (when >=1 bond exists),
            // drop unbonded CONNECT_IND in the nRF52840 Link Layer radio hardware without
            // waking the CPU. Bonded RPAs resolve via the hardware Resolving List first.
            let mut filter_policy = AdvFilterPolicy::Unfiltered;
            if !pairing_mode {
                let (bonds, count) = crate::storage::read_ble_bonds().await;
                let mut whitelist: Vec<Address, MAX_BLE_BONDS> = Vec::new();
                for rec in bonds.into_iter().take(count).flatten() {
                    let _ = whitelist.push(Address {
                        kind: AddrKind::new(rec.addr_kind),
                        addr: BdAddr::new(rec.addr),
                    });
                }
                if !whitelist.is_empty() {
                    match peripheral.set_filter_accept_list(&whitelist).await {
                        Ok(()) => filter_policy = AdvFilterPolicy::FilterConn,
                        Err(err) => {
                            defmt::warn!("BLE set_filter_accept_list failed: {:?}", err);
                        }
                    }
                }
            }

            let discoverable = pairing_mode;
            let adv_slice = if discoverable {
                &adv_buf_disc[..adv_len_disc]
            } else {
                &adv_buf_hidden[..adv_len_hidden]
            };

            let nus_params = AdvertisementParameters {
                interval_min: Duration::from_millis(nus_interval_ms),
                interval_max: Duration::from_millis(nus_interval_ms),
                tx_power: nus_tx_power,
                filter_policy,
                own_addr_kind: Some(AddrKind::RANDOM),
                ..Default::default()
            };

            let nus_set = AdvertisementSet {
                params: nus_params,
                data: Advertisement::ConnectableScannableUndirected {
                    adv_data: adv_slice,
                    scan_data: &scan_buf[..scan_len],
                },
                address: None,
            };

            let res = if let Some(fm) = findmy_opt {
                let sets = [
                    nus_set,
                    AdvertisementSet {
                        params: findmy_params,
                        data: Advertisement::NonconnectableNonscannableUndirected {
                            adv_data: &fm.payload,
                        },
                        address: Some(BdAddr::new(fm.addr)),
                    },
                ];
                let mut handles = AdvertisementSet::handles(&sets);
                peripheral.advertise_ext(&sets, &mut handles).await
            } else {
                let sets = [nus_set];
                let mut handles = AdvertisementSet::handles(&sets);
                peripheral.advertise_ext(&sets, &mut handles).await
            };
            (
                res,
                filter_policy == AdvFilterPolicy::FilterConn,
                discoverable,
            )
        };

        let advertiser = match advertiser {
            Ok(adv) => {
                FINDMY_ADV_ACTIVE.store(findmy_opt.is_some(), Ordering::Release);
                adv
            }
            Err(err) => {
                FINDMY_ADV_ACTIVE.store(false, Ordering::Release);
                defmt::warn!("BLE advertise_ext error: {:?}", err);
                Timer::after_secs(1).await;
                continue;
            }
        };
        defmt::debug!(
            "BLE advertise_ext active: fast={} disc={} tx={}dBm wl={} findmy={}",
            in_fast,
            discoverable_active,
            nus_tx_power as i8,
            hw_whitelist_active,
            findmy_opt.is_some()
        );

        let deadline_fut = async {
            if let Some(deadline) = fast_deadline {
                Timer::at(deadline).await;
            } else {
                core::future::pending::<()>().await;
            }
        };

        let stop_fut = async {
            let ctrl_cmd = match select3(
                BLE_RECONFIG_SIGNAL.wait(),
                ble_auth::PAIRING_CTRL.wait(),
                deadline_fut,
            )
            .await
            {
                embassy_futures::select::Either3::Second(cmd) => Some(cmd),
                _ => None,
            };
            match stack.command(LeSetExtAdvEnable::new(false, &[])).await {
                Ok(_) => FINDMY_ADV_ACTIVE.store(false, Ordering::Release),
                Err(err) => defmt::warn!("BLE disable ext adv on stop failed: {:?}", err),
            }
            if let Some(cmd) = ctrl_cmd {
                apply_control_cmd_idle(stack, cmd).await;
            }
            // Refresh pairing mode expiration so OLED returns to normal when 60s expires.
            let _ = ble_auth::is_pairing_mode_active();
            Timer::after_millis(25).await;
        };

        let conn = match select(advertiser.accept(), stop_fut).await {
            Either::First(Ok(conn)) => conn,
            Either::First(Err(err)) => {
                defmt::warn!("BLE accept error: {:?}", err);
                continue;
            }
            Either::Second(()) => continue,
        };

        let pairing_allowed = ble_auth::is_pairing_mode_active();
        if !pairing_allowed && !conn.is_bonded_peer() {
            defmt::warn!("BLE auth: rejecting unbonded peer outside pairing mode");
            conn.disconnect();
            drop(conn);
            Timer::after_millis(100).await;
            continue;
        }

        defmt::info!("BLE client connected (bonded={})", conn.is_bonded_peer());
        // Pause all advertising sets (notably FindMy Set 1) while BLE is connected.
        // Per BLE 5.x HCI spec, `LeSetAddrResolutionEnable(false)` / `LeAddDeviceToResolvingList`
        // (triggered by trouble-host on PairingComplete when a peer distributes its IRK) fails with
        // `Command Disallowed` if ANY advertising set is enabled, which would crash the HCI runner.
        // The idle advertising loop immediately re-enables FindMy Set 1 on disconnect.
        if findmy_opt.is_some() {
            match stack.command(LeSetExtAdvEnable::new(false, &[])).await {
                Ok(_) => FINDMY_ADV_ACTIVE.store(false, Ordering::Release),
                Err(err) => defmt::warn!("BLE disable FindMy Set 1 on connect failed: {:?}", err),
            }
        }
        BLE_RUNNER_RESET_SIGNAL.reset();

        let gatt_conn = match conn.with_attribute_server(server) {
            Ok(gc) => gc,
            Err(err) => {
                defmt::warn!("BLE attribute server attach error: {:?}", err);
                continue;
            }
        };

        reset_connection_state().await;
        BLE_CONNECTED.store(true, Ordering::Release);
        let init_batt = crate::battery::latest_battery_percent();
        let _ = server.bas.level.set(server, &init_batt);
        if let Err(err) = gatt_conn.raw().set_bondable(pairing_allowed) {
            defmt::warn!("BLE set_bondable({}) failed: {:?}", pairing_allowed, err);
        }

        let passkey_armed: Signal<CriticalSectionRawMutex, Option<(Instant, bool)>> = Signal::new();
        let auth_ready: Signal<CriticalSectionRawMutex, ()> = Signal::new();

        // Proactively send SMP Security Request shortly after connect when either:
        // - peer is already bonded (nudges Windows/WinRT to resume LTK encryption), or
        // - pairing mode is active (required by Windows Settings "Add Device" & WinRT WebBLE).
        let sec_req_fut = async {
            Timer::after_millis(350).await;
            let raw = gatt_conn.raw();
            let already_enc = raw.security_level().is_ok_and(|s| s.encrypted());
            if !already_enc
                && !ble_auth::is_confirm_pending()
                && (raw.is_bonded_peer() || ble_auth::is_pairing_mode_active())
            {
                defmt::info!(
                    "BLE auth: sending SMP Security Request (bonded={}, pairing={})",
                    raw.is_bonded_peer(),
                    ble_auth::is_pairing_mode_active()
                );
                if let Err(err) = raw.request_security() {
                    defmt::debug!("BLE auth: request_security skipped/err: {:?}", err);
                }
            }
            core::future::pending::<()>().await
        };

        let gatt_fut = async {
            loop {
                match gatt_conn.next().await {
                    GattConnectionEvent::Disconnected { reason } => {
                        defmt::info!("BLE disconnected: {:?}", reason);
                        break;
                    }
                    GattConnectionEvent::PassKeyConfirm(passkey) => {
                        if !ble_auth::is_pairing_mode_active() {
                            defmt::warn!(
                                "BLE auth: PassKeyConfirm outside pairing mode -> rejecting"
                            );
                            let _ = gatt_conn.pass_key_cancel();
                            Timer::after_millis(250).await;
                            break;
                        }
                        defmt::info!("BLE auth: PassKeyConfirm {}", passkey);
                        let dl = ble_auth::show_passkey_confirm(passkey.value());
                        passkey_armed.signal(Some((dl, true)));
                    }
                    GattConnectionEvent::PassKeyDisplay(passkey) => {
                        if !ble_auth::is_pairing_mode_active() {
                            defmt::warn!(
                                "BLE auth: PassKeyDisplay outside pairing mode -> rejecting"
                            );
                            let _ = gatt_conn.pass_key_cancel();
                            Timer::after_millis(250).await;
                            break;
                        }
                        defmt::info!("BLE auth: PassKeyDisplay {}", passkey);
                        let dl = ble_auth::show_passkey_display(passkey.value());
                        passkey_armed.signal(Some((dl, false)));
                    }
                    GattConnectionEvent::PairingComplete {
                        security_level,
                        bond,
                    } => {
                        passkey_armed.signal(None);
                        ble_auth::clear_confirm_pending();
                        let existing_bond = gatt_conn.raw().is_bonded_peer();
                        defmt::info!(
                            "BLE auth: PairingComplete auth={} bonded={} existing_bond={}",
                            security_level.authenticated(),
                            bond.is_some(),
                            existing_bond
                        );
                        if !security_level.authenticated() {
                            defmt::warn!("BLE auth: rejecting unauthenticated pairing");
                            ble_auth::show_pairing_result(
                                false,
                                ble_auth::bond_count() as usize,
                                false,
                                PairingResultReason::Rejected,
                            );
                            gatt_conn.raw().disconnect();
                            break;
                        }
                        // When an already-bonded peer re-encrypts with its stored LTK after
                        // `request_security()` while `set_bondable(false)` (outside pairing mode),
                        // trouble-host finishes its peripheral SMP FSM with `bond: None`.
                        if bond.is_none() && existing_bond {
                            defmt::info!("BLE auth: bonded peer re-encrypted cleanly");
                            LINK_AUTHENTICATED.store(true, Ordering::Release);
                            auth_ready.signal(());
                            CONN_PROFILE_WAKE.signal(());
                            continue;
                        }
                        let Some(bond_info) = bond else {
                            defmt::warn!("BLE auth: rejecting non-bonded pairing");
                            ble_auth::show_pairing_result(
                                false,
                                ble_auth::bond_count() as usize,
                                false,
                                PairingResultReason::Rejected,
                            );
                            gatt_conn.raw().disconnect();
                            break;
                        };
                        // Mark authenticated before flash KV write so immediate post-pairing
                        // OP_HELLO frames are never dropped while NVMC writes complete.
                        LINK_AUTHENTICATED.store(true, Ordering::Release);
                        auth_ready.signal(());
                        CONN_PROFILE_WAKE.signal(());
                        let rec = bond_info_to_record(&bond_info);
                        if let Some(outcome) = crate::storage::upsert_ble_bond_fifo(rec).await {
                            if let Some(evicted) = outcome.evicted {
                                defmt::info!(
                                    "BLE auth: FIFO evicted oldest bond seq={}",
                                    evicted.seq
                                );
                                let _ = stack.remove_bond_information(record_to_identity(&evicted));
                            }
                            ble_auth::show_pairing_result(
                                true,
                                outcome.count,
                                outcome.evicted.is_some(),
                                PairingResultReason::Ok,
                            );
                        } else {
                            defmt::warn!("BLE auth: failed to persist bond in KV");
                            ble_auth::show_pairing_result(
                                true,
                                ble_auth::bond_count() as usize,
                                false,
                                PairingResultReason::Ok,
                            );
                        }
                    }
                    GattConnectionEvent::PairingFailed(err) => {
                        passkey_armed.signal(None);
                        ble_auth::clear_confirm_pending();
                        defmt::warn!("BLE auth: PairingFailed: {:?}", err);
                        if ble_auth::is_pairing_mode_active() {
                            ble_auth::show_pairing_result(
                                false,
                                ble_auth::bond_count() as usize,
                                false,
                                PairingResultReason::Failed,
                            );
                        }
                        break;
                    }
                    GattConnectionEvent::BondLost => {
                        if ble_auth::is_pairing_mode_active() {
                            defmt::info!(
                                "BLE auth: peer BondLost in pairing mode -> allow re-pair"
                            );
                            let _ = gatt_conn.raw().set_bondable(true);
                        } else {
                            defmt::warn!(
                                "BLE auth: peer BondLost outside pairing mode -> disconnecting"
                            );
                            gatt_conn.raw().disconnect();
                            break;
                        }
                    }
                    GattConnectionEvent::Encrypted { security_level, .. } => {
                        if security_level.authenticated() {
                            defmt::info!("BLE auth: link encrypted & authenticated");
                            LINK_AUTHENTICATED.store(true, Ordering::Release);
                            auth_ready.signal(());
                            CONN_PROFILE_WAKE.signal(());
                        } else {
                            defmt::warn!("BLE auth: encrypted without MITM auth -> disconnecting");
                            break;
                        }
                    }
                    GattConnectionEvent::Gatt { event } => match event {
                        GattEvent::Write(write_ev) => {
                            let handle = write_ev.handle();
                            let mut payload = Vec::<u8, MAX_GATT_PAYLOAD>::new();
                            write_ev.with_data(|_, data| {
                                let _ = payload.extend_from_slice(data);
                            });
                            if let Ok(reply) = write_ev.accept() {
                                reply.send().await;
                            }
                            let link_auth = LINK_AUTHENTICATED.load(Ordering::Acquire)
                                || gatt_conn
                                    .raw()
                                    .security_level()
                                    .is_ok_and(|s| s.authenticated());
                            if handle == rx_handle
                                && link_auth
                                && !payload.is_empty()
                                && RX_CHANNEL.try_send(payload).is_err()
                            {
                                defmt::warn!("BLE RX_CHANNEL full; dropping incoming frame");
                            }
                        }
                        other => {
                            if let Ok(reply) = other.accept() {
                                reply.send().await;
                            }
                        }
                    },
                    GattConnectionEvent::ConnectionParamsUpdated {
                        conn_interval,
                        peripheral_latency,
                        supervision_timeout,
                    } => {
                        defmt::info!(
                            "BLE conn params updated: interval={}us lat={} timeout={}ms",
                            conn_interval.as_micros(),
                            peripheral_latency,
                            supervision_timeout.as_millis()
                        );
                        CONN_PARAMS_UPDATED.signal(());
                    }
                    _ => {}
                }
            }
        };

        let passkey_action_fut = async {
            let mut active: Option<(Instant, bool)> = None;
            loop {
                let Some((dl, allow_confirm)) = active else {
                    active = passkey_armed.wait().await;
                    continue;
                };
                match select3(
                    ble_auth::PAIRING_USER_ACTION.wait(),
                    Timer::at(dl),
                    passkey_armed.wait(),
                )
                .await
                {
                    embassy_futures::select::Either3::First(PairingUserAction::Confirm) => {
                        if allow_confirm {
                            defmt::info!("BLE auth: user confirmed passkey via button");
                            ble_auth::clear_confirm_pending();
                            let _ = gatt_conn.pass_key_confirm();
                            active = None;
                        }
                    }
                    embassy_futures::select::Either3::First(PairingUserAction::Cancel) => {
                        defmt::info!("BLE auth: user canceled passkey via button");
                        ble_auth::clear_confirm_pending();
                        let _ = gatt_conn.pass_key_cancel();
                        ble_auth::show_pairing_result(
                            false,
                            ble_auth::bond_count() as usize,
                            false,
                            PairingResultReason::Canceled,
                        );
                        active = None;
                    }
                    embassy_futures::select::Either3::Second(()) => {
                        defmt::warn!("BLE auth: passkey confirmation timed out");
                        ble_auth::clear_confirm_pending();
                        let _ = gatt_conn.pass_key_cancel();
                        ble_auth::show_pairing_result(
                            false,
                            ble_auth::bond_count() as usize,
                            false,
                            PairingResultReason::Timeout,
                        );
                        active = None;
                    }
                    embassy_futures::select::Either3::Third(next) => {
                        active = next;
                    }
                }
            }
        };

        let ctrl_conn_fut = async {
            loop {
                let cmd = ble_auth::PAIRING_CTRL.wait().await;
                match cmd {
                    PairingControlCmd::ClearBonds | PairingControlCmd::DeleteBond(_) => {
                        // Re-post so the idle loop executes it after disconnect (idle resolving list).
                        ble_auth::PAIRING_CTRL.signal(cmd);
                        defmt::info!("BLE auth: disconnecting to apply bond mutation");
                        break;
                    }
                    PairingControlCmd::EnterPairing => {
                        let _ = gatt_conn.raw().set_bondable(true);
                    }
                    PairingControlCmd::CancelPairing => {
                        ble_auth::exit_pairing_mode();
                        let _ = gatt_conn.raw().set_bondable(false);
                    }
                }
            }
        };

        let rx_fut = async {
            loop {
                let data = RX_CHANNEL.receive().await;
                let att_mtu = gatt_conn.raw().att_mtu();
                let max_payload = effective_max_gatt_payload(att_mtu);
                dispatch_rx_frame(&data, att_mtu, max_payload).await;
            }
        };

        let bulk_down_fut = async {
            loop {
                DOWN_WAKE.wait().await;
                process_pending_down_open().await;
                run_bulk_down_step(&gatt_conn).await;
            }
        };

        let telem_ticker_fut = async {
            loop {
                let interval_ds = SYSINFO_INTERVAL_DS.load(Ordering::Acquire);
                if interval_ds == 0 {
                    TELEM_CFG_WAKE.wait().await;
                    continue;
                }
                let mut snap = [0u8; SYSTEM_INFO_SERIALIZED_LEN];
                let _ = snapshot_sys_info(&mut snap).await;
                LATEST_SYSINFO.lock(|cell| {
                    *cell.borrow_mut() = Some(snap);
                });
                SYSINFO_READY.signal(());
                let period = Duration::from_millis((interval_ds as u64) * 100);
                let _ = select(Timer::after(period), TELEM_CFG_WAKE.wait()).await;
            }
        };

        // Single TX arbitrator: strict priority P1 (CTRL) > P2 (BULK_DOWN) > P3 (SysInfo) > P4 (NMEA).
        let tx_fut = async {
            let mut nmea_buf = [0u8; crate::gnss::nmea_tap::TAP_FRAME_MAX];
            loop {
                // P1: Drain every pending control/RPC/credit frame first.
                while let Ok(frame) = TX_CTRL_CH.try_receive() {
                    let _ = notify_with_backpressure(&gatt_conn, server, &frame).await;
                }

                // P2: Send one bulk download frame, then loop back so P1 can preempt immediately.
                if let Ok(frame) = TX_BULK_CH.try_receive() {
                    let _ = notify_with_backpressure(&gatt_conn, server, &frame).await;
                    continue;
                }

                // P3: Latest SysInfo push (small 66 B packet; allowed even during bulk).
                let sysinfo_opt = LATEST_SYSINFO.lock(|cell| cell.borrow_mut().take());
                if let Some(snap) = sysinfo_opt {
                    let max_payload = effective_max_gatt_payload(gatt_conn.raw().att_mtu());
                    send_telem_fragmented(&gatt_conn, server, TELEM_SYS_INFO, &snap, max_payload)
                        .await;
                    continue;
                }

                // P4: NMEA sentences (paused while bulk download/upload is active).
                if !is_any_bulk_active()
                    && let Some(len) = crate::nmea_tap_link::pop_into(&mut nmea_buf)
                {
                    let max_payload = effective_max_gatt_payload(gatt_conn.raw().att_mtu());
                    send_nmea_chunked(&gatt_conn, server, &nmea_buf[..len], max_payload).await;
                    continue;
                }

                // Nothing immediately ready: park on all TX sources.
                let nmea_wait = async {
                    if is_any_bulk_active() {
                        NMEA_RESUME_WAKE.wait().await;
                    } else {
                        select(crate::nmea_tap_link::wait(), NMEA_RESUME_WAKE.wait()).await;
                    }
                };
                match select4(
                    TX_CTRL_CH.receive(),
                    TX_BULK_CH.receive(),
                    SYSINFO_READY.wait(),
                    nmea_wait,
                )
                .await
                {
                    Either4::First(frame) => {
                        let _ = notify_with_backpressure(&gatt_conn, server, &frame).await;
                    }
                    Either4::Second(frame) => {
                        let _ = notify_with_backpressure(&gatt_conn, server, &frame).await;
                    }
                    Either4::Third(()) | Either4::Fourth(()) => {}
                }
            }
        };

        let link_opt_fut = async {
            // Keep zero slave latency during LESC pairing / encryption setup.
            if !LINK_AUTHENTICATED.load(Ordering::Acquire) {
                auth_ready.wait().await;
            }
            let _ = select(Timer::after_millis(600), CONN_PROFILE_WAKE.wait()).await;
            let raw_conn = gatt_conn.raw();
            let _ = with_timeout(
                Duration::from_millis(500),
                raw_conn.update_data_length(stack, 251, 2120),
            )
            .await;
            let _ = with_timeout(
                Duration::from_millis(500),
                raw_conn.set_phy(stack, PhyKind::Le2M),
            )
            .await;

            // Let initial HELLO / GET_SYS_INFO / LIST_DIR handshake finish at the host's
            // default zero-latency interval unless a bulk transfer already started.
            if !is_any_bulk_active() {
                let _ = select(
                    Timer::after(INITIAL_HANDSHAKE_GRACE),
                    CONN_PROFILE_WAKE.wait(),
                )
                .await;
            }

            let mut prev_target: Option<ConnProfile> = None;
            let mut retry_step: usize = 0;
            loop {
                let target = if is_any_bulk_active() {
                    ConnProfile::Fast
                } else {
                    if prev_target == Some(ConnProfile::Fast) {
                        let _ = select(
                            Timer::after(FAST_PROFILE_COOLDOWN),
                            CONN_PROFILE_WAKE.wait(),
                        )
                        .await;
                        if is_any_bulk_active() {
                            continue;
                        }
                    }
                    ConnProfile::PowerSave
                };

                if prev_target != Some(target) {
                    retry_step = 0;
                    prev_target = Some(target);
                }

                let actual = raw_conn.params();
                if target.matches(&actual) {
                    retry_step = 0;
                    // Park until bulk state changes OR the peer autonomously updates conn params.
                    let _ = select(CONN_PROFILE_WAKE.wait(), CONN_PARAMS_UPDATED.wait()).await;
                    continue;
                }

                // Clear any stale update event before issuing a fresh request.
                CONN_PARAMS_UPDATED.reset();
                let req = target.params();
                let sent_ok = matches!(
                    with_timeout(
                        Duration::from_millis(1500),
                        raw_conn.update_connection_params(stack, &req),
                    )
                    .await,
                    Ok(Ok(()))
                );

                if sent_ok {
                    // Wait for the peer's ConnectionParamsUpdated event (or timeout / bulk flip).
                    let _ = select3(
                        CONN_PARAMS_UPDATED.wait(),
                        Timer::after_secs(2),
                        CONN_PROFILE_WAKE.wait(),
                    )
                    .await;
                }

                // Abort immediately if bulk state flipped while negotiating.
                let desired_now = if is_any_bulk_active() {
                    ConnProfile::Fast
                } else {
                    ConnProfile::PowerSave
                };
                if desired_now != target {
                    continue;
                }

                let after = raw_conn.params();
                if target.matches(&after) {
                    retry_step = 0;
                    defmt::info!(
                        "BLE conn profile active: fast={} interval={}us lat={}",
                        target == ConnProfile::Fast,
                        after.conn_interval.as_micros(),
                        after.peripheral_latency
                    );
                    let _ = select(CONN_PROFILE_WAKE.wait(), CONN_PARAMS_UPDATED.wait()).await;
                } else {
                    let wait_s = CONN_PARAMS_RETRY_BACKOFF_SECS
                        [retry_step.min(CONN_PARAMS_RETRY_BACKOFF_SECS.len() - 1)];
                    retry_step = retry_step.saturating_add(1);
                    defmt::warn!(
                        "BLE conn profile not yet applied (want fast={}, sent_ok={}, actual={}us lat={}); retry in {}s",
                        target == ConnProfile::Fast,
                        sent_ok,
                        after.conn_interval.as_micros(),
                        after.peripheral_latency,
                        wait_s
                    );
                    let _ = select3(
                        Timer::after_secs(wait_s),
                        CONN_PROFILE_WAKE.wait(),
                        CONN_PARAMS_UPDATED.wait(),
                    )
                    .await;
                }
            }
        };

        let bas_notify_fut = async {
            loop {
                let pct = crate::battery::wait_battery_percent_changed().await;
                let _ = server.bas.level.notify(&gatt_conn, &pct, true).await;
            }
        };

        let _ = select4(
            select3(gatt_fut, ctrl_conn_fut, BLE_RUNNER_RESET_SIGNAL.wait()),
            select3(passkey_action_fut, sec_req_fut, bas_notify_fut),
            select(rx_fut, bulk_down_fut),
            select3(tx_fut, telem_ticker_fut, link_opt_fut),
        )
        .await;

        reset_connection_state().await;
        fast_deadline = Some(Instant::now() + Duration::from_secs(FAST_ADV_TRIGGER_SECS));
    }
}

async fn reset_connection_state() {
    BLE_CONNECTED.store(false, Ordering::Release);
    LINK_AUTHENTICATED.store(false, Ordering::Release);
    ble_auth::clear_confirm_pending();
    RX_CHANNEL.clear();
    TX_CTRL_CH.clear();
    TX_BULK_CH.clear();
    SYSINFO_INTERVAL_DS.store(0, Ordering::Release);
    LATEST_SYSINFO.lock(|cell| {
        *cell.borrow_mut() = None;
    });
    DOWN_STATE.lock(|cell| {
        cell.borrow_mut().clear();
    });
    DOWN_PENDING_OPEN.lock(|cell| {
        *cell.borrow_mut() = None;
    });
    BULK_DOWN_ACTIVE.store(false, Ordering::Release);
    BULK_UP_ACTIVE.store(false, Ordering::Release);
    CONN_PROFILE_WAKE.reset();
    CONN_PARAMS_UPDATED.reset();
    {
        let mut reasm = RPC_REASM.lock().await;
        reasm.reset();
    }
    {
        let mut protocol = PROTOCOL.lock().await;
        protocol.reset();
    }
    crate::nmea_tap_link::disable();
    let _ = crate::gnss::clear_nmea_tap().await;
    crate::storage::reset_transfer_state().await;
}

async fn dispatch_rx_frame(raw: &[u8], att_mtu: u16, max_payload: usize) {
    let Some((hdr, payload)) = decode_frame(raw) else {
        return;
    };

    match hdr.ch {
        CH_RPC => {
            let mut assembled = [0u8; 256];
            let assembled_len = {
                let mut reasm = RPC_REASM.lock().await;
                match reasm.push(hdr, payload) {
                    ReassembleOutcome::NeedMore => return,
                    ReassembleOutcome::Complete(n) => {
                        assembled[..n].copy_from_slice(reasm.buffer(n));
                        n
                    }
                    ReassembleOutcome::Error(code) => {
                        let mut err = [0u8; MAX_GATT_PAYLOAD];
                        if let Some(n) =
                            encode_err_frame(CH_RPC, FLAG_RESP, hdr.op, hdr.seq, code, &mut err)
                        {
                            push_ctrl(&err[..n]).await;
                        }
                        return;
                    }
                }
            };
            let effect = {
                let mut proto = PROTOCOL.lock().await;
                proto
                    .handle_rpc(
                        hdr,
                        &assembled[..assembled_len],
                        att_mtu,
                        max_payload,
                        async |frame| push_ctrl(frame).await,
                    )
                    .await
            };
            if let RpcEffect::SetSysInfoIntervalDs(ds) = effect {
                SYSINFO_INTERVAL_DS.store(ds, Ordering::Release);
                TELEM_CFG_WAKE.signal(());
            }
        }
        CH_BULK_DOWN => {
            handle_bulk_down_cmd(hdr, payload).await;
        }
        CH_BULK_UP => {
            let mut proto = PROTOCOL.lock().await;
            proto
                .handle_bulk_up(hdr, payload, max_payload, async |frame| {
                    push_ctrl(frame).await
                })
                .await;
            set_bulk_up_active(proto.is_upload_active());
        }
        _ => {
            let mut err = [0u8; MAX_GATT_PAYLOAD];
            if let Some(n) = encode_err_frame(
                hdr.ch,
                FLAG_RESP,
                hdr.op,
                hdr.seq,
                ERR_UNSUPPORTED,
                &mut err,
            ) {
                push_ctrl(&err[..n]).await;
            }
        }
    }
}

async fn handle_bulk_down_cmd(hdr: FrameHeader, payload: &[u8]) {
    let mut frame = [0u8; MAX_GATT_PAYLOAD];
    match hdr.op {
        DOWN_OPEN => {
            let Some(req) = parse_down_open(payload) else {
                if let Some(n) = encode_err_frame(
                    CH_BULK_DOWN,
                    FLAG_RESP,
                    DOWN_OPEN,
                    hdr.seq,
                    ERR_INVALID_ARG,
                    &mut frame,
                ) {
                    push_ctrl(&frame[..n]).await;
                }
                return;
            };
            if req.path.len() > crate::storage::MAX_PATH_LENGTH {
                if let Some(n) = encode_err_frame(
                    CH_BULK_DOWN,
                    FLAG_RESP,
                    DOWN_OPEN,
                    hdr.seq,
                    ERR_INVALID_ARG,
                    &mut frame,
                ) {
                    push_ctrl(&frame[..n]).await;
                }
                return;
            }
            let already_active = DOWN_STATE.lock(|cell| cell.borrow().active)
                || DOWN_PENDING_OPEN.lock(|cell| cell.borrow().is_some());
            if already_active {
                if let Some(n) = encode_err_frame(
                    CH_BULK_DOWN,
                    FLAG_RESP,
                    DOWN_OPEN,
                    hdr.seq,
                    ERR_BUSY,
                    &mut frame,
                ) {
                    push_ctrl(&frame[..n]).await;
                }
                return;
            }
            // Hand file open / on-demand compression off to `bulk_down_fut` so `rx_fut`
            // never blocks during compaction and remains responsive to RPCs & `DOWN_ABORT`.
            let mut path = [0u8; crate::storage::MAX_PATH_LENGTH];
            let path_len = req.path.len();
            path[..path_len].copy_from_slice(req.path);
            DOWN_PENDING_OPEN.lock(|cell| {
                *cell.borrow_mut() = Some(PendingDownOpen {
                    xfer_id: hdr.seq,
                    path,
                    path_len,
                    start_offset: req.start_offset,
                    initial_credit: req.initial_credit,
                    prefer_compressed: req.prefer_compressed,
                    aborted: false,
                });
            });
            // Switch BLE to ConnProfile::Fast *before* opening / on-demand compressing
            // so connection-parameter negotiation overlaps with compression for free.
            set_bulk_down_active(true);
            DOWN_WAKE.signal(());
        }
        DOWN_CREDIT => {
            if let Some(add_bytes) = parse_down_credit(payload) {
                let updated =
                    DOWN_STATE.lock(|cell| cell.borrow_mut().add_credit(hdr.seq, add_bytes));
                if updated {
                    DOWN_WAKE.signal(());
                }
            }
        }
        DOWN_ABORT => {
            let aborted_pending = DOWN_PENDING_OPEN.lock(|cell| {
                if let Some(ref mut pending) = *cell.borrow_mut()
                    && pending.xfer_id == hdr.seq
                {
                    pending.aborted = true;
                    true
                } else {
                    false
                }
            });
            if aborted_pending {
                DOWN_WAKE.signal(());
                return;
            }
            let was_active = DOWN_STATE.lock(|cell| cell.borrow_mut().request_abort(hdr.seq));
            if was_active {
                DOWN_WAKE.signal(());
            } else {
                // Already idle: acknowledge abort immediately so host never hangs.
                if let Some(n) = encode_frame(
                    FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, hdr.seq),
                    &[],
                    &mut frame,
                ) {
                    push_ctrl(&frame[..n]).await;
                }
            }
        }
        _ => {
            if let Some(n) = encode_err_frame(
                CH_BULK_DOWN,
                FLAG_RESP,
                hdr.op,
                hdr.seq,
                ERR_UNSUPPORTED,
                &mut frame,
            ) {
                push_ctrl(&frame[..n]).await;
            }
        }
    }
}

async fn process_pending_down_open() {
    let Some(pending) = DOWN_PENDING_OPEN.lock(|cell| *cell.borrow()) else {
        return;
    };
    let mut frame = [0u8; MAX_GATT_PAYLOAD];
    if pending.aborted {
        DOWN_PENDING_OPEN.lock(|cell| {
            *cell.borrow_mut() = None;
        });
        set_bulk_down_active(false);
        if let Some(n) = encode_frame(
            FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, pending.xfer_id),
            &[],
            &mut frame,
        ) {
            push_ctrl(&frame[..n]).await;
        }
        return;
    }

    let path = &pending.path[..pending.path_len];
    let opened = if pending.prefer_compressed {
        crate::storage::open_file_compressed(path).await
    } else {
        crate::storage::open_file(path).await.map(|sz| (sz, false))
    };

    let aborted_during_open = DOWN_PENDING_OPEN.lock(|cell| {
        let was_aborted = cell.borrow().as_ref().is_some_and(|p| p.aborted);
        *cell.borrow_mut() = None;
        was_aborted
    });

    if aborted_during_open {
        if opened.is_some() {
            let _ = crate::storage::close_file().await;
        }
        set_bulk_down_active(false);
        if let Some(n) = encode_frame(
            FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, pending.xfer_id),
            &[],
            &mut frame,
        ) {
            push_ctrl(&frame[..n]).await;
        }
        return;
    }

    let Some((total_size, is_compressed)) = opened else {
        set_bulk_down_active(false);
        if let Some(n) = encode_err_frame(
            CH_BULK_DOWN,
            FLAG_RESP,
            DOWN_OPEN,
            pending.xfer_id,
            ERR_NOT_FOUND,
            &mut frame,
        ) {
            push_ctrl(&frame[..n]).await;
        }
        return;
    };

    let mut rsp = [0u8; 5];
    rsp[0..4].copy_from_slice(&total_size.to_le_bytes());
    rsp[4] = if is_compressed {
        DOWN_FLAG_PREFER_COMPRESSED
    } else {
        0
    };
    if let Some(n) = encode_frame(
        FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_OPEN, pending.xfer_id),
        &rsp,
        &mut frame,
    ) {
        push_ctrl(&frame[..n]).await;
    }

    DOWN_STATE.lock(|cell| {
        cell.borrow_mut().start(
            pending.xfer_id,
            pending.start_offset,
            total_size,
            pending.initial_credit,
        );
    });
}

async fn run_bulk_down_step(gatt_conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    let mut page_buf = READ_WINDOW_BUF.lock().await;
    let mut frame = [0u8; MAX_GATT_PAYLOAD];

    loop {
        let state = DOWN_STATE.lock(|cell| *cell.borrow());
        if !state.active {
            set_bulk_down_active(false);
            return;
        }
        if state.aborted {
            let xfer_id = state.xfer_id;
            TX_BULK_CH.clear();
            let _ = crate::storage::close_file().await;
            DOWN_STATE.lock(|cell| cell.borrow_mut().clear());
            set_bulk_down_active(false);
            if let Some(n) = encode_frame(
                FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, xfer_id),
                &[],
                &mut frame,
            ) {
                push_ctrl(&frame[..n]).await;
            }
            return;
        }

        // Empty file or start_offset already at EOF: emit terminal 0-byte FIN immediately.
        if state.offset >= state.total_size {
            if let Some(n) =
                encode_down_data_frame(state.xfer_id, FLAG_FIN, state.offset, &[], &mut frame)
            {
                push_bulk(&frame[..n]).await;
            }
            let _ = crate::storage::close_file().await;
            DOWN_STATE.lock(|cell| cell.borrow_mut().clear());
            set_bulk_down_active(false);
            return;
        }

        if state.credit == 0 {
            return;
        }

        let remaining_file = (state.total_size - state.offset) as usize;
        let want = cmp::min(
            cmp::min(state.credit as usize, remaining_file),
            page_buf.len(),
        );
        let mut filled = 0usize;
        let mut read_err = false;
        let mut eof = false;

        while filled < want {
            let read_off = state.offset + filled as u32;
            match crate::storage::read_file(read_off, &mut page_buf[filled..want]).await {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => {
                    let take = n.min(want - filled);
                    if take == 0 {
                        eof = true;
                        break;
                    }
                    filled += take;
                }
                Err(()) => {
                    read_err = true;
                    break;
                }
            }
        }

        if read_err {
            if let Some(n) = encode_err_frame(
                CH_BULK_DOWN,
                FLAG_FIN,
                DOWN_DATA,
                state.xfer_id,
                ERR_STORAGE,
                &mut frame,
            ) {
                push_bulk(&frame[..n]).await;
            }
            let _ = crate::storage::close_file().await;
            DOWN_STATE.lock(|cell| cell.borrow_mut().clear());
            set_bulk_down_active(false);
            return;
        }

        if filled == 0 {
            if let Some(n) =
                encode_down_data_frame(state.xfer_id, FLAG_FIN, state.offset, &[], &mut frame)
            {
                push_bulk(&frame[..n]).await;
            }
            let _ = crate::storage::close_file().await;
            DOWN_STATE.lock(|cell| cell.borrow_mut().clear());
            set_bulk_down_active(false);
            return;
        }

        let max_payload = effective_max_gatt_payload(gatt_conn.raw().att_mtu());
        let chunk_cap = max_payload
            .saturating_sub(DOWN_FRAME_OVERHEAD)
            .clamp(1, DOWN_MAX_CHUNK_DATA);
        let is_final_batch = eof || (state.offset + filled as u32 >= state.total_size);

        let mut pos = 0usize;
        while pos < filled {
            // Check abort before every single packet so cancel reacts in < 1 packet.
            let aborted = DOWN_STATE.lock(|cell| cell.borrow().aborted);
            if aborted {
                break;
            }
            let take = (filled - pos).min(chunk_cap);
            let is_last = pos + take == filled;
            let flags = if is_final_batch && is_last {
                FLAG_FIN
            } else {
                0
            };
            let pkt_offset = state.offset + pos as u32;
            if let Some(n) = encode_down_data_frame(
                state.xfer_id,
                flags,
                pkt_offset,
                &page_buf[pos..pos + take],
                &mut frame,
            ) {
                push_bulk(&frame[..n]).await;
            }
            pos += take;
            DOWN_STATE.lock(|cell| {
                let mut st = cell.borrow_mut();
                st.offset = st.offset.saturating_add(take as u32);
                st.credit = st.credit.saturating_sub(take as u32);
            });
        }

        let post = DOWN_STATE.lock(|cell| *cell.borrow());
        if post.aborted {
            continue; // Top of loop closes file and sends DOWN_ABORT RESP.
        }
        if is_final_batch {
            let _ = crate::storage::close_file().await;
            DOWN_STATE.lock(|cell| cell.borrow_mut().clear());
            set_bulk_down_active(false);
            return;
        }
    }
}

async fn send_telem_fragmented(
    gatt_conn: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
    op: u8,
    data: &[u8],
    max_payload: usize,
) {
    let chunk_cap = max_payload
        .saturating_sub(MUX_HDR_LEN)
        .clamp(1, ble_mux::MAX_MUX_PAYLOAD);
    let mut raw = [0u8; MAX_GATT_PAYLOAD];
    let mut offset = 0usize;
    while offset < data.len() {
        let end = (offset + chunk_cap).min(data.len());
        let flags = if end < data.len() { FLAG_MORE } else { 0 };
        if let Some(n) = encode_frame(
            FrameHeader::new(CH_TELEM, flags, op, 0),
            &data[offset..end],
            &mut raw,
        ) {
            let mut vec: Vec<u8, MAX_GATT_PAYLOAD> = Vec::new();
            if vec.extend_from_slice(&raw[..n]).is_ok()
                && notify_with_backpressure(gatt_conn, server, &vec)
                    .await
                    .is_err()
            {
                break;
            }
        }
        offset = end;
    }
}

async fn send_nmea_chunked(
    gatt_conn: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
    line: &[u8],
    max_payload: usize,
) {
    let chunk_cap = max_payload
        .saturating_sub(MUX_HDR_LEN)
        .clamp(1, ble_mux::MAX_MUX_PAYLOAD);
    let mut raw = [0u8; MAX_GATT_PAYLOAD];
    let mut offset = 0usize;
    while offset < line.len() {
        let end = (offset + chunk_cap).min(line.len());
        if let Some(n) = encode_frame(
            FrameHeader::new(CH_TELEM, 0, TELEM_NMEA, 0),
            &line[offset..end],
            &mut raw,
        ) {
            let mut vec: Vec<u8, MAX_GATT_PAYLOAD> = Vec::new();
            if vec.extend_from_slice(&raw[..n]).is_ok()
                && notify_with_backpressure(gatt_conn, server, &vec)
                    .await
                    .is_err()
            {
                break;
            }
        }
        offset = end;
    }
}

async fn notify_with_backpressure(
    gatt_conn: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
    chunk: &Vec<u8, MAX_GATT_PAYLOAD>,
) -> Result<(), ()> {
    match crate::ble_tx::notify_with_backpressure(async || {
        server.nus.tx.notify(gatt_conn, chunk, false).await
    })
    .await
    {
        Ok(_) => Ok(()),
        Err(err) if crate::ble_tx::is_transient_notify_error(&err) => {
            defmt::warn!("BLE notify backpressure timeout: {:?}", err);
            Err(())
        }
        Err(err) => {
            defmt::warn!("BLE notify failed: {:?}", err);
            Err(())
        }
    }
}

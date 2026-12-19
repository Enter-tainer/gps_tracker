use core::cell::{Cell, RefCell};
use core::cmp::Ordering;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

use embassy_embedded_hal::SetConfig;
use embassy_futures::select::{select, Either};
use embassy_futures::yield_now;
use embassy_nrf::gpio::Output;
use embassy_nrf::spim::{self, Spim};
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, ThreadModeRawMutex};
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::mutex::{Mutex, MutexGuard};
use embassy_sync::signal::Signal;
use embassy_time::{Delay, Instant, Timer};
use embedded_hal::spi::{Operation, SpiBus, SpiDevice};
use embedded_sdmmc::{
    DirEntry, Error, Mode, RawDirectory, RawFile, RawVolume, SdCard, ShortFileName, TimeSource,
    Timestamp, VolumeIdx, VolumeManager,
};
use gpsl0_core::stream::StreamingEncoderV3;
use libm::{round, roundf};
use static_cell::ConstStaticCell;

use super::gpsl0_compact::{
    compact_gpz_file_with_ext, compact_gpz_snapshot_to_tmp, should_compact_on_demand, CompactFs,
    COMP_DL_TMP,
};
use super::gpz::format_track_cpath;
use super::nor_w25q128::NorError;

// Max open: 6 dirs (root + listing + ensure_log_directory peak + margin), 4 files, 1 volume
type SdVolumeManager = VolumeManager<SdCard<SdSpiDevice, Delay>, GpsTimeSource, 6, 4, 1>;

static GPSL0_ENCODER: ConstStaticCell<StreamingEncoderV3> =
    ConstStaticCell::new(StreamingEncoderV3::new_unconfigured());
static SD_LOG_CACHE: ConstStaticCell<[u8; CACHE_SIZE]> = ConstStaticCell::new([0u8; CACHE_SIZE]);
static COMPACT_READ_BUF: ConstStaticCell<[u8; 4096]> = ConstStaticCell::new([0u8; 4096]);
static COMPACT_STAGE_BUF: ConstStaticCell<[u8; 4096]> = ConstStaticCell::new([0u8; 4096]);
static TODAY_YMD_PACKED: AtomicU32 = AtomicU32::new(0);
static COMPACT_SIGNAL: Signal<CriticalSectionRawMutex, ()> = Signal::new();

#[derive(Clone)]
struct DlCacheEntry {
    src_cpath: [u8; MAX_PATH_LENGTH + 4],
    src_cpath_len: usize,
    ymd: Option<(u16, u8, u8)>,
    src_size: u32,
    out_size: u32,
}

struct OnDemandReq {
    req_id: u32,
    src_cpath: [u8; MAX_PATH_LENGTH + 4],
    src_cpath_len: usize,
    snapshot_len: u32,
    ymd: (u16, u8, u8),
}

struct OnDemandResp {
    req_id: u32,
    result: Result<u32, NorError>,
}

static ON_DEMAND_REQ_ID: AtomicU32 = AtomicU32::new(1);
static ON_DEMAND_REQ: Signal<CriticalSectionRawMutex, OnDemandReq> = Signal::new();
static ON_DEMAND_RESP: Signal<CriticalSectionRawMutex, OnDemandResp> = Signal::new();
const SD_DL_TMP_FAT: &str = "_DL.GL0";

#[inline]
fn pack_ymd(y: u16, m: u8, d: u8) -> u32 {
    ((y as u32) << 16) | ((m as u32) << 8) | (d as u32)
}

#[inline]
fn unpack_ymd(v: u32) -> Option<(u16, u8, u8)> {
    if v == 0 {
        return None;
    }
    Some(((v >> 16) as u16, ((v >> 8) & 0xFF) as u8, (v & 0xFF) as u8))
}

fn advance_today_ymd(y: u16, m: u8, d: u8) {
    let packed = pack_ymd(y, m, d);
    let mut cur = TODAY_YMD_PACKED.load(AtomicOrdering::Relaxed);
    while packed > cur {
        match TODAY_YMD_PACKED.compare_exchange_weak(
            cur,
            packed,
            AtomicOrdering::Relaxed,
            AtomicOrdering::Relaxed,
        ) {
            Ok(_) => {
                COMPACT_SIGNAL.signal(());
                break;
            }
            Err(actual) => cur = actual,
        }
    }
}

// Global GPS time storage (bit-packed FAT timestamp)
// Format: bits 31-25: year-1980, bits 24-21: month, bits 20-16: day,
//         bits 15-11: hour, bits 10-5: minute, bits 4-0: second/2
static GPS_TIME: AtomicU32 = AtomicU32::new(0);

/// Set the GPS time for file timestamps.
/// Call this when GPS time becomes valid (after NMEA parsing).
pub fn set_gps_time(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) {
    if year >= 2025 {
        advance_today_ymd(year, month, day);
    }
    // FAT timestamp format (2-second resolution)
    let fat_year = if year >= 1980 { year - 1980 } else { 0 };
    let packed: u32 = ((fat_year as u32 & 0x7F) << 25)
        | ((month as u32 & 0x0F) << 21)
        | ((day as u32 & 0x1F) << 16)
        | ((hour as u32 & 0x1F) << 11)
        | ((minute as u32 & 0x3F) << 5)
        | ((second as u32 / 2) & 0x1F);
    GPS_TIME.store(packed, AtomicOrdering::Relaxed);
}

const CACHE_SIZE: usize = 4096;
const ENCODER_BUFFER_SIZE: usize = 64;
const FULL_BLOCK_INTERVAL: usize = 64;
const MAX_FILE_SIZE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_GPX_FILES: usize = 64;
const LOG_EXTENSION: &[u8] = b"gpz";
pub const MAX_PATH_LENGTH: usize = 64;

pub enum ListDirOutcome {
    Entry {
        is_dir: bool,
        name: [u8; MAX_PATH_LENGTH],
        name_len: usize,
        size: u32,
    },
    Done,
    Error,
}

static SD_LOGGER: Mutex<CriticalSectionRawMutex, Option<SdLogger>> = Mutex::new(None);

struct SdLoggerGuard<'a>(MutexGuard<'a, CriticalSectionRawMutex, Option<SdLogger>>);

impl Deref for SdLoggerGuard<'_> {
    type Target = Option<SdLogger>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for SdLoggerGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for SdLoggerGuard<'_> {
    fn drop(&mut self) {
        if let Some(logger) = self.0.as_mut() {
            logger.finish_spi_op();
        }
    }
}

async fn lock_sd_logger() -> SdLoggerGuard<'static> {
    SdLoggerGuard(SD_LOGGER.lock().await)
}
// ThreadModeRawMutex: USB_CARD is only accessed from the single-threaded executor,
// so a lightweight thread-mode mutex (no critical section) is sufficient.
static USB_CARD: BlockingMutex<ThreadModeRawMutex, RefCell<Option<UsbSdCard>>> =
    BlockingMutex::new(RefCell::new(None));

struct UsbSdCard {
    card: SdCard<SdSpiDevice, Delay>,
    cache: &'static mut [u8; CACHE_SIZE],
    init_frequency: spim::Frequency,
    run_frequency: spim::Frequency,
}

impl UsbSdCard {
    fn new(
        card: SdCard<SdSpiDevice, Delay>,
        cache: &'static mut [u8; CACHE_SIZE],
        init_frequency: spim::Frequency,
        run_frequency: spim::Frequency,
    ) -> Self {
        Self {
            card,
            cache,
            init_frequency,
            run_frequency,
        }
    }
}

pub fn init_sd_logger(
    spi: Spim<'static>,
    mut cs: Output<'static>,
    config: spim::Config,
    run_frequency: spim::Frequency,
) -> bool {
    cs.set_high();
    let init_frequency = config.frequency;
    let cache = SD_LOG_CACHE.take();
    let Some(logger) = create_logger(spi, cs, config, init_frequency, run_frequency, cache) else {
        defmt::warn!("SD idle clock preamble failed");
        return false;
    };
    if let Ok(mut guard) = SD_LOGGER.try_lock() {
        *guard = Some(logger);
        defmt::info!("SD logger initialized");
        return true;
    }
    defmt::warn!("SD logger init lock failed");
    false
}

pub async fn enter_usb_mode() -> bool {
    let logger = {
        let mut guard = SD_LOGGER.lock().await;
        guard.take()
    };

    if let Some(logger) = logger {
        let usb_card = logger.into_usb_card();
        USB_CARD.lock(|card| {
            *card.borrow_mut() = Some(usb_card);
        });
        defmt::info!("enter_usb_mode: logger -> usb card");
        return true;
    }

    let has_usb = USB_CARD.lock(|card| card.borrow().is_some());
    if has_usb {
        defmt::info!("enter_usb_mode: already in usb mode");
    } else {
        defmt::warn!("enter_usb_mode: no logger or usb card");
    }
    has_usb
}

pub async fn exit_usb_mode() -> bool {
    let usb_card = USB_CARD.lock(|card| card.borrow_mut().take());
    let Some(usb_card) = usb_card else {
        let guard = SD_LOGGER.lock().await;
        let has_logger = guard.is_some();
        if has_logger {
            defmt::info!("exit_usb_mode: logger already active");
        } else {
            defmt::warn!("exit_usb_mode: no usb card or logger");
        }
        return has_logger;
    };

    let Some(logger) = rebuild_logger(usb_card) else {
        defmt::warn!("exit_usb_mode: rebuild logger failed");
        return false;
    };
    let mut guard = SD_LOGGER.lock().await;
    *guard = Some(logger);
    COMPACT_SIGNAL.signal(());
    defmt::info!("exit_usb_mode: logger restored");
    true
}

pub fn with_usb_card<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut SdCard<SdSpiDevice, Delay>) -> R,
{
    USB_CARD.lock(|card| {
        let mut card = card.borrow_mut();
        match card.as_mut() {
            Some(usb_card) => Some(f(&mut usb_card.card)),
            None => None,
        }
    })
}

pub async fn append_gpx_point(
    timestamp: u32,
    latitude: f64,
    longitude: f64,
    altitude_m: f32,
) -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    logger.append_gpx_point(timestamp, latitude, longitude, altitude_m)
}

pub async fn flush_sd_cache() -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    logger.flush_cache()
}

pub async fn list_dir_next(path: &[u8]) -> ListDirOutcome {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return ListDirOutcome::Error;
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_BLE_IO);
    logger.list_dir_next(path)
}

pub async fn open_file(path: &[u8]) -> Option<u32> {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return None;
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_BLE_IO);
    logger.open_transfer_file(path)
}

pub async fn open_file_compressed(path: &[u8]) -> Option<(u32, bool)> {
    if path.is_empty() || path.len() >= MAX_PATH_LENGTH {
        return None;
    }
    let path_str = core::str::from_utf8(path).ok()?;
    let trimmed = path_str.trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let base = match trimmed.rfind('/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    };
    if base.is_empty()
        || base.starts_with('_')
        || base.eq_ignore_ascii_case("FINDMY.KEY")
        || base.eq_ignore_ascii_case("FINDMY.SKC")
        || base.eq_ignore_ascii_case("PROFILE.CFG")
    {
        return None;
    }
    let is_gpz = base.len() >= 4 && base[base.len() - 4..].eq_ignore_ascii_case(".gpz");
    let ymd_opt = parse_ymd_from_path(trimmed.as_bytes());

    let mut cpath = [0u8; MAX_PATH_LENGTH + 4];
    let clen = trimmed.len() + 1;
    if clen + 1 >= cpath.len() {
        return None;
    }
    cpath[0] = b'/';
    cpath[1..clen].copy_from_slice(trimmed.as_bytes());
    cpath[clen] = 0;

    let src_size = {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut()?;
        let _ = logger.flush_cache();
        logger.close_current_file();
        if let Some(file) = logger.transfer.open_file.take() {
            let _ = logger.volume_mgr.close_file(file);
        }

        // Check sibling .gl0 if .gpz was requested.
        if is_gpz {
            if let Some((y, m, d)) = ymd_opt {
                let mut sib_cpath = [0u8; 32];
                let _ = format_track_cpath(y, m, d, b"gl0", &mut sib_cpath);
                if let Ok((dir_path, sib_name)) = split_cstr_dir_and_name(&sib_cpath) {
                    if let Ok((dir, is_root)) = logger.open_dir_from_path(dir_path.as_bytes()) {
                        let exists = logger
                            .volume_mgr
                            .find_directory_entry(dir, sib_name)
                            .ok()
                            .filter(|e| !e.attributes.is_directory())
                            .is_some();
                        logger.close_dir_if_needed(dir, is_root);
                        if exists {
                            let len = sib_cpath
                                .iter()
                                .position(|&b| b == 0)
                                .unwrap_or(sib_cpath.len());
                            return logger.open_transfer_file(&sib_cpath[..len]).map(|sz| (sz, true));
                        }
                    }
                }
            }
        }

        let (dir_path, file_name) = split_cstr_dir_and_name(&cpath[..clen + 1]).ok()?;
        let (dir, is_root) = logger.open_dir_from_path(dir_path.as_bytes()).ok()?;
        let src_entry = logger
            .volume_mgr
            .find_directory_entry(dir, file_name)
            .ok()
            .filter(|e| !e.attributes.is_directory());
        logger.close_dir_if_needed(dir, is_root);
        let src_size = src_entry?.size;

        // Single-slot cache hit: open _DL.GL0 directly from root directory.
        if let Some(cache) = logger.dl_cache.as_ref() {
            if cache.src_cpath_len == clen
                && cache.src_cpath[..clen] == cpath[..clen]
                && cache.src_size == src_size
            {
                let expected_out = cache.out_size;
                if let Ok(file) =
                    logger
                        .volume_mgr
                        .open_file_in_dir(logger.root_dir, SD_DL_TMP_FAT, Mode::ReadOnly)
                {
                    let actual_sz = logger.volume_mgr.file_length(file).ok();
                    if actual_sz == Some(expected_out) {
                        logger.transfer.open_file = Some(file);
                        logger.transfer.open_ymd = ymd_opt;
                        defmt::debug!(
                            "SD on-demand GPSL0 cache hit: {}B -> {}B",
                            src_size,
                            expected_out
                        );
                        return Some((expected_out, true));
                    }
                    let _ = logger.volume_mgr.close_file(file);
                }
            }
        }

        if !should_compact_on_demand(is_gpz, crate::battery::is_low_battery(), src_size, None) {
            return logger.open_transfer_file(path).map(|sz| (sz, false));
        }

        if logger.compacting_ymd.is_some() {
            logger.compacting_aborted = true;
        }
        logger.on_demand_active = true;
        logger.on_demand_ymd = ymd_opt;
        logger.on_demand_aborted = false;
        src_size
    };

    let req_id = ON_DEMAND_REQ_ID.fetch_add(1, AtomicOrdering::Relaxed);
    ON_DEMAND_RESP.reset();
    ON_DEMAND_REQ.signal(OnDemandReq {
        req_id,
        src_cpath: cpath,
        src_cpath_len: clen,
        snapshot_len: src_size,
        ymd: ymd_opt.unwrap_or((0, 0, 0)),
    });

    let comp_res = loop {
        let resp = ON_DEMAND_RESP.wait().await;
        if resp.req_id == req_id {
            break resp.result;
        }
    };

    match comp_res {
        Ok(out_size) => {
            let mut guard = lock_sd_logger().await;
            let logger = guard.as_mut()?;
            if let Ok(file) =
                logger
                    .volume_mgr
                    .open_file_in_dir(logger.root_dir, SD_DL_TMP_FAT, Mode::ReadOnly)
            {
                if logger.volume_mgr.file_length(file).ok() == Some(out_size) {
                    logger.dl_cache = Some(DlCacheEntry {
                        src_cpath: cpath,
                        src_cpath_len: clen,
                        ymd: ymd_opt,
                        src_size,
                        out_size,
                    });
                    logger.transfer.open_file = Some(file);
                    logger.transfer.open_ymd = ymd_opt;
                    return Some((out_size, true));
                }
                let _ = logger.volume_mgr.close_file(file);
            }
            logger.open_transfer_file(path).map(|sz| (sz, false))
        }
        Err(e) => {
            defmt::warn!(
                "SD on-demand GPSL0 failed ({:?}), falling back to raw GPZ",
                defmt::Debug2Format(&e)
            );
            open_file(path).await.map(|sz| (sz, false))
        }
    }
}

pub async fn read_file(offset: u32, out: &mut [u8]) -> Result<usize, ()> {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return Err(());
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_BLE_IO);
    logger.read_transfer_file(offset, out)
}

pub async fn close_file() -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    logger.close_transfer_file()
}

pub async fn reset_transfer_state() {
    let mut logger = lock_sd_logger().await;
    if let Some(logger) = logger.as_mut() {
        let _ = logger.close_transfer_file();
        logger.finish_listing();
        logger.transfer.open_ymd = None;
        if logger.on_demand_active {
            logger.on_demand_aborted = true;
        }
    }
}

pub fn trigger_compaction() {
    COMPACT_SIGNAL.signal(());
}

pub async fn delete_file(path: &[u8]) -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    logger.delete_transfer_file(path)
}

/// FindMy key material size: private_key(28) + symmetric_key(32) + epoch(8) = 68 bytes.
pub const FINDMY_KEY_SIZE: usize = 68;

/// FindMy SK cache size: sk(32) + counter(4) = 36 bytes.
pub const FINDMY_SK_CACHE_SIZE: usize = 36;

/// Read FindMy key material from SD card (`/FINDMY.KEY`).
pub async fn read_findmy_keys() -> Option<[u8; FINDMY_KEY_SIZE]> {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return None;
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_FM_RW);
    logger.read_findmy_keys()
}

/// Write FindMy key material to SD card (`/FINDMY.KEY`).
pub async fn write_findmy_keys(data: &[u8; FINDMY_KEY_SIZE]) -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_FM_RW);
    logger.write_findmy_keys(data)
}

/// Delete FindMy SK cache from SD card (`/FINDMY.SKC`).
pub async fn delete_findmy_sk_cache() -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_FM_RW);
    let _ = logger
        .volume_mgr
        .delete_file_in_dir(logger.root_dir, "FINDMY.SKC");
    true
}

/// Read FindMy SK cache from SD card (`/FINDMY.SKC`).
pub async fn read_findmy_sk_cache() -> Option<[u8; FINDMY_SK_CACHE_SIZE]> {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return None;
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_FM_RW);
    logger.read_findmy_sk_cache()
}

/// Write FindMy SK cache to SD card (`/FINDMY.SKC`).
pub async fn write_findmy_sk_cache(data: &[u8; FINDMY_SK_CACHE_SIZE]) -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    let _diag = crate::diag::DiagScope::enter(crate::diag::SD_FM_RW);
    logger.write_findmy_sk_cache(data)
}

/// Read persisted GNSS track profile from SD card (`/PROFILE.CFG`).
pub async fn read_track_profile() -> Option<u8> {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return None;
    };
    logger.read_track_profile()
}

/// Write persisted GNSS track profile to SD card (`/PROFILE.CFG`).
pub async fn write_track_profile(profile_id: u8) -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    logger.write_track_profile(profile_id)
}

/// Read persisted OLED brightness mode from SD card (`/DISP.CFG`).
pub async fn read_display_brightness() -> Option<u8> {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return None;
    };
    logger.read_display_brightness()
}

/// Write persisted OLED brightness mode to SD card (`/DISP.CFG`).
pub async fn write_display_brightness(mode_id: u8) -> bool {
    let mut logger = lock_sd_logger().await;
    let Some(logger) = logger.as_mut() else {
        return false;
    };
    logger.write_display_brightness(mode_id)
}

fn create_logger(
    mut spi: Spim<'static>,
    mut cs: Output<'static>,
    config: spim::Config,
    init_frequency: spim::Frequency,
    run_frequency: spim::Frequency,
    cache: &'static mut [u8; CACHE_SIZE],
) -> Option<SdLogger> {
    cs.set_high();
    let idle = [0xFFu8; 10];
    #[cfg(feature = "sim")]
    defmt::info!("sim sd: preamble write start");
    SpiBus::write(&mut spi, &idle).ok()?;
    let _ = SpiBus::flush(&mut spi);
    #[cfg(feature = "sim")]
    defmt::info!("sim sd: preamble done");

    let sd_spi = SdSpiDevice::new(spi, cs, config);
    let delay = Delay;
    let sd_card = SdCard::new(sd_spi, delay);
    #[cfg(feature = "sim")]
    defmt::info!("sim sd: card init done");
    let volume_mgr = SdVolumeManager::new_with_limits(sd_card, GpsTimeSource, 0);
    #[cfg(feature = "sim")]
    let volume = match volume_mgr.open_raw_volume(VolumeIdx(0)) {
        Ok(volume) => volume,
        Err(e) => {
            defmt::warn!("sim sd: open_raw_volume failed: {:?}", defmt::Debug2Format(&e));
            return None;
        }
    };
    #[cfg(not(feature = "sim"))]
    let volume = volume_mgr.open_raw_volume(VolumeIdx(0)).ok()?;
    #[cfg(feature = "sim")]
    defmt::info!("sim sd: volume opened");
    let root_dir = volume_mgr.open_root_dir(volume).ok()?;
    #[cfg(feature = "sim")]
    defmt::info!("sim sd: root dir opened");

    let _ = volume_mgr.delete_file_in_dir(root_dir, "_COMP.PAY");
    let _ = volume_mgr.delete_file_in_dir(root_dir, "_COMP.OUT");
    let _ = volume_mgr.delete_file_in_dir(root_dir, SD_DL_TMP_FAT);

    let _ = volume_mgr.device(|sd| {
        sd.spi(|spi| {
            spi.set_frequency(run_frequency);
        });
        GpsTimeSource
    });

    let mut logger = SdLogger::new(
        volume_mgr,
        volume,
        root_dir,
        cache,
        init_frequency,
        run_frequency,
    );
    logger.finish_spi_op();
    Some(logger)
}

fn rebuild_logger(usb_card: UsbSdCard) -> Option<SdLogger> {
    let UsbSdCard {
        card,
        cache,
        init_frequency,
        run_frequency,
    } = usb_card;
    card.spi(|spi| {
        spi.set_frequency(init_frequency);
        let _ = spi.send_idle_clocks();
    });
    card.mark_card_uninit();

    let volume_mgr = SdVolumeManager::new_with_limits(card, GpsTimeSource, 0);
    let volume = volume_mgr.open_raw_volume(VolumeIdx(0)).ok()?;
    let root_dir = volume_mgr.open_root_dir(volume).ok()?;

    let _ = volume_mgr.delete_file_in_dir(root_dir, "_COMP.PAY");
    let _ = volume_mgr.delete_file_in_dir(root_dir, "_COMP.OUT");
    let _ = volume_mgr.delete_file_in_dir(root_dir, SD_DL_TMP_FAT);

    let _ = volume_mgr.device(|sd| {
        sd.spi(|spi| {
            spi.set_frequency(run_frequency);
        });
        GpsTimeSource
    });

    let mut logger = SdLogger::new(
        volume_mgr,
        volume,
        root_dir,
        cache,
        init_frequency,
        run_frequency,
    );
    logger.finish_spi_op();
    Some(logger)
}

struct TransferState {
    open_file: Option<RawFile>,
    open_ymd: Option<(u16, u8, u8)>,
    listing_dir: Option<RawDirectory>,
    listing_in_progress: bool,
    listing_dir_is_root: bool,
    list_index: usize,
    listing_path: [u8; MAX_PATH_LENGTH],
    listing_path_len: usize,
}

impl TransferState {
    const fn new() -> Self {
        Self {
            open_file: None,
            open_ymd: None,
            listing_dir: None,
            listing_in_progress: false,
            listing_dir_is_root: true,
            list_index: 0,
            listing_path: [0; MAX_PATH_LENGTH],
            listing_path_len: 0,
        }
    }
}

struct SdLogger {
    // Max open: 4 files, 6 dirs (root_dir + listing_dir + ensure_log_directory peak of 2 temp dirs + margin), 1 volume
    volume_mgr: SdVolumeManager,
    volume: RawVolume,
    root_dir: RawDirectory,
    current_file: Option<RawFile>,
    current_date: u32,
    encoder: GpsDataEncoder,
    cache: &'static mut [u8; CACHE_SIZE],
    cache_len: usize,
    cache_dirty: bool,
    last_timestamp: u32,
    last_nrf_timestamp: u32,
    compacting_ymd: Option<(u16, u8, u8)>,
    compacting_aborted: bool,
    dl_cache: Option<DlCacheEntry>,
    on_demand_active: bool,
    on_demand_ymd: Option<(u16, u8, u8)>,
    on_demand_aborted: bool,
    transfer: TransferState,
    init_frequency: spim::Frequency,
    run_frequency: spim::Frequency,
}

impl SdLogger {
    fn new(
        volume_mgr: SdVolumeManager,
        volume: RawVolume,
        root_dir: RawDirectory,
        cache: &'static mut [u8; CACHE_SIZE],
        init_frequency: spim::Frequency,
        run_frequency: spim::Frequency,
    ) -> Self {
        Self {
            volume_mgr,
            volume,
            root_dir,
            current_file: None,
            current_date: 0,
            encoder: GpsDataEncoder::new(FULL_BLOCK_INTERVAL),
            cache,
            cache_len: 0,
            cache_dirty: false,
            last_timestamp: 0,
            last_nrf_timestamp: 0,
            compacting_ymd: None,
            compacting_aborted: false,
            dl_cache: None,
            on_demand_active: false,
            on_demand_ymd: None,
            on_demand_aborted: false,
            transfer: TransferState::new(),
            init_frequency,
            run_frequency,
        }
    }

    fn finish_spi_op(&mut self) {
        let _ = self.volume_mgr.device(|sd| {
            sd.spi(|spi| spi.finish_idle());
            GpsTimeSource
        });
    }

    fn into_usb_card(mut self) -> UsbSdCard {
        self.prepare_for_usb();
        let (card, _time) = self.volume_mgr.free();
        UsbSdCard::new(card, self.cache, self.init_frequency, self.run_frequency)
    }

    fn prepare_for_usb(&mut self) {
        let _ = self.flush_cache();
        self.close_current_file();
        if let Some(file) = self.transfer.open_file.take() {
            let _ = self.volume_mgr.close_file(file);
        }
        self.on_demand_aborted = true;
        self.dl_cache = None;
        let _ = self.volume_mgr.delete_file_in_dir(self.root_dir, SD_DL_TMP_FAT);
        self.finish_listing();
        let _ = self.volume_mgr.close_dir(self.root_dir);
        let _ = self.volume_mgr.close_volume(self.volume);
    }

    fn close_current_file(&mut self) {
        if let Some(file) = self.current_file.take() {
            let _ = self.volume_mgr.close_file(file);
        }
    }

    fn current_date_parts(&self) -> Option<(u16, u8, u8)> {
        if self.current_date == 0 {
            return None;
        }
        let year = (self.current_date / 10000) as u16;
        let month = ((self.current_date / 100) % 100) as u8;
        let day = (self.current_date % 100) as u8;
        Some((year, month, day))
    }

    fn ensure_log_directory(&mut self, year: u16, month: u8) -> Result<RawDirectory, ()> {
        let year_digits = year_to_digits(year);
        let month_digits = two_digits(month);
        let year_str = bytes_to_str(&year_digits);
        let month_str = bytes_to_str(&month_digits);

        let year_dir = match self.volume_mgr.open_dir(self.root_dir, year_str) {
            Ok(dir) => dir,
            Err(_) => {
                if self.volume_mgr.make_dir_in_dir(self.root_dir, year_str).is_err() {
                    return Err(());
                }
                match self.volume_mgr.open_dir(self.root_dir, year_str) {
                    Ok(dir) => dir,
                    Err(_) => return Err(()),
                }
            }
        };

        let month_dir = match self.volume_mgr.open_dir(year_dir, month_str) {
            Ok(month_dir) => month_dir,
            Err(_) => {
                if self.volume_mgr.make_dir_in_dir(year_dir, month_str).is_err() {
                    let _ = self.volume_mgr.close_dir(year_dir);
                    return Err(());
                }
                match self.volume_mgr.open_dir(year_dir, month_str) {
                    Ok(month_dir) => month_dir,
                    Err(_) => {
                        let _ = self.volume_mgr.close_dir(year_dir);
                        return Err(());
                    }
                }
            }
        };

        let _ = self.volume_mgr.close_dir(year_dir);
        Ok(month_dir)
    }

    fn open_log_file_for_current_date(&mut self) -> Option<RawFile> {
        let (year, month, day) = self.current_date_parts()?;
        
        // 确保日志目录存在
        let log_dir = self.ensure_log_directory(year, month).ok()?;
        
        // 构建文件名（不包含路径）
        let filename = build_bare_filename(year, month, day);
        
        // 在日志目录中打开文件
        let file = self.volume_mgr
            .open_file_in_dir(log_dir, filename.as_str(), Mode::ReadWriteCreateOrAppend)
            .ok()?;
        
        // 关闭目录（文件打开后会保持目录打开状态）
        let _ = self.volume_mgr.close_dir(log_dir);
        
        Some(file)
    }

    fn is_current_log_file(&self, file_name: &str) -> bool {
        let Some((year, month, day)) = self.current_date_parts() else {
            return false;
        };
        let current_path = build_log_filename(year, month, day);
        current_path.as_str().eq_ignore_ascii_case(file_name)
    }

    fn append_gpx_point(
        &mut self,
        timestamp: u32,
        latitude: f64,
        longitude: f64,
        altitude_m: f32,
    ) -> bool {
        if timestamp == 0 {
            defmt::warn!("GPS log skipped: timestamp is zero");
            return false;
        }

        let now_sec = (Instant::now().as_millis() / 1000) as u32;
        if self.last_timestamp != 0 && self.last_nrf_timestamp != 0 {
            let gps_diff = timestamp as i64 - self.last_timestamp as i64;
            let nrf_diff = now_sec as i64 - self.last_nrf_timestamp as i64;
            if nrf_diff >= 0 && (gps_diff - nrf_diff).abs() > 3600 {
                defmt::warn!("GPS log skipped: timestamp jump detected");
                return false;
            }
        }
        self.last_timestamp = timestamp;
        self.last_nrf_timestamp = now_sec;

        let entry = GpxPointInternal {
            timestamp,
            latitude_scaled_1e5: round_f64(latitude * 1e5) as i32,
            longitude_scaled_1e5: round_f64(longitude * 1e5) as i32,
            altitude_m_scaled_1e1: round_f32(altitude_m * 10.0) as i32,
        };

        if let Some(ymd) = unix_to_date(timestamp) {
            if self.compacting_ymd == Some(ymd) {
                self.compacting_aborted = true;
            }
        }

        if !self.rotate_log_file_if_needed(timestamp) {
            return false;
        }

        let len = self.encoder.encode(entry);
        if self.cache_len + len > self.cache.len() && !self.flush_cache() {
            return false;
        }

        let data = self.encoder.buffer();
        if data.len() != len {
            return false;
        }

        self.cache[self.cache_len..self.cache_len + len].copy_from_slice(data);
        self.cache_len += len;
        self.cache_dirty = true;

        if self.cache_len >= self.cache.len() {
            return self.flush_cache();
        }

        true
    }

    fn flush_cache(&mut self) -> bool {
        if !self.cache_dirty || self.cache_len == 0 {
            return true;
        }
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_FLUSH);

        let file = match self.current_file {
            Some(file) => file,
            None => {
                let _diag_open = crate::diag::DiagScope::enter(crate::diag::SD_OPEN);
                let Some(file) = self.open_log_file_for_current_date() else {
                    return false;
                };
                self.current_file = Some(file);
                file
            }
        };

        let flush_ok = {
            let _diag_write = crate::diag::DiagScope::enter(crate::diag::SD_WRITE);
            let write_ok = self
                .volume_mgr
                .write(file, &self.cache[..self.cache_len])
                .is_ok();
            write_ok && self.volume_mgr.flush_file(file).is_ok()
        };
        self.close_current_file();

        if !flush_ok {
            return false;
        }

        self.cache_len = 0;
        self.cache_dirty = false;
        true
    }

    fn rotate_log_file_if_needed(&mut self, timestamp: u32) -> bool {
        let Some((year, month, day)) = unix_to_date(timestamp) else {
            return false;
        };
        advance_today_ymd(year, month, day);
        let new_date = (year as u32) * 10000 + (month as u32) * 100 + (day as u32);

        if new_date == self.current_date && self.current_date != 0 {
            return true;
        }

        if self.current_date != 0 && !self.flush_cache() {
            return false;
        }

        self.close_current_file();

        self.manage_old_files();
        let prev_date = self.current_date;
        self.current_date = new_date;
        self.encoder.clear();
        if prev_date != 0 {
            COMPACT_SIGNAL.signal(());
        }
        true
    }

    fn manage_old_files(&mut self) {
        // TODO: 更新此函数以递归扫描子目录中的 GPX 文件
        // 目前只扫描根目录，新文件存储在 YYYY/MM/ 子目录中不会被管理
        let mut files: heapless::Vec<GpxFileInfo, MAX_GPX_FILES> = heapless::Vec::new();
        let total = Cell::new(0u64);

        let _ = self.volume_mgr.iterate_dir(self.root_dir, |entry| {
            if entry.attributes.is_directory() {
                return;
            }
            if !is_gpx_entry(entry) {
                return;
            }
            if files.is_full() {
                return;
            }
            files.push(GpxFileInfo::new(entry)).ok();
            total.set(total.get().saturating_add(entry.size as u64));
        });

        let mut total_size = total.get();
        while total_size > MAX_FILE_SIZE_BYTES && !files.is_empty() {
            let oldest_idx = find_oldest_index(&files);
            let file = files.swap_remove(oldest_idx);
            let _ = self
                .volume_mgr
                .delete_file_in_dir(self.root_dir, &file.name);
            total_size = total_size.saturating_sub(file.size as u64);
        }
    }

    fn list_dir_next(&mut self, path: &[u8]) -> ListDirOutcome {
        let norm = normalize_dir_path(path);
        if norm.len() > MAX_PATH_LENGTH {
            self.finish_listing();
            return ListDirOutcome::Error;
        }
        let _ = self.flush_cache();
        if self.transfer.listing_in_progress
            && &self.transfer.listing_path[..self.transfer.listing_path_len] != norm
        {
            self.finish_listing();
        }
        if !self.transfer.listing_in_progress {
            let (dir, is_root) = match self.open_dir_from_path(path) {
                Ok(result) => result,
                Err(_) => return ListDirOutcome::Error,
            };
            self.transfer.listing_dir = Some(dir);
            self.transfer.listing_dir_is_root = is_root;
            self.transfer.listing_in_progress = true;
            self.transfer.list_index = 0;
            self.transfer.listing_path[..norm.len()].copy_from_slice(norm);
            self.transfer.listing_path_len = norm.len();
        }

        let dir = match self.transfer.listing_dir {
            Some(dir) => dir,
            None => return ListDirOutcome::Error,
        };

        let target_index = self.transfer.list_index;
        let mut found: Option<DirEntry> = None;
        let mut idx = 0usize;

        if self
            .volume_mgr
            .iterate_dir(dir, |entry| {
                if found.is_some() {
                    return;
                }
                if should_skip_entry(entry) {
                    return;
                }
                if idx == target_index {
                    found = Some(entry.clone());
                }
                idx = idx.saturating_add(1);
            })
            .is_err()
        {
            self.finish_listing();
            return ListDirOutcome::Error;
        }

        if let Some(entry) = found {
            self.transfer.list_index = self.transfer.list_index.saturating_add(1);
            let mut name = [0u8; MAX_PATH_LENGTH];
            let name_len = short_name_to_buf(&entry.name, &mut name);
            let is_dir = entry.attributes.is_directory();
            return ListDirOutcome::Entry {
                is_dir,
                name,
                name_len,
                size: entry.size,
            };
        }

        self.finish_listing();
        ListDirOutcome::Done
    }

    fn open_transfer_file(&mut self, path: &[u8]) -> Option<u32> {
        if path.is_empty() || path.len() >= MAX_PATH_LENGTH {
            return None;
        }
        let path_str = core::str::from_utf8(path).ok()?;
        let trimmed = path_str.trim_matches('/');
        if trimmed.is_empty() {
            return None;
        }

        let (dir_path, file_name) = match trimmed.rfind('/') {
            Some(idx) => (&trimmed[..idx], &trimmed[idx + 1..]),
            None => ("", trimmed),
        };
        if file_name.is_empty() {
            return None;
        }

        if let Some(file) = self.transfer.open_file.take() {
            let _ = self.volume_mgr.close_file(file);
        }

        let _ = self.flush_cache();

        let (dir, is_root) = self.open_dir_from_path(dir_path.as_bytes()).ok()?;
        let file = match self
            .volume_mgr
            .open_file_in_dir(dir, file_name, Mode::ReadOnly)
        {
            Ok(file) => file,
            Err(err) => {
                let should_retry =
                    matches!(err, Error::TooManyOpenFiles | Error::FileAlreadyOpen);
                if should_retry {
                    let _ = self.flush_cache();
                    self.close_current_file();
                    match self
                        .volume_mgr
                        .open_file_in_dir(dir, file_name, Mode::ReadOnly)
                    {
                        Ok(file) => file,
                        Err(_) => {
                            self.close_dir_if_needed(dir, is_root);
                            return None;
                        }
                    }
                } else {
                    self.close_dir_if_needed(dir, is_root);
                    return None;
                }
            }
        };

        let size = self.volume_mgr.file_length(file).ok()?;
        let open_ymd = parse_ymd_from_path(trimmed.as_bytes());
        if open_ymd.is_some() && self.compacting_ymd == open_ymd {
            self.compacting_aborted = true;
        }
        self.transfer.open_file = Some(file);
        self.transfer.open_ymd = open_ymd;
        self.close_dir_if_needed(dir, is_root);
        Some(size)
    }

    fn read_transfer_file(&mut self, offset: u32, out: &mut [u8]) -> Result<usize, ()> {
        let Some(file) = self.transfer.open_file else {
            return Err(());
        };
        self.volume_mgr
            .file_seek_from_start(file, offset)
            .map_err(|_| ())?;
        self.volume_mgr.read(file, out).map_err(|_| ())
    }

    fn close_transfer_file(&mut self) -> bool {
        if let Some(file) = self.transfer.open_file.take() {
            let _ = self.volume_mgr.close_file(file);
        }
        self.transfer.open_ymd = None;
        true
    }

    fn delete_transfer_file(&mut self, path: &[u8]) -> bool {
        if self.transfer.open_file.is_some() {
            return false;
        }
        if path.is_empty() || path.len() >= MAX_PATH_LENGTH {
            return false;
        }
        let path_str = match core::str::from_utf8(path) {
            Ok(path) => path,
            Err(_) => return false,
        };
        let trimmed = path_str.trim_matches('/');
        if trimmed.is_empty() {
            return false;
        }

        let (dir_path, file_name) = match trimmed.rfind('/') {
            Some(idx) => (&trimmed[..idx], &trimmed[idx + 1..]),
            None => ("", trimmed),
        };
        if file_name.is_empty() {
            return false;
        }

        let deleting_current = dir_path.is_empty() && self.is_current_log_file(file_name);
        let parsed_ymd = parse_ymd_from_path(trimmed.as_bytes());
        if let Some(ymd) = parsed_ymd {
            if self.compacting_ymd == Some(ymd) {
                self.compacting_aborted = true;
            }
            if self.on_demand_ymd == Some(ymd) {
                self.on_demand_aborted = true;
            }
        }
        let invalidate_cache = self.dl_cache.as_ref().map_or(false, |c| {
            let match_path = core::str::from_utf8(&c.src_cpath[..c.src_cpath_len])
                .map_or(false, |s| s.trim_matches('/').eq_ignore_ascii_case(trimmed));
            match_path || (parsed_ymd.is_some() && c.ymd == parsed_ymd)
        });
        self.close_current_file();

        let (dir, is_root) = match self.open_dir_from_path(dir_path.as_bytes()) {
            Ok(result) => result,
            Err(_) => return false,
        };

        let entry = match self.volume_mgr.find_directory_entry(dir, file_name) {
            Ok(entry) => entry,
            Err(_) => {
                if deleting_current {
                    self.cache_len = 0;
                    self.cache_dirty = false;
                    self.encoder.clear();
                }
                self.close_dir_if_needed(dir, is_root);
                return false;
            }
        };

        if entry.attributes.is_directory() {
            self.close_dir_if_needed(dir, is_root);
            return false;
        }

        let ok = self
            .volume_mgr
            .delete_file_in_dir(dir, file_name)
            .is_ok();
        if ok && invalidate_cache {
            self.dl_cache = None;
            let _ = self.volume_mgr.delete_file_in_dir(self.root_dir, SD_DL_TMP_FAT);
        }
        if ok && deleting_current {
            self.cache_len = 0;
            self.cache_dirty = false;
            self.encoder.clear();
        }
        self.close_dir_if_needed(dir, is_root);
        ok
    }

    fn read_findmy_keys(&mut self) -> Option<[u8; FINDMY_KEY_SIZE]> {
        let file = self
            .volume_mgr
            .open_file_in_dir(self.root_dir, "FINDMY.KEY", Mode::ReadOnly)
            .ok()?;
        let mut buf = [0u8; FINDMY_KEY_SIZE];
        let n = self.volume_mgr.read(file, &mut buf).ok()?;
        let _ = self.volume_mgr.close_file(file);
        if n == FINDMY_KEY_SIZE {
            Some(buf)
        } else {
            None
        }
    }

    fn write_findmy_keys(&mut self, data: &[u8; FINDMY_KEY_SIZE]) -> bool {
        // Delete existing file first (ignore error if not found).
        let _ = self
            .volume_mgr
            .delete_file_in_dir(self.root_dir, "FINDMY.KEY");
        let file = match self.volume_mgr.open_file_in_dir(
            self.root_dir,
            "FINDMY.KEY",
            Mode::ReadWriteCreateOrTruncate,
        ) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let ok = self.volume_mgr.write(file, data).is_ok();
        let flush_ok = ok && self.volume_mgr.flush_file(file).is_ok();
        let _ = self.volume_mgr.close_file(file);
        flush_ok
    }

    fn read_findmy_sk_cache(&mut self) -> Option<[u8; FINDMY_SK_CACHE_SIZE]> {
        let file = self
            .volume_mgr
            .open_file_in_dir(self.root_dir, "FINDMY.SKC", Mode::ReadOnly)
            .ok()?;
        let mut buf = [0u8; FINDMY_SK_CACHE_SIZE];
        let n = self.volume_mgr.read(file, &mut buf).ok()?;
        let _ = self.volume_mgr.close_file(file);
        if n == FINDMY_SK_CACHE_SIZE {
            Some(buf)
        } else {
            None
        }
    }

    fn write_findmy_sk_cache(&mut self, data: &[u8; FINDMY_SK_CACHE_SIZE]) -> bool {
        let _ = self
            .volume_mgr
            .delete_file_in_dir(self.root_dir, "FINDMY.SKC");
        let file = match self.volume_mgr.open_file_in_dir(
            self.root_dir,
            "FINDMY.SKC",
            Mode::ReadWriteCreateOrTruncate,
        ) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let ok = self.volume_mgr.write(file, data).is_ok();
        let flush_ok = ok && self.volume_mgr.flush_file(file).is_ok();
        let _ = self.volume_mgr.close_file(file);
        flush_ok
    }

    fn read_track_profile(&mut self) -> Option<u8> {
        let file = self
            .volume_mgr
            .open_file_in_dir(self.root_dir, "PROFILE.CFG", Mode::ReadOnly)
            .ok()?;
        let mut buf = [0u8; 1];
        let n = self.volume_mgr.read(file, &mut buf).ok()?;
        let _ = self.volume_mgr.close_file(file);
        if n == 1 { Some(buf[0]) } else { None }
    }

    fn write_track_profile(&mut self, profile_id: u8) -> bool {
        let _ = self
            .volume_mgr
            .delete_file_in_dir(self.root_dir, "PROFILE.CFG");
        let file = match self.volume_mgr.open_file_in_dir(
            self.root_dir,
            "PROFILE.CFG",
            Mode::ReadWriteCreateOrTruncate,
        ) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let data = [profile_id];
        let ok = self.volume_mgr.write(file, &data).is_ok();
        let flush_ok = ok && self.volume_mgr.flush_file(file).is_ok();
        let _ = self.volume_mgr.close_file(file);
        flush_ok
    }

    fn read_display_brightness(&mut self) -> Option<u8> {
        let file = self
            .volume_mgr
            .open_file_in_dir(self.root_dir, "DISP.CFG", Mode::ReadOnly)
            .ok()?;
        let mut buf = [0u8; 1];
        let n = self.volume_mgr.read(file, &mut buf).ok()?;
        let _ = self.volume_mgr.close_file(file);
        if n == 1 { Some(buf[0]) } else { None }
    }

    fn write_display_brightness(&mut self, mode_id: u8) -> bool {
        let _ = self
            .volume_mgr
            .delete_file_in_dir(self.root_dir, "DISP.CFG");
        let file = match self.volume_mgr.open_file_in_dir(
            self.root_dir,
            "DISP.CFG",
            Mode::ReadWriteCreateOrTruncate,
        ) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let data = [mode_id];
        let ok = self.volume_mgr.write(file, &data).is_ok();
        let flush_ok = ok && self.volume_mgr.flush_file(file).is_ok();
        let _ = self.volume_mgr.close_file(file);
        flush_ok
    }

    fn open_dir_from_path(&mut self, path: &[u8]) -> Result<(RawDirectory, bool), ()> {
        if path.is_empty() {
            return Ok((self.root_dir, true));
        }
        let path_str = core::str::from_utf8(path).map_err(|_| ())?;
        let trimmed = path_str.trim_matches('/');
        if trimmed.is_empty() {
            return Ok((self.root_dir, true));
        }

        let mut current = self.root_dir;
        let mut current_is_root = true;

        for component in trimmed.split('/') {
            if component.is_empty() {
                continue;
            }
            let next = match self.volume_mgr.open_dir(current, component) {
                Ok(dir) => dir,
                Err(_) => {
                    self.close_dir_if_needed(current, current_is_root);
                    return Err(());
                }
            };
            self.close_dir_if_needed(current, current_is_root);
            current = next;
            current_is_root = false;
        }

        Ok((current, current_is_root))
    }

    fn close_dir_if_needed(&mut self, dir: RawDirectory, is_root: bool) {
        if !is_root {
            let _ = self.volume_mgr.close_dir(dir);
        }
    }

    fn finish_listing(&mut self) {
        if let Some(dir) = self.transfer.listing_dir.take() {
            self.close_dir_if_needed(dir, self.transfer.listing_dir_is_root);
        }
        self.transfer.listing_in_progress = false;
        self.transfer.listing_dir_is_root = true;
        self.transfer.list_index = 0;
        self.transfer.listing_path_len = 0;
    }

    fn find_oldest_pending_gpz(
        &mut self,
        today: (u16, u8, u8),
        skip_open: Option<(u16, u8, u8)>,
        after: Option<(u16, u8, u8)>,
    ) -> Option<(u16, u8, u8)> {
        let mut years: heapless::Vec<u16, 16> = heapless::Vec::new();
        let _ = self.volume_mgr.iterate_dir(self.root_dir, |entry| {
            if !entry.attributes.is_directory() || should_skip_entry(entry) {
                return;
            }
            if entry.name.extension().is_empty() {
                if let Some(y) = parse_u16_digits(entry.name.base_name()) {
                    if (2020..=2099).contains(&y) && !years.contains(&y) {
                        let _ = years.push(y);
                    }
                }
            }
        });
        years.sort_unstable();

        for y in years {
            let y_digits = year_to_digits(y);
            let y_str = bytes_to_str(&y_digits);
            let Ok(year_dir) = self.volume_mgr.open_dir(self.root_dir, y_str) else {
                continue;
            };
            let mut months: heapless::Vec<u8, 12> = heapless::Vec::new();
            let _ = self.volume_mgr.iterate_dir(year_dir, |entry| {
                if !entry.attributes.is_directory() || should_skip_entry(entry) {
                    return;
                }
                if entry.name.extension().is_empty() {
                    if let Some(m) = parse_u16_digits(entry.name.base_name()) {
                        if (1..=12).contains(&m) {
                            let m_u8 = m as u8;
                            if !months.contains(&m_u8) {
                                let _ = months.push(m_u8);
                            }
                        }
                    }
                }
            });
            let _ = self.volume_mgr.close_dir(year_dir);
            months.sort_unstable();

            for m in months {
                let m_digits = two_digits(m);
                let m_str = bytes_to_str(&m_digits);
                let Ok(year_dir) = self.volume_mgr.open_dir(self.root_dir, y_str) else {
                    continue;
                };
                let month_dir = self.volume_mgr.open_dir(year_dir, m_str);
                let _ = self.volume_mgr.close_dir(year_dir);
                let Ok(month_dir) = month_dir else {
                    continue;
                };

                let mut best_day: Option<u8> = None;
                let _ = self.volume_mgr.iterate_dir(month_dir, |entry| {
                    if entry.attributes.is_directory() || should_skip_entry(entry) {
                        return;
                    }
                    let Some(d) = parse_gpz_base_name(&entry.name, y, m) else {
                        return;
                    };
                    let ymd = (y, m, d);
                    if ymd >= today || Some(ymd) == skip_open {
                        return;
                    }
                    if let Some(a) = after {
                        if ymd <= a {
                            return;
                        }
                    }
                    if best_day.map_or(true, |cur| d < cur) {
                        best_day = Some(d);
                    }
                });
                let _ = self.volume_mgr.close_dir(month_dir);

                if let Some(d) = best_day {
                    return Some((y, m, d));
                }
            }
        }
        None
    }
}

fn split_cstr_dir_and_name(path_cstr: &[u8]) -> Result<(&str, &str), NorError> {
    let len = path_cstr
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(path_cstr.len());
    let path_str = core::str::from_utf8(&path_cstr[..len]).map_err(|_| NorError::FsCorrupt(-22))?;
    let trimmed = path_str.trim_matches('/');
    if trimmed.is_empty() {
        return Err(NorError::FsCorrupt(-22));
    }
    let (dir_path, file_name) = match trimmed.rfind('/') {
        Some(idx) => (&trimmed[..idx], &trimmed[idx + 1..]),
        None => ("", trimmed),
    };
    if file_name.is_empty() {
        return Err(NorError::FsCorrupt(-22));
    }
    Ok((dir_path, file_name))
}

fn parse_u16_digits(bytes: &[u8]) -> Option<u16> {
    if bytes.is_empty() {
        return None;
    }
    let mut val = 0u16;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as u16)?;
    }
    Some(val)
}

fn parse_gpz_base_name(name: &ShortFileName, year: u16, month: u8) -> Option<u8> {
    if !name.extension().eq_ignore_ascii_case(LOG_EXTENSION) {
        return None;
    }
    let base = name.base_name();
    if base.len() != 8 {
        return None;
    }
    let y = parse_u16_digits(&base[0..4])?;
    let m = parse_u16_digits(&base[4..6])?;
    let d = parse_u16_digits(&base[6..8])?;
    if y != year || m != month as u16 || !(1..=31).contains(&d) {
        return None;
    }
    Some(d as u8)
}

fn parse_ymd_from_path(path: &[u8]) -> Option<(u16, u8, u8)> {
    let trimmed = normalize_dir_path(path);
    let base = match trimmed.iter().rposition(|&b| b == b'/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    };
    if base.len() < 12 || base[8] != b'.' {
        return None;
    }
    let y = parse_u16_digits(&base[0..4])?;
    let m = parse_u16_digits(&base[4..6])?;
    let d = parse_u16_digits(&base[6..8])?;
    if !(2020..=2099).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m as u8, d as u8))
}

struct SdCompactFs {
    on_demand: bool,
}

impl SdCompactFs {
    #[inline]
    fn is_aborted(&self, logger: &SdLogger) -> bool {
        if self.on_demand {
            logger.on_demand_aborted
        } else {
            logger.compacting_aborted
        }
    }
}

impl CompactFs for SdCompactFs {
    async fn read_chunk(
        &mut self,
        path_cstr: &[u8],
        offset: u32,
        out: &mut [u8],
    ) -> Result<usize, NorError> {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut().ok_or(NorError::Aborted)?;
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_CMP_STEP);
        if self.is_aborted(logger) {
            return Err(NorError::Aborted);
        }
        let (dir_path, file_name) = split_cstr_dir_and_name(path_cstr)?;
        let (dir, is_root) = logger
            .open_dir_from_path(dir_path.as_bytes())
            .map_err(|_| NorError::NotFound)?;
        let file = match logger
            .volume_mgr
            .open_file_in_dir(dir, file_name, Mode::ReadOnly)
        {
            Ok(file) => file,
            Err(_) => {
                logger.close_dir_if_needed(dir, is_root);
                return Err(NorError::NotFound);
            }
        };
        let len = logger.volume_mgr.file_length(file).unwrap_or(0);
        if offset >= len {
            let _ = logger.volume_mgr.close_file(file);
            logger.close_dir_if_needed(dir, is_root);
            return Ok(0);
        }
        if offset > 0 && logger.volume_mgr.file_seek_from_start(file, offset).is_err() {
            let _ = logger.volume_mgr.close_file(file);
            logger.close_dir_if_needed(dir, is_root);
            return Err(NorError::BusError);
        }
        let res = logger.volume_mgr.read(file, out).map_err(|_| NorError::BusError);
        let _ = logger.volume_mgr.close_file(file);
        logger.close_dir_if_needed(dir, is_root);
        res
    }

    async fn with_append_session<R>(
        &mut self,
        path_cstr: &[u8],
        f: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<(), NorError>) -> R,
    ) -> Result<R, NorError> {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut().ok_or(NorError::Aborted)?;
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_CMP_STEP);
        if self.is_aborted(logger) {
            return Err(NorError::Aborted);
        }
        let (dir_path, file_name) = split_cstr_dir_and_name(path_cstr)?;
        let (dir, is_root) = logger
            .open_dir_from_path(dir_path.as_bytes())
            .map_err(|_| NorError::NotFound)?;
        let file = match logger
            .volume_mgr
            .open_file_in_dir(dir, file_name, Mode::ReadWriteCreateOrAppend)
        {
            Ok(file) => file,
            Err(_) => {
                logger.close_dir_if_needed(dir, is_root);
                return Err(NorError::BusError);
            }
        };
        let result = {
            let mut write_fn = |chunk: &[u8]| -> Result<(), NorError> {
                logger
                    .volume_mgr
                    .write(file, chunk)
                    .map_err(|_| NorError::BusError)
            };
            f(&mut write_fn)
        };
        let flush_ok = logger.volume_mgr.flush_file(file).is_ok();
        let _ = logger.volume_mgr.close_file(file);
        logger.close_dir_if_needed(dir, is_root);
        if !flush_ok {
            return Err(NorError::BusError);
        }
        Ok(result)
    }

    async fn write_new_bytes(&mut self, path_cstr: &[u8], data: &[u8]) -> Result<(), NorError> {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut().ok_or(NorError::Aborted)?;
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_CMP_STEP);
        if self.is_aborted(logger) {
            return Err(NorError::Aborted);
        }
        let (dir_path, file_name) = split_cstr_dir_and_name(path_cstr)?;
        let (dir, is_root) = logger
            .open_dir_from_path(dir_path.as_bytes())
            .map_err(|_| NorError::NotFound)?;
        let _ = logger.volume_mgr.delete_file_in_dir(dir, file_name);
        let file = match logger.volume_mgr.open_file_in_dir(
            dir,
            file_name,
            Mode::ReadWriteCreateOrTruncate,
        ) {
            Ok(file) => file,
            Err(_) => {
                logger.close_dir_if_needed(dir, is_root);
                return Err(NorError::BusError);
            }
        };
        let write_ok = logger.volume_mgr.write(file, data).is_ok();
        let flush_ok = write_ok && logger.volume_mgr.flush_file(file).is_ok();
        let _ = logger.volume_mgr.close_file(file);
        logger.close_dir_if_needed(dir, is_root);
        if flush_ok {
            Ok(())
        } else {
            Err(NorError::BusError)
        }
    }

    async fn remove(&mut self, path_cstr: &[u8]) -> Result<(), NorError> {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut().ok_or(NorError::Aborted)?;
        let (dir_path, file_name) = split_cstr_dir_and_name(path_cstr)?;
        let (dir, is_root) = logger
            .open_dir_from_path(dir_path.as_bytes())
            .map_err(|_| NorError::NotFound)?;
        let res = logger
            .volume_mgr
            .delete_file_in_dir(dir, file_name)
            .map_err(|_| NorError::NotFound);
        logger.close_dir_if_needed(dir, is_root);
        res
    }

    async fn file_size(&mut self, path_cstr: &[u8]) -> Option<u32> {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut()?;
        let (dir_path, file_name) = split_cstr_dir_and_name(path_cstr).ok()?;
        let (dir, is_root) = logger.open_dir_from_path(dir_path.as_bytes()).ok()?;
        let entry = logger.volume_mgr.find_directory_entry(dir, file_name).ok();
        logger.close_dir_if_needed(dir, is_root);
        entry.and_then(|e| {
            if e.attributes.is_directory() {
                None
            } else {
                Some(e.size)
            }
        })
    }

    async fn finalize_compaction(
        &mut self,
        src_cstr: &[u8],
        dst_cstr: &[u8],
        tmp_out_cstr: &[u8],
        tmp_pay_cstr: &[u8],
        year: u16,
        month: u8,
        day: u8,
    ) -> Result<(), NorError> {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut().ok_or(NorError::Aborted)?;
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_CMP_STEP);
        if logger.compacting_aborted || logger.transfer.open_ymd == Some((year, month, day)) {
            return Err(NorError::Aborted);
        }
        let _ = logger.flush_cache();
        logger.close_current_file();

        let (tmp_out_dir_path, tmp_out_name) = split_cstr_dir_and_name(tmp_out_cstr)?;
        let (_, dst_name) = split_cstr_dir_and_name(dst_cstr)?;
        let (_, src_name) = split_cstr_dir_and_name(src_cstr)?;

        let (tmp_dir, tmp_is_root) = logger
            .open_dir_from_path(tmp_out_dir_path.as_bytes())
            .map_err(|_| NorError::NotFound)?;
        let tmp_file = match logger
            .volume_mgr
            .open_file_in_dir(tmp_dir, tmp_out_name, Mode::ReadOnly)
        {
            Ok(file) => file,
            Err(_) => {
                logger.close_dir_if_needed(tmp_dir, tmp_is_root);
                return Err(NorError::NotFound);
            }
        };
        let total_len = logger.volume_mgr.file_length(tmp_file).unwrap_or(0);

        let dst_dir = match logger.ensure_log_directory(year, month) {
            Ok(dir) => dir,
            Err(_) => {
                let _ = logger.volume_mgr.close_file(tmp_file);
                logger.close_dir_if_needed(tmp_dir, tmp_is_root);
                return Err(NorError::BusError);
            }
        };

        let _ = logger.volume_mgr.delete_file_in_dir(dst_dir, dst_name);
        let dst_file = match logger.volume_mgr.open_file_in_dir(
            dst_dir,
            dst_name,
            Mode::ReadWriteCreateOrTruncate,
        ) {
            Ok(file) => file,
            Err(_) => {
                let _ = logger.volume_mgr.close_dir(dst_dir);
                let _ = logger.volume_mgr.close_file(tmp_file);
                logger.close_dir_if_needed(tmp_dir, tmp_is_root);
                return Err(NorError::BusError);
            }
        };

        let mut buf = [0u8; 512];
        let mut copied = 0u32;
        let mut copy_ok = true;
        loop {
            match logger.volume_mgr.read(tmp_file, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if logger.volume_mgr.write(dst_file, &buf[..n]).is_err() {
                        copy_ok = false;
                        break;
                    }
                    copied = copied.saturating_add(n as u32);
                }
                Err(_) => {
                    copy_ok = false;
                    break;
                }
            }
        }
        let flush_ok = copy_ok && copied == total_len && logger.volume_mgr.flush_file(dst_file).is_ok();
        let _ = logger.volume_mgr.close_file(dst_file);
        let _ = logger.volume_mgr.close_file(tmp_file);

        if !flush_ok {
            let _ = logger.volume_mgr.delete_file_in_dir(dst_dir, dst_name);
            let _ = logger.volume_mgr.close_dir(dst_dir);
            logger.close_dir_if_needed(tmp_dir, tmp_is_root);
            return Err(NorError::BusError);
        }

        // Remove the source .gpz only after the .gl0 destination is completely written & flushed.
        let _ = logger.volume_mgr.delete_file_in_dir(dst_dir, src_name);
        let _ = logger.volume_mgr.close_dir(dst_dir);
        let _ = logger.volume_mgr.delete_file_in_dir(tmp_dir, tmp_out_name);
        logger.close_dir_if_needed(tmp_dir, tmp_is_root);

        if !tmp_pay_cstr.is_empty() {
            if let Ok((pay_dir_path, pay_name)) = split_cstr_dir_and_name(tmp_pay_cstr) {
                if let Ok((pay_dir, pay_is_root)) = logger.open_dir_from_path(pay_dir_path.as_bytes()) {
                    let _ = logger.volume_mgr.delete_file_in_dir(pay_dir, pay_name);
                    logger.close_dir_if_needed(pay_dir, pay_is_root);
                }
            }
        }
        Ok(())
    }

    async fn finalize_snapshot(
        &mut self,
        tmp_out_cstr: &[u8],
        dst_tmp_cstr: &[u8],
        tmp_pay_cstr: &[u8],
    ) -> Result<(), NorError> {
        let mut guard = lock_sd_logger().await;
        let logger = guard.as_mut().ok_or(NorError::Aborted)?;
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_CMP_STEP);
        if self.is_aborted(logger) {
            return Err(NorError::Aborted);
        }
        let _ = logger.flush_cache();
        logger.close_current_file();

        if tmp_out_cstr == dst_tmp_cstr {
            if !tmp_pay_cstr.is_empty() {
                if let Ok((pay_dir_path, pay_name)) = split_cstr_dir_and_name(tmp_pay_cstr) {
                    if let Ok((pay_dir, pay_is_root)) =
                        logger.open_dir_from_path(pay_dir_path.as_bytes())
                    {
                        let _ = logger.volume_mgr.delete_file_in_dir(pay_dir, pay_name);
                        logger.close_dir_if_needed(pay_dir, pay_is_root);
                    }
                }
            }
            return Ok(());
        }

        let (tmp_out_dir_path, tmp_out_name) = split_cstr_dir_and_name(tmp_out_cstr)?;
        let (dst_dir_path, dst_name) = split_cstr_dir_and_name(dst_tmp_cstr)?;

        let (tmp_dir, tmp_is_root) = logger
            .open_dir_from_path(tmp_out_dir_path.as_bytes())
            .map_err(|_| NorError::NotFound)?;
        let tmp_file = match logger
            .volume_mgr
            .open_file_in_dir(tmp_dir, tmp_out_name, Mode::ReadOnly)
        {
            Ok(file) => file,
            Err(_) => {
                logger.close_dir_if_needed(tmp_dir, tmp_is_root);
                return Err(NorError::NotFound);
            }
        };
        let total_len = logger.volume_mgr.file_length(tmp_file).unwrap_or(0);

        let (dst_dir, dst_is_root) = match logger.open_dir_from_path(dst_dir_path.as_bytes()) {
            Ok(res) => res,
            Err(_) => {
                let _ = logger.volume_mgr.close_file(tmp_file);
                logger.close_dir_if_needed(tmp_dir, tmp_is_root);
                return Err(NorError::BusError);
            }
        };

        let _ = logger.volume_mgr.delete_file_in_dir(dst_dir, dst_name);
        let dst_file = match logger.volume_mgr.open_file_in_dir(
            dst_dir,
            dst_name,
            Mode::ReadWriteCreateOrTruncate,
        ) {
            Ok(file) => file,
            Err(_) => {
                logger.close_dir_if_needed(dst_dir, dst_is_root);
                let _ = logger.volume_mgr.close_file(tmp_file);
                logger.close_dir_if_needed(tmp_dir, tmp_is_root);
                return Err(NorError::BusError);
            }
        };

        let mut buf = [0u8; 512];
        let mut copied = 0u32;
        let mut copy_ok = true;
        loop {
            match logger.volume_mgr.read(tmp_file, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if logger.volume_mgr.write(dst_file, &buf[..n]).is_err() {
                        copy_ok = false;
                        break;
                    }
                    copied = copied.saturating_add(n as u32);
                }
                Err(_) => {
                    copy_ok = false;
                    break;
                }
            }
        }
        let flush_ok =
            copy_ok && copied == total_len && logger.volume_mgr.flush_file(dst_file).is_ok();
        let _ = logger.volume_mgr.close_file(dst_file);
        let _ = logger.volume_mgr.close_file(tmp_file);

        if !flush_ok {
            let _ = logger.volume_mgr.delete_file_in_dir(dst_dir, dst_name);
            logger.close_dir_if_needed(dst_dir, dst_is_root);
            logger.close_dir_if_needed(tmp_dir, tmp_is_root);
            return Err(NorError::BusError);
        }

        logger.close_dir_if_needed(dst_dir, dst_is_root);
        let _ = logger.volume_mgr.delete_file_in_dir(tmp_dir, tmp_out_name);
        logger.close_dir_if_needed(tmp_dir, tmp_is_root);

        if !tmp_pay_cstr.is_empty() {
            if let Ok((pay_dir_path, pay_name)) = split_cstr_dir_and_name(tmp_pay_cstr) {
                if let Ok((pay_dir, pay_is_root)) = logger.open_dir_from_path(pay_dir_path.as_bytes()) {
                    let _ = logger.volume_mgr.delete_file_in_dir(pay_dir, pay_name);
                    logger.close_dir_if_needed(pay_dir, pay_is_root);
                }
            }
        }
        Ok(())
    }

    async fn remove_empty_source(
        &mut self,
        src_cstr: &[u8],
        _year: u16,
        _month: u8,
        _day: u8,
    ) -> Result<(), NorError> {
        self.remove(src_cstr).await
    }

    async fn yield_now(&mut self) {
        yield_now().await;
    }
}

async fn run_on_demand_job(
    req: OnDemandReq,
    encoder: &mut StreamingEncoderV3,
    read_buf: &mut [u8; 4096],
    stage_buf: &mut [u8; 4096],
) {
    let t0 = Instant::now();
    let mut fs = SdCompactFs { on_demand: true };
    let res = compact_gpz_snapshot_to_tmp(
        &mut fs,
        encoder,
        read_buf,
        stage_buf,
        &req.src_cpath[..req.src_cpath_len + 1],
        COMP_DL_TMP,
        req.snapshot_len,
        req.ymd.0,
        req.ymd.1,
        req.ymd.2,
    )
    .await;
    let elapsed_ms = t0.elapsed().as_millis();

    {
        let mut guard = lock_sd_logger().await;
        if let Some(logger) = guard.as_mut() {
            logger.on_demand_active = false;
            logger.on_demand_ymd = None;
            logger.on_demand_aborted = false;
        }
    }

    match &res {
        Ok(stats) => {
            defmt::info!(
                "SD on-demand GPSL0 v3: {} pts, {}B -> {}B in {}ms (yields={})",
                stats.n_points,
                stats.gpz_bytes,
                stats.gpsl0_bytes,
                elapsed_ms,
                stats.yields
            );
        }
        Err(e) => {
            defmt::warn!(
                "SD on-demand GPSL0 v3 failed in {}ms: {:?}",
                elapsed_ms,
                defmt::Debug2Format(e)
            );
        }
    }

    ON_DEMAND_RESP.signal(OnDemandResp {
        req_id: req.req_id,
        result: res.map(|s| s.gpsl0_bytes),
    });
}

/// Background task on `board-v1`: converts completed prior-day `.gpz` tracks to `.gl0`
/// (FAT 8.3 GPSL0 v3) and serves high-priority on-demand download snapshots with cooperative async yielding.
#[embassy_executor::task]
pub async fn compaction_task() {
    let encoder = GPSL0_ENCODER.take();
    let read_buf = COMPACT_READ_BUF.take();
    let stage_buf = COMPACT_STAGE_BUF.take();
    let mut fs = SdCompactFs { on_demand: false };
    let mut failed_after_ymd: Option<(u16, u8, u8)> = None;
    let mut last_today_packed: u32 = 0;

    loop {
        match select(ON_DEMAND_REQ.wait(), COMPACT_SIGNAL.wait()).await {
            Either::First(req) => {
                run_on_demand_job(req, encoder, read_buf, stage_buf).await;
                continue;
            }
            Either::Second(()) => {}
        }

        loop {
            if let Some(req) = ON_DEMAND_REQ.try_take() {
                run_on_demand_job(req, encoder, read_buf, stage_buf).await;
                continue;
            }

            let today_packed = TODAY_YMD_PACKED.load(AtomicOrdering::Relaxed);
            let Some(today) = unpack_ymd(today_packed) else {
                break;
            };
            if today_packed != last_today_packed {
                last_today_packed = today_packed;
                failed_after_ymd = None;
            }
            if crate::battery::is_low_battery() {
                defmt::debug!("SD GPSL0 compaction deferred: low battery");
                break;
            }

            let next_target = {
                let mut guard = lock_sd_logger().await;
                match guard.as_mut() {
                    Some(logger) => {
                        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_CMP_FIND);
                        let skip_open = logger.transfer.open_ymd;
                        let target = logger.find_oldest_pending_gpz(today, skip_open, failed_after_ymd);
                        if let Some((y, m, d)) = target {
                            logger.compacting_ymd = Some((y, m, d));
                            logger.compacting_aborted = false;
                            // Clean any interrupted .gl0 for this date while .gpz is still intact.
                            let mut dst_cpath = [0u8; 32];
                            let _ = format_track_cpath(y, m, d, b"gl0", &mut dst_cpath);
                            if let Ok((dir_path, dst_name)) = split_cstr_dir_and_name(&dst_cpath) {
                                if let Ok((dir, is_root)) =
                                    logger.open_dir_from_path(dir_path.as_bytes())
                                {
                                    let _ = logger.volume_mgr.delete_file_in_dir(dir, dst_name);
                                    logger.close_dir_if_needed(dir, is_root);
                                }
                            }
                        }
                        target
                    }
                    None => None,
                }
            };

            let Some((y, m, d)) = next_target else {
                break;
            };

            defmt::info!("Compacting SD {:04}-{:02}-{:02}.gpz -> .gl0", y, m, d);
            let t0 = Instant::now();
            let res = compact_gpz_file_with_ext(&mut fs, encoder, read_buf, stage_buf, y, m, d, b"gl0").await;
            let elapsed_ms = t0.elapsed().as_millis();

            {
                let mut guard = lock_sd_logger().await;
                if let Some(logger) = guard.as_mut() {
                    logger.compacting_ymd = None;
                    logger.compacting_aborted = false;
                }
            }

            match res {
                Ok(stats) => {
                    defmt::info!(
                        "SD GPSL0 v3 compacted {:04}-{:02}-{:02}: {} pts, {}B -> {}B in {}ms (yields={})",
                        stats.year,
                        stats.month,
                        stats.day,
                        stats.n_points,
                        stats.gpz_bytes,
                        stats.gpsl0_bytes,
                        elapsed_ms,
                        stats.yields
                    );
                }
                Err(NorError::LowBatteryWriteLocked) => {
                    defmt::debug!("SD GPSL0 compaction paused: low battery");
                    break;
                }
                Err(NorError::Aborted) => {
                    defmt::debug!("SD GPSL0 compaction aborted/preempted; will retry later");
                    match select(ON_DEMAND_REQ.wait(), Timer::after_secs(5)).await {
                        Either::First(req) => {
                            run_on_demand_job(req, encoder, read_buf, stage_buf).await;
                        }
                        Either::Second(()) => {}
                    }
                }
                Err(e) => {
                    defmt::warn!(
                        "SD GPSL0 compaction failed for {:04}-{:02}-{:02}: {:?}",
                        y,
                        m,
                        d,
                        defmt::Debug2Format(&e)
                    );
                    failed_after_ymd = Some((y, m, d));
                }
            }
        }
    }
}

fn normalize_dir_path(path: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = path.len();
    while start < end && path[start] == b'/' {
        start += 1;
    }
    while end > start && path[end - 1] == b'/' {
        end -= 1;
    }
    &path[start..end]
}

#[derive(Clone)]
struct GpxFileInfo {
    name: ShortFileName,
    size: u32,
}

impl GpxFileInfo {
    fn new(entry: &DirEntry) -> Self {
        Self {
            name: entry.name.clone(),
            size: entry.size,
        }
    }
}

fn find_oldest_index(files: &[GpxFileInfo]) -> usize {
    let mut oldest = 0;
    for (idx, file) in files.iter().enumerate().skip(1) {
        if compare_short_name(&file.name, &files[oldest].name) == Ordering::Less {
            oldest = idx;
        }
    }
    oldest
}

fn compare_short_name(a: &ShortFileName, b: &ShortFileName) -> Ordering {
    let base_cmp = a.base_name().cmp(b.base_name());
    if base_cmp != Ordering::Equal {
        return base_cmp;
    }
    a.extension().cmp(b.extension())
}

fn short_name_to_buf(name: &ShortFileName, out: &mut [u8; MAX_PATH_LENGTH]) -> usize {
    let base = name.base_name();
    let ext = name.extension();
    let mut len = 0;
    let base_len = core::cmp::min(base.len(), out.len());
    out[..base_len].copy_from_slice(&base[..base_len]);
    len += base_len;

    if !ext.is_empty() && len < out.len() {
        out[len] = b'.';
        len += 1;
        let ext_len = core::cmp::min(ext.len(), out.len() - len);
        out[len..len + ext_len].copy_from_slice(&ext[..ext_len]);
        if ext.eq_ignore_ascii_case(LOG_EXTENSION) || ext.eq_ignore_ascii_case(b"gl0") {
            for byte in &mut out[len..len + ext_len] {
                *byte = byte.to_ascii_lowercase();
            }
        }
        len += ext_len;
    }

    len
}

fn should_skip_entry(entry: &DirEntry) -> bool {
    entry.name == ShortFileName::this_dir()
        || entry.name == ShortFileName::parent_dir()
        || entry.name.base_name().first() == Some(&b'_')
}

fn is_gpx_entry(entry: &DirEntry) -> bool {
    entry.name.extension().eq_ignore_ascii_case(LOG_EXTENSION)
}

struct GpsTimeSource;

impl TimeSource for GpsTimeSource {
    fn get_timestamp(&self) -> Timestamp {
        let packed = GPS_TIME.load(AtomicOrdering::Relaxed);
        if packed == 0 {
            // Fallback when GPS time not yet available
            return Timestamp::from_calendar(2025, 1, 1, 0, 0, 0).unwrap();
        }
        let year = ((packed >> 25) & 0x7F) as u16 + 1980;
        let month = ((packed >> 21) & 0x0F) as u8;
        let day = ((packed >> 16) & 0x1F) as u8;
        let hour = ((packed >> 11) & 0x1F) as u8;
        let minute = ((packed >> 5) & 0x3F) as u8;
        let second = ((packed & 0x1F) * 2) as u8;
        Timestamp::from_calendar(year, month, day, hour, minute, second)
            .unwrap_or_else(|_| Timestamp::from_calendar(2025, 1, 1, 0, 0, 0).unwrap())
    }
}

pub(crate) struct SdSpiDevice {
    spi: Spim<'static>,
    cs: Output<'static>,
    config: spim::Config,
    needs_idle_byte: bool,
}

impl SdSpiDevice {
    fn new(spi: Spim<'static>, mut cs: Output<'static>, config: spim::Config) -> Self {
        cs.set_high();
        Self {
            spi,
            cs,
            config,
            needs_idle_byte: false,
        }
    }

    fn finish_idle(&mut self) {
        if !self.needs_idle_byte {
            return;
        }
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_IDLE_CLK);
        self.cs.set_high();
        // SD SPI spec §7.2.2: clock out 8 trailing clocks with CS high so the card
        // releases MISO and drops into low-power standby between high-level SD operations.
        let _ = SpiBus::write(&mut self.spi, &[0xFF]);
        let _ = SpiBus::flush(&mut self.spi);
        self.needs_idle_byte = false;
    }

    fn set_frequency(&mut self, frequency: spim::Frequency) {
        self.config.frequency = frequency;
        let _ = self.spi.set_config(&self.config);
    }

    fn send_idle_clocks(&mut self) -> Result<(), embassy_nrf::spim::Error> {
        self.cs.set_high();
        let idle = [0xFFu8; 10];
        SpiBus::write(&mut self.spi, &idle)?;
        let _ = SpiBus::flush(&mut self.spi);
        self.needs_idle_byte = false;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SdSpiError {
    Spi(embassy_nrf::spim::Error),
}

impl embedded_hal::spi::Error for SdSpiError {
    fn kind(&self) -> embedded_hal::spi::ErrorKind {
        embedded_hal::spi::ErrorKind::Other
    }
}

impl embedded_hal::spi::ErrorType for SdSpiDevice {
    type Error = SdSpiError;
}

impl SpiDevice<u8> for SdSpiDevice {
    fn transaction(&mut self, operations: &mut [Operation<'_, u8>]) -> Result<(), Self::Error> {
        let _diag = crate::diag::DiagScope::enter(crate::diag::SD_SPI_TX);
        self.needs_idle_byte = true;
        self.cs.set_low();

        for op in operations {
            let result = match op {
                Operation::Read(buf) => SpiBus::read(&mut self.spi, buf),
                Operation::Write(buf) => SpiBus::write(&mut self.spi, buf),
                Operation::Transfer(read, write) => SpiBus::transfer(&mut self.spi, read, write),
                Operation::TransferInPlace(buf) => SpiBus::transfer_in_place(&mut self.spi, buf),
                Operation::DelayNs(ns) => {
                    embassy_time::block_for(embassy_time::Duration::from_nanos(*ns as u64));
                    Ok(())
                }
            };
            if let Err(err) = result {
                self.cs.set_high();
                return Err(SdSpiError::Spi(err));
            }
        }

        if let Err(err) = SpiBus::flush(&mut self.spi) {
            self.cs.set_high();
            return Err(SdSpiError::Spi(err));
        }

        self.cs.set_high();
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct GpxPointInternal {
    timestamp: u32,
    latitude_scaled_1e5: i32,
    longitude_scaled_1e5: i32,
    altitude_m_scaled_1e1: i32,
}

struct GpsDataEncoder {
    buffer: [u8; ENCODER_BUFFER_SIZE],
    buffer_len: usize,
    previous_point: GpxPointInternal,
    full_block_interval: usize,
    points_since_last_full_block: usize,
    is_first_point: bool,
}

impl GpsDataEncoder {
    fn new(full_block_interval: usize) -> Self {
        Self {
            buffer: [0; ENCODER_BUFFER_SIZE],
            buffer_len: 0,
            previous_point: GpxPointInternal::default(),
            full_block_interval: full_block_interval.max(1),
            points_since_last_full_block: 0,
            is_first_point: true,
        }
    }

    fn clear(&mut self) {
        *self = Self::new(self.full_block_interval);
    }

    fn buffer(&self) -> &[u8] {
        &self.buffer[..self.buffer_len]
    }

    fn encode(&mut self, point: GpxPointInternal) -> usize {
        self.buffer_len = 0;
        let mut use_full = false;

        if self.is_first_point {
            use_full = true;
        } else if self.full_block_interval == 1 {
            use_full = true;
        } else if self.points_since_last_full_block >= self.full_block_interval - 1 {
            use_full = true;
        }

        if use_full {
            self.write_u8(0xFF);
            self.write_u32_le(point.timestamp);
            self.write_i32_le(point.latitude_scaled_1e5);
            self.write_i32_le(point.longitude_scaled_1e5);
            self.write_i32_le(point.altitude_m_scaled_1e1);
            self.points_since_last_full_block = 0;
            self.is_first_point = false;
        } else {
            let delta_timestamp = point.timestamp as i32 - self.previous_point.timestamp as i32;
            let delta_latitude =
                point.latitude_scaled_1e5 - self.previous_point.latitude_scaled_1e5;
            let delta_longitude =
                point.longitude_scaled_1e5 - self.previous_point.longitude_scaled_1e5;
            let delta_altitude =
                point.altitude_m_scaled_1e1 - self.previous_point.altitude_m_scaled_1e1;

            let mut header = 0u8;
            if delta_timestamp != 0 {
                header |= 1 << 3;
            }
            if delta_latitude != 0 {
                header |= 1 << 2;
            }
            if delta_longitude != 0 {
                header |= 1 << 1;
            }
            if delta_altitude != 0 {
                header |= 1 << 0;
            }

            self.write_u8(header);
            if delta_timestamp != 0 {
                self.write_varint_s32(delta_timestamp);
            }
            if delta_latitude != 0 {
                self.write_varint_s32(delta_latitude);
            }
            if delta_longitude != 0 {
                self.write_varint_s32(delta_longitude);
            }
            if delta_altitude != 0 {
                self.write_varint_s32(delta_altitude);
            }
            self.points_since_last_full_block += 1;
        }

        self.previous_point = point;
        self.buffer_len
    }

    fn write_u8(&mut self, value: u8) {
        if self.buffer_len < self.buffer.len() {
            self.buffer[self.buffer_len] = value;
            self.buffer_len += 1;
        }
    }

    fn write_u32_le(&mut self, value: u32) {
        if self.buffer_len + 4 <= self.buffer.len() {
            let bytes = value.to_le_bytes();
            self.buffer[self.buffer_len..self.buffer_len + 4].copy_from_slice(&bytes);
            self.buffer_len += 4;
        }
    }

    fn write_i32_le(&mut self, value: i32) {
        self.write_u32_le(value as u32);
    }

    fn write_varint_s32(&mut self, value: i32) {
        let mut zz = ((value as u32) << 1) ^ ((value >> 31) as u32);
        while zz >= 0x80 && self.buffer_len < self.buffer.len() {
            self.write_u8((zz as u8) | 0x80);
            zz >>= 7;
        }
        self.write_u8(zz as u8);
    }
}

fn build_log_filename(year: u16, month: u8, day: u8) -> Filename {
    let mut buf = [0u8; 32];
    let mut pos = 0;
    
    // 构建路径: YYYY/MM/YYYYMMDD.gpz
    let year_digits = year_to_digits(year);
    let month_digits = two_digits(month);
    let day_digits = two_digits(day);
    
    // 年份目录 (YYYY)
    buf[pos] = year_digits[0]; pos += 1;
    buf[pos] = year_digits[1]; pos += 1;
    buf[pos] = year_digits[2]; pos += 1;
    buf[pos] = year_digits[3]; pos += 1;
    buf[pos] = b'/'; pos += 1;
    
    // 月份目录 (MM)
    buf[pos] = month_digits[0]; pos += 1;
    buf[pos] = month_digits[1]; pos += 1;
    buf[pos] = b'/'; pos += 1;
    
    // 文件名: YYYYMMDD
    buf[pos] = year_digits[0]; pos += 1;
    buf[pos] = year_digits[1]; pos += 1;
    buf[pos] = year_digits[2]; pos += 1;
    buf[pos] = year_digits[3]; pos += 1;
    buf[pos] = month_digits[0]; pos += 1;
    buf[pos] = month_digits[1]; pos += 1;
    buf[pos] = day_digits[0]; pos += 1;
    buf[pos] = day_digits[1]; pos += 1;
    
    // 扩展名 .gpz
    buf[pos] = b'.'; pos += 1;
    buf[pos] = LOG_EXTENSION[0]; pos += 1;
    buf[pos] = LOG_EXTENSION[1]; pos += 1;
    buf[pos] = LOG_EXTENSION[2]; pos += 1;
    
    Filename { buf, len: pos }
}

fn build_bare_filename(year: u16, month: u8, day: u8) -> Filename {
    let mut buf = [0u8; 32];
    let mut pos = 0;
    
    // 构建文件名: YYYYMMDD.gpz (无路径)
    let year_digits = year_to_digits(year);
    let month_digits = two_digits(month);
    let day_digits = two_digits(day);
    
    // 文件名: YYYYMMDD
    buf[pos] = year_digits[0]; pos += 1;
    buf[pos] = year_digits[1]; pos += 1;
    buf[pos] = year_digits[2]; pos += 1;
    buf[pos] = year_digits[3]; pos += 1;
    buf[pos] = month_digits[0]; pos += 1;
    buf[pos] = month_digits[1]; pos += 1;
    buf[pos] = day_digits[0]; pos += 1;
    buf[pos] = day_digits[1]; pos += 1;
    
    // 扩展名 .gpz
    buf[pos] = b'.'; pos += 1;
    buf[pos] = LOG_EXTENSION[0]; pos += 1;
    buf[pos] = LOG_EXTENSION[1]; pos += 1;
    buf[pos] = LOG_EXTENSION[2]; pos += 1;
    
    Filename { buf, len: pos }
}

struct Filename {
    buf: [u8; 32],
    len: usize,
}

impl Filename {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("00000000.gpz")
    }
}

fn year_to_digits(year: u16) -> [u8; 4] {
    let y = year as u32;
    [
        b'0' + ((y / 1000) % 10) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
    ]
}

fn two_digits(value: u8) -> [u8; 2] {
    let v = value as u32;
    [b'0' + ((v / 10) % 10) as u8, b'0' + (v % 10) as u8]
}

fn bytes_to_str(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("")
}

fn unix_to_date(timestamp: u32) -> Option<(u16, u8, u8)> {
    let mut days = timestamp / 86_400;
    let mut year: u16 = 1970;

    loop {
        let year_days = if is_leap_year(year) { 366 } else { 365 };
        if days >= year_days {
            days -= year_days;
            year = year.wrapping_add(1);
        } else {
            break;
        }
    }

    let mut month: u8 = 1;
    let mut days_in_month = [31u32, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if is_leap_year(year) {
        days_in_month[1] = 29;
    }
    for dim in days_in_month.iter() {
        if days >= *dim {
            days -= *dim;
            month = month.wrapping_add(1);
        } else {
            break;
        }
    }

    let day = (days + 1) as u8;
    Some((year, month, day))
}

fn is_leap_year(year: u16) -> bool {
    year % 4 == 0
}

fn round_f64(value: f64) -> f64 {
    round(value)
}

fn round_f32(value: f32) -> f32 {
    roundf(value)
}



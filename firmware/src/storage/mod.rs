pub mod gpsl0_compact;
pub mod gpz;
pub mod internal_kv;
#[cfg(feature = "board-v2")]
pub mod lfs_store;
pub mod nor_w25q128;
#[cfg(feature = "board-v2")]
pub mod pending_buf;

#[cfg(feature = "board-v1")]
pub mod sd_fat;

#[cfg(feature = "ble")]
pub use internal_kv::init_internal_kv;
pub use internal_kv::{FINDMY_KEY_SIZE, FINDMY_SK_CACHE_SIZE};

#[cfg(feature = "board-v1")]
#[allow(unused_imports)]
pub(crate) use sd_fat::SdSpiDevice;
#[cfg(feature = "board-v1")]
#[allow(unused_imports)]
pub use sd_fat::{
    ListDirOutcome, MAX_PATH_LENGTH, append_gpx_point, close_file, compaction_task, delete_file,
    enter_usb_mode, exit_usb_mode, flush_sd_cache, init_sd_logger, list_dir_next, open_file,
    open_file_compressed, read_file, reset_transfer_state, set_gps_time, trigger_compaction,
    with_usb_card,
};

// ---------------------------------------------------------------------------
// Unified small-config persistence: internal flash KV (primary) with one-time
// automatic fallback migration from legacy external SD FAT32 / W25Q128 files.
// ---------------------------------------------------------------------------

async fn legacy_read_findmy_keys() -> Option<[u8; FINDMY_KEY_SIZE]> {
    #[cfg(feature = "board-v1")]
    {
        sd_fat::read_findmy_keys().await
    }
    #[cfg(feature = "board-v2")]
    {
        v2_nor::read_findmy_keys().await
    }
}

async fn legacy_read_findmy_sk_cache() -> Option<[u8; FINDMY_SK_CACHE_SIZE]> {
    #[cfg(feature = "board-v1")]
    {
        sd_fat::read_findmy_sk_cache().await
    }
    #[cfg(feature = "board-v2")]
    {
        v2_nor::read_findmy_sk_cache().await
    }
}

async fn legacy_delete_findmy_sk_cache() {
    #[cfg(feature = "board-v1")]
    {
        let _ = sd_fat::delete_findmy_sk_cache().await;
    }
    #[cfg(feature = "board-v2")]
    {
        let _ = v2_nor::delete_findmy_sk_cache().await;
    }
}

async fn legacy_read_track_profile() -> Option<u8> {
    #[cfg(feature = "board-v1")]
    {
        sd_fat::read_track_profile().await
    }
    #[cfg(feature = "board-v2")]
    {
        v2_nor::read_track_profile().await
    }
}

async fn legacy_read_display_brightness() -> Option<u8> {
    #[cfg(feature = "board-v1")]
    {
        sd_fat::read_display_brightness().await
    }
    #[cfg(feature = "board-v2")]
    {
        v2_nor::read_display_brightness().await
    }
}

pub async fn read_findmy_keys() -> Option<[u8; FINDMY_KEY_SIZE]> {
    if let Some(keys) = internal_kv::read_findmy_keys().await {
        return Some(keys);
    }
    let legacy = legacy_read_findmy_keys().await?;
    if internal_kv::write_findmy_keys(&legacy).await {
        defmt::info!("Migrated FINDMY.KEY from external storage to internal flash KV");
    }
    Some(legacy)
}

pub async fn write_findmy_keys(data: &[u8; FINDMY_KEY_SIZE]) -> bool {
    internal_kv::write_findmy_keys(data).await
}

pub async fn read_findmy_sk_cache() -> Option<[u8; FINDMY_SK_CACHE_SIZE]> {
    if let Some(cache) = internal_kv::read_findmy_sk_cache().await {
        return Some(cache);
    }
    let legacy = legacy_read_findmy_sk_cache().await?;
    if internal_kv::write_findmy_sk_cache(&legacy).await {
        defmt::info!("Migrated FINDMY.SKC from external storage to internal flash KV");
    }
    Some(legacy)
}

pub async fn write_findmy_sk_cache(data: &[u8; FINDMY_SK_CACHE_SIZE]) -> bool {
    internal_kv::write_findmy_sk_cache(data).await
}

pub async fn delete_findmy_sk_cache() -> bool {
    let ok = internal_kv::delete_findmy_sk_cache().await;
    legacy_delete_findmy_sk_cache().await;
    ok
}

pub async fn read_track_profile() -> Option<u8> {
    if let Some(id) = internal_kv::read_track_profile().await {
        return Some(id);
    }
    let legacy = legacy_read_track_profile().await?;
    if internal_kv::write_track_profile(legacy).await {
        defmt::info!("Migrated PROFILE.CFG from external storage to internal flash KV");
    }
    Some(legacy)
}

pub async fn write_track_profile(profile_id: u8) -> bool {
    internal_kv::write_track_profile(profile_id).await
}

pub async fn read_display_brightness() -> Option<u8> {
    if let Some(mode) = internal_kv::read_display_brightness().await {
        return Some(mode);
    }
    let legacy = legacy_read_display_brightness().await?;
    if internal_kv::write_display_brightness(legacy).await {
        defmt::info!("Migrated DISP.CFG from external storage to internal flash KV");
    }
    Some(legacy)
}

pub async fn write_display_brightness(mode_id: u8) -> bool {
    internal_kv::write_display_brightness(mode_id).await
}

#[cfg(feature = "board-v2")]
mod v2_nor {
    use core::pin::Pin;
    use core::sync::atomic::{AtomicU32, Ordering};
    use embassy_futures::select::{Either, select};
    use embassy_futures::yield_now;
    use embassy_nrf::gpio::{Level, Output, OutputDrive};
    use embassy_nrf::spim::{self, Frequency, MODE_0};
    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use embassy_sync::mutex::Mutex;
    use embassy_sync::signal::Signal;
    use embassy_time::{Duration, Instant, Timer};
    use gpsl0_core::stream::StreamingEncoderV3;
    use static_cell::ConstStaticCell;

    use super::gpsl0_compact::{
        COMP_DL_TMP, CompactFs, ON_DEMAND_MIN_GPZ_BYTES, compact_gpz_file, compact_gpz_snapshot,
        required_free_bytes_for_snapshot, should_compact_on_demand,
    };
    use super::gpz::{
        ENCODER_BUFFER_SIZE, FULL_BLOCK_INTERVAL, GpsDataEncoder, GpxPointInternal,
        format_track_cpath, unix_to_date,
    };
    use super::lfs_store::LfsWorkspace;
    use super::nor_w25q128::{
        CMD_BLOCK_ERASE_64K, CMD_DEEP_POWER_DOWN, CMD_JEDEC_ID, CMD_PAGE_PROGRAM, CMD_READ_DATA,
        CMD_READ_SR1, CMD_RELEASE_POWER_DOWN, CMD_SECTOR_ERASE_4K, CMD_WRITE_ENABLE,
        FLASH_PAGE_SIZE, NorError, NorFlashBus,
    };
    use super::pending_buf::{PendingWriteBuf, V2_PENDING_CAP, V2_PENDING_FLUSH_THRESHOLD};
    use crate::Irqs;
    use crate::board::{self, AonFlashPeripherals};

    pub const MAX_PATH_LENGTH: usize = 64;
    pub const FINDMY_KEY_SIZE: usize = 68;
    pub const FINDMY_SK_CACHE_SIZE: usize = 36;

    const FINDMY_KEY_PATH: &[u8] = b"/FINDMY.KEY\0";
    const FINDMY_SKC_PATH: &[u8] = b"/FINDMY.SKC\0";
    const FINDMY_TMP_PATH: &[u8] = b"/_fm.tmp\0";
    const PROFILE_CFG_PATH: &[u8] = b"/PROFILE.CFG\0";
    const PROFILE_TMP_PATH: &[u8] = b"/_pf.tmp\0";
    const DISP_CFG_PATH: &[u8] = b"/DISP.CFG\0";
    const DISP_TMP_PATH: &[u8] = b"/_dp.tmp\0";
    const EPO_TMP_PATH: &[u8] = b"/_epo.tmp\0";
    const EPO_BIN_PATH: &[u8] = b"/_epo.bin\0";

    #[derive(Clone)]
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

    struct W25q128Spim<'d> {
        spi: spim::Spim<'d>,
        cs: Output<'d>,
        last_op_timeout_ms: u64,
    }

    impl<'d> W25q128Spim<'d> {
        fn new(p: &'d mut AonFlashPeripherals) -> Self {
            let mut cfg = spim::Config::default();
            cfg.frequency = Frequency::M8;
            cfg.mode = MODE_0;
            cfg.orc = 0xFF;
            let spi = spim::Spim::new(
                p.spi.reborrow(),
                Irqs,
                p.sck.reborrow(),
                p.miso.reborrow(),
                p.mosi.reborrow(),
                cfg,
            );
            let cs = Output::new(p.cs.reborrow(), Level::High, OutputDrive::Standard);
            Self {
                spi,
                cs,
                last_op_timeout_ms: 500,
            }
        }

        fn cmd_addr(&mut self, opcode: u8, addr: u32) -> Result<(), NorError> {
            let hdr = [
                opcode,
                ((addr >> 16) & 0xFF) as u8,
                ((addr >> 8) & 0xFF) as u8,
                (addr & 0xFF) as u8,
            ];
            self.cs.set_low();
            let res = self.spi.blocking_write(&hdr);
            self.cs.set_high();
            res.map_err(|_| NorError::BusError)
        }
    }

    impl<'d> Drop for W25q128Spim<'d> {
        fn drop(&mut self) {
            self.cs.set_high();
        }
    }

    impl<'d> NorFlashBus for W25q128Spim<'d> {
        fn is_write_locked(&self) -> bool {
            crate::battery::is_low_battery()
        }

        fn wake_from_dpd(&mut self) -> Result<(), NorError> {
            let cmd = [CMD_RELEASE_POWER_DOWN];
            self.cs.set_low();
            let res = self.spi.blocking_write(&cmd);
            self.cs.set_high();
            cortex_m::asm::delay(640); // tRES1 >= 3 us (~10 us at 64 MHz)
            res.map_err(|_| NorError::BusError)
        }

        fn enter_dpd(&mut self) -> Result<(), NorError> {
            let cmd = [CMD_DEEP_POWER_DOWN];
            self.cs.set_low();
            let res = self.spi.blocking_write(&cmd);
            self.cs.set_high();
            cortex_m::asm::delay(320); // tDP >= 3 us (~5 us at 64 MHz) before pin release
            res.map_err(|_| NorError::BusError)
        }

        fn read_jedec_id(&mut self) -> Result<[u8; 3], NorError> {
            let cmd = [CMD_JEDEC_ID];
            let mut id = [0u8; 3];
            self.cs.set_low();
            let r1 = self.spi.blocking_write(&cmd);
            let r2 = if r1.is_ok() {
                self.spi.blocking_read(&mut id)
            } else {
                Ok(())
            };
            self.cs.set_high();
            r1.and(r2).map_err(|_| NorError::BusError)?;
            Ok(id)
        }

        fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), NorError> {
            let hdr = [
                CMD_READ_DATA,
                ((addr >> 16) & 0xFF) as u8,
                ((addr >> 8) & 0xFF) as u8,
                (addr & 0xFF) as u8,
            ];
            self.cs.set_low();
            let r1 = self.spi.blocking_write(&hdr);
            let r2 = if r1.is_ok() && !buf.is_empty() {
                self.spi.blocking_read(buf)
            } else {
                Ok(())
            };
            self.cs.set_high();
            r1.and(r2).map_err(|_| NorError::BusError)
        }

        fn write_enable(&mut self) -> Result<(), NorError> {
            let cmd = [CMD_WRITE_ENABLE];
            self.cs.set_low();
            let res = self.spi.blocking_write(&cmd);
            self.cs.set_high();
            res.map_err(|_| NorError::BusError)
        }

        fn page_program(&mut self, addr: u32, data: &[u8]) -> Result<(), NorError> {
            if data.is_empty() || data.len() > 256 {
                return Err(NorError::BusError);
            }
            self.last_op_timeout_ms = 500;
            let mut frame = [0u8; 260];
            frame[0] = CMD_PAGE_PROGRAM;
            frame[1] = ((addr >> 16) & 0xFF) as u8;
            frame[2] = ((addr >> 8) & 0xFF) as u8;
            frame[3] = (addr & 0xFF) as u8;
            frame[4..4 + data.len()].copy_from_slice(data);
            self.cs.set_low();
            let res = self.spi.blocking_write(&frame[..4 + data.len()]);
            self.cs.set_high();
            res.map_err(|_| NorError::BusError)
        }

        fn sector_erase_4k(&mut self, addr: u32) -> Result<(), NorError> {
            self.last_op_timeout_ms = 500;
            self.cmd_addr(CMD_SECTOR_ERASE_4K, addr)
        }

        fn block_erase_64k(&mut self, addr: u32) -> Result<(), NorError> {
            self.last_op_timeout_ms = 2500;
            self.cmd_addr(CMD_BLOCK_ERASE_64K, addr)
        }

        fn wait_ready(&mut self) -> Result<(), NorError> {
            let cmd = [CMD_READ_SR1];
            let mut sr = [0u8; 1];
            let deadline = Instant::now() + Duration::from_millis(self.last_op_timeout_ms);
            loop {
                self.cs.set_low();
                let r1 = self.spi.blocking_write(&cmd);
                let r2 = if r1.is_ok() {
                    self.spi.blocking_read(&mut sr)
                } else {
                    Ok(())
                };
                self.cs.set_high();
                r1.and(r2).map_err(|_| NorError::BusError)?;
                if (sr[0] & 0x01) == 0 {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Err(NorError::Timeout);
                }
                cortex_m::asm::delay(640);
            }
        }
    }

    #[derive(Clone)]
    struct DlCacheEntry {
        src_cpath: [u8; MAX_PATH_LENGTH + 4],
        src_cpath_len: usize,
        ymd: Option<(u16, u8, u8)>,
        src_size: u32,
        out_size: u32,
        in_ram: bool,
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
        result: Result<(u32, bool), NorError>,
    }

    struct NorRuntime {
        periphs: Option<AonFlashPeripherals>,
        present: bool,
        lfs: Pin<&'static mut LfsWorkspace>,
        encoder: GpsDataEncoder,
        pending: &'static mut PendingWriteBuf<
            V2_PENDING_FLUSH_THRESHOLD,
            V2_PENDING_CAP,
            FLASH_PAGE_SIZE,
        >,
        open_cpath: [u8; MAX_PATH_LENGTH + 4],
        open_cpath_len: usize,
        open_in_ram: bool,
        open_ram_len: usize,
        open_ymd: Option<(u16, u8, u8)>,
        dir_cpath: [u8; MAX_PATH_LENGTH + 4],
        dir_cpath_len: usize,
        dir_cursor: usize,
        compacting_ymd: Option<(u16, u8, u8)>,
        compacting_aborted: bool,
        dl_cache: Option<DlCacheEntry>,
        dl_ram_buf: &'static mut [u8; 8192],
        cached_free_bytes: Option<u32>,
        on_demand_active: bool,
        on_demand_ymd: Option<(u16, u8, u8)>,
        on_demand_aborted: bool,
    }

    static NOR_RT: Mutex<CriticalSectionRawMutex, Option<NorRuntime>> = Mutex::new(None);
    static LFS_WORKSPACE: ConstStaticCell<LfsWorkspace> =
        ConstStaticCell::new(LfsWorkspace::new_zeroed());
    static GPSL0_ENCODER: ConstStaticCell<StreamingEncoderV3> =
        ConstStaticCell::new(StreamingEncoderV3::new_unconfigured());
    static COMPACT_READ_BUF: ConstStaticCell<[u8; 4096]> = ConstStaticCell::new([0u8; 4096]);
    static COMPACT_STAGE_BUF: ConstStaticCell<[u8; 8192]> = ConstStaticCell::new([0u8; 8192]);
    static DL_RAM_BUF: ConstStaticCell<[u8; 8192]> = ConstStaticCell::new([0u8; 8192]);
    static PENDING_BUF: ConstStaticCell<
        PendingWriteBuf<V2_PENDING_FLUSH_THRESHOLD, V2_PENDING_CAP, FLASH_PAGE_SIZE>,
    > = ConstStaticCell::new(PendingWriteBuf::new());
    static TODAY_YMD_PACKED: AtomicU32 = AtomicU32::new(0);
    static COMPACT_SIGNAL: Signal<CriticalSectionRawMutex, ()> = Signal::new();
    static ON_DEMAND_REQ_ID: AtomicU32 = AtomicU32::new(1);
    static ON_DEMAND_REQ: Signal<CriticalSectionRawMutex, OnDemandReq> = Signal::new();
    static ON_DEMAND_RESP: Signal<CriticalSectionRawMutex, OnDemandResp> = Signal::new();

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
        let mut cur = TODAY_YMD_PACKED.load(Ordering::Relaxed);
        while packed > cur {
            match TODAY_YMD_PACKED.compare_exchange_weak(
                cur,
                packed,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    COMPACT_SIGNAL.signal(());
                    break;
                }
                Err(actual) => cur = actual,
            }
        }
    }

    fn with_lfs_fields<R>(
        periphs: &mut Option<AonFlashPeripherals>,
        lfs: Pin<&mut LfsWorkspace>,
        f: impl FnOnce(Pin<&mut LfsWorkspace>, &mut W25q128Spim<'_>) -> R,
    ) -> Option<R> {
        let p = periphs.as_mut()?;
        let out = {
            let mut bus = W25q128Spim::new(p);
            f(lfs, &mut bus)
        };
        board::release_v2_flash_pins_hi_z(p);
        Some(out)
    }

    fn with_lfs<R>(
        rt: &mut NorRuntime,
        f: impl FnOnce(Pin<&mut LfsWorkspace>, &mut W25q128Spim<'_>) -> R,
    ) -> Option<R> {
        with_lfs_fields(&mut rt.periphs, rt.lfs.as_mut(), f)
    }

    /// Initialize W25Q128 LittleFS on `board-v2` (pinned in `.bss`; degrades gracefully if unpopulated).
    pub fn init_nor_flash(periphs: AonFlashPeripherals) {
        let rt = NorRuntime {
            periphs: Some(periphs),
            present: false,
            lfs: Pin::static_mut(LFS_WORKSPACE.take()),
            encoder: GpsDataEncoder::new(FULL_BLOCK_INTERVAL),
            pending: PENDING_BUF.take(),
            open_cpath: [0; MAX_PATH_LENGTH + 4],
            open_cpath_len: 0,
            open_in_ram: false,
            open_ram_len: 0,
            open_ymd: None,
            dir_cpath: [0; MAX_PATH_LENGTH + 4],
            dir_cpath_len: 0,
            dir_cursor: 0,
            compacting_ymd: None,
            compacting_aborted: false,
            dl_cache: None,
            dl_ram_buf: DL_RAM_BUF.take(),
            cached_free_bytes: None,
            on_demand_active: false,
            on_demand_ymd: None,
            on_demand_aborted: false,
        };

        if let Ok(mut guard) = NOR_RT.try_lock() {
            *guard = Some(rt);
            if let Some(pinned) = guard.as_mut() {
                match with_lfs(pinned, |lfs, bus| lfs.mount_or_format(bus)) {
                    Some(Ok(())) => {
                        pinned.present = true;
                        if let Some(Ok(free)) = with_lfs(pinned, |lfs, bus| lfs.free_bytes(bus)) {
                            pinned.cached_free_bytes = Some(free);
                            let total = crate::storage::nor_w25q128::FLASH_TOTAL_BYTES;
                            crate::system_info::set_flash_usage_kb(
                                total.saturating_sub(free) / 1024,
                                total / 1024,
                            );
                        }
                        defmt::info!("W25Q128 LittleFS mounted cleanly (16 MiB, 4 KiB blocks)");
                    }
                    Some(Err(NorError::InvalidJedecId(id))) => {
                        defmt::warn!(
                            "W25Q128 not detected (JEDEC={:02X} {:02X} {:02X}); storage disabled (bare board mode)",
                            id[0],
                            id[1],
                            id[2]
                        );
                    }
                    Some(Err(e)) => {
                        defmt::warn!(
                            "W25Q128 LittleFS mount error: {:?}; storage disabled",
                            defmt::Debug2Format(&e)
                        );
                    }
                    None => {}
                }
            }
        }
    }

    pub fn set_gps_time(year: u16, month: u8, day: u8, _hour: u8, _minute: u8, _second: u8) {
        if year >= 2025 {
            advance_today_ymd(year, month, day);
        }
    }

    pub fn trigger_compaction() {
        COMPACT_SIGNAL.signal(());
    }

    pub async fn reset_transfer_state() {
        let mut guard = NOR_RT.lock().await;
        if let Some(rt) = guard.as_mut() {
            rt.open_cpath_len = 0;
            rt.open_in_ram = false;
            rt.open_ram_len = 0;
            rt.open_ymd = None;
            rt.dir_cpath_len = 0;
            rt.dir_cursor = 0;
            if rt.on_demand_active {
                rt.on_demand_aborted = true;
            }
        }
    }

    fn flush_pending_len(rt: &mut NorRuntime, write_len: usize) -> bool {
        if !rt.present {
            rt.pending.clear();
            return true;
        }
        let periphs = &mut rt.periphs;
        let lfs = &mut rt.lfs;
        let cached_free_bytes = &mut rt.cached_free_bytes;
        rt.pending.flush_prefix(write_len, |(y, m, d), bytes| {
            let mut cpath = [0u8; 32];
            let clen = format_track_cpath(y, m, d, b"gpz", &mut cpath);
            let res = with_lfs_fields(periphs, lfs.as_mut(), |mut lfs, bus| {
                lfs.as_mut().ensure_ym_dirs(bus, y, m)?;
                lfs.append_bytes(bus, &cpath[..clen + 1], bytes)
            });
            match res {
                Some(Ok(())) => {
                    if let Some(ref mut free) = *cached_free_bytes {
                        *free = free.saturating_sub(bytes.len() as u32);
                    }
                    true
                }
                Some(Err(e)) => {
                    defmt::warn!(
                        "W25Q128 LittleFS flush error: {:?}",
                        defmt::Debug2Format(&e)
                    );
                    false
                }
                None => false,
            }
        })
    }

    fn flush_pending_inner(rt: &mut NorRuntime) -> bool {
        let len = rt.pending.len();
        flush_pending_len(rt, len)
    }

    pub async fn append_gpx_point(
        timestamp: u32,
        latitude: f64,
        longitude: f64,
        altitude_m: f32,
    ) -> bool {
        let Some(ymd) = unix_to_date(timestamp) else {
            return false;
        };
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }

        if rt.compacting_ymd == Some(ymd) {
            rt.compacting_aborted = true;
        }

        let mut rolled_over = false;
        if let Some(prev_ymd) = rt.pending.ymd()
            && prev_ymd != ymd
        {
            if !flush_pending_inner(rt) {
                return false;
            }
            rt.encoder.clear();
            rolled_over = true;
        }
        rt.pending.set_ymd(ymd);

        if rt.pending.remaining_cap() < ENCODER_BUFFER_SIZE && !flush_pending_inner(rt) {
            return false;
        }

        let pt = GpxPointInternal::from_raw(timestamp, latitude, longitude, altitude_m);
        let n = rt.encoder.encode(pt);
        if n == 0 {
            return false;
        }
        if !rt.pending.push(rt.encoder.buffer()) {
            return false;
        }

        if rolled_over {
            advance_today_ymd(ymd.0, ymd.1, ymd.2);
        }

        if let Some(aligned_len) = rt.pending.aligned_flush_len() {
            return flush_pending_len(rt, aligned_len);
        }
        true
    }

    pub async fn flush_sd_cache() -> bool {
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        flush_pending_inner(rt)
    }

    fn trim_slashes(mut p: &[u8]) -> &[u8] {
        while p.first() == Some(&b'/') {
            p = &p[1..];
        }
        while p.last() == Some(&b'/') {
            p = &p[..p.len() - 1];
        }
        p
    }

    fn basename_of(path: &[u8]) -> &[u8] {
        let trimmed = trim_slashes(path);
        match trimmed.iter().rposition(|&b| b == b'/') {
            Some(i) => &trimmed[i + 1..],
            None => trimmed,
        }
    }

    fn is_protected_name(path: &[u8]) -> bool {
        let base = basename_of(path);
        base.is_empty()
            || base == b"."
            || base == b".."
            || base.first() == Some(&b'_')
            || base.eq_ignore_ascii_case(b"FINDMY.KEY")
            || base.eq_ignore_ascii_case(b"FINDMY.SKC")
            || base.eq_ignore_ascii_case(b"PROFILE.CFG")
    }

    fn to_lfs_cpath(path: &[u8], out: &mut [u8; MAX_PATH_LENGTH + 4]) -> usize {
        let trimmed = trim_slashes(path);
        let mut pos = 0usize;
        out[pos] = b'/';
        pos += 1;
        if !trimmed.is_empty() {
            let copy = trimmed.len().min(MAX_PATH_LENGTH + 1);
            out[pos..pos + copy].copy_from_slice(&trimmed[..copy]);
            pos += copy;
        }
        out[pos] = 0;
        pos
    }

    fn parse_ymd_from_path(path: &[u8]) -> Option<((u16, u8, u8), bool)> {
        let base = basename_of(path);
        if base.len() < 12 || base[8] != b'.' || !base[..8].iter().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let s = core::str::from_utf8(&base[..8]).ok()?;
        let y = s[0..4].parse::<u16>().ok()?;
        let m = s[4..6].parse::<u8>().ok()?;
        let d = s[6..8].parse::<u8>().ok()?;
        let is_gpz = base[8..].eq_ignore_ascii_case(b".gpz");
        Some(((y, m, d), is_gpz))
    }

    pub async fn list_dir_next(path: &[u8]) -> ListDirOutcome {
        let mut cpath = [0u8; MAX_PATH_LENGTH + 4];
        let clen = to_lfs_cpath(path, &mut cpath);

        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return ListDirOutcome::Error;
        };
        if !rt.present {
            return ListDirOutcome::Done;
        }

        if !rt.pending.is_empty() {
            let _ = flush_pending_inner(rt);
        }

        if rt.dir_cpath_len != clen || rt.dir_cpath[..clen] != cpath[..clen] {
            rt.dir_cpath[..clen + 1].copy_from_slice(&cpath[..clen + 1]);
            rt.dir_cpath_len = clen;
            rt.dir_cursor = 0;
        }

        let target_idx = rt.dir_cursor;
        match with_lfs(rt, |lfs, bus| {
            lfs.list_dir_at(bus, &cpath[..clen + 1], target_idx)
        }) {
            Some(Ok(Some((is_dir, name, name_len, size)))) => {
                rt.dir_cursor += 1;
                ListDirOutcome::Entry {
                    is_dir,
                    name,
                    name_len,
                    size,
                }
            }
            Some(Ok(None)) | Some(Err(NorError::NotFound)) => {
                rt.dir_cursor = 0;
                ListDirOutcome::Done
            }
            _ => {
                rt.dir_cursor = 0;
                ListDirOutcome::Error
            }
        }
    }

    fn open_raw_inner(
        rt: &mut NorRuntime,
        cpath: &[u8; MAX_PATH_LENGTH + 4],
        clen: usize,
        ymd: Option<(u16, u8, u8)>,
    ) -> Option<u32> {
        if matches!(
            with_lfs(rt, |lfs, bus| lfs.is_dir(bus, &cpath[..clen + 1])),
            Some(Ok(true))
        ) {
            return None;
        }

        let size = with_lfs(rt, |lfs, bus| lfs.file_size(bus, &cpath[..clen + 1]))??;
        rt.open_cpath[..clen + 1].copy_from_slice(&cpath[..clen + 1]);
        rt.open_cpath_len = clen;
        rt.open_in_ram = false;
        rt.open_ram_len = 0;
        rt.open_ymd = ymd;
        if rt.open_ymd.is_some() && rt.open_ymd == rt.compacting_ymd {
            rt.compacting_aborted = true;
        }
        Some(size)
    }

    pub async fn open_file(path: &[u8]) -> Option<u32> {
        if is_protected_name(path) {
            return None;
        }
        let mut cpath = [0u8; MAX_PATH_LENGTH + 4];
        let clen = to_lfs_cpath(path, &mut cpath);

        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut()?;
        if !rt.present {
            return None;
        }
        let _ = flush_pending_inner(rt);
        let ymd = parse_ymd_from_path(path).map(|(d, _)| d);
        open_raw_inner(rt, &cpath, clen, ymd)
    }

    /// Open a file for download, preferring a compressed GPSL0 stream when eligible.
    /// Returns `Some((opened_size, is_compressed))`.
    pub async fn open_file_compressed(path: &[u8]) -> Option<(u32, bool)> {
        if is_protected_name(path) {
            return None;
        }
        let mut cpath = [0u8; MAX_PATH_LENGTH + 4];
        let clen = to_lfs_cpath(path, &mut cpath);

        let is_gpz = basename_of(path).ends_with(b".gpz")
            || basename_of(path).ends_with(b".GPZ")
            || parse_ymd_from_path(path).map_or(false, |(_, g)| g);
        let ymd_opt = parse_ymd_from_path(path).map(|(ymd, _)| ymd);

        let src_size = {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut()?;
            if !rt.present {
                return None;
            }
            let _ = flush_pending_inner(rt);

            if matches!(
                with_lfs(rt, |lfs, bus| lfs.is_dir(bus, &cpath[..clen + 1])),
                Some(Ok(true))
            ) {
                return None;
            }

            let src_size = with_lfs(rt, |lfs, bus| lfs.file_size(bus, &cpath[..clen + 1]))??;

            // If a compacted sibling .gpsl0 already exists, open it directly.
            if is_gpz {
                if let Some((y, m, d)) = ymd_opt {
                    let mut sib_cpath = [0u8; MAX_PATH_LENGTH + 4];
                    let sib_len = format_track_cpath(y, m, d, b"gpsl0", &mut sib_cpath);
                    if let Some(sz) =
                        with_lfs(rt, |lfs, bus| lfs.file_size(bus, &sib_cpath[..sib_len + 1]))
                            .flatten()
                    {
                        rt.open_cpath[..sib_len + 1].copy_from_slice(&sib_cpath[..sib_len + 1]);
                        rt.open_cpath_len = sib_len;
                        rt.open_in_ram = false;
                        rt.open_ram_len = 0;
                        rt.open_ymd = ymd_opt;
                        return Some((sz, true));
                    }
                }
            }

            // Single-slot cache hit: same path and snapshot size (in RAM or in /_dl.gl0).
            let cached_hit = rt.dl_cache.as_ref().and_then(|cache| {
                if cache.src_cpath_len == clen
                    && cache.src_cpath[..clen] == cpath[..clen]
                    && cache.src_size == src_size
                {
                    Some((cache.out_size, cache.in_ram))
                } else {
                    None
                }
            });
            if let Some((expected_out, in_ram)) = cached_hit {
                if in_ram && (expected_out as usize) <= rt.dl_ram_buf.len() {
                    rt.open_cpath_len = 0;
                    rt.open_in_ram = true;
                    rt.open_ram_len = expected_out as usize;
                    rt.open_ymd = ymd_opt;
                    defmt::debug!(
                        "On-demand GPSL0 RAM cache hit: {}B -> {}B",
                        src_size,
                        expected_out
                    );
                    return Some((expected_out, true));
                }
                if !in_ram {
                    let cached_sz =
                        with_lfs(rt, |lfs, bus| lfs.file_size(bus, COMP_DL_TMP)).flatten();
                    if cached_sz == Some(expected_out) {
                        let dl_len = COMP_DL_TMP.len() - 1;
                        rt.open_cpath[..dl_len + 1].copy_from_slice(COMP_DL_TMP);
                        rt.open_cpath_len = dl_len;
                        rt.open_in_ram = false;
                        rt.open_ram_len = 0;
                        rt.open_ymd = ymd_opt;
                        defmt::debug!(
                            "On-demand GPSL0 flash cache hit: {}B -> {}B",
                            src_size,
                            expected_out
                        );
                        return Some((expected_out, true));
                    }
                }
            }

            let low_batt = crate::battery::is_low_battery();
            if !is_gpz || low_batt || src_size < ON_DEMAND_MIN_GPZ_BYTES {
                return open_raw_inner(rt, &cpath, clen, ymd_opt).map(|sz| (sz, false));
            }

            // Avoid expensive full-FS `lfs_fs_size()` traversal when cached free space
            // comfortably covers the required margin (or when small track fits in RAM).
            let need_free = required_free_bytes_for_snapshot(src_size);
            let free_bytes = if src_size <= 56 * 1024 {
                rt.cached_free_bytes.or(Some(need_free))
            } else if let Some(cached) = rt.cached_free_bytes {
                if cached >= need_free.saturating_add(64 * 1024) {
                    Some(cached)
                } else {
                    let fresh = with_lfs(rt, |lfs, bus| lfs.free_bytes(bus)).and_then(|r| r.ok());
                    rt.cached_free_bytes = fresh;
                    fresh
                }
            } else {
                let fresh = with_lfs(rt, |lfs, bus| lfs.free_bytes(bus)).and_then(|r| r.ok());
                rt.cached_free_bytes = fresh;
                fresh
            };

            if !should_compact_on_demand(is_gpz, low_batt, src_size, free_bytes) {
                return open_raw_inner(rt, &cpath, clen, ymd_opt).map(|sz| (sz, false));
            }

            if rt.compacting_ymd.is_some() {
                rt.compacting_aborted = true;
            }
            rt.on_demand_active = true;
            rt.on_demand_ymd = ymd_opt;
            rt.on_demand_aborted = false;
            src_size
        };

        let req_id = ON_DEMAND_REQ_ID.fetch_add(1, Ordering::Relaxed);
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
            Ok((out_size, true)) => {
                let mut guard = NOR_RT.lock().await;
                let rt = guard.as_mut()?;
                if !rt.present {
                    return None;
                }
                if (out_size as usize) <= rt.dl_ram_buf.len() {
                    rt.dl_cache = Some(DlCacheEntry {
                        src_cpath: cpath,
                        src_cpath_len: clen,
                        ymd: ymd_opt,
                        src_size,
                        out_size,
                        in_ram: true,
                    });
                    rt.open_cpath_len = 0;
                    rt.open_in_ram = true;
                    rt.open_ram_len = out_size as usize;
                    rt.open_ymd = ymd_opt;
                    return Some((out_size, true));
                }
                open_raw_inner(rt, &cpath, clen, ymd_opt).map(|sz| (sz, false))
            }
            Ok((out_size, false)) => {
                let mut guard = NOR_RT.lock().await;
                let rt = guard.as_mut()?;
                if !rt.present {
                    return None;
                }
                let verified_sz =
                    with_lfs(rt, |lfs, bus| lfs.file_size(bus, COMP_DL_TMP)).flatten();
                if verified_sz == Some(out_size) {
                    rt.dl_cache = Some(DlCacheEntry {
                        src_cpath: cpath,
                        src_cpath_len: clen,
                        ymd: ymd_opt,
                        src_size,
                        out_size,
                        in_ram: false,
                    });
                    let dl_len = COMP_DL_TMP.len() - 1;
                    rt.open_cpath[..dl_len + 1].copy_from_slice(COMP_DL_TMP);
                    rt.open_cpath_len = dl_len;
                    rt.open_in_ram = false;
                    rt.open_ram_len = 0;
                    rt.open_ymd = ymd_opt;
                    return Some((out_size, true));
                }
                open_raw_inner(rt, &cpath, clen, ymd_opt).map(|sz| (sz, false))
            }
            Err(e) => {
                defmt::warn!(
                    "On-demand GPSL0 failed ({:?}), falling back to raw GPZ",
                    defmt::Debug2Format(&e)
                );
                open_file(path).await.map(|sz| (sz, false))
            }
        }
    }

    pub async fn read_file(offset: u32, out: &mut [u8]) -> Result<usize, ()> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut().ok_or(())?;
        if !rt.present {
            return Err(());
        }
        if rt.open_in_ram {
            let off = offset as usize;
            if off >= rt.open_ram_len {
                return Ok(0);
            }
            let take = (rt.open_ram_len - off).min(out.len());
            out[..take].copy_from_slice(&rt.dl_ram_buf[off..off + take]);
            return Ok(take);
        }
        if rt.open_cpath_len == 0 {
            return Err(());
        }
        let mut cpath = [0u8; MAX_PATH_LENGTH + 4];
        let clen = rt.open_cpath_len;
        cpath[..clen + 1].copy_from_slice(&rt.open_cpath[..clen + 1]);
        match with_lfs(rt, |lfs, bus| {
            lfs.read_file_chunk(bus, &cpath[..clen + 1], offset, out)
        }) {
            Some(Ok(n)) => Ok(n),
            _ => Err(()),
        }
    }

    pub async fn close_file() -> bool {
        let mut guard = NOR_RT.lock().await;
        if let Some(rt) = guard.as_mut() {
            rt.open_cpath_len = 0;
            rt.open_in_ram = false;
            rt.open_ram_len = 0;
            rt.open_ymd = None;
            true
        } else {
            false
        }
    }

    pub async fn delete_file(path: &[u8]) -> bool {
        if is_protected_name(path) {
            return false;
        }
        let mut cpath = [0u8; MAX_PATH_LENGTH + 4];
        let clen = to_lfs_cpath(path, &mut cpath);

        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present || rt.open_in_ram || rt.open_cpath_len > 0 {
            return false;
        }
        if matches!(
            with_lfs(rt, |lfs, bus| lfs.is_dir(bus, &cpath[..clen + 1])),
            Some(Ok(true))
        ) {
            return false;
        }

        let parsed = parse_ymd_from_path(path);
        if let Some((ymd, _)) = parsed {
            if rt.compacting_ymd == Some(ymd) {
                rt.compacting_aborted = true;
            }
            if rt.on_demand_ymd == Some(ymd) {
                rt.on_demand_aborted = true;
            }
        }
        let invalidate_cache = rt.dl_cache.as_ref().map_or(false, |c| {
            (c.src_cpath_len == clen && c.src_cpath[..clen] == cpath[..clen])
                || (parsed.is_some() && c.ymd == parsed.map(|(ymd, _)| ymd))
        });

        let removed = matches!(
            with_lfs(rt, |lfs, bus| { lfs.remove_path(bus, &cpath[..clen + 1]) }),
            Some(Ok(()))
        );
        if removed {
            rt.cached_free_bytes = None;
            if invalidate_cache {
                let was_in_ram = rt.dl_cache.as_ref().map_or(false, |c| c.in_ram);
                rt.dl_cache = None;
                if !was_in_ram {
                    let _ = with_lfs(rt, |lfs, bus| lfs.remove_path(bus, COMP_DL_TMP));
                }
            }
            if let Some((ymd, true)) = parsed
                && rt.pending.ymd() == Some(ymd)
            {
                rt.pending.clear();
                rt.encoder.clear();
            }
        }
        removed
    }

    pub async fn read_findmy_keys() -> Option<[u8; FINDMY_KEY_SIZE]> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut()?;
        if !rt.present {
            return None;
        }
        let mut buf = [0u8; FINDMY_KEY_SIZE];
        match with_lfs(rt, |lfs, bus| {
            lfs.read_file_chunk(bus, FINDMY_KEY_PATH, 0, &mut buf)
        }) {
            Some(Ok(n)) if n == FINDMY_KEY_SIZE => Some(buf),
            _ => None,
        }
    }

    pub async fn write_findmy_keys(data: &[u8; FINDMY_KEY_SIZE]) -> bool {
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        matches!(
            with_lfs(rt, |lfs, bus| {
                lfs.write_file_atomic(bus, FINDMY_KEY_PATH, FINDMY_TMP_PATH, data)
            }),
            Some(Ok(()))
        )
    }

    pub async fn delete_findmy_sk_cache() -> bool {
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        matches!(
            with_lfs(rt, |lfs, bus| { lfs.remove_path(bus, FINDMY_SKC_PATH) }),
            Some(Ok(()))
        )
    }

    pub async fn read_findmy_sk_cache() -> Option<[u8; FINDMY_SK_CACHE_SIZE]> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut()?;
        if !rt.present {
            return None;
        }
        let mut buf = [0u8; FINDMY_SK_CACHE_SIZE];
        match with_lfs(rt, |lfs, bus| {
            lfs.read_file_chunk(bus, FINDMY_SKC_PATH, 0, &mut buf)
        }) {
            Some(Ok(n)) if n == FINDMY_SK_CACHE_SIZE => Some(buf),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub async fn write_findmy_sk_cache(data: &[u8; FINDMY_SK_CACHE_SIZE]) -> bool {
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        matches!(
            with_lfs(rt, |lfs, bus| {
                lfs.write_file_atomic(bus, FINDMY_SKC_PATH, FINDMY_TMP_PATH, data)
            }),
            Some(Ok(()))
        )
    }

    pub async fn read_track_profile() -> Option<u8> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut()?;
        if !rt.present {
            return None;
        }
        let mut buf = [0u8; 1];
        match with_lfs(rt, |lfs, bus| {
            lfs.read_file_chunk(bus, PROFILE_CFG_PATH, 0, &mut buf)
        }) {
            Some(Ok(1)) => Some(buf[0]),
            _ => None,
        }
    }

    pub async fn write_track_profile(profile_id: u8) -> bool {
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        let data = [profile_id];
        matches!(
            with_lfs(rt, |lfs, bus| {
                lfs.write_file_atomic(bus, PROFILE_CFG_PATH, PROFILE_TMP_PATH, &data)
            }),
            Some(Ok(()))
        )
    }

    pub async fn read_display_brightness() -> Option<u8> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut()?;
        if !rt.present {
            return None;
        }
        let mut buf = [0u8; 1];
        match with_lfs(rt, |lfs, bus| {
            lfs.read_file_chunk(bus, DISP_CFG_PATH, 0, &mut buf)
        }) {
            Some(Ok(1)) => Some(buf[0]),
            _ => None,
        }
    }

    pub async fn write_display_brightness(mode_id: u8) -> bool {
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        let data = [mode_id];
        matches!(
            with_lfs(rt, |lfs, bus| {
                lfs.write_file_atomic(bus, DISP_CFG_PATH, DISP_TMP_PATH, &data)
            }),
            Some(Ok(()))
        )
    }

    #[allow(dead_code)]
    pub async fn epo_begin_write() -> bool {
        if crate::battery::is_low_battery() {
            return false;
        }
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        matches!(
            with_lfs(rt, |lfs, bus| lfs.write_new_file(bus, EPO_TMP_PATH, &[])),
            Some(Ok(()))
        )
    }

    #[allow(dead_code)]
    pub async fn epo_append_chunk(data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        if crate::battery::is_low_battery() {
            return false;
        }
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        matches!(
            with_lfs(rt, |lfs, bus| lfs.append_bytes(bus, EPO_TMP_PATH, data)),
            Some(Ok(()))
        )
    }

    #[allow(dead_code)]
    pub async fn epo_commit_write() -> Option<u32> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut()?;
        if !rt.present {
            return None;
        }
        let size = with_lfs(rt, |lfs, bus| lfs.file_size(bus, EPO_TMP_PATH)).flatten()?;
        let committed = with_lfs(rt, |mut lfs, bus| {
            match lfs.as_mut().remove_path(bus, EPO_BIN_PATH) {
                Ok(()) | Err(NorError::NotFound) => {}
                Err(e) => return Err(e),
            }
            lfs.rename_path(bus, EPO_TMP_PATH, EPO_BIN_PATH)
        });
        match committed {
            Some(Ok(())) => Some(size),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub async fn epo_abort_write() {
        let mut guard = NOR_RT.lock().await;
        if let Some(rt) = guard.as_mut() {
            if rt.present {
                let _ = with_lfs(rt, |lfs, bus| lfs.remove_path(bus, EPO_TMP_PATH));
            }
        }
    }

    #[allow(dead_code)]
    pub async fn epo_read_chunk(offset: u32, out: &mut [u8]) -> Result<usize, ()> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut().ok_or(())?;
        if !rt.present {
            return Err(());
        }
        match with_lfs(rt, |lfs, bus| {
            lfs.read_file_chunk(bus, EPO_BIN_PATH, offset, out)
        }) {
            Some(Ok(n)) => Ok(n),
            _ => Err(()),
        }
    }

    #[allow(dead_code)]
    pub async fn epo_file_size() -> Option<u32> {
        let mut guard = NOR_RT.lock().await;
        let rt = guard.as_mut()?;
        if !rt.present {
            return None;
        }
        with_lfs(rt, |lfs, bus| lfs.file_size(bus, EPO_BIN_PATH)).flatten()
    }

    #[allow(dead_code)]
    pub async fn epo_remove_staged() {
        let mut guard = NOR_RT.lock().await;
        if let Some(rt) = guard.as_mut() {
            if rt.present {
                let _ = with_lfs(rt, |lfs, bus| lfs.remove_path(bus, EPO_BIN_PATH));
            }
        }
    }

    struct McuCompactFs {
        on_demand: bool,
    }

    impl CompactFs for McuCompactFs {
        async fn read_chunk(
            &mut self,
            path_cstr: &[u8],
            offset: u32,
            out: &mut [u8],
        ) -> Result<usize, NorError> {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut().ok_or(NorError::BusError)?;
            if (self.on_demand && rt.on_demand_aborted)
                || (!self.on_demand && rt.compacting_aborted)
            {
                return Err(NorError::Aborted);
            }
            with_lfs(rt, |lfs, bus| {
                lfs.read_file_chunk(bus, path_cstr, offset, out)
            })
            .ok_or(NorError::BusError)?
        }

        async fn with_append_session<R>(
            &mut self,
            path_cstr: &[u8],
            f: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<(), NorError>) -> R,
        ) -> Result<R, NorError> {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut().ok_or(NorError::BusError)?;
            if !rt.present {
                return Err(NorError::BusError);
            }
            if (self.on_demand && rt.on_demand_aborted)
                || (!self.on_demand && rt.compacting_aborted)
            {
                return Err(NorError::Aborted);
            }
            let mut flush = |bytes: &[u8]| -> Result<(), NorError> {
                with_lfs(rt, |lfs, bus| lfs.append_bytes(bus, path_cstr, bytes))
                    .ok_or(NorError::BusError)?
            };
            Ok(f(&mut flush))
        }

        async fn write_new_bytes(&mut self, path_cstr: &[u8], data: &[u8]) -> Result<(), NorError> {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut().ok_or(NorError::BusError)?;
            if (self.on_demand && rt.on_demand_aborted)
                || (!self.on_demand && rt.compacting_aborted)
            {
                return Err(NorError::Aborted);
            }
            with_lfs(rt, |lfs, bus| lfs.write_new_file(bus, path_cstr, data))
                .ok_or(NorError::BusError)?
        }

        async fn remove(&mut self, path_cstr: &[u8]) -> Result<(), NorError> {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut().ok_or(NorError::BusError)?;
            with_lfs(rt, |lfs, bus| lfs.remove_path(bus, path_cstr)).ok_or(NorError::BusError)?
        }

        async fn file_size(&mut self, path_cstr: &[u8]) -> Option<u32> {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut()?;
            with_lfs(rt, |lfs, bus| lfs.file_size(bus, path_cstr))?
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
            let ymd = (year, month, day);
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut().ok_or(NorError::BusError)?;
            if !rt.present {
                return Err(NorError::BusError);
            }
            let aborted =
                rt.compacting_aborted || rt.open_ymd == Some(ymd) || rt.pending.ymd() == Some(ymd);
            with_lfs(rt, |mut lfs, bus| {
                if aborted {
                    let _ = lfs.as_mut().remove_path(bus, tmp_out_cstr);
                    if !tmp_pay_cstr.is_empty() {
                        let _ = lfs.as_mut().remove_path(bus, tmp_pay_cstr);
                    }
                    return Err(NorError::Aborted);
                }
                if lfs.as_mut().exists(bus, dst_cstr) {
                    let _ = lfs.as_mut().remove_path(bus, tmp_out_cstr);
                    if !tmp_pay_cstr.is_empty() {
                        let _ = lfs.as_mut().remove_path(bus, tmp_pay_cstr);
                    }
                    return Err(NorError::AlreadyExists);
                }
                lfs.as_mut().rename_path(bus, tmp_out_cstr, dst_cstr)?;
                if !tmp_pay_cstr.is_empty() {
                    let _ = lfs.as_mut().remove_path(bus, tmp_pay_cstr);
                }
                match lfs.as_mut().remove_path(bus, src_cstr) {
                    Ok(()) | Err(NorError::NotFound) => Ok(()),
                    Err(e) => Err(e),
                }
            })
            .ok_or(NorError::BusError)??;
            rt.cached_free_bytes = None;
            Ok(())
        }

        async fn finalize_snapshot(
            &mut self,
            tmp_out_cstr: &[u8],
            dst_tmp_cstr: &[u8],
            tmp_pay_cstr: &[u8],
        ) -> Result<(), NorError> {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut().ok_or(NorError::BusError)?;
            if !rt.present {
                return Err(NorError::BusError);
            }
            let aborted = rt.on_demand_aborted;
            if !aborted && tmp_out_cstr == dst_tmp_cstr && tmp_pay_cstr.is_empty() {
                return Ok(());
            }
            with_lfs(rt, |mut lfs, bus| {
                if aborted {
                    let _ = lfs.as_mut().remove_path(bus, tmp_out_cstr);
                    if !tmp_pay_cstr.is_empty() {
                        let _ = lfs.as_mut().remove_path(bus, tmp_pay_cstr);
                    }
                    return Err(NorError::Aborted);
                }
                if tmp_out_cstr != dst_tmp_cstr {
                    let _ = lfs.as_mut().remove_path(bus, dst_tmp_cstr);
                    lfs.as_mut().rename_path(bus, tmp_out_cstr, dst_tmp_cstr)?;
                }
                if !tmp_pay_cstr.is_empty() {
                    let _ = lfs.as_mut().remove_path(bus, tmp_pay_cstr);
                }
                Ok(())
            })
            .ok_or(NorError::BusError)?
        }

        async fn remove_empty_source(
            &mut self,
            src_cstr: &[u8],
            year: u16,
            month: u8,
            day: u8,
        ) -> Result<(), NorError> {
            let ymd = (year, month, day);
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut().ok_or(NorError::BusError)?;
            if !rt.present {
                return Err(NorError::BusError);
            }
            let aborted =
                rt.compacting_aborted || rt.open_ymd == Some(ymd) || rt.pending.ymd() == Some(ymd);
            with_lfs(rt, |lfs, bus| {
                if aborted {
                    return Err(NorError::Aborted);
                }
                match lfs.remove_path(bus, src_cstr) {
                    Ok(()) | Err(NorError::NotFound) => Ok(()),
                    Err(e) => Err(e),
                }
            })
            .ok_or(NorError::BusError)?
        }

        async fn yield_now(&mut self) {
            yield_now().await;
        }
    }

    async fn run_on_demand_job(
        req: OnDemandReq,
        encoder: &mut StreamingEncoderV3,
        read_buf: &mut [u8; 4096],
        stage_buf: &mut [u8; 8192],
    ) {
        let t0 = Instant::now();
        let mut fs = McuCompactFs { on_demand: true };
        let mut res = compact_gpz_snapshot(
            &mut fs,
            encoder,
            read_buf,
            stage_buf,
            true,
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
            let mut guard = NOR_RT.lock().await;
            if let Some(rt) = guard.as_mut() {
                if rt.on_demand_aborted {
                    res = Err(NorError::Aborted);
                } else if let Ok(stats) = res {
                    if stats.in_ram {
                        let len = stats.gpsl0_bytes as usize;
                        if len <= rt.dl_ram_buf.len() {
                            rt.dl_ram_buf[..len].copy_from_slice(&stage_buf[..len]);
                        } else {
                            res = Err(NorError::OutOfSpace);
                        }
                    } else if let Some(ref mut free) = rt.cached_free_bytes {
                        *free = free.saturating_sub(stats.gpsl0_bytes);
                    }
                }
                rt.on_demand_active = false;
                rt.on_demand_ymd = None;
                rt.on_demand_aborted = false;
            }
        }

        match &res {
            Ok(stats) => {
                defmt::info!(
                    "On-demand GPSL0 v3 ({}): {} pts, {}B -> {}B in {}ms (yields={})",
                    if stats.in_ram { "RAM" } else { "flash" },
                    stats.n_points,
                    stats.gpz_bytes,
                    stats.gpsl0_bytes,
                    elapsed_ms,
                    stats.yields
                );
            }
            Err(e) => {
                defmt::warn!(
                    "On-demand GPSL0 v3 failed in {}ms: {:?}",
                    elapsed_ms,
                    defmt::Debug2Format(e)
                );
            }
        }

        ON_DEMAND_RESP.signal(OnDemandResp {
            req_id: req.req_id,
            result: res.map(|s| (s.gpsl0_bytes, s.in_ram)),
        });
    }

    /// Background task on `board-v2`: converts completed prior-day `.gpz` tracks to `.gpsl0`
    /// and serves high-priority on-demand download snapshots with cooperative async yielding.
    #[embassy_executor::task]
    pub async fn compaction_task() {
        let encoder = GPSL0_ENCODER.take();
        let read_buf = COMPACT_READ_BUF.take();
        let stage_buf = COMPACT_STAGE_BUF.take();
        let mut fs = McuCompactFs { on_demand: false };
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

                let today_packed = TODAY_YMD_PACKED.load(Ordering::Relaxed);
                let Some(today) = unpack_ymd(today_packed) else {
                    break;
                };
                if today_packed != last_today_packed {
                    last_today_packed = today_packed;
                    failed_after_ymd = None;
                }
                if crate::battery::is_low_battery() {
                    defmt::debug!("GPSL0 compaction deferred: low battery");
                    break;
                }

                let next_target = {
                    let mut guard = NOR_RT.lock().await;
                    match guard.as_mut() {
                        Some(rt) if rt.present => {
                            let skip_open = rt.open_ymd;
                            let target = with_lfs(rt, |lfs, bus| {
                                lfs.find_oldest_pending_gpz(bus, today, skip_open, failed_after_ymd)
                            })
                            .flatten();
                            if let Some(ymd) = target {
                                rt.compacting_ymd = Some(ymd);
                                rt.compacting_aborted = false;
                            }
                            target
                        }
                        _ => None,
                    }
                };

                let Some((y, m, d)) = next_target else {
                    break;
                };

                defmt::info!("Compacting {:04}-{:02}-{:02}.gpz -> GPSL0 v3", y, m, d);
                let t0 = Instant::now();
                let res = compact_gpz_file(&mut fs, encoder, read_buf, stage_buf, y, m, d).await;
                let elapsed_ms = t0.elapsed().as_millis();

                {
                    let mut guard = NOR_RT.lock().await;
                    if let Some(rt) = guard.as_mut() {
                        rt.compacting_ymd = None;
                        rt.compacting_aborted = false;
                    }
                }

                match res {
                    Ok(stats) => {
                        defmt::info!(
                            "GPSL0 v3 compacted {:04}-{:02}-{:02}: {} pts, {}B -> {}B in {}ms (yields={})",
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
                        defmt::debug!("GPSL0 compaction paused: low battery flash write lock");
                        break;
                    }
                    Err(NorError::Aborted) => {
                        defmt::debug!("GPSL0 compaction aborted/preempted; will retry later");
                        match select(ON_DEMAND_REQ.wait(), Timer::after_secs(5)).await {
                            Either::First(req) => {
                                run_on_demand_job(req, encoder, read_buf, stage_buf).await;
                            }
                            Either::Second(()) => {}
                        }
                    }
                    Err(e) => {
                        defmt::warn!(
                            "GPSL0 compaction failed for {:04}-{:02}-{:02}: {:?}",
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
}

#[cfg(feature = "board-v2")]
#[allow(unused_imports)]
pub use v2_nor::{
    ListDirOutcome, MAX_PATH_LENGTH, append_gpx_point, close_file, compaction_task, delete_file,
    epo_abort_write, epo_append_chunk, epo_begin_write, epo_commit_write, epo_file_size,
    epo_read_chunk, epo_remove_staged, flush_sd_cache, init_nor_flash, list_dir_next, open_file,
    open_file_compressed, read_file, reset_transfer_state, set_gps_time, trigger_compaction,
};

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
#[allow(unused_imports)]
pub use internal_kv::{
    BLE_BOND_RECORD_SIZE, BleBondRecord, BleBondUpsertOutcome, FINDMY_KEY_SIZE,
    FINDMY_SK_CACHE_SIZE, MAX_BLE_BONDS, clear_ble_bonds, delete_ble_bond_at,
    delete_findmy_sk_cache, read_ble_bonds, read_display_brightness, read_findmy_keys,
    read_findmy_sk_cache, read_track_profile, upsert_ble_bond_fifo, write_display_brightness,
    write_findmy_keys, write_findmy_sk_cache, write_track_profile,
};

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
        MAX_VALID_TRACK_YEAR, MIN_VALID_TRACK_YEAR, TimestampSanityGuard, format_track_cpath,
    };
    use super::lfs_store::{FIFO_MIN_FREE_BYTES, LfsWorkspace};
    use super::nor_w25q128::{
        CMD_BLOCK_ERASE_64K, CMD_DEEP_POWER_DOWN, CMD_JEDEC_ID, CMD_PAGE_PROGRAM, CMD_READ_DATA,
        CMD_READ_SR1, CMD_RELEASE_POWER_DOWN, CMD_SECTOR_ERASE_4K, CMD_WRITE_ENABLE,
        FLASH_PAGE_SIZE, NorError, NorFlashBus,
    };
    use super::pending_buf::{PendingWriteBuf, V2_PENDING_CAP, V2_PENDING_FLUSH_THRESHOLD};
    use crate::Irqs;
    use crate::board::{self, AonFlashPeripherals};

    pub const MAX_PATH_LENGTH: usize = 64;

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
        ts_guard: TimestampSanityGuard,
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

    fn update_flash_usage_from_free(free_bytes: u32) {
        let total = crate::storage::nor_w25q128::FLASH_TOTAL_BYTES;
        crate::system_info::set_flash_usage_kb(
            total.saturating_sub(free_bytes) / 1024,
            total / 1024,
        );
    }

    fn set_cached_free(cached_free_bytes: &mut Option<u32>, free: u32) {
        *cached_free_bytes = Some(free);
        update_flash_usage_from_free(free);
    }

    /// Initialize W25Q128 LittleFS on `board-v2` (pinned in `.bss`; degrades gracefully if unpopulated).
    pub fn init_nor_flash(periphs: AonFlashPeripherals) {
        let rt = NorRuntime {
            periphs: Some(periphs),
            present: false,
            lfs: Pin::static_mut(LFS_WORKSPACE.take()),
            encoder: GpsDataEncoder::new(FULL_BLOCK_INTERVAL),
            ts_guard: TimestampSanityGuard::new(),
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
                match with_lfs(pinned, |mut lfs, bus| {
                    lfs.as_mut().mount_or_format(bus)?;
                    lfs.free_bytes(bus)
                }) {
                    Some(Ok(free)) => {
                        pinned.present = true;
                        set_cached_free(&mut pinned.cached_free_bytes, free);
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
        if (MIN_VALID_TRACK_YEAR..=MAX_VALID_TRACK_YEAR).contains(&year) {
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
        let protect_ymds = [
            rt.pending.ymd(),
            unpack_ymd(TODAY_YMD_PACKED.load(Ordering::Relaxed)),
            rt.open_ymd,
            rt.compacting_ymd,
            rt.on_demand_ymd,
        ];
        let periphs = &mut rt.periphs;
        let lfs = &mut rt.lfs;
        let cached_free_bytes = &mut rt.cached_free_bytes;
        rt.pending.flush_prefix(write_len, |(y, m, d), bytes| {
            let mut cpath = [0u8; 32];
            let clen = format_track_cpath(y, m, d, b"gpz", &mut cpath);
            let res = with_lfs_fields(periphs, lfs.as_mut(), |lfs, bus| {
                lfs.with_session(bus, |s| {
                    let mut fresh_free: Option<u32> = None;
                    if cached_free_bytes.is_some_and(|f| f < FIFO_MIN_FREE_BYTES)
                        && let Ok((evicted, free_after)) =
                            s.evict_oldest_tracks_until_free(FIFO_MIN_FREE_BYTES, &protect_ymds)
                    {
                        fresh_free = Some(free_after);
                        if evicted > 0 {
                            defmt::info!(
                                "W25Q128 FIFO evicted {} old track(s), free={} KiB",
                                evicted,
                                free_after / 1024
                            );
                        }
                    }

                    let write_res = s
                        .ensure_ym_dirs(y, m)
                        .and_then(|()| s.append_bytes(&cpath[..clen + 1], bytes));
                    match write_res {
                        Ok(()) => Ok(fresh_free),
                        Err(NorError::OutOfSpace) => {
                            let (evicted, free_after) = s
                                .evict_oldest_tracks_until_free(
                                    FIFO_MIN_FREE_BYTES,
                                    &protect_ymds,
                                )?;
                            if evicted == 0 {
                                return Err(NorError::OutOfSpace);
                            }
                            defmt::warn!(
                                "W25Q128 OutOfSpace recovered: FIFO evicted {} track(s), free={} KiB",
                                evicted,
                                free_after / 1024
                            );
                            s.ensure_ym_dirs(y, m)?;
                            s.append_bytes(&cpath[..clen + 1], bytes)?;
                            Ok(Some(s.free_bytes().unwrap_or(free_after)))
                        }
                        Err(e) => Err(e),
                    }
                })
            });
            match res {
                Some(Ok(fresh_free)) => {
                    if let Some(free) = fresh_free {
                        set_cached_free(cached_free_bytes, free);
                    } else if let Some(cur) = *cached_free_bytes {
                        let next_free = cur.saturating_sub(bytes.len() as u32);
                        set_cached_free(cached_free_bytes, next_free);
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
        let now_sec = (Instant::now().as_millis() / 1000) as u32;
        let mut guard = NOR_RT.lock().await;
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        if !rt.present {
            return false;
        }
        let Some(ymd) = rt.ts_guard.check_and_record(timestamp, now_sec) else {
            defmt::warn!(
                "GPS log skipped: invalid or jumping timestamp (ts={})",
                timestamp
            );
            return false;
        };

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
        base.is_empty() || base == b"." || base == b".." || base.first() == Some(&b'_')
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
        let size = with_lfs(rt, |lfs, bus| {
            lfs.with_session(bus, |s| {
                if matches!(s.is_dir(&cpath[..clen + 1]), Ok(true)) {
                    return Ok(None);
                }
                Ok(s.file_size(&cpath[..clen + 1]))
            })
        })
        .and_then(|r| r.ok())
        .flatten()?;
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
            || parse_ymd_from_path(path).is_some_and(|(_, g)| g);
        let ymd_opt = parse_ymd_from_path(path).map(|(ymd, _)| ymd);

        let src_size = {
            let mut guard = NOR_RT.lock().await;
            let rt = guard.as_mut()?;
            if !rt.present {
                return None;
            }
            let _ = flush_pending_inner(rt);

            let mut sib_cpath = [0u8; MAX_PATH_LENGTH + 4];
            let sib_len = if is_gpz && let Some((y, m, d)) = ymd_opt {
                format_track_cpath(y, m, d, b"gpsl0", &mut sib_cpath)
            } else {
                0
            };
            let dl_cache_info = rt.dl_cache.as_ref().and_then(|cache| {
                if cache.src_cpath_len == clen && cache.src_cpath[..clen] == cpath[..clen] {
                    Some((cache.src_size, cache.out_size, cache.in_ram))
                } else {
                    None
                }
            });
            let cached_free_snap = rt.cached_free_bytes;

            // Perform stat + size + sibling check + cache check + optional free_bytes in ONE DPD session.
            let probe = with_lfs(rt, |lfs, bus| {
                lfs.with_session(bus, |s| {
                    if matches!(s.is_dir(&cpath[..clen + 1]), Ok(true)) {
                        return Ok(None);
                    }
                    let Some(src_size) = s.file_size(&cpath[..clen + 1]) else {
                        return Ok(None);
                    };
                    let sib_sz = if sib_len > 0 {
                        s.file_size(&sib_cpath[..sib_len + 1])
                    } else {
                        None
                    };
                    let dl_flash_sz = if let Some((c_src, _, false)) = dl_cache_info
                        && c_src == src_size
                    {
                        s.file_size(COMP_DL_TMP)
                    } else {
                        None
                    };
                    let need_free = required_free_bytes_for_snapshot(src_size);
                    let fresh_free = if is_gpz
                        && src_size >= ON_DEMAND_MIN_GPZ_BYTES
                        && src_size > 56 * 1024
                        && cached_free_snap.is_none_or(|c| c < need_free.saturating_add(64 * 1024))
                    {
                        s.free_bytes().ok()
                    } else {
                        None
                    };
                    Ok(Some((src_size, sib_sz, dl_flash_sz, fresh_free)))
                })
            })
            .and_then(|r| r.ok())
            .flatten()?;

            let (src_size, sib_sz, dl_flash_sz, fresh_free) = probe;
            if let Some(free) = fresh_free {
                set_cached_free(&mut rt.cached_free_bytes, free);
            }

            // If a compacted sibling .gpsl0 already exists, open it directly.
            if let Some(sz) = sib_sz {
                rt.open_cpath[..sib_len + 1].copy_from_slice(&sib_cpath[..sib_len + 1]);
                rt.open_cpath_len = sib_len;
                rt.open_in_ram = false;
                rt.open_ram_len = 0;
                rt.open_ymd = ymd_opt;
                return Some((sz, true));
            }

            // Single-slot cache hit: same path and snapshot size (in RAM or in /_dl.gl0).
            if let Some((c_src, expected_out, in_ram)) = dl_cache_info
                && c_src == src_size
            {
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
                if !in_ram && dl_flash_sz == Some(expected_out) {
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

            let low_batt = crate::battery::is_low_battery();
            if !is_gpz || low_batt || src_size < ON_DEMAND_MIN_GPZ_BYTES {
                rt.open_cpath[..clen + 1].copy_from_slice(&cpath[..clen + 1]);
                rt.open_cpath_len = clen;
                rt.open_in_ram = false;
                rt.open_ram_len = 0;
                rt.open_ymd = ymd_opt;
                if rt.open_ymd.is_some() && rt.open_ymd == rt.compacting_ymd {
                    rt.compacting_aborted = true;
                }
                return Some((src_size, false));
            }

            let need_free = required_free_bytes_for_snapshot(src_size);
            let free_bytes = if src_size <= 56 * 1024 {
                rt.cached_free_bytes.or(Some(need_free))
            } else {
                rt.cached_free_bytes
            };

            if !should_compact_on_demand(is_gpz, low_batt, src_size, free_bytes) {
                rt.open_cpath[..clen + 1].copy_from_slice(&cpath[..clen + 1]);
                rt.open_cpath_len = clen;
                rt.open_in_ram = false;
                rt.open_ram_len = 0;
                rt.open_ymd = ymd_opt;
                if rt.open_ymd.is_some() && rt.open_ymd == rt.compacting_ymd {
                    rt.compacting_aborted = true;
                }
                return Some((src_size, false));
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
        let parsed = parse_ymd_from_path(path);
        if let Some((ymd, _)) = parsed {
            if rt.compacting_ymd == Some(ymd) {
                rt.compacting_aborted = true;
            }
            if rt.on_demand_ymd == Some(ymd) {
                rt.on_demand_aborted = true;
            }
        }
        let invalidate_cache = rt.dl_cache.as_ref().is_some_and(|c| {
            (c.src_cpath_len == clen && c.src_cpath[..clen] == cpath[..clen])
                || (parsed.is_some() && c.ymd == parsed.map(|(ymd, _)| ymd))
        });
        let remove_dl_tmp = invalidate_cache && !rt.dl_cache.as_ref().is_some_and(|c| c.in_ram);

        let remove_res = with_lfs(rt, |lfs, bus| {
            lfs.with_session(bus, |s| {
                if matches!(s.is_dir(&cpath[..clen + 1]), Ok(true)) {
                    return Err(NorError::BusError);
                }
                s.remove_path(&cpath[..clen + 1])?;
                if remove_dl_tmp {
                    let _ = s.remove_path(COMP_DL_TMP);
                }
                Ok(s.free_bytes().ok())
            })
        });
        if let Some(Ok(fresh_free)) = remove_res {
            if let Some(free) = fresh_free {
                set_cached_free(&mut rt.cached_free_bytes, free);
            } else {
                rt.cached_free_bytes = None;
            }
            if invalidate_cache {
                rt.dl_cache = None;
            }
            if let Some((ymd, true)) = parsed
                && rt.pending.ymd() == Some(ymd)
            {
                rt.pending.clear();
                rt.encoder.clear();
            }
            true
        } else {
            false
        }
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
        let committed = with_lfs(rt, |lfs, bus| {
            lfs.with_session(bus, |s| {
                let size = s.file_size(EPO_TMP_PATH).ok_or(NorError::NotFound)?;
                match s.remove_path(EPO_BIN_PATH) {
                    Ok(()) | Err(NorError::NotFound) => {}
                    Err(e) => return Err(e),
                }
                s.rename_path(EPO_TMP_PATH, EPO_BIN_PATH)?;
                Ok((size, s.free_bytes().ok()))
            })
        });
        match committed {
            Some(Ok((size, fresh_free))) => {
                if let Some(free) = fresh_free {
                    set_cached_free(&mut rt.cached_free_bytes, free);
                }
                Some(size)
            }
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub async fn epo_abort_write() {
        let mut guard = NOR_RT.lock().await;
        if let Some(rt) = guard.as_mut()
            && rt.present
        {
            let _ = with_lfs(rt, |lfs, bus| lfs.remove_path(bus, EPO_TMP_PATH));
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
        if let Some(rt) = guard.as_mut()
            && rt.present
        {
            let fresh_free = with_lfs(rt, |lfs, bus| {
                lfs.with_session(bus, |s| {
                    let _ = s.remove_path(EPO_BIN_PATH);
                    Ok(s.free_bytes().ok())
                })
            })
            .and_then(|r| r.ok())
            .flatten();
            if let Some(free) = fresh_free {
                set_cached_free(&mut rt.cached_free_bytes, free);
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
            with_lfs(rt, |lfs, bus| {
                lfs.with_session(bus, |s| {
                    let mut flush =
                        |bytes: &[u8]| -> Result<(), NorError> { s.append_bytes(path_cstr, bytes) };
                    Ok(f(&mut flush))
                })
            })
            .ok_or(NorError::BusError)?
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
            let fresh_free = with_lfs(rt, |lfs, bus| {
                lfs.with_session(bus, |s| {
                    if aborted {
                        let _ = s.remove_path(tmp_out_cstr);
                        if !tmp_pay_cstr.is_empty() {
                            let _ = s.remove_path(tmp_pay_cstr);
                        }
                        return Err(NorError::Aborted);
                    }
                    if s.exists(dst_cstr) {
                        let _ = s.remove_path(tmp_out_cstr);
                        if !tmp_pay_cstr.is_empty() {
                            let _ = s.remove_path(tmp_pay_cstr);
                        }
                        return Err(NorError::AlreadyExists);
                    }
                    s.rename_path(tmp_out_cstr, dst_cstr)?;
                    if !tmp_pay_cstr.is_empty() {
                        let _ = s.remove_path(tmp_pay_cstr);
                    }
                    match s.remove_path(src_cstr) {
                        Ok(()) | Err(NorError::NotFound) => {}
                        Err(e) => return Err(e),
                    }
                    Ok(s.free_bytes().ok())
                })
            })
            .ok_or(NorError::BusError)??;
            if let Some(free) = fresh_free {
                set_cached_free(&mut rt.cached_free_bytes, free);
            } else {
                rt.cached_free_bytes = None;
            }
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
            with_lfs(rt, |lfs, bus| {
                lfs.with_session(bus, |s| {
                    if aborted {
                        let _ = s.remove_path(tmp_out_cstr);
                        if !tmp_pay_cstr.is_empty() {
                            let _ = s.remove_path(tmp_pay_cstr);
                        }
                        return Err(NorError::Aborted);
                    }
                    if tmp_out_cstr != dst_tmp_cstr {
                        let _ = s.remove_path(dst_tmp_cstr);
                        s.rename_path(tmp_out_cstr, dst_tmp_cstr)?;
                    }
                    if !tmp_pay_cstr.is_empty() {
                        let _ = s.remove_path(tmp_pay_cstr);
                    }
                    Ok(())
                })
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
            let fresh_free = with_lfs(rt, |lfs, bus| {
                lfs.with_session(bus, |s| {
                    if aborted {
                        return Err(NorError::Aborted);
                    }
                    match s.remove_path(src_cstr) {
                        Ok(()) | Err(NorError::NotFound) => Ok(s.free_bytes().ok()),
                        Err(e) => Err(e),
                    }
                })
            })
            .ok_or(NorError::BusError)??;
            if let Some(free) = fresh_free {
                set_cached_free(&mut rt.cached_free_bytes, free);
            }
            Ok(())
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
                    } else if let Some(cur) = rt.cached_free_bytes {
                        let next_free = cur.saturating_sub(stats.gpsl0_bytes);
                        set_cached_free(&mut rt.cached_free_bytes, next_free);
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

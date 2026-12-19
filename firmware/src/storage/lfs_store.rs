//! Pure-Rust `#![no_std]` (`no_malloc`) LittleFS v2 workspace over `NorFlashBus`.
//!
//! Replaces the ad-hoc 128-entry index on `board-v2` W25Q128 with full 4 KiB-sector
//! wear leveling, atomic rename, power-loss resilience, and unlimited track files across 16 MiB.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::PhantomPinned;
use core::mem::MaybeUninit;
use core::pin::Pin;

use littlefs_rust_core::lfs_type::{lfs_open_flags, lfs_type, lfs_whence_flags};
use littlefs_rust_core::{
    LFS_ERR_CORRUPT, LFS_ERR_EXIST, LFS_ERR_IO, LFS_ERR_NOENT, LFS_ERR_NOSPC, Lfs, LfsConfig,
    LfsDir, LfsFile, LfsFileConfig, LfsInfo, lfs_dir_close, lfs_dir_open, lfs_dir_read,
    lfs_file_close, lfs_file_opencfg, lfs_file_read, lfs_file_seek, lfs_file_size, lfs_file_write,
    lfs_format, lfs_fs_size, lfs_mkdir, lfs_mount, lfs_remove, lfs_rename, lfs_stat,
};

const LFS_ERR_OK: i32 = 0;

use super::gpz::{format_year_dir_cpath, format_ym_dir_cpath};
use super::nor_w25q128::{
    FLASH_PAGE_SIZE, FLASH_SECTOR_SIZE, FLASH_TOTAL_BYTES, NorError, NorFlashBus, W25Q128_JEDEC_ID,
    program_bytes,
};

pub const LFS_BLOCK_COUNT: u32 = FLASH_TOTAL_BYTES / FLASH_SECTOR_SIZE; // 4096 x 4 KiB = 16 MiB
pub const LFS_CACHE_SIZE: usize = FLASH_PAGE_SIZE; // 256 B
pub const LFS_LOOKAHEAD_SIZE: usize = 64; // 512 blocks per scan pass

/// One visible directory entry: `(is_dir, name, name_len, size)`.
pub type DirEntryInfo = (bool, [u8; 64], usize, u32);

struct BusCtx<'a> {
    bus: &'a mut dyn NorFlashBus,
}

unsafe extern "C" fn lfs_read_cb(
    c: *const LfsConfig,
    block: u32,
    off: u32,
    buffer: *mut u8,
    size: u32,
) -> i32 {
    if c.is_null() || buffer.is_null() {
        return LFS_ERR_IO;
    }
    let ctx_ptr = unsafe { (*c).context.cast::<BusCtx<'_>>() };
    if ctx_ptr.is_null() {
        return LFS_ERR_IO;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    let addr = block * FLASH_SECTOR_SIZE + off;
    let slice = unsafe { core::slice::from_raw_parts_mut(buffer, size as usize) };
    match ctx.bus.read(addr, slice) {
        Ok(()) => LFS_ERR_OK,
        Err(_) => LFS_ERR_IO,
    }
}

unsafe extern "C" fn lfs_prog_cb(
    c: *const LfsConfig,
    block: u32,
    off: u32,
    buffer: *const u8,
    size: u32,
) -> i32 {
    if c.is_null() || buffer.is_null() {
        return LFS_ERR_IO;
    }
    let ctx_ptr = unsafe { (*c).context.cast::<BusCtx<'_>>() };
    if ctx_ptr.is_null() {
        return LFS_ERR_IO;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    if ctx.bus.is_write_locked() {
        return LFS_ERR_IO;
    }
    let addr = block * FLASH_SECTOR_SIZE + off;
    let slice = unsafe { core::slice::from_raw_parts(buffer, size as usize) };
    match program_bytes(ctx.bus, addr, slice) {
        Ok(()) => LFS_ERR_OK,
        Err(_) => LFS_ERR_IO,
    }
}

unsafe extern "C" fn lfs_erase_cb(c: *const LfsConfig, block: u32) -> i32 {
    if c.is_null() {
        return LFS_ERR_IO;
    }
    let ctx_ptr = unsafe { (*c).context.cast::<BusCtx<'_>>() };
    if ctx_ptr.is_null() {
        return LFS_ERR_IO;
    }
    let ctx = unsafe { &mut *ctx_ptr };
    if ctx.bus.is_write_locked() {
        return LFS_ERR_IO;
    }
    let addr = block * FLASH_SECTOR_SIZE;
    if ctx.bus.write_enable().is_err()
        || ctx.bus.sector_erase_4k(addr).is_err()
        || ctx.bus.wait_ready().is_err()
    {
        return LFS_ERR_IO;
    }
    LFS_ERR_OK
}

unsafe extern "C" fn lfs_sync_cb(_c: *const LfsConfig) -> i32 {
    LFS_ERR_OK
}

struct CtxClearGuard(*mut LfsConfig);
impl Drop for CtxClearGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                (*self.0).context = core::ptr::null_mut();
            }
        }
    }
}

#[inline]
fn ensure_cstr(path: &[u8]) -> Result<(), NorError> {
    if path.last() == Some(&0) {
        Ok(())
    } else {
        Err(NorError::FsCorrupt(-22))
    }
}

#[inline]
fn map_lfs_err(err: i32, write_locked: bool) -> NorError {
    match err {
        LFS_ERR_NOENT => NorError::NotFound,
        LFS_ERR_NOSPC => NorError::OutOfSpace,
        LFS_ERR_IO => {
            if write_locked {
                NorError::LowBatteryWriteLocked
            } else {
                NorError::BusError
            }
        }
        other => NorError::FsCorrupt(other),
    }
}

#[repr(C)]
struct LfsInner {
    lfs: Lfs,
    cfg: LfsConfig,
    read_buf: [u8; LFS_CACHE_SIZE],
    prog_buf: [u8; LFS_CACHE_SIZE],
    lookahead_buf: [u8; LFS_LOOKAHEAD_SIZE],
    file_buf_a: [u8; LFS_CACHE_SIZE],
    file_cfg_a: LfsFileConfig,
    file_a: LfsFile,
    dir: LfsDir,
    info: LfsInfo,
    mounted: bool,
    cfg_initialized: bool,
}

/// Pinned LittleFS v2 workspace with all static buffers (`no_malloc`).
/// Interior pointers live inside `UnsafeCell<LfsInner>` and remain sound under Stacked Borrows
/// because every operation accesses `LfsInner` exclusively through raw pointers derived from `inner.get()`.
pub struct LfsWorkspace {
    inner: UnsafeCell<LfsInner>,
    _pin: PhantomPinned,
}

// Safe: LfsWorkspace is exclusively accessed under Mutex protection on a single MCU / test owner.
unsafe impl Send for LfsWorkspace {}

unsafe fn init_cfg_once(ptr: *mut LfsInner) {
    if unsafe { (*ptr).cfg_initialized } {
        return;
    }
    unsafe {
        (*ptr).cfg = LfsConfig {
            context: core::ptr::null_mut(),
            read: Some(lfs_read_cb),
            prog: Some(lfs_prog_cb),
            erase: Some(lfs_erase_cb),
            sync: Some(lfs_sync_cb),
            read_size: 16,
            prog_size: FLASH_PAGE_SIZE as u32,
            block_size: FLASH_SECTOR_SIZE,
            block_count: LFS_BLOCK_COUNT,
            block_cycles: 500,
            cache_size: LFS_CACHE_SIZE as u32,
            lookahead_size: LFS_LOOKAHEAD_SIZE as u32,
            compact_thresh: 0,
            read_buffer: (&raw mut (*ptr).read_buf).cast(),
            prog_buffer: (&raw mut (*ptr).prog_buf).cast(),
            lookahead_buffer: (&raw mut (*ptr).lookahead_buf).cast(),
            name_max: 64,
            file_max: 0,
            attr_max: 0,
            metadata_max: 0,
            inline_max: 0,
        };
        (*ptr).file_cfg_a = LfsFileConfig {
            buffer: (&raw mut (*ptr).file_buf_a).cast(),
            attrs: core::ptr::null_mut(),
            attr_count: 0,
        };
        (*ptr).cfg_initialized = true;
    }
}

/// Close `file_a` reliably even when `lfs_file_sync_` fails.
/// `littlefs-rust-core 0.1.0` returns early from `lfs_file_close_` before `lfs_mlist_remove`,
/// so on error we set `LFS_F_ERRED` and close a second time to unlink `file_a` from `lfs.mlist`.
unsafe fn close_file_a(ptr: *mut LfsInner) -> i32 {
    let lfs_ptr = unsafe { &raw mut (*ptr).lfs };
    let file_ptr = unsafe { &raw mut (*ptr).file_a };
    let ce = lfs_file_close(lfs_ptr, file_ptr);
    if ce != LFS_ERR_OK {
        unsafe {
            (*file_ptr).flags |= lfs_open_flags::LFS_F_ERRED as u32;
        }
        let _ = lfs_file_close(lfs_ptr, file_ptr);
    }
    ce
}

unsafe fn open_file_a(ptr: *mut LfsInner, path_cstr: &[u8], flags: i32) -> i32 {
    let lfs_ptr = unsafe { &raw mut (*ptr).lfs };
    let file_ptr = unsafe { &raw mut (*ptr).file_a };
    let fcfg_ptr = unsafe { &raw const (*ptr).file_cfg_a };
    let e = lfs_file_opencfg(lfs_ptr, file_ptr, path_cstr.as_ptr(), flags, fcfg_ptr);
    if e != LFS_ERR_OK {
        unsafe {
            (*file_ptr).flags |= lfs_open_flags::LFS_F_ERRED as u32;
        }
        let _ = lfs_file_close(lfs_ptr, file_ptr);
    }
    e
}

fn info_name_slice(info: &LfsInfo) -> &[u8] {
    let len = info
        .name
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(info.name.len());
    &info.name[..len]
}

impl LfsWorkspace {
    /// Zero-initialized workspace suitable for `.bss` / `ConstStaticCell` placement (~2.5 KiB).
    pub const fn new_zeroed() -> Self {
        // Safety: all fields in `LfsInner` are C-repr scalars, byte arrays, or nullable raw pointers
        // valid as all-zero bytes.
        let inner: LfsInner = unsafe { MaybeUninit::zeroed().assume_init() };
        Self {
            inner: UnsafeCell::new(inner),
            _pin: PhantomPinned,
        }
    }

    #[allow(dead_code)]
    pub fn is_mounted(&self) -> bool {
        unsafe { (*self.inner.get()).mounted }
    }

    fn with_bus<T>(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        f: impl FnOnce(*mut LfsInner) -> Result<T, NorError>,
    ) -> Result<T, NorError> {
        let ptr = self.inner.get();
        if unsafe { !(*ptr).mounted } {
            return Err(NorError::BusError);
        }
        bus.wake_from_dpd()?;
        let mut ctx = BusCtx { bus };
        let res = {
            unsafe {
                (*ptr).cfg.context = (&raw mut ctx).cast::<c_void>();
            }
            let _guard = CtxClearGuard(unsafe { &raw mut (*ptr).cfg });
            f(ptr)
        };
        let _ = ctx.bus.enter_dpd();
        res
    }

    fn with_write_bus<T>(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        f: impl FnOnce(*mut LfsInner) -> Result<T, NorError>,
    ) -> Result<T, NorError> {
        if bus.is_write_locked() {
            return Err(NorError::LowBatteryWriteLocked);
        }
        match self.with_bus(bus, f) {
            Err(NorError::BusError) if bus.is_write_locked() => {
                Err(NorError::LowBatteryWriteLocked)
            }
            other => other,
        }
    }

    pub fn mount_or_format(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
    ) -> Result<(), NorError> {
        let ptr = self.inner.get();
        bus.wake_from_dpd()?;
        let jedec = bus.read_jedec_id()?;
        if jedec != W25Q128_JEDEC_ID {
            let _ = bus.enter_dpd();
            return Err(NorError::InvalidJedecId(jedec));
        }

        unsafe {
            init_cfg_once(ptr);
        }

        let mut ctx = BusCtx { bus };
        let res = {
            unsafe {
                (*ptr).cfg.context = (&raw mut ctx).cast::<c_void>();
            }
            let _guard = CtxClearGuard(unsafe { &raw mut (*ptr).cfg });
            let err = unsafe { lfs_mount(&raw mut (*ptr).lfs, &raw const (*ptr).cfg) };
            let mount_res = if err == LFS_ERR_OK {
                Ok(())
            } else if err == LFS_ERR_CORRUPT {
                if ctx.bus.is_write_locked() {
                    Err(NorError::LowBatteryWriteLocked)
                } else {
                    // Only format a genuinely blank chip (blocks 0 & 1 headers all 0xFF).
                    let mut blk0 = [0u8; 64];
                    let mut blk1 = [0u8; 64];
                    let blank_ok = ctx.bus.read(0, &mut blk0).is_ok()
                        && ctx.bus.read(FLASH_SECTOR_SIZE, &mut blk1).is_ok()
                        && blk0.iter().all(|&b| b == 0xFF)
                        && blk1.iter().all(|&b| b == 0xFF);
                    if !blank_ok {
                        Err(NorError::FsCorrupt(err))
                    } else {
                        let fmt_err =
                            unsafe { lfs_format(&raw mut (*ptr).lfs, &raw const (*ptr).cfg) };
                        if fmt_err != LFS_ERR_OK {
                            Err(map_lfs_err(fmt_err, ctx.bus.is_write_locked()))
                        } else {
                            let m2 =
                                unsafe { lfs_mount(&raw mut (*ptr).lfs, &raw const (*ptr).cfg) };
                            if m2 == LFS_ERR_OK {
                                Ok(())
                            } else {
                                Err(map_lfs_err(m2, ctx.bus.is_write_locked()))
                            }
                        }
                    }
                }
            } else {
                Err(map_lfs_err(err, ctx.bus.is_write_locked()))
            };

            if mount_res.is_ok() {
                unsafe {
                    (*ptr).mounted = true;
                }
                // Clean up orphaned temp files while flash is already awake in this BusCtx.
                if !ctx.bus.is_write_locked() {
                    for tmp in [
                        b"/_comp.pay\0".as_slice(),
                        b"/_comp.out\0".as_slice(),
                        b"/_fm.tmp\0".as_slice(),
                        b"/_epo.tmp\0".as_slice(),
                        b"/_dl.gl0\0".as_slice(),
                    ] {
                        let _ = unsafe { lfs_remove(&raw mut (*ptr).lfs, tmp.as_ptr()) };
                    }
                }
            }
            mount_res
        };
        let _ = ctx.bus.enter_dpd();
        res
    }

    pub fn ensure_ym_dirs(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        year: u16,
        month: u8,
    ) -> Result<(), NorError> {
        let mut y_buf = [0u8; 8];
        let mut ym_buf = [0u8; 10];
        format_year_dir_cpath(year, &mut y_buf);
        format_ym_dir_cpath(year, month, &mut ym_buf);

        self.with_write_bus(bus, |ptr| unsafe {
            let e1 = lfs_mkdir(&raw mut (*ptr).lfs, y_buf.as_ptr());
            if e1 != LFS_ERR_OK && e1 != LFS_ERR_EXIST {
                return Err(map_lfs_err(e1, false));
            }
            let e2 = lfs_mkdir(&raw mut (*ptr).lfs, ym_buf.as_ptr());
            if e2 != LFS_ERR_OK && e2 != LFS_ERR_EXIST {
                return Err(map_lfs_err(e2, false));
            }
            Ok(())
        })
    }

    pub fn append_bytes(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        path_cstr: &[u8],
        data: &[u8],
    ) -> Result<(), NorError> {
        ensure_cstr(path_cstr)?;
        if data.is_empty() {
            return Ok(());
        }
        self.with_write_bus(bus, |ptr| unsafe {
            let flags = lfs_open_flags::LFS_O_WRONLY
                | lfs_open_flags::LFS_O_CREAT
                | lfs_open_flags::LFS_O_APPEND;
            let e = open_file_a(ptr, path_cstr, flags);
            if e != LFS_ERR_OK {
                return Err(map_lfs_err(e, false));
            }
            let w = lfs_file_write(
                &raw mut (*ptr).lfs,
                &raw mut (*ptr).file_a,
                data.as_ptr().cast(),
                data.len() as u32,
            );
            let ce = close_file_a(ptr);
            if w < 0 {
                return Err(map_lfs_err(w, false));
            }
            if ce != LFS_ERR_OK {
                return Err(map_lfs_err(ce, false));
            }
            Ok(())
        })
    }

    pub fn write_new_file(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        path_cstr: &[u8],
        data: &[u8],
    ) -> Result<(), NorError> {
        ensure_cstr(path_cstr)?;
        self.with_write_bus(bus, |ptr| unsafe {
            let flags = lfs_open_flags::LFS_O_WRONLY
                | lfs_open_flags::LFS_O_CREAT
                | lfs_open_flags::LFS_O_TRUNC;
            let e = open_file_a(ptr, path_cstr, flags);
            if e != LFS_ERR_OK {
                return Err(map_lfs_err(e, false));
            }
            let mut w = 0i32;
            if !data.is_empty() {
                w = lfs_file_write(
                    &raw mut (*ptr).lfs,
                    &raw mut (*ptr).file_a,
                    data.as_ptr().cast(),
                    data.len() as u32,
                );
            }
            let ce = close_file_a(ptr);
            if w < 0 {
                return Err(map_lfs_err(w, false));
            }
            if ce != LFS_ERR_OK {
                return Err(map_lfs_err(ce, false));
            }
            Ok(())
        })
    }

    pub fn write_file_atomic(
        mut self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        final_cstr: &[u8],
        tmp_cstr: &[u8],
        data: &[u8],
    ) -> Result<(), NorError> {
        ensure_cstr(final_cstr)?;
        ensure_cstr(tmp_cstr)?;
        self.as_mut().write_new_file(bus, tmp_cstr, data)?;
        self.rename_path(bus, tmp_cstr, final_cstr)
    }

    pub fn read_file_chunk(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        path_cstr: &[u8],
        offset: u32,
        out: &mut [u8],
    ) -> Result<usize, NorError> {
        ensure_cstr(path_cstr)?;
        self.with_bus(bus, |ptr| unsafe {
            let e = open_file_a(ptr, path_cstr, lfs_open_flags::LFS_O_RDONLY);
            if e != LFS_ERR_OK {
                return Err(map_lfs_err(e, false));
            }
            let s = if offset > 0 {
                lfs_file_seek(
                    &raw mut (*ptr).lfs,
                    &raw mut (*ptr).file_a,
                    offset as i32,
                    lfs_whence_flags::LFS_SEEK_SET,
                )
            } else {
                0
            };
            let r = if s >= 0 {
                lfs_file_read(
                    &raw mut (*ptr).lfs,
                    &raw mut (*ptr).file_a,
                    out.as_mut_ptr().cast(),
                    out.len() as u32,
                )
            } else {
                s
            };
            let ce = close_file_a(ptr);
            if r < 0 {
                return Err(map_lfs_err(r, false));
            }
            if ce != LFS_ERR_OK {
                return Err(map_lfs_err(ce, false));
            }
            Ok(r as usize)
        })
    }

    pub fn file_size(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        path_cstr: &[u8],
    ) -> Option<u32> {
        ensure_cstr(path_cstr).ok()?;
        let res = self.with_bus(bus, |ptr| unsafe {
            let e = open_file_a(ptr, path_cstr, lfs_open_flags::LFS_O_RDONLY);
            if e != LFS_ERR_OK {
                return Err(map_lfs_err(e, false));
            }
            let sz = lfs_file_size(&raw mut (*ptr).lfs, &raw mut (*ptr).file_a);
            let ce = close_file_a(ptr);
            if sz < 0 {
                Err(map_lfs_err(sz, false))
            } else if ce != LFS_ERR_OK {
                Err(map_lfs_err(ce, false))
            } else {
                Ok(sz as u32)
            }
        });
        res.ok()
    }

    pub fn free_bytes(self: Pin<&mut Self>, bus: &mut dyn NorFlashBus) -> Result<u32, NorError> {
        self.with_bus(bus, |ptr| unsafe {
            let used = lfs_fs_size(&raw mut (*ptr).lfs);
            if used < 0 {
                return Err(map_lfs_err(used, false));
            }
            let free_blocks = LFS_BLOCK_COUNT.saturating_sub(used as u32);
            Ok(free_blocks.saturating_mul(FLASH_SECTOR_SIZE))
        })
    }

    pub fn exists(self: Pin<&mut Self>, bus: &mut dyn NorFlashBus, path_cstr: &[u8]) -> bool {
        if ensure_cstr(path_cstr).is_err() {
            return false;
        }
        self.with_bus(bus, |ptr| unsafe {
            let e = lfs_stat(
                &raw mut (*ptr).lfs,
                path_cstr.as_ptr(),
                &raw mut (*ptr).info,
            );
            if e == LFS_ERR_OK {
                Ok(())
            } else {
                Err(map_lfs_err(e, false))
            }
        })
        .is_ok()
    }

    pub fn is_dir(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        path_cstr: &[u8],
    ) -> Result<bool, NorError> {
        ensure_cstr(path_cstr)?;
        self.with_bus(bus, |ptr| unsafe {
            let e = lfs_stat(
                &raw mut (*ptr).lfs,
                path_cstr.as_ptr(),
                &raw mut (*ptr).info,
            );
            if e == LFS_ERR_OK {
                Ok(((*ptr).info.type_ as u32) == lfs_type::LFS_TYPE_DIR)
            } else {
                Err(map_lfs_err(e, false))
            }
        })
    }

    pub fn remove_path(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        path_cstr: &[u8],
    ) -> Result<(), NorError> {
        ensure_cstr(path_cstr)?;
        self.with_write_bus(bus, |ptr| unsafe {
            let e = lfs_remove(&raw mut (*ptr).lfs, path_cstr.as_ptr());
            if e == LFS_ERR_OK {
                Ok(())
            } else {
                Err(map_lfs_err(e, false))
            }
        })
    }

    pub fn rename_path(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        old_cstr: &[u8],
        new_cstr: &[u8],
    ) -> Result<(), NorError> {
        ensure_cstr(old_cstr)?;
        ensure_cstr(new_cstr)?;
        self.with_write_bus(bus, |ptr| unsafe {
            let e = lfs_rename(&raw mut (*ptr).lfs, old_cstr.as_ptr(), new_cstr.as_ptr());
            if e == LFS_ERR_OK {
                Ok(())
            } else {
                Err(map_lfs_err(e, false))
            }
        })
    }

    /// Return the `target_idx`-th visible entry inside `dir_cstr` (skips `.`, `..`, `_`-prefixed internal files, and FindMy key files).
    pub fn list_dir_at(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        dir_cstr: &[u8],
        target_idx: usize,
    ) -> Result<Option<DirEntryInfo>, NorError> {
        ensure_cstr(dir_cstr)?;
        self.with_bus(bus, |ptr| unsafe {
            let e = lfs_dir_open(&raw mut (*ptr).lfs, &raw mut (*ptr).dir, dir_cstr.as_ptr());
            if e != LFS_ERR_OK {
                return Err(map_lfs_err(e, false));
            }
            let mut visible = 0usize;
            let mut found = None;
            let mut read_err = 0i32;
            loop {
                let r = lfs_dir_read(
                    &raw mut (*ptr).lfs,
                    &raw mut (*ptr).dir,
                    &raw mut (*ptr).info,
                );
                if r < 0 {
                    read_err = r;
                    break;
                }
                if r == 0 {
                    break;
                }
                let name = info_name_slice(&(*ptr).info);
                if name == b"."
                    || name == b".."
                    || name.first() == Some(&b'_')
                    || name.eq_ignore_ascii_case(b"FINDMY.KEY")
                    || name.eq_ignore_ascii_case(b"FINDMY.SKC")
                    || name.eq_ignore_ascii_case(b"PROFILE.CFG")
                {
                    continue;
                }
                if visible == target_idx {
                    let is_dir = ((*ptr).info.type_ as u32) == lfs_type::LFS_TYPE_DIR;
                    let mut out = [0u8; 64];
                    let copy = name.len().min(64);
                    out[..copy].copy_from_slice(&name[..copy]);
                    found = Some((is_dir, out, copy, (*ptr).info.size));
                    break;
                }
                visible += 1;
            }
            let ce = lfs_dir_close(&raw mut (*ptr).lfs, &raw mut (*ptr).dir);
            if read_err < 0 {
                return Err(map_lfs_err(read_err, false));
            }
            if ce != LFS_ERR_OK {
                return Err(map_lfs_err(ce, false));
            }
            Ok(found)
        })
    }

    /// Find oldest prior-day `.gpz` file strictly before `today_ymd`, skipping `skip_open`
    /// and anything `<= after_ymd` so failed poison files never cause infinite retries.
    pub fn find_oldest_pending_gpz(
        mut self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        today_ymd: (u16, u8, u8),
        skip_open: Option<(u16, u8, u8)>,
        after_ymd: Option<(u16, u8, u8)>,
    ) -> Option<(u16, u8, u8)> {
        let mut years = [0u16; 16];
        let n_years = self.as_mut().collect_year_dirs(bus, &mut years);
        let mut best: Option<(u16, u8, u8)> = None;

        for &y in &years[..n_years] {
            if y > today_ymd.0 || after_ymd.is_some_and(|a| y < a.0) {
                continue;
            }
            let mut months = [0u8; 16];
            let n_months = self.as_mut().collect_month_dirs(bus, y, &mut months);
            for &m in &months[..n_months] {
                if (y, m) > (today_ymd.0, today_ymd.1)
                    || after_ymd.is_some_and(|a| (y, m) < (a.0, a.1))
                {
                    continue;
                }
                let mut ym_cstr = [0u8; 10];
                format_ym_dir_cpath(y, m, &mut ym_cstr);

                let _ = self.as_mut().with_bus(bus, |ptr| unsafe {
                    if lfs_dir_open(&raw mut (*ptr).lfs, &raw mut (*ptr).dir, ym_cstr.as_ptr())
                        != LFS_ERR_OK
                    {
                        return Ok(());
                    }
                    loop {
                        let r = lfs_dir_read(
                            &raw mut (*ptr).lfs,
                            &raw mut (*ptr).dir,
                            &raw mut (*ptr).info,
                        );
                        if r <= 0 {
                            break;
                        }
                        if ((*ptr).info.type_ as u32) != lfs_type::LFS_TYPE_REG {
                            continue;
                        }
                        let name = info_name_slice(&(*ptr).info);
                        if let Some((fy, fm, fd)) = parse_gpz_name(name) {
                            let ymd = (fy, fm, fd);
                            if ymd < today_ymd
                                && Some(ymd) != skip_open
                                && after_ymd.is_none_or(|a| ymd > a)
                                && best.is_none_or(|cur| ymd < cur)
                            {
                                best = Some(ymd);
                            }
                        }
                    }
                    let _ = lfs_dir_close(&raw mut (*ptr).lfs, &raw mut (*ptr).dir);
                    Ok(())
                });
            }
        }

        best
    }

    fn collect_year_dirs(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        out: &mut [u16; 16],
    ) -> usize {
        let mut count = 0usize;
        let _ = self.with_bus(bus, |ptr| unsafe {
            if lfs_dir_open(
                &raw mut (*ptr).lfs,
                &raw mut (*ptr).dir,
                c"/".as_ptr().cast(),
            ) != LFS_ERR_OK
            {
                return Ok(());
            }
            loop {
                let r = lfs_dir_read(
                    &raw mut (*ptr).lfs,
                    &raw mut (*ptr).dir,
                    &raw mut (*ptr).info,
                );
                if r <= 0 || count >= out.len() {
                    break;
                }
                if ((*ptr).info.type_ as u32) != lfs_type::LFS_TYPE_DIR {
                    continue;
                }
                let name = info_name_slice(&(*ptr).info);
                if name.len() == 4
                    && let Some(y) = parse_u16_digits(name)
                {
                    out[count] = y;
                    count += 1;
                }
            }
            let _ = lfs_dir_close(&raw mut (*ptr).lfs, &raw mut (*ptr).dir);
            Ok(())
        });
        count
    }

    fn collect_month_dirs(
        self: Pin<&mut Self>,
        bus: &mut dyn NorFlashBus,
        year: u16,
        out: &mut [u8; 16],
    ) -> usize {
        let mut y_cstr = [0u8; 8];
        format_year_dir_cpath(year, &mut y_cstr);
        let mut count = 0usize;
        let _ = self.with_bus(bus, |ptr| unsafe {
            if lfs_dir_open(&raw mut (*ptr).lfs, &raw mut (*ptr).dir, y_cstr.as_ptr()) != LFS_ERR_OK
            {
                return Ok(());
            }
            loop {
                let r = lfs_dir_read(
                    &raw mut (*ptr).lfs,
                    &raw mut (*ptr).dir,
                    &raw mut (*ptr).info,
                );
                if r <= 0 || count >= out.len() {
                    break;
                }
                if ((*ptr).info.type_ as u32) != lfs_type::LFS_TYPE_DIR {
                    continue;
                }
                let name = info_name_slice(&(*ptr).info);
                if name.len() == 2
                    && let Some(m) = parse_u16_digits(name)
                    && (1..=12).contains(&m)
                {
                    out[count] = m as u8;
                    count += 1;
                }
            }
            let _ = lfs_dir_close(&raw mut (*ptr).lfs, &raw mut (*ptr).dir);
            Ok(())
        });
        count
    }
}

#[inline]
fn parse_u16_digits(b: &[u8]) -> Option<u16> {
    if !b.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    core::str::from_utf8(b).ok()?.parse::<u16>().ok()
}

#[inline]
fn parse_gpz_name(name: &[u8]) -> Option<(u16, u8, u8)> {
    if name.len() != 12 || !name[8..].eq_ignore_ascii_case(b".gpz") {
        return None;
    }
    let y = parse_u16_digits(&name[0..4])?;
    let m = parse_u16_digits(&name[4..6])? as u8;
    let d = parse_u16_digits(&name[6..8])? as u8;
    Some((y, m, d))
}

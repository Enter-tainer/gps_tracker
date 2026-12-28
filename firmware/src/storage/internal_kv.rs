//! Internal nRF52840 flash KV store for small persistent settings and keys.
//!
//! Layout inside `Adafruit_nRF52_Bootloader`'s `DFU_APP_DATA_RESERVED` window
//! (`10 * 4 KiB = 40 KiB`, `0x000E_A000..0x000F_4000`):
//! - Protected from UF2 application and bootloader self-updates (`USER_FLASH_END = 0x000E_A000`).
//! - Wear-leveled and power-loss safe via `sequential-storage`.
//! - Runtime writes on real hardware go through `nrf_mpsl::Flash` (MPSL timeslots
//!   with partial page erase) so active BLE/Find My radio timing is never disrupted.

use core::ops::Range;

#[cfg(any(feature = "host-test", not(feature = "ble")))]
use embedded_storage::nor_flash::{ErrorType, NorFlashError, NorFlashErrorKind};
#[cfg(any(feature = "host-test", not(feature = "ble")))]
use embedded_storage_async::nor_flash::ReadNorFlash;
use embedded_storage_async::nor_flash::{MultiwriteNorFlash, NorFlash};
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};

/// Start of the `DFU_APP_DATA_RESERVED` partition on nRF52840 (`0x000F_4000 - 40 KiB`).
pub const KV_FLASH_START: u32 = 0x000E_A000;

/// End of the `DFU_APP_DATA_RESERVED` partition (start of Adafruit UF2 bootloader).
pub const KV_FLASH_END: u32 = 0x000F_4000;

/// nRF52840 internal flash page size (4 KiB).
pub const KV_PAGE_SIZE: usize = 4096;

/// Buffer size passed to `sequential-storage` (must fit 1 B key + max value 68 B, 4 B aligned).
pub const KV_DATA_BUF_SIZE: usize = 128;

/// FindMy key material size: `private_key(28) + symmetric_key(32) + epoch(8) = 68` bytes.
pub const FINDMY_KEY_SIZE: usize = 68;

/// FindMy SK cache size: `sk(32) + counter(4) = 36` bytes.
pub const FINDMY_SK_CACHE_SIZE: usize = 36;

/// Maximum number of bonded BLE peers retained in internal flash (FIFO eviction).
pub const MAX_BLE_BONDS: usize = 8;

/// Serialized size of one `BleBondRecord`:
/// `addr_kind(1) + addr(6) + flags(1) + irk(16) + ltk(16) + sec_level(1) + rsv(1) + seq(4) = 46` B.
pub const BLE_BOND_RECORD_SIZE: usize = 46;

/// Stable 1-byte KV keys. Never repurpose an assigned key ID.
pub const KEY_FORMAT_MAGIC: u8 = 0x00;
pub const KEY_FINDMY_KEYS: u8 = 0x01;
pub const KEY_FINDMY_SK_CACHE: u8 = 0x02;
pub const KEY_TRACK_PROFILE: u8 = 0x03;
pub const KEY_DISPLAY_BRIGHTNESS: u8 = 0x04;
/// BLE bond slots `0x10..=0x17` (one 46 B record per key; fits comfortably in `KV_DATA_BUF_SIZE`).
pub const KEY_BLE_BOND_BASE: u8 = 0x10;

/// Persistent representation of a bonded BLE peer (transport-agnostic so `firmware_sim`
/// and `sim` builds compile without linking `trouble-host`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    all(not(feature = "host-test"), feature = "ble"),
    derive(defmt::Format)
)]
pub struct BleBondRecord {
    pub addr_kind: u8,
    pub addr: [u8; 6],
    pub has_irk: bool,
    pub irk: [u8; 16],
    pub ltk: [u8; 16],
    /// `0 = NoEncryption`, `1 = Encrypted`, `2 = EncryptedAuthenticated`
    pub security_level: u8,
    pub is_bonded: bool,
    /// Monotonic insertion sequence used for deterministic FIFO eviction.
    pub seq: u32,
}

impl BleBondRecord {
    pub fn to_bytes(&self) -> [u8; BLE_BOND_RECORD_SIZE] {
        let mut out = [0u8; BLE_BOND_RECORD_SIZE];
        out[0] = self.addr_kind;
        out[1..7].copy_from_slice(&self.addr);
        out[7] = (if self.is_bonded { 0x01 } else { 0 }) | (if self.has_irk { 0x02 } else { 0 });
        out[8..24].copy_from_slice(&self.irk);
        out[24..40].copy_from_slice(&self.ltk);
        out[40] = self.security_level;
        out[41] = 0;
        out[42..46].copy_from_slice(&self.seq.to_le_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8; BLE_BOND_RECORD_SIZE]) -> Option<Self> {
        let addr_kind = raw[0];
        let mut addr = [0u8; 6];
        addr.copy_from_slice(&raw[1..7]);
        let flags = raw[7];
        let is_bonded = (flags & 0x01) != 0;
        let has_irk = (flags & 0x02) != 0;
        let mut irk = [0u8; 16];
        irk.copy_from_slice(&raw[8..24]);
        let mut ltk = [0u8; 16];
        ltk.copy_from_slice(&raw[24..40]);
        let security_level = raw[40];
        if security_level > 2 {
            return None;
        }
        let seq = u32::from_le_bytes([raw[42], raw[43], raw[44], raw[45]]);
        Some(Self {
            addr_kind,
            addr,
            has_irk,
            irk,
            ltk,
            security_level,
            is_bonded,
            seq,
        })
    }

    pub fn matches_identity(&self, other: &Self) -> bool {
        (self.addr_kind == other.addr_kind && self.addr == other.addr)
            || (self.has_irk && other.has_irk && self.irk == other.irk)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    all(not(feature = "host-test"), feature = "ble"),
    derive(defmt::Format)
)]
pub struct BleBondUpsertOutcome {
    pub count: usize,
    pub evicted: Option<BleBondRecord>,
    pub updated_existing: bool,
}

/// Partition sentinel written on first format. Any pre-existing foreign data in
/// `DFU_APP_DATA_RESERVED` (e.g. factory Arduino/CircuitPython LittleFS at `0x000ED000`)
/// lacks this sentinel and is wiped cleanly before `sequential-storage` writes into it.
pub const FORMAT_MAGIC: [u8; 8] = *b"TVKV0001";

/// 4-byte aligned scratch buffer so `nrf_mpsl::Flash::write` word-alignment invariants hold.
#[repr(align(4))]
struct AlignedBuf([u8; KV_DATA_BUF_SIZE]);

impl AlignedBuf {
    const fn new() -> Self {
        Self([0u8; KV_DATA_BUF_SIZE])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    all(not(feature = "host-test"), feature = "ble"),
    derive(defmt::Format)
)]
pub enum KvError {
    Storage,
    Corrupted,
    Full,
    BufferTooSmall,
    InvalidLength,
}

impl<E> From<sequential_storage::Error<E>> for KvError {
    fn from(err: sequential_storage::Error<E>) -> Self {
        match err {
            sequential_storage::Error::Storage { .. } => Self::Storage,
            sequential_storage::Error::FullStorage => Self::Full,
            sequential_storage::Error::Corrupted { .. } => Self::Corrupted,
            sequential_storage::Error::BufferTooBig
            | sequential_storage::Error::BufferTooSmall(_) => Self::BufferTooSmall,
            sequential_storage::Error::SerializationError(_)
            | sequential_storage::Error::ItemTooBig
            | _ => Self::InvalidLength,
        }
    }
}

/// Power-loss-safe, wear-leveled KV store over any `MultiwriteNorFlash`.
pub struct KvStore<F: NorFlash> {
    map: MapStorage<u8, F, Cache<Uncached, Uncached, Uncached, u8>>,
    formatted: bool,
}

impl<F: NorFlash + MultiwriteNorFlash> KvStore<F> {
    pub fn new(flash: F, range: Range<u32>) -> Self {
        Self {
            map: MapStorage::new(flash, MapConfig::new(range), Cache::new_uncached()),
            formatted: false,
        }
    }

    async fn ensure_formatted(&mut self) -> Result<(), KvError> {
        if self.formatted {
            return Ok(());
        }
        let mut buf = AlignedBuf::new();
        match self
            .map
            .fetch_item::<&[u8]>(&mut buf.0, &KEY_FORMAT_MAGIC)
            .await
        {
            Ok(Some(slice)) if slice == FORMAT_MAGIC => {
                self.formatted = true;
                return Ok(());
            }
            Ok(None) | Ok(Some(_)) | Err(sequential_storage::Error::Corrupted { .. }) => {
                // Either blank flash, foreign data (e.g. factory LittleFS/FDS in
                // DFU_APP_DATA_RESERVED), or corrupted KV header. Erase the whole KV window
                // so sequential-storage never mistakes foreign non-0xFF headers for a
                // PartialOpen page.
            }
            Err(e) => {
                // Never wipe existing keys/config on transient NVMC/MPSL Storage errors.
                return Err(e.into());
            }
        }

        self.map.erase_all().await?;
        let magic: &[u8] = &FORMAT_MAGIC;
        self.map
            .store_item(&mut buf.0, &KEY_FORMAT_MAGIC, &magic)
            .await?;
        self.formatted = true;
        Ok(())
    }

    pub async fn get_fixed<const N: usize>(&mut self, key: u8) -> Result<Option<[u8; N]>, KvError> {
        self.ensure_formatted().await?;
        let mut buf = AlignedBuf::new();
        let val = self.map.fetch_item::<&[u8]>(&mut buf.0, &key).await?;
        let Some(slice) = val else {
            return Ok(None);
        };
        if slice.len() != N {
            return Err(KvError::InvalidLength);
        }
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(Some(out))
    }

    pub async fn put_bytes(&mut self, key: u8, data: &[u8]) -> Result<(), KvError> {
        self.ensure_formatted().await?;
        let mut buf = AlignedBuf::new();
        match self.map.store_item(&mut buf.0, &key, &data).await {
            Ok(()) => Ok(()),
            Err(sequential_storage::Error::Corrupted { .. }) => {
                self.map.erase_all().await?;
                let magic: &[u8] = &FORMAT_MAGIC;
                self.map
                    .store_item(&mut buf.0, &KEY_FORMAT_MAGIC, &magic)
                    .await?;
                self.map.store_item(&mut buf.0, &key, &data).await?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn remove(&mut self, key: u8) -> Result<(), KvError> {
        self.ensure_formatted().await?;
        let mut buf = AlignedBuf::new();
        match self.map.remove_item(&mut buf.0, &key).await {
            Ok(()) => Ok(()),
            Err(sequential_storage::Error::Corrupted { .. }) => {
                self.map.erase_all().await?;
                let magic: &[u8] = &FORMAT_MAGIC;
                self.map
                    .store_item(&mut buf.0, &KEY_FORMAT_MAGIC, &magic)
                    .await?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn read_findmy_keys(&mut self) -> Result<Option<[u8; FINDMY_KEY_SIZE]>, KvError> {
        self.get_fixed::<FINDMY_KEY_SIZE>(KEY_FINDMY_KEYS).await
    }

    pub async fn write_findmy_keys(&mut self, data: &[u8; FINDMY_KEY_SIZE]) -> Result<(), KvError> {
        self.put_bytes(KEY_FINDMY_KEYS, data).await
    }

    pub async fn read_findmy_sk_cache(
        &mut self,
    ) -> Result<Option<[u8; FINDMY_SK_CACHE_SIZE]>, KvError> {
        self.get_fixed::<FINDMY_SK_CACHE_SIZE>(KEY_FINDMY_SK_CACHE)
            .await
    }

    pub async fn write_findmy_sk_cache(
        &mut self,
        data: &[u8; FINDMY_SK_CACHE_SIZE],
    ) -> Result<(), KvError> {
        self.put_bytes(KEY_FINDMY_SK_CACHE, data).await
    }

    pub async fn delete_findmy_sk_cache(&mut self) -> Result<(), KvError> {
        self.remove(KEY_FINDMY_SK_CACHE).await
    }

    pub async fn read_track_profile(&mut self) -> Result<Option<u8>, KvError> {
        Ok(self.get_fixed::<1>(KEY_TRACK_PROFILE).await?.map(|b| b[0]))
    }

    pub async fn write_track_profile(&mut self, profile_id: u8) -> Result<(), KvError> {
        self.put_bytes(KEY_TRACK_PROFILE, &[profile_id]).await
    }

    pub async fn read_display_brightness(&mut self) -> Result<Option<u8>, KvError> {
        Ok(self
            .get_fixed::<1>(KEY_DISPLAY_BRIGHTNESS)
            .await?
            .map(|b| b[0]))
    }

    pub async fn write_display_brightness(&mut self, mode_id: u8) -> Result<(), KvError> {
        self.put_bytes(KEY_DISPLAY_BRIGHTNESS, &[mode_id]).await
    }

    async fn read_bond_slots(&mut self) -> Result<[Option<BleBondRecord>; MAX_BLE_BONDS], KvError> {
        let mut slots = [None; MAX_BLE_BONDS];
        for (i, slot) in slots.iter_mut().enumerate() {
            let key = KEY_BLE_BOND_BASE + (i as u8);
            match self.get_fixed::<BLE_BOND_RECORD_SIZE>(key).await {
                Ok(Some(raw)) => *slot = BleBondRecord::from_bytes(&raw),
                Ok(None) | Err(KvError::InvalidLength) => *slot = None,
                Err(e) => return Err(e),
            }
        }
        Ok(slots)
    }

    /// Read all valid BLE bonds sorted in FIFO order (index 0 = oldest, index count-1 = newest).
    pub async fn read_ble_bonds(
        &mut self,
    ) -> Result<([Option<BleBondRecord>; MAX_BLE_BONDS], usize), KvError> {
        let slots = self.read_bond_slots().await?;
        let mut ordered = [None; MAX_BLE_BONDS];
        let mut count = 0usize;
        for rec in slots.into_iter().flatten() {
            ordered[count] = Some(rec);
            count += 1;
        }
        // Simple insertion sort by `seq` ascending (N <= 8).
        for i in 1..count {
            let cur = ordered[i];
            let cur_seq = cur.unwrap().seq;
            let mut j = i;
            while j > 0 && ordered[j - 1].unwrap().seq > cur_seq {
                ordered[j] = ordered[j - 1];
                j -= 1;
            }
            ordered[j] = cur;
        }
        Ok((ordered, count))
    }

    /// Insert or update a BLE bond in internal KV with FIFO eviction when all `MAX_BLE_BONDS`
    /// slots are full.
    pub async fn upsert_ble_bond_fifo(
        &mut self,
        mut record: BleBondRecord,
    ) -> Result<BleBondUpsertOutcome, KvError> {
        let slots = self.read_bond_slots().await?;
        let mut count = 0usize;
        let mut max_seq = 0u32;
        let mut existing_slot: Option<(usize, u32)> = None;
        let mut empty_slot: Option<usize> = None;
        let mut oldest_slot: Option<(usize, BleBondRecord)> = None;

        for (i, slot) in slots.iter().enumerate() {
            match *slot {
                Some(rec) => {
                    count += 1;
                    if rec.seq > max_seq {
                        max_seq = rec.seq;
                    }
                    if existing_slot.is_none() && rec.matches_identity(&record) {
                        existing_slot = Some((i, rec.seq));
                    }
                    if oldest_slot.is_none_or(|(_, old)| rec.seq < old.seq) {
                        oldest_slot = Some((i, rec));
                    }
                }
                None => {
                    if empty_slot.is_none() {
                        empty_slot = Some(i);
                    }
                }
            }
        }

        if let Some((slot_idx, orig_seq)) = existing_slot {
            record.seq = orig_seq;
            let raw = record.to_bytes();
            self.put_bytes(KEY_BLE_BOND_BASE + (slot_idx as u8), &raw)
                .await?;
            return Ok(BleBondUpsertOutcome {
                count,
                evicted: None,
                updated_existing: true,
            });
        }

        let next_seq = max_seq.saturating_add(1);
        record.seq = next_seq;
        let raw = record.to_bytes();

        if let Some(slot_idx) = empty_slot {
            self.put_bytes(KEY_BLE_BOND_BASE + (slot_idx as u8), &raw)
                .await?;
            Ok(BleBondUpsertOutcome {
                count: count + 1,
                evicted: None,
                updated_existing: false,
            })
        } else {
            let (slot_idx, evicted) = oldest_slot.expect("non-empty full table");
            self.put_bytes(KEY_BLE_BOND_BASE + (slot_idx as u8), &raw)
                .await?;
            Ok(BleBondUpsertOutcome {
                count,
                evicted: Some(evicted),
                updated_existing: false,
            })
        }
    }

    /// Delete the `fifo_index`-th bond (0 = oldest). Returns the removed record if present.
    pub async fn delete_ble_bond_at(
        &mut self,
        fifo_index: usize,
    ) -> Result<Option<BleBondRecord>, KvError> {
        let slots = self.read_bond_slots().await?;
        let mut entries: [(usize, BleBondRecord); MAX_BLE_BONDS] = [(
            0,
            BleBondRecord {
                addr_kind: 0,
                addr: [0; 6],
                has_irk: false,
                irk: [0; 16],
                ltk: [0; 16],
                security_level: 0,
                is_bonded: false,
                seq: 0,
            },
        ); MAX_BLE_BONDS];
        let mut count = 0usize;
        for (i, slot) in slots.iter().enumerate() {
            if let Some(rec) = *slot {
                entries[count] = (i, rec);
                count += 1;
            }
        }
        if fifo_index >= count {
            return Ok(None);
        }
        for i in 1..count {
            let cur = entries[i];
            let mut j = i;
            while j > 0 && entries[j - 1].1.seq > cur.1.seq {
                entries[j] = entries[j - 1];
                j -= 1;
            }
            entries[j] = cur;
        }
        let (slot_idx, removed) = entries[fifo_index];
        self.remove(KEY_BLE_BOND_BASE + (slot_idx as u8)).await?;
        Ok(Some(removed))
    }

    /// Clear all stored BLE bonds. Returns number of slots cleared.
    pub async fn clear_ble_bonds(&mut self) -> Result<usize, KvError> {
        let slots = self.read_bond_slots().await?;
        let mut cleared = 0usize;
        for (i, slot) in slots.iter().enumerate() {
            if slot.is_some() {
                self.remove(KEY_BLE_BOND_BASE + (i as u8)).await?;
                cleared += 1;
            }
        }
        Ok(cleared)
    }

    #[cfg(feature = "host-test")]
    pub fn into_inner(self) -> F {
        let (flash, _cache) = self.map.destroy();
        flash
    }
}

/// In-memory NOR flash model matching nRF52840 NVMC geometry (`WRITE_SIZE = 4`, `ERASE_SIZE = 4096`).
///
/// Used by host simulator tests (`firmware_sim`) and no-BLE emulator builds (`sim`).
#[cfg(any(feature = "host-test", not(feature = "ble")))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemFlashError {
    OutOfBounds,
    Unaligned,
}

#[cfg(any(feature = "host-test", not(feature = "ble")))]
impl NorFlashError for MemFlashError {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            Self::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            Self::Unaligned => NorFlashErrorKind::NotAligned,
        }
    }
}

#[cfg(any(feature = "host-test", not(feature = "ble")))]
pub struct MemFlash<const PAGES: usize> {
    base: u32,
    data: [[u8; KV_PAGE_SIZE]; PAGES],
    pub erase_count: u32,
    pub write_count: u32,
}

#[cfg(any(feature = "host-test", not(feature = "ble")))]
impl<const PAGES: usize> MemFlash<PAGES> {
    pub const fn new(base: u32) -> Self {
        Self {
            base,
            data: [[0xFF; KV_PAGE_SIZE]; PAGES],
            erase_count: 0,
            write_count: 0,
        }
    }

    pub const fn total_bytes() -> usize {
        PAGES * KV_PAGE_SIZE
    }

    #[cfg(feature = "host-test")]
    pub fn raw_mut(&mut self) -> &mut [[u8; KV_PAGE_SIZE]; PAGES] {
        &mut self.data
    }

    fn rel_range(&self, offset: u32, len: usize) -> Result<Range<usize>, MemFlashError> {
        let rel = offset
            .checked_sub(self.base)
            .ok_or(MemFlashError::OutOfBounds)? as usize;
        let end = rel.checked_add(len).ok_or(MemFlashError::OutOfBounds)?;
        if end > Self::total_bytes() {
            return Err(MemFlashError::OutOfBounds);
        }
        Ok(rel..end)
    }
}

#[cfg(any(feature = "host-test", not(feature = "ble")))]
impl<const PAGES: usize> ErrorType for MemFlash<PAGES> {
    type Error = MemFlashError;
}

#[cfg(any(feature = "host-test", not(feature = "ble")))]
impl<const PAGES: usize> ReadNorFlash for MemFlash<PAGES> {
    const READ_SIZE: usize = 1;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let range = self.rel_range(offset, bytes.len())?;
        for (i, dst) in bytes.iter_mut().enumerate() {
            let pos = range.start + i;
            *dst = self.data[pos / KV_PAGE_SIZE][pos % KV_PAGE_SIZE];
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        Self::total_bytes()
    }
}

#[cfg(any(feature = "host-test", not(feature = "ble")))]
impl<const PAGES: usize> NorFlash for MemFlash<PAGES> {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = KV_PAGE_SIZE;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        if to < from
            || !from.is_multiple_of(Self::ERASE_SIZE as u32)
            || !to.is_multiple_of(Self::ERASE_SIZE as u32)
        {
            return Err(MemFlashError::Unaligned);
        }
        let range = self.rel_range(from, (to - from) as usize)?;
        let start_page = range.start / KV_PAGE_SIZE;
        let end_page = range.end / KV_PAGE_SIZE;
        for page in start_page..end_page {
            self.data[page].fill(0xFF);
            self.erase_count += 1;
        }
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        if !offset.is_multiple_of(Self::WRITE_SIZE as u32)
            || !bytes.len().is_multiple_of(Self::WRITE_SIZE)
        {
            return Err(MemFlashError::Unaligned);
        }
        let range = self.rel_range(offset, bytes.len())?;
        for (i, &src) in bytes.iter().enumerate() {
            let pos = range.start + i;
            // Real NOR flash can only clear bits from 1 -> 0 until erased.
            self.data[pos / KV_PAGE_SIZE][pos % KV_PAGE_SIZE] &= src;
        }
        self.write_count += 1;
        Ok(())
    }
}

#[cfg(any(feature = "host-test", not(feature = "ble")))]
impl<const PAGES: usize> MultiwriteNorFlash for MemFlash<PAGES> {}

// ---------------------------------------------------------------------------
// Firmware runtime singleton (excluded from host-test)
// ---------------------------------------------------------------------------
#[cfg(not(feature = "host-test"))]
mod runtime {
    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use embassy_sync::mutex::Mutex;

    use super::{
        BleBondRecord, BleBondUpsertOutcome, FINDMY_KEY_SIZE, FINDMY_SK_CACHE_SIZE, KvError,
        KvStore, MAX_BLE_BONDS,
    };

    #[cfg(feature = "ble")]
    mod mpsl_backend {
        use embedded_storage::nor_flash::ErrorType;
        use embedded_storage_async::nor_flash::{MultiwriteNorFlash, NorFlash, ReadNorFlash};

        /// Wrapper marking `nrf_mpsl::Flash<'static>` as `Send` so it can live inside the
        /// async `Mutex<CriticalSectionRawMutex, _>` singleton.
        pub(super) struct MpslFlash(pub(super) nrf_mpsl::Flash<'static>);

        // SAFETY: nRF52840 is single-core, all Embassy tasks execute cooperatively in thread
        // mode, `INTERNAL_KV` serializes every access behind `Mutex<CriticalSectionRawMutex, _>`,
        // and `nrf_mpsl::Flash`'s own timeslot state is synchronized via `TimeslotRawMutex`.
        // `Flash<'static>` only lacks `Send` because `MultiprotocolServiceLayer<'d>` carries
        // `PhantomData<UnsafeCell<&'d ()>>` for lifetime invariance.
        unsafe impl Send for MpslFlash {}

        impl ErrorType for MpslFlash {
            type Error = nrf_mpsl::FlashError;
        }

        impl ReadNorFlash for MpslFlash {
            const READ_SIZE: usize = <nrf_mpsl::Flash<'static> as ReadNorFlash>::READ_SIZE;

            async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
                ReadNorFlash::read(&mut self.0, offset, bytes).await
            }

            fn capacity(&self) -> usize {
                ReadNorFlash::capacity(&self.0)
            }
        }

        impl NorFlash for MpslFlash {
            const WRITE_SIZE: usize = <nrf_mpsl::Flash<'static> as NorFlash>::WRITE_SIZE;
            const ERASE_SIZE: usize = <nrf_mpsl::Flash<'static> as NorFlash>::ERASE_SIZE;

            async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
                NorFlash::erase(&mut self.0, from, to).await
            }

            async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
                NorFlash::write(&mut self.0, offset, bytes).await
            }
        }

        impl MultiwriteNorFlash for MpslFlash {}
    }

    #[cfg(feature = "ble")]
    type FlashBackend = mpsl_backend::MpslFlash;

    #[cfg(not(feature = "ble"))]
    type FlashBackend = super::MemFlash<2>;

    static INTERNAL_KV: Mutex<CriticalSectionRawMutex, Option<KvStore<FlashBackend>>> =
        Mutex::new(None);

    #[cfg(feature = "ble")]
    pub fn init_internal_kv(flash: nrf_mpsl::Flash<'static>) {
        let mut guard = INTERNAL_KV
            .try_lock()
            .expect("init_internal_kv called while KV mutex locked");
        *guard = Some(KvStore::new(
            mpsl_backend::MpslFlash(flash),
            super::KV_FLASH_START..super::KV_FLASH_END,
        ));
        defmt::info!(
            "Internal KV ready: 0x{:08x}..0x{:08x} ({} KiB)",
            super::KV_FLASH_START,
            super::KV_FLASH_END,
            (super::KV_FLASH_END - super::KV_FLASH_START) / 1024,
        );
    }

    #[cfg(not(feature = "ble"))]
    fn ensure_sim_kv(slot: &mut Option<KvStore<FlashBackend>>) -> &mut KvStore<FlashBackend> {
        slot.get_or_insert_with(|| {
            let end = super::KV_FLASH_START + (2 * super::KV_PAGE_SIZE) as u32;
            KvStore::new(
                super::MemFlash::new(super::KV_FLASH_START),
                super::KV_FLASH_START..end,
            )
        })
    }

    macro_rules! with_kv {
        ($guard:ident, $kv:ident, $body:block, $fallback:expr) => {{
            let mut $guard = INTERNAL_KV.lock().await;
            #[cfg(feature = "ble")]
            let Some($kv) = $guard.as_mut() else {
                defmt::warn!("Internal KV accessed before init");
                return $fallback;
            };
            #[cfg(not(feature = "ble"))]
            let $kv = ensure_sim_kv(&mut $guard);
            $body
        }};
    }

    fn log_kv_err(op: &str, err: KvError) {
        defmt::warn!("Internal KV {} failed: {:?}", op, defmt::Debug2Format(&err));
    }

    pub async fn read_findmy_keys() -> Option<[u8; FINDMY_KEY_SIZE]> {
        with_kv!(
            guard,
            kv,
            {
                match kv.read_findmy_keys().await {
                    Ok(v) => v,
                    Err(e) => {
                        log_kv_err("read_findmy_keys", e);
                        None
                    }
                }
            },
            None
        )
    }

    pub async fn write_findmy_keys(data: &[u8; FINDMY_KEY_SIZE]) -> bool {
        with_kv!(
            guard,
            kv,
            {
                match kv.write_findmy_keys(data).await {
                    Ok(()) => true,
                    Err(e) => {
                        log_kv_err("write_findmy_keys", e);
                        false
                    }
                }
            },
            false
        )
    }

    pub async fn read_findmy_sk_cache() -> Option<[u8; FINDMY_SK_CACHE_SIZE]> {
        with_kv!(
            guard,
            kv,
            {
                match kv.read_findmy_sk_cache().await {
                    Ok(v) => v,
                    Err(e) => {
                        log_kv_err("read_findmy_sk_cache", e);
                        None
                    }
                }
            },
            None
        )
    }

    pub async fn write_findmy_sk_cache(data: &[u8; FINDMY_SK_CACHE_SIZE]) -> bool {
        with_kv!(
            guard,
            kv,
            {
                match kv.write_findmy_sk_cache(data).await {
                    Ok(()) => true,
                    Err(e) => {
                        log_kv_err("write_findmy_sk_cache", e);
                        false
                    }
                }
            },
            false
        )
    }

    pub async fn delete_findmy_sk_cache() -> bool {
        with_kv!(
            guard,
            kv,
            {
                match kv.delete_findmy_sk_cache().await {
                    Ok(()) => true,
                    Err(e) => {
                        log_kv_err("delete_findmy_sk_cache", e);
                        false
                    }
                }
            },
            false
        )
    }

    pub async fn read_track_profile() -> Option<u8> {
        with_kv!(
            guard,
            kv,
            {
                match kv.read_track_profile().await {
                    Ok(v) => v,
                    Err(e) => {
                        log_kv_err("read_track_profile", e);
                        None
                    }
                }
            },
            None
        )
    }

    pub async fn write_track_profile(profile_id: u8) -> bool {
        with_kv!(
            guard,
            kv,
            {
                match kv.write_track_profile(profile_id).await {
                    Ok(()) => true,
                    Err(e) => {
                        log_kv_err("write_track_profile", e);
                        false
                    }
                }
            },
            false
        )
    }

    pub async fn read_display_brightness() -> Option<u8> {
        with_kv!(
            guard,
            kv,
            {
                match kv.read_display_brightness().await {
                    Ok(v) => v,
                    Err(e) => {
                        log_kv_err("read_display_brightness", e);
                        None
                    }
                }
            },
            None
        )
    }

    pub async fn write_display_brightness(mode_id: u8) -> bool {
        with_kv!(
            guard,
            kv,
            {
                match kv.write_display_brightness(mode_id).await {
                    Ok(()) => true,
                    Err(e) => {
                        log_kv_err("write_display_brightness", e);
                        false
                    }
                }
            },
            false
        )
    }

    pub async fn read_ble_bonds() -> ([Option<BleBondRecord>; MAX_BLE_BONDS], usize) {
        with_kv!(
            guard,
            kv,
            {
                match kv.read_ble_bonds().await {
                    Ok(v) => v,
                    Err(e) => {
                        log_kv_err("read_ble_bonds", e);
                        ([None; MAX_BLE_BONDS], 0)
                    }
                }
            },
            ([None; MAX_BLE_BONDS], 0)
        )
    }

    pub async fn upsert_ble_bond_fifo(record: BleBondRecord) -> Option<BleBondUpsertOutcome> {
        with_kv!(
            guard,
            kv,
            {
                match kv.upsert_ble_bond_fifo(record).await {
                    Ok(v) => Some(v),
                    Err(e) => {
                        log_kv_err("upsert_ble_bond_fifo", e);
                        None
                    }
                }
            },
            None
        )
    }

    pub async fn delete_ble_bond_at(fifo_index: usize) -> Option<BleBondRecord> {
        with_kv!(
            guard,
            kv,
            {
                match kv.delete_ble_bond_at(fifo_index).await {
                    Ok(v) => v,
                    Err(e) => {
                        log_kv_err("delete_ble_bond_at", e);
                        None
                    }
                }
            },
            None
        )
    }

    pub async fn clear_ble_bonds() -> usize {
        with_kv!(
            guard,
            kv,
            {
                match kv.clear_ble_bonds().await {
                    Ok(v) => v,
                    Err(e) => {
                        log_kv_err("clear_ble_bonds", e);
                        0
                    }
                }
            },
            0
        )
    }
}

#[cfg(not(feature = "host-test"))]
#[allow(unused_imports)]
pub use runtime::*;

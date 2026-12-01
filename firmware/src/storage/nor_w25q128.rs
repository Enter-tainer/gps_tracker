//! Low-level W25Q128JV NOR Flash bus trait and constants (`1-1-1` SPI opcodes only).
//!
//! Shared directly with `tools/firmware_sim`. Filesystem management lives in `lfs_store.rs`.

pub const FLASH_TOTAL_BYTES: u32 = 16 * 1024 * 1024;
pub const FLASH_SECTOR_SIZE: u32 = 4096;
#[allow(dead_code)]
pub const FLASH_BLOCK_SIZE: u32 = 65536;
pub const FLASH_PAGE_SIZE: usize = 256;

pub const W25Q128_JEDEC_ID: [u8; 3] = [0xEF, 0x40, 0x18];

// Strictly 1-1-1 SPI opcodes (no Dual/Quad/Continuous-Read modes)
pub const CMD_WRITE_ENABLE: u8 = 0x06;
pub const CMD_READ_SR1: u8 = 0x05;
pub const CMD_READ_DATA: u8 = 0x03;
pub const CMD_PAGE_PROGRAM: u8 = 0x02;
pub const CMD_SECTOR_ERASE_4K: u8 = 0x20;
#[allow(dead_code)]
pub const CMD_BLOCK_ERASE_64K: u8 = 0xD8;
pub const CMD_DEEP_POWER_DOWN: u8 = 0xB9;
pub const CMD_RELEASE_POWER_DOWN: u8 = 0xAB;
pub const CMD_JEDEC_ID: u8 = 0x9F;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NorError {
    BusError,
    InvalidJedecId([u8; 3]),
    Timeout,
    LowBatteryWriteLocked,
    OutOfSpace,
    NotFound,
    FsCorrupt(i32),
    Aborted,
    AlreadyExists,
}

/// Hardware abstraction for a 1-1-1 SPI NOR flash chip (also mocked in `tools/firmware_sim`).
pub trait NorFlashBus {
    /// Return `true` when low-battery protection blocks flash Program/Erase operations.
    fn is_write_locked(&self) -> bool {
        false
    }
    fn wake_from_dpd(&mut self) -> Result<(), NorError>;
    fn enter_dpd(&mut self) -> Result<(), NorError>;
    fn read_jedec_id(&mut self) -> Result<[u8; 3], NorError>;
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), NorError>;
    fn write_enable(&mut self) -> Result<(), NorError>;
    fn page_program(&mut self, addr: u32, data: &[u8]) -> Result<(), NorError>;
    fn sector_erase_4k(&mut self, addr: u32) -> Result<(), NorError>;
    #[allow(dead_code)]
    fn block_erase_64k(&mut self, addr: u32) -> Result<(), NorError>;
    fn wait_ready(&mut self) -> Result<(), NorError>;
}

/// Write bytes across 256-byte W25Q128 page boundaries cleanly.
pub fn program_bytes<B: NorFlashBus + ?Sized>(
    bus: &mut B,
    mut addr: u32,
    mut data: &[u8],
) -> Result<(), NorError> {
    if bus.is_write_locked() {
        return Err(NorError::LowBatteryWriteLocked);
    }
    while !data.is_empty() {
        let page_off = (addr as usize) & (FLASH_PAGE_SIZE - 1);
        let chunk = (FLASH_PAGE_SIZE - page_off).min(data.len());
        bus.write_enable()?;
        bus.page_program(addr, &data[..chunk])?;
        bus.wait_ready()?;
        addr += chunk as u32;
        data = &data[chunk..];
    }
    Ok(())
}

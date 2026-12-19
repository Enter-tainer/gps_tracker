#![no_std]
#![no_main]

//! Non-destructive 16 MiB W25Q128JV NOR Flash health, genuineness, capacity,
//! timing, and bit-flip diagnostic for Traceveil v2.1 (`SPI2`).
//!
//! Preserves all existing LittleFS data by scanning all 4,096 sectors first and
//! only writing/verifying/erasing sectors that are already pristine `0xFF`
//! (excluding sectors 0..2 unconditionally).

use defmt::{error, info, warn};
use embassy_executor::Spawner;
use embassy_nrf::gpio::{Level, Output, OutputDrive};
use embassy_nrf::spim::{self, Spim};
use embassy_nrf::{bind_interrupts, peripherals};
use embassy_time::{Duration, Instant, Timer};
use {defmt_rtt as _, panic_probe as _};

#[cortex_m_rt::pre_init]
unsafe fn relocate_vtor() {
    unsafe extern "C" {
        static __vector_table: u32;
    }
    unsafe {
        let scb = &*cortex_m::peripheral::SCB::PTR;
        scb.vtor.write(&__vector_table as *const u32 as u32);
        cortex_m::asm::dsb();
        cortex_m::asm::isb();
    }
}

bind_interrupts!(struct Irqs {
    SPI2 => spim::InterruptHandler<peripherals::SPI2>;
});

const TOTAL_SECTORS: usize = 4096; // 16 MiB / 4 KiB
const SECTOR_BYTES: usize = 4096;
const PAGE_BYTES: usize = 256;
const PAGES_PER_SECTOR: usize = SECTOR_BYTES / PAGE_BYTES;
const SECTORS_PER_64K: usize = 16;

const CMD_WRITE_ENABLE: u8 = 0x06;
const CMD_READ_SR1: u8 = 0x05;
const CMD_READ_SR2: u8 = 0x35;
const CMD_READ_SR3: u8 = 0x15;
const CMD_READ_DATA: u8 = 0x03;
const CMD_PAGE_PROGRAM: u8 = 0x02;
const CMD_SECTOR_ERASE_4K: u8 = 0x20;
const CMD_BLOCK_ERASE_64K: u8 = 0xD8;
const CMD_READ_SFDP: u8 = 0x5A;
const CMD_READ_UID: u8 = 0x4B;
const CMD_MFGR_DEV_ID: u8 = 0x90;
const CMD_JEDEC_ID: u8 = 0x9F;
const CMD_RELEASE_DPD: u8 = 0xAB;
const CMD_ENTER_DPD: u8 = 0xB9;

/// Reload hardware WDT if it was left running from the main firmware across SWD reset.
#[inline]
fn feed_wdt_if_running() {
    let wdt = nrf_pac::WDT;
    if wdt.runstatus().read().runstatus() {
        wdt.rr(0).write(|w| w.0 = 0x6E52_4635);
    }
}

#[inline]
fn splitmix32(mut x: u32) -> u32 {
    x = x.wrapping_add(0x9E37_79B9);
    let mut z = x;
    z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
    z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
    z ^ (z >> 16)
}

fn fill_pattern(sector: usize, page: usize, out: &mut [u8; PAGE_BYTES]) {
    let base = ((sector as u32) << 12) ^ ((page as u32) << 4) ^ 0xA5C3_5A3C;
    for w in 0..(PAGE_BYTES / 4) {
        let v = splitmix32(base.wrapping_add(w as u32));
        let b = v.to_le_bytes();
        let off = w * 4;
        out[off..off + 4].copy_from_slice(&b);
    }
}

#[inline]
fn bit_get(map: &[u8; TOTAL_SECTORS / 8], idx: usize) -> bool {
    (map[idx / 8] & (1u8 << (idx % 8))) != 0
}

#[inline]
fn bit_set(map: &mut [u8; TOTAL_SECTORS / 8], idx: usize) {
    map[idx / 8] |= 1u8 << (idx % 8);
}

struct Flash<'d> {
    spi: Spim<'d>,
    cs: Output<'d>,
}

impl<'d> Flash<'d> {
    fn transfer_cmd(&mut self, tx: &[u8], rx: &mut [u8]) {
        self.cs.set_low();
        let _ = self.spi.blocking_write(tx);
        if !rx.is_empty() {
            let _ = self.spi.blocking_read(rx);
        }
        self.cs.set_high();
    }

    fn write_cmd(&mut self, tx: &[u8]) {
        self.cs.set_low();
        let _ = self.spi.blocking_write(tx);
        self.cs.set_high();
    }

    fn write_cmd_data(&mut self, hdr: &[u8], data: &[u8]) {
        self.cs.set_low();
        let _ = self.spi.blocking_write(hdr);
        let _ = self.spi.blocking_write(data);
        self.cs.set_high();
    }

    fn read_sr(&mut self, cmd: u8) -> u8 {
        let mut out = [0u8; 1];
        self.transfer_cmd(&[cmd], &mut out);
        out[0]
    }

    fn wait_ready(&mut self, timeout_ms: u64) -> Result<u64, ()> {
        let start = Instant::now();
        loop {
            if (self.read_sr(CMD_READ_SR1) & 0x01) == 0 {
                return Ok(start.elapsed().as_micros());
            }
            if start.elapsed().as_millis() >= timeout_ms {
                return Err(());
            }
        }
    }

    fn write_enable(&mut self) {
        self.write_cmd(&[CMD_WRITE_ENABLE]);
    }

    fn read_bytes(&mut self, addr: u32, buf: &mut [u8]) {
        let cmd = [
            CMD_READ_DATA,
            (addr >> 16) as u8,
            (addr >> 8) as u8,
            addr as u8,
        ];
        self.transfer_cmd(&cmd, buf);
    }

    fn page_program(&mut self, addr: u32, data: &[u8; PAGE_BYTES]) -> Result<u64, ()> {
        self.write_enable();
        let hdr = [
            CMD_PAGE_PROGRAM,
            (addr >> 16) as u8,
            (addr >> 8) as u8,
            addr as u8,
        ];
        self.write_cmd_data(&hdr, data);
        self.wait_ready(50)
    }

    fn erase_4k(&mut self, addr: u32) -> Result<u64, ()> {
        self.write_enable();
        let cmd = [
            CMD_SECTOR_ERASE_4K,
            (addr >> 16) as u8,
            (addr >> 8) as u8,
            addr as u8,
        ];
        self.write_cmd(&cmd);
        self.wait_ready(1000)
    }

    fn erase_64k(&mut self, addr: u32) -> Result<u64, ()> {
        self.write_enable();
        let cmd = [
            CMD_BLOCK_ERASE_64K,
            (addr >> 16) as u8,
            (addr >> 8) as u8,
            addr as u8,
        ];
        self.write_cmd(&cmd);
        self.wait_ready(4000)
    }
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let p = embassy_nrf::init(Default::default());
    feed_wdt_if_running();

    // Keep 3.3V_SW OFF so GNSS/OLED stay powered down during Flash test
    let _sw_en = Output::new(p.P0_13, Level::Low, OutputDrive::Standard);

    let mut cfg = spim::Config::default();
    cfg.frequency = spim::Frequency::M8;
    cfg.mode = spim::MODE_0;
    let spi = Spim::new(p.SPI2, Irqs, p.P0_17, p.P0_22, p.P0_20, cfg);
    let cs = Output::new(p.P1_06, Level::High, OutputDrive::Standard);
    let mut flash = Flash { spi, cs };

    info!("=== W25Q128JV Non-Destructive 16 MiB Health Diagnostic ===");

    // Wake from Deep Power-Down
    flash.write_cmd(&[CMD_RELEASE_DPD]);
    Timer::after(Duration::from_micros(100)).await;

    // 1. Identity & Status Registers
    let mut jedec = [0u8; 3];
    flash.transfer_cmd(&[CMD_JEDEC_ID], &mut jedec);
    let mut mfg_dev = [0u8; 2];
    flash.transfer_cmd(&[CMD_MFGR_DEV_ID, 0, 0, 0], &mut mfg_dev);
    let mut uid = [0u8; 8];
    flash.transfer_cmd(&[CMD_READ_UID, 0, 0, 0, 0], &mut uid);
    let sr1 = flash.read_sr(CMD_READ_SR1);
    let sr2 = flash.read_sr(CMD_READ_SR2);
    let sr3 = flash.read_sr(CMD_READ_SR3);
    let mut sfdp_hdr = [0u8; 16];
    flash.transfer_cmd(&[CMD_READ_SFDP, 0, 0, 0, 0], &mut sfdp_hdr);
    let mut sfdp_p0 = [0u8; 8];
    if &sfdp_hdr[0..4] == b"SFDP" {
        let ptr =
            (sfdp_hdr[12] as u32) | ((sfdp_hdr[13] as u32) << 8) | ((sfdp_hdr[14] as u32) << 16);
        flash.transfer_cmd(
            &[
                CMD_READ_SFDP,
                (ptr >> 16) as u8,
                (ptr >> 8) as u8,
                ptr as u8,
                0,
            ],
            &mut sfdp_p0,
        );
    }

    let density_bits =
        u32::from_le_bytes([sfdp_p0[4], sfdp_p0[5], sfdp_p0[6], sfdp_p0[7]]).saturating_add(1);
    let sfdp_mib = density_bits / (8 * 1024 * 1024);

    info!(
        "ID: JEDEC={=[u8]:02x} (expect ef 40 18) MFGR_DEV={=[u8]:02x} (expect ef 17)",
        &jedec[..],
        &mfg_dev[..]
    );
    info!("UID (64-bit): {=[u8]:02x}", &uid[..]);
    info!(
        "Status Regs: SR1=0x{:02x} (BP={:x},SEC={},TB={}) SR2=0x{:02x} (QE={},CMP={}) SR3=0x{:02x} (DRV={})",
        sr1,
        (sr1 >> 2) & 0x07,
        (sr1 >> 6) & 1,
        (sr1 >> 5) & 1,
        sr2,
        (sr2 >> 1) & 1,
        (sr2 >> 6) & 1,
        sr3,
        (sr3 >> 5) & 0x03
    );
    info!(
        "SFDP: sig={=[u8]:02x} rev={}.{} density={} MiB (raw_dw2=0x{:08x})",
        &sfdp_hdr[0..4],
        sfdp_hdr[5],
        sfdp_hdr[4],
        sfdp_mib,
        u32::from_le_bytes([sfdp_p0[4], sfdp_p0[5], sfdp_p0[6], sfdp_p0[7]])
    );

    if (sr1 & 0x7C) != 0 {
        warn!(
            "SR1 has block-protect bits set (0x{:02x}); writes may fail!",
            sr1
        );
    }

    // 2. Pass 1: Full 16 MiB scan to map blank vs LittleFS-used sectors
    let mut blank_map = [0u8; TOTAL_SECTORS / 8];
    let mut sec_buf = [0u8; SECTOR_BYTES];
    let mut blank_count = 0u32;
    let mut used_count = 0u32;
    let scan_start = Instant::now();

    for sec in 0..TOTAL_SECTORS {
        if sec % 64 == 0 {
            feed_wdt_if_running();
        }
        flash.read_bytes((sec * SECTOR_BYTES) as u32, &mut sec_buf);
        let is_blank = sec >= 2 && sec_buf.iter().all(|&b| b == 0xFF);
        if is_blank {
            bit_set(&mut blank_map, sec);
            blank_count += 1;
        } else {
            used_count += 1;
        }
    }
    let scan_ms = scan_start.elapsed().as_millis().max(1);
    let read_kbs = (16_384u64 * 1000) / scan_ms;
    info!(
        "Pass 1 (16 MiB scan): {} ms ({} KB/s), used/protected={} sectors, blank_to_test={} sectors",
        scan_ms, read_kbs, used_count, blank_count
    );

    // 3. Pass 2: Program address-unique PRNG across ALL blank sectors
    let mut page_buf = [0u8; PAGE_BYTES];
    let mut prog_min_us = u64::MAX;
    let mut prog_max_us = 0u64;
    let mut prog_sum_us = 0u64;
    let mut prog_pages = 0u64;
    let mut prog_timeouts = 0u32;
    let prog_start = Instant::now();

    for sec in 0..TOTAL_SECTORS {
        if !bit_get(&blank_map, sec) {
            continue;
        }
        if sec % 32 == 0 {
            feed_wdt_if_running();
        }
        if sec > 0 && sec % 512 == 0 {
            info!(
                "  Pass 2 progress: sector {}/{} ({} ms)",
                sec,
                TOTAL_SECTORS,
                prog_start.elapsed().as_millis()
            );
        }
        for pg in 0..PAGES_PER_SECTOR {
            fill_pattern(sec, pg, &mut page_buf);
            let addr = (sec * SECTOR_BYTES + pg * PAGE_BYTES) as u32;
            match flash.page_program(addr, &page_buf) {
                Ok(us) => {
                    prog_min_us = prog_min_us.min(us);
                    prog_max_us = prog_max_us.max(us);
                    prog_sum_us += us;
                    prog_pages += 1;
                }
                Err(()) => {
                    prog_timeouts += 1;
                }
            }
        }
    }
    let prog_ms = prog_start.elapsed().as_millis().max(1);
    let prog_avg_us = if prog_pages > 0 {
        prog_sum_us / prog_pages
    } else {
        0
    };
    info!(
        "Pass 2 (Program {} pages): {} ms, wait_ready min={} avg={} max={} us, timeouts={}",
        prog_pages, prog_ms, prog_min_us, prog_avg_us, prog_max_us, prog_timeouts
    );

    // 4. Pass 3: Deferred full readback verification (catches address wrap/fake size & bit-flips)
    let mut verify_bad_bytes = 0u32;
    let mut verify_bad_sectors = 0u32;
    let mut logged_errs = 0u32;
    let verify_start = Instant::now();

    for sec in 0..TOTAL_SECTORS {
        if !bit_get(&blank_map, sec) {
            continue;
        }
        if sec % 64 == 0 {
            feed_wdt_if_running();
        }
        flash.read_bytes((sec * SECTOR_BYTES) as u32, &mut sec_buf);
        let mut sec_had_err = false;
        for pg in 0..PAGES_PER_SECTOR {
            fill_pattern(sec, pg, &mut page_buf);
            let base = pg * PAGE_BYTES;
            for i in 0..PAGE_BYTES {
                let actual = sec_buf[base + i];
                let expect = page_buf[i];
                if actual != expect {
                    verify_bad_bytes += 1;
                    sec_had_err = true;
                    if logged_errs < 8 {
                        error!(
                            "  VERIFY MISMATCH addr=0x{:06x} expect=0x{:02x} actual=0x{:02x}",
                            sec * SECTOR_BYTES + base + i,
                            expect,
                            actual
                        );
                        logged_errs += 1;
                    }
                }
            }
        }
        if sec_had_err {
            verify_bad_sectors += 1;
        }
    }
    info!(
        "Pass 3 (Deferred 16 MiB verify): {} ms, bad_sectors={}, bad_bytes={}",
        verify_start.elapsed().as_millis(),
        verify_bad_sectors,
        verify_bad_bytes
    );

    // 5. Pass 4: Erase all tested sectors back to 0xFF
    //    Explicitly measure 4K erase on 16 spread-out blank sectors, then use 64K block erase
    //    on full-blank 64K blocks (falling back to 4K erase on partial LittleFS blocks).
    let mut e4k_min_ms = u64::MAX;
    let mut e4k_max_ms = 0u64;
    let mut e4k_sum_ms = 0u64;
    let mut e4k_cnt = 0u64;
    let mut e64k_min_ms = u64::MAX;
    let mut e64k_max_ms = 0u64;
    let mut e64k_sum_ms = 0u64;
    let mut e64k_cnt = 0u64;
    let mut erase_timeouts = 0u32;
    let erase_start = Instant::now();

    for blk in 0..(TOTAL_SECTORS / SECTORS_PER_64K) {
        feed_wdt_if_running();
        let first_sec = blk * SECTORS_PER_64K;
        let all_blank = (0..SECTORS_PER_64K).all(|k| bit_get(&blank_map, first_sec + k));
        // Sample 4K erase across block 1 (low), block 128 (mid), block 255 (high)
        let force_4k_sample = blk == 1 || blk == 128 || blk == 255;

        if all_blank && !force_4k_sample {
            match flash.erase_64k((first_sec * SECTOR_BYTES) as u32) {
                Ok(us) => {
                    let ms = us / 1000;
                    e64k_min_ms = e64k_min_ms.min(ms);
                    e64k_max_ms = e64k_max_ms.max(ms);
                    e64k_sum_ms += ms;
                    e64k_cnt += 1;
                }
                Err(()) => erase_timeouts += 1,
            }
        } else {
            for k in 0..SECTORS_PER_64K {
                let sec = first_sec + k;
                if !bit_get(&blank_map, sec) {
                    continue;
                }
                feed_wdt_if_running();
                match flash.erase_4k((sec * SECTOR_BYTES) as u32) {
                    Ok(us) => {
                        let ms = us / 1000;
                        e4k_min_ms = e4k_min_ms.min(ms);
                        e4k_max_ms = e4k_max_ms.max(ms);
                        e4k_sum_ms += ms;
                        e4k_cnt += 1;
                    }
                    Err(()) => erase_timeouts += 1,
                }
            }
        }
        if blk > 0 && blk % 64 == 0 {
            info!(
                "  Pass 4 erase progress: block {}/256 ({} ms)",
                blk,
                erase_start.elapsed().as_millis()
            );
        }
    }
    let e4k_avg = if e4k_cnt > 0 { e4k_sum_ms / e4k_cnt } else { 0 };
    let e64k_avg = if e64k_cnt > 0 {
        e64k_sum_ms / e64k_cnt
    } else {
        0
    };
    info!(
        "Pass 4 (Erase): {} ms total, 4K(n={}): min={} avg={} max={} ms, 64K(n={}): min={} avg={} max={} ms, timeouts={}",
        erase_start.elapsed().as_millis(),
        e4k_cnt,
        e4k_min_ms,
        e4k_avg,
        e4k_max_ms,
        e64k_cnt,
        e64k_min_ms,
        e64k_avg,
        e64k_max_ms,
        erase_timeouts
    );

    // 6. Pass 5: Confirm all erased sectors read back 100% 0xFF
    let mut stuck_zero_bytes = 0u32;
    let mut stuck_zero_sectors = 0u32;
    let blank_chk_start = Instant::now();
    for sec in 0..TOTAL_SECTORS {
        if !bit_get(&blank_map, sec) {
            continue;
        }
        if sec % 64 == 0 {
            feed_wdt_if_running();
        }
        flash.read_bytes((sec * SECTOR_BYTES) as u32, &mut sec_buf);
        let non_ff = sec_buf.iter().filter(|&&b| b != 0xFF).count() as u32;
        if non_ff > 0 {
            stuck_zero_bytes += non_ff;
            stuck_zero_sectors += 1;
        }
    }
    info!(
        "Pass 5 (Post-erase 0xFF verify): {} ms, stuck_sectors={}, stuck_bytes={}",
        blank_chk_start.elapsed().as_millis(),
        stuck_zero_sectors,
        stuck_zero_bytes
    );

    let healthy = jedec == [0xEF, 0x40, 0x18]
        && mfg_dev == [0xEF, 0x17]
        && &sfdp_hdr[0..4] == b"SFDP"
        && sfdp_mib == 16
        && prog_timeouts == 0
        && erase_timeouts == 0
        && verify_bad_bytes == 0
        && stuck_zero_bytes == 0;

    if healthy {
        info!("=== VERDICT: W25Q128JV HEALTHY (PASS, LittleFS preserved) ===");
    } else {
        error!("=== VERDICT: W25Q128JV CHECK FAILED (see logs above) ===");
    }

    flash.write_cmd(&[CMD_ENTER_DPD]);

    loop {
        feed_wdt_if_running();
        Timer::after(Duration::from_secs(5)).await;
    }
}

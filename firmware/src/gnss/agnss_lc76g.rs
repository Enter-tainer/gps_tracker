//! LC76G(PA) Flash EPO upload staging, UART binary injection (`1200/1201/1202`),
//! `$PAIR590/$PAIR600` reference aiding, and `$PAIR470` closed-loop verification.

#![cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]

use core::sync::atomic::{AtomicBool, Ordering};
use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Instant, Timer};

use super::agnss::{
    AgnssInfoSnapshot, AGNSS_ERR_BUSY, AGNSS_ERR_INVALID_FORMAT, AGNSS_ERR_LOW_BATTERY,
    AGNSS_ERR_NONE, AGNSS_ERR_STORAGE, AGNSS_ERR_UART_TIMEOUT, AGNSS_ERR_VERIFY_MISMATCH,
    AGNSS_PROTOCOL_LC76G_EPO, AGNSS_STATE_FAILED, AGNSS_STATE_IDLE, AGNSS_STATE_INJECTING,
    AGNSS_STATE_UPLOADING, AGNSS_STATE_VERIFIED_OK,
};
use super::epo_codec::EpocV1Decoder;
use super::epo_frame::{
    format_pair002_power_on, format_pair003_power_off, format_pair470_query, format_pair472_erase,
    format_pair590_utc, format_pair600_pos, parse_pair470, verify_pair470_against_sent,
    EpoConstellation, EpoRunFramer, Pair470Status, DEFAULT_RECORDS_PER_DATA_FRAME,
    EPO_INTER_FRAME_PACING_US, EPO_RECORD_BYTES, MAX_EPO_BUNDLE_BYTES,
};
use super::nmea_stream::{parse_pair_ack, NmeaLineBuffer};
use crate::storage;

const EPO_STAGE_BUF_BYTES: usize = 4096;
const EPO_READ_CHUNK_BYTES: usize = 30 * EPO_RECORD_BYTES; // 2160 B
const EPO_STREAM_TIMEOUT_SECS: u64 = 120;
const PAIR472_ERASE_TIMEOUT_MS: u64 = 2_000;
const PAIR470_QUERY_TIMEOUT_MS: u64 = 500;
const PAIR_CMD_TIMEOUT_MS: u64 = 350;

pub(super) trait EpoUart {
    async fn write_all(&mut self, buf: &[u8]);
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()>;
}

#[cfg(not(feature = "sim"))]
impl EpoUart for super::safe_uarte::GnssUart<'_> {
    async fn write_all(&mut self, buf: &[u8]) {
        super::safe_uarte::GnssUart::write_all(self, buf).await;
    }

    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        super::safe_uarte::GnssUart::read(self, buf).await
    }
}

#[cfg(feature = "sim")]
impl EpoUart for super::sim_uart::SimUart {
    async fn write_all(&mut self, buf: &[u8]) {
        super::sim_uart::SimUart::write_all(self, buf).await;
    }

    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        super::sim_uart::SimUart::read(self, buf).await
    }
}

struct EpoStageBuf {
    buf: [u8; EPO_STAGE_BUF_BYTES],
    len: usize,
}

impl EpoStageBuf {
    const fn new() -> Self {
        Self {
            buf: [0u8; EPO_STAGE_BUF_BYTES],
            len: 0,
        }
    }
}

struct EpoInjectScratch {
    read_buf: [u8; EPO_READ_CHUNK_BYTES],
    framer: EpoRunFramer,
}

impl EpoInjectScratch {
    const fn new() -> Self {
        Self {
            read_buf: [0u8; EPO_READ_CHUNK_BYTES],
            framer: EpoRunFramer::new(DEFAULT_RECORDS_PER_DATA_FRAME),
        }
    }
}

struct EpoOutBatch {
    buf: [u8; 512],
    offsets: [usize; 4],
    lens: [usize; 4],
    count: usize,
}

impl EpoOutBatch {
    const fn new() -> Self {
        Self {
            buf: [0u8; 512],
            offsets: [0; 4],
            lens: [0; 4],
            count: 0,
        }
    }

    fn clear(&mut self) {
        self.count = 0;
    }

    fn push(&mut self, frame: &[u8]) {
        if self.count >= self.offsets.len() {
            return;
        }
        let start = if self.count == 0 {
            0
        } else {
            self.offsets[self.count - 1] + self.lens[self.count - 1]
        };
        if start + frame.len() > self.buf.len() {
            return;
        }
        self.buf[start..start + frame.len()].copy_from_slice(frame);
        self.offsets[self.count] = start;
        self.lens[self.count] = frame.len();
        self.count += 1;
    }

    fn iter(&self) -> impl Iterator<Item = &[u8]> {
        (0..self.count).map(|i| &self.buf[self.offsets[i]..self.offsets[i] + self.lens[i]])
    }
}

struct Lc76gAgnssState {
    profile: u8,
    compressed: bool,
    expected_bytes: u32,
    received_bytes: u32,
    decompressed_bytes: u32,
    pending_injection: bool,
    injecting: bool,
    state: u8,
    last_error: u8,
    total_records: u16,
    sent_records: u16,
    verified_sets: [u16; 4],
    ref_utc_anchor: Option<(u64, u64)>, // (unix_s, Instant::as_millis)
    ref_pos: Option<(i32, i32, i32, u32)>, // (lat_e7, lon_e7, alt_dm, acc_m)
}

impl Lc76gAgnssState {
    const fn new() -> Self {
        Self {
            profile: 0,
            compressed: false,
            expected_bytes: 0,
            received_bytes: 0,
            decompressed_bytes: 0,
            pending_injection: false,
            injecting: false,
            state: AGNSS_STATE_IDLE,
            last_error: AGNSS_ERR_NONE,
            total_records: 0,
            sent_records: 0,
            verified_sets: [0; 4],
            ref_utc_anchor: None,
            ref_pos: None,
        }
    }

    fn snapshot(&self) -> AgnssInfoSnapshot {
        AgnssInfoSnapshot {
            version: super::agnss::AGNSS_INFO_VERSION,
            protocol: AGNSS_PROTOCOL_LC76G_EPO,
            state: self.state,
            last_error: self.last_error,
            total_records: self.total_records,
            sent_records: self.sent_records,
            verified_sets: self.verified_sets,
        }
    }
}

static LC76G_AGNSS: Mutex<CriticalSectionRawMutex, Lc76gAgnssState> =
    Mutex::new(Lc76gAgnssState::new());
static EPO_STAGE: Mutex<CriticalSectionRawMutex, EpoStageBuf> =
    Mutex::new(EpoStageBuf::new());
static EPO_CODEC: Mutex<CriticalSectionRawMutex, EpocV1Decoder> =
    Mutex::new(EpocV1Decoder::new());
static EPO_INJECT_SCRATCH: Mutex<CriticalSectionRawMutex, EpoInjectScratch> =
    Mutex::new(EpoInjectScratch::new());
static ABORT_UPLOAD_REQ: AtomicBool = AtomicBool::new(false);

/// Request upload abort from synchronous BLE disconnect reset hook.
pub fn request_abort_upload() {
    ABORT_UPLOAD_REQ.store(true, Ordering::Release);
}

fn apply_pending_abort(st: &mut Lc76gAgnssState) {
    if ABORT_UPLOAD_REQ.swap(false, Ordering::AcqRel) && st.state == AGNSS_STATE_UPLOADING {
        st.state = AGNSS_STATE_IDLE;
        st.compressed = false;
        st.expected_bytes = 0;
        st.received_bytes = 0;
        st.decompressed_bytes = 0;
        st.total_records = 0;
        st.sent_records = 0;
    }
}

pub async fn get_info_snapshot() -> AgnssInfoSnapshot {
    let mut st = LC76G_AGNSS.lock().await;
    apply_pending_abort(&mut st);
    st.snapshot()
}

pub async fn begin_upload(
    profile: u8,
    expected_bytes: u32,
    compressed: bool,
    ref_utc: Option<u64>,
    ref_pos: Option<(i32, i32, i32)>,
) -> Result<(), u8> {
    if crate::battery::is_low_battery() {
        return Err(AGNSS_ERR_LOW_BATTERY);
    }
    if expected_bytes > MAX_EPO_BUNDLE_BYTES
        || (expected_bytes > 0 && expected_bytes % (EPO_RECORD_BYTES as u32) != 0)
        || (compressed && expected_bytes == 0)
    {
        return Err(AGNSS_ERR_INVALID_FORMAT);
    }

    {
        let mut st = LC76G_AGNSS.lock().await;
        apply_pending_abort(&mut st);
        if st.injecting {
            return Err(AGNSS_ERR_BUSY);
        }
        let now_ms = Instant::now().as_millis();
        if let Some(utc) = ref_utc {
            st.ref_utc_anchor = Some((utc, now_ms));
        }
        if let Some((lat_e7, lon_e7, alt_dm)) = ref_pos {
            st.ref_pos = Some((lat_e7, lon_e7, alt_dm, 5_000));
        }
    }

    {
        let mut stage = EPO_STAGE.lock().await;
        stage.len = 0;
    }
    if compressed {
        let mut codec = EPO_CODEC.lock().await;
        codec.reset(expected_bytes);
    }

    if !storage::epo_begin_write().await {
        let mut st = LC76G_AGNSS.lock().await;
        st.state = AGNSS_STATE_FAILED;
        st.last_error = AGNSS_ERR_STORAGE;
        return Err(AGNSS_ERR_STORAGE);
    }

    let mut st = LC76G_AGNSS.lock().await;
    st.profile = profile;
    st.compressed = compressed;
    st.expected_bytes = expected_bytes;
    st.received_bytes = 0;
    st.decompressed_bytes = 0;
    st.pending_injection = false;
    st.state = AGNSS_STATE_UPLOADING;
    st.last_error = AGNSS_ERR_NONE;
    st.total_records = (expected_bytes / EPO_RECORD_BYTES as u32) as u16;
    st.sent_records = 0;
    defmt::info!(
        "LC76G EPO upload start: profile={} compressed={} expected={}B",
        profile,
        compressed,
        expected_bytes
    );
    Ok(())
}

async fn stage_append_bytes(data: &[u8]) -> Result<(), u8> {
    let mut offset = 0usize;
    while offset < data.len() {
        let mut stage = EPO_STAGE.lock().await;
        let avail = EPO_STAGE_BUF_BYTES - stage.len;
        let copy = avail.min(data.len() - offset);
        let cur = stage.len;
        stage.buf[cur..cur + copy].copy_from_slice(&data[offset..offset + copy]);
        stage.len += copy;
        offset += copy;
        if stage.len >= EPO_STAGE_BUF_BYTES {
            let len = stage.len;
            let ok = storage::epo_append_chunk(&stage.buf[..len]).await;
            stage.len = 0;
            drop(stage);
            if !ok {
                storage::epo_abort_write().await;
                let mut st = LC76G_AGNSS.lock().await;
                st.state = AGNSS_STATE_FAILED;
                st.last_error = AGNSS_ERR_STORAGE;
                return Err(AGNSS_ERR_STORAGE);
            }
        }
    }
    Ok(())
}

async fn fail_upload_format() -> u8 {
    storage::epo_abort_write().await;
    let mut st = LC76G_AGNSS.lock().await;
    st.state = AGNSS_STATE_FAILED;
    st.last_error = AGNSS_ERR_INVALID_FORMAT;
    AGNSS_ERR_INVALID_FORMAT
}

pub async fn write_upload_chunk(data: &[u8]) -> Result<u32, u8> {
    if data.is_empty() {
        let mut st = LC76G_AGNSS.lock().await;
        apply_pending_abort(&mut st);
        if st.state != AGNSS_STATE_UPLOADING {
            return Err(AGNSS_ERR_BUSY);
        }
        return Ok(st.received_bytes);
    }
    if crate::battery::is_low_battery() {
        return Err(AGNSS_ERR_LOW_BATTERY);
    }

    let compressed = {
        let mut st = LC76G_AGNSS.lock().await;
        apply_pending_abort(&mut st);
        if st.state != AGNSS_STATE_UPLOADING {
            return Err(AGNSS_ERR_BUSY);
        }
        let next_total = st.received_bytes.saturating_add(data.len() as u32);
        let max_wire = MAX_EPO_BUNDLE_BYTES.saturating_add(1024);
        if next_total > max_wire
            || (!st.compressed && st.expected_bytes > 0 && next_total > st.expected_bytes)
        {
            st.state = AGNSS_STATE_FAILED;
            st.last_error = AGNSS_ERR_INVALID_FORMAT;
            return Err(AGNSS_ERR_INVALID_FORMAT);
        }
        st.compressed
    };

    if !compressed {
        stage_append_bytes(data).await?;
    } else {
        let mut off = 0usize;
        loop {
            let mut batch = [0u8; 8 * EPO_RECORD_BYTES];
            let mut batch_len = 0usize;
            let mut done_input = false;
            {
                let mut codec = EPO_CODEC.lock().await;
                for _ in 0..8 {
                    let mut rec = [0u8; EPO_RECORD_BYTES];
                    match codec.next_record(&mut rec) {
                        Ok(true) => {
                            batch[batch_len..batch_len + EPO_RECORD_BYTES].copy_from_slice(&rec);
                            batch_len += EPO_RECORD_BYTES;
                        }
                        Ok(false) => break,
                        Err(_) => {
                            drop(codec);
                            return Err(fail_upload_format().await);
                        }
                    }
                }
                if batch_len == 0 {
                    if off < data.len() {
                        match codec.feed_until_block(&data[off..]) {
                            Ok((consumed, _ready)) => {
                                off += consumed;
                            }
                            Err(_) => {
                                drop(codec);
                                return Err(fail_upload_format().await);
                            }
                        }
                    } else {
                        done_input = true;
                    }
                }
            }
            if batch_len > 0 {
                stage_append_bytes(&batch[..batch_len]).await?;
            }
            if done_input {
                break;
            }
        }
    }

    let mut st = LC76G_AGNSS.lock().await;
    st.received_bytes = st.received_bytes.saturating_add(data.len() as u32);
    if compressed {
        st.decompressed_bytes = EPO_CODEC.lock().await.emitted_raw_bytes();
    } else {
        st.decompressed_bytes = st.received_bytes;
    }
    Ok(st.received_bytes)
}

pub async fn finish_upload() -> Result<(), u8> {
    let (compressed, expected_bytes, received_bytes) = {
        let mut st = LC76G_AGNSS.lock().await;
        apply_pending_abort(&mut st);
        if st.state != AGNSS_STATE_UPLOADING {
            return Err(AGNSS_ERR_BUSY);
        }
        (st.compressed, st.expected_bytes, st.received_bytes)
    };

    let target_raw_bytes = if compressed {
        let res = EPO_CODEC.lock().await.finish();
        match res {
            Ok(decoded_bytes) => {
                if expected_bytes > 0 && decoded_bytes != expected_bytes {
                    return Err(fail_upload_format().await);
                }
                decoded_bytes
            }
            Err(_) => return Err(fail_upload_format().await),
        }
    } else {
        if received_bytes == 0
            || received_bytes % (EPO_RECORD_BYTES as u32) != 0
            || (expected_bytes > 0 && received_bytes != expected_bytes)
        {
            return Err(fail_upload_format().await);
        }
        received_bytes
    };

    {
        let mut stage = EPO_STAGE.lock().await;
        if stage.len > 0 {
            let len = stage.len;
            let ok = storage::epo_append_chunk(&stage.buf[..len]).await;
            stage.len = 0;
            drop(stage);
            if !ok {
                storage::epo_abort_write().await;
                let mut st = LC76G_AGNSS.lock().await;
                st.state = AGNSS_STATE_FAILED;
                st.last_error = AGNSS_ERR_STORAGE;
                return Err(AGNSS_ERR_STORAGE);
            }
        }
    }

    let Some(committed_size) = storage::epo_commit_write().await else {
        storage::epo_abort_write().await;
        let mut st = LC76G_AGNSS.lock().await;
        st.state = AGNSS_STATE_FAILED;
        st.last_error = AGNSS_ERR_STORAGE;
        return Err(AGNSS_ERR_STORAGE);
    };

    if committed_size != target_raw_bytes {
        storage::epo_remove_staged().await;
        let mut st = LC76G_AGNSS.lock().await;
        st.state = AGNSS_STATE_FAILED;
        st.last_error = AGNSS_ERR_STORAGE;
        return Err(AGNSS_ERR_STORAGE);
    }

    {
        let mut st = LC76G_AGNSS.lock().await;
        st.pending_injection = true;
        st.state = AGNSS_STATE_INJECTING;
        st.last_error = AGNSS_ERR_NONE;
        st.total_records = (committed_size / EPO_RECORD_BYTES as u32) as u16;
        st.sent_records = 0;
    }

    defmt::info!(
        "LC76G EPO staged: {}B ({} records), waking GNSS",
        committed_size,
        committed_size / EPO_RECORD_BYTES as u32
    );
    crate::gnss::notify_agnss_pending();
    Ok(())
}

pub async fn has_pending_injection() -> bool {
    let st = LC76G_AGNSS.lock().await;
    st.pending_injection && !st.injecting
}

pub async fn update_ref_from_fix(
    unix_ts: u32,
    lat: f64,
    lon: f64,
    alt_m: f32,
    now_ms: u64,
) {
    let mut st = LC76G_AGNSS.lock().await;
    st.ref_utc_anchor = Some((unix_ts as u64, now_ms));
    if lat.is_finite() && lon.is_finite() && alt_m.is_finite() {
        let lat_e7 = libm::round(lat * 10_000_000.0) as i32;
        let lon_e7 = libm::round(lon * 10_000_000.0) as i32;
        let alt_dm = libm::roundf(alt_m * 10.0) as i32;
        st.ref_pos = Some((lat_e7, lon_e7, alt_dm, 50));
    }
}

async fn take_ref_aiding(now_ms: u64) -> (Option<u64>, Option<(i32, i32, i32, u32)>) {
    let st = LC76G_AGNSS.lock().await;
    let utc = st
        .ref_utc_anchor
        .map(|(anchor_s, anchor_ms)| anchor_s.saturating_add(now_ms.saturating_sub(anchor_ms) / 1000));
    (utc, st.ref_pos)
}

pub(super) async fn send_pair_and_wait_ack<U: EpoUart>(
    uart: &mut U,
    line_buf: &mut NmeaLineBuffer,
    cmd: &[u8],
    expected_cmd_id: u16,
    timeout_ms: u64,
) -> Option<u8> {
    uart.write_all(cmd).await;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut rx = [0u8; 96];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        match select(uart.read(&mut rx), Timer::after(deadline - now)).await {
            Either::First(Ok(n)) if n > 0 => {
                for &b in &rx[..n] {
                    if let Some(line) = line_buf.push_byte(b) {
                        if let Some(ack) = parse_pair_ack(line) {
                            if ack.cmd_id == expected_cmd_id {
                                return Some(ack.result);
                            }
                        }
                    }
                }
            }
            Either::First(Ok(_)) => continue,
            Either::First(Err(_)) => {
                line_buf.reset();
                continue;
            }
            Either::Second(()) => return None,
        }
    }
}

async fn query_pair470<U: EpoUart>(
    uart: &mut U,
    line_buf: &mut NmeaLineBuffer,
    sys: EpoConstellation,
    timeout_ms: u64,
) -> Option<Pair470Status> {
    let mut cmd = [0u8; 32];
    let len = format_pair470_query(sys, &mut cmd)?;
    uart.write_all(&cmd[..len]).await;

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut rx = [0u8; 128];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        match select(uart.read(&mut rx), Timer::after(deadline - now)).await {
            Either::First(Ok(n)) if n > 0 => {
                for &b in &rx[..n] {
                    if let Some(line) = line_buf.push_byte(b) {
                        if let Some(st) = parse_pair470(line) {
                            if st.system_id == sys.pair470_system_id() {
                                return Some(st);
                            }
                        }
                    }
                }
            }
            Either::First(Ok(_)) => continue,
            Either::First(Err(_)) => {
                line_buf.reset();
                continue;
            }
            Either::Second(()) => return None,
        }
    }
}

pub(super) async fn send_ref_aiding<U: EpoUart>(uart: &mut U, line_buf: &mut NmeaLineBuffer) {
    let (utc_opt, pos_opt) = take_ref_aiding(Instant::now().as_millis()).await;
    let mut cmd = [0u8; 96];

    if let Some(utc) = utc_opt {
        if let Some(len) = format_pair590_utc(utc, &mut cmd) {
            let ack = send_pair_and_wait_ack(uart, line_buf, &cmd[..len], 590, PAIR_CMD_TIMEOUT_MS)
                .await;
            defmt::info!("LC76G $PAIR590 utc={} ack={:?}", utc, ack);
        }
    }

    if let Some((lat_e7, lon_e7, alt_dm, acc_m)) = pos_opt {
        if let Some(len) = format_pair600_pos(lat_e7, lon_e7, alt_dm, acc_m, &mut cmd) {
            let ack = send_pair_and_wait_ack(uart, line_buf, &cmd[..len], 600, PAIR_CMD_TIMEOUT_MS)
                .await;
            defmt::info!(
                "LC76G $PAIR600 lat_e7={} lon_e7={} ack={:?}",
                lat_e7,
                lon_e7,
                ack
            );
        }
    }
}

async fn finish_injection_error(err: u8) {
    storage::epo_remove_staged().await;
    let mut st = LC76G_AGNSS.lock().await;
    st.injecting = false;
    st.pending_injection = false;
    st.state = AGNSS_STATE_FAILED;
    st.last_error = err;
}

pub(super) async fn run_flash_epo_injection<U: EpoUart>(
    uart: &mut U,
    line_buf: &mut NmeaLineBuffer,
) {
    {
        let mut st = LC76G_AGNSS.lock().await;
        if !st.pending_injection || st.injecting {
            return;
        }
        st.pending_injection = false;
        st.injecting = true;
        st.state = AGNSS_STATE_INJECTING;
        st.last_error = AGNSS_ERR_NONE;
        st.sent_records = 0;
    }

    let Some(file_size) = storage::epo_file_size().await else {
        defmt::warn!("LC76G EPO injection aborted: missing staged file");
        finish_injection_error(AGNSS_ERR_STORAGE).await;
        return;
    };
    if file_size == 0 || file_size % (EPO_RECORD_BYTES as u32) != 0 {
        defmt::warn!("LC76G EPO injection aborted: bad file size {}", file_size);
        finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
        return;
    }

    {
        let mut st = LC76G_AGNSS.lock().await;
        st.total_records = (file_size / EPO_RECORD_BYTES as u32) as u16;
    }

    // 1. Pre-check current Flash EPO status via $PAIR470
    for sys in EpoConstellation::ALL {
        if let Some(cur) = query_pair470(uart, line_buf, sys, PAIR470_QUERY_TIMEOUT_MS).await {
            defmt::debug!(
                "LC76G pre-EPO $PAIR470 sys={} sets={} fwn={}..lwn={}",
                cur.system_id,
                cur.set_count,
                cur.fwn,
                cur.lwn
            );
        }
    }

    // 2. Erase existing Flash EPO via $PAIR472 (retry once)
    let mut erase_cmd = [0u8; 32];
    if let Some(len) = format_pair472_erase(&mut erase_cmd) {
        let mut erased = false;
        for attempt in 0..2 {
            let ack = send_pair_and_wait_ack(
                uart,
                line_buf,
                &erase_cmd[..len],
                472,
                PAIR472_ERASE_TIMEOUT_MS,
            )
            .await;
            if ack == Some(0) {
                erased = true;
                break;
            }
            defmt::warn!("LC76G $PAIR472 attempt {} ack={:?}", attempt + 1, ack);
            Timer::after_millis(100).await;
        }
        if !erased {
            defmt::warn!("LC76G $PAIR472 failed; aborting EPO injection");
            finish_injection_error(AGNSS_ERR_UART_TIMEOUT).await;
            return;
        }
    }

    // 3. Stream MsgID 1200/1201/1202 binary protocol frames from LittleFS
    let stream_start = Instant::now();
    let mut scratch = EPO_INJECT_SCRATCH.lock().await;
    scratch.framer = EpoRunFramer::new(DEFAULT_RECORDS_PER_DATA_FRAME);
    let mut batch = EpoOutBatch::new();

    let mut offset = 0u32;
    while offset < file_size {
        if stream_start.elapsed().as_secs() >= EPO_STREAM_TIMEOUT_SECS {
            defmt::warn!("LC76G EPO stream timeout at {}/{}", offset, file_size);
            drop(scratch);
            finish_injection_error(AGNSS_ERR_UART_TIMEOUT).await;
            return;
        }

        let want = (file_size - offset).min(EPO_READ_CHUNK_BYTES as u32) as usize;
        let Ok(n) = storage::epo_read_chunk(offset, &mut scratch.read_buf[..want]).await else {
            defmt::warn!("LC76G EPO flash read error at {}", offset);
            drop(scratch);
            finish_injection_error(AGNSS_ERR_STORAGE).await;
            return;
        };
        if n == 0 || n % EPO_RECORD_BYTES != 0 {
            defmt::warn!("LC76G EPO short/unaligned read {} at {}", n, offset);
            drop(scratch);
            finish_injection_error(AGNSS_ERR_STORAGE).await;
            return;
        }

        let rec_count = n / EPO_RECORD_BYTES;
        for i in 0..rec_count {
            let rec_off = i * EPO_RECORD_BYTES;
            let mut rec = [0u8; EPO_RECORD_BYTES];
            rec.copy_from_slice(&scratch.read_buf[rec_off..rec_off + EPO_RECORD_BYTES]);
            batch.clear();
            if let Err(err) = scratch.framer.push_record(&rec, &mut |frame| batch.push(frame)) {
                defmt::warn!("LC76G EPO record invalid: {:?}", defmt::Debug2Format(&err));
                drop(scratch);
                finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
                return;
            }
            for frame in batch.iter() {
                uart.write_all(frame).await;
                Timer::after_micros(EPO_INTER_FRAME_PACING_US).await;
            }
        }

        {
            let mut st = LC76G_AGNSS.lock().await;
            st.sent_records = scratch.framer.records_sent.min(u16::MAX as u32) as u16;
        }
        offset += n as u32;
    }

    batch.clear();
    scratch.framer.finish(&mut |frame| batch.push(frame));
    for frame in batch.iter() {
        uart.write_all(frame).await;
        Timer::after_micros(EPO_INTER_FRAME_PACING_US).await;
    }

    let sent_sets = scratch.framer.sets_per_sys;
    let total_sent = scratch.framer.records_sent;
    let total_dropped = scratch.framer.records_dropped;
    let total_frames = scratch.framer.frames_emitted;
    drop(scratch);

    Timer::after_millis(200).await;
    defmt::info!(
        "LC76G EPO streamed: records={} dropped={} frames={} sets={:?} in {}ms",
        total_sent,
        total_dropped,
        total_frames,
        sent_sets,
        stream_start.elapsed().as_millis()
    );

    // 4. Restart GNSS subsystem ($PAIR003 -> $PAIR002) per Quectel AGNSS Note §3.1.3
    let mut restart_cmd = [0u8; 32];
    if let Some(len) = format_pair003_power_off(&mut restart_cmd) {
        let _ = send_pair_and_wait_ack(uart, line_buf, &restart_cmd[..len], 3, 500).await;
        Timer::after_millis(100).await;
    }
    if let Some(len) = format_pair002_power_on(&mut restart_cmd) {
        let _ = send_pair_and_wait_ack(uart, line_buf, &restart_cmd[..len], 2, 500).await;
        Timer::after_millis(300).await;
    }

    // 5. Re-send reference time & position ($PAIR590 / $PAIR600)
    send_ref_aiding(uart, line_buf).await;

    // 6. Closed-loop $PAIR470 readback across GPS / GLONASS / Galileo / BDS
    let mut readback_sets = [0u16; 4];
    for sys in EpoConstellation::ALL {
        let mut status = query_pair470(uart, line_buf, sys, PAIR470_QUERY_TIMEOUT_MS).await;
        if status.is_none() {
            status = query_pair470(uart, line_buf, sys, PAIR470_QUERY_TIMEOUT_MS).await;
        }
        if let Some(s) = status {
            readback_sets[sys.index()] = s.set_count;
            defmt::info!(
                "LC76G post-EPO $PAIR470 sys={} sets={} fwn={}..lwn={}",
                s.system_id,
                s.set_count,
                s.fwn,
                s.lwn
            );
        } else {
            defmt::warn!("LC76G post-EPO $PAIR470 sys={} timeout", sys.pair470_system_id());
        }
    }

    storage::epo_remove_staged().await;
    let verified = verify_pair470_against_sent(&sent_sets, &readback_sets);

    let mut st = LC76G_AGNSS.lock().await;
    st.injecting = false;
    st.verified_sets = readback_sets;
    st.sent_records = total_sent.min(u16::MAX as u32) as u16;
    if verified {
        st.state = AGNSS_STATE_VERIFIED_OK;
        st.last_error = AGNSS_ERR_NONE;
        defmt::info!("LC76G Flash EPO verified OK: {:?}", readback_sets);
    } else {
        st.state = AGNSS_STATE_FAILED;
        st.last_error = AGNSS_ERR_VERIFY_MISMATCH;
        defmt::warn!(
            "LC76G Flash EPO readback mismatch: sent={:?} readback={:?}",
            sent_sets,
            readback_sets
        );
    }
}

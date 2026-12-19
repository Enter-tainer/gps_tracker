//! LC76G(PA) Flash EPO upload staging, UART binary injection (`1200/1201/1202`),
//! `$PAIR590/$PAIR600` reference aiding, and `$PAIR470` closed-loop verification.

#![cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]

use core::sync::atomic::{AtomicBool, Ordering};
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Instant, Timer};

use super::agnss::{
    AGNSS_ERR_BUSY, AGNSS_ERR_INVALID_FORMAT, AGNSS_ERR_LOW_BATTERY, AGNSS_ERR_NONE,
    AGNSS_ERR_STORAGE, AGNSS_ERR_UART_TIMEOUT, AGNSS_ERR_VERIFY_MISMATCH, AGNSS_PROTOCOL_LC76G_EPO,
    AGNSS_STATE_FAILED, AGNSS_STATE_IDLE, AGNSS_STATE_INJECTING, AGNSS_STATE_UPLOADING,
    AGNSS_STATE_VERIFIED_OK, AgnssInfoSnapshot,
};
use super::epo_codec::EpocV1Decoder;
use super::epo_frame::{
    BinaryAckParser, EPO_RECORD_BYTES, EpoConstellation, MAX_EPO_BUNDLE_BYTES, MAX_EPO_FRAME_BYTES,
    MSG_ID_EPO_DATA, MSG_ID_EPO_END, MSG_ID_EPO_START, Pair470Status, aggregate_pair470_validity,
    build_sv_bitmask_header, encode_data_frame, encode_end_frame, encode_start_frame,
    flash_epo_sectors_for, format_pair002_power_on, format_pair003_power_off, format_pair470_query,
    format_pair472_erase, format_pair590_utc, format_pair600_pos, parse_pair470,
    plan_flash_epo_set_caps, svid_to_bitmask_prn, validate_epo_record, verify_pair470_against_sent,
};
use super::nmea_stream::{NmeaLineBuffer, parse_pair_ack};
use crate::storage;

const EPO_STAGE_BUF_BYTES: usize = 4096;
const EPO_READ_CHUNK_BYTES: usize = 30 * EPO_RECORD_BYTES; // 2160 B
const EPO_STREAM_TIMEOUT_SECS: u64 = 180;
const PAIR472_ERASE_TIMEOUT_MS: u64 = 2_000;
const PAIR470_QUERY_TIMEOUT_MS: u64 = 500;
const PAIR_CMD_TIMEOUT_MS: u64 = 350;
const BINARY_CTRL_ACK_TIMEOUT_MS: u64 = 1_000;
const BINARY_DATA_ACK_TIMEOUT_MS: u64 = 500;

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
    frame_buf: [u8; MAX_EPO_FRAME_BYTES],
}

impl EpoInjectScratch {
    const fn new() -> Self {
        Self {
            read_buf: [0u8; EPO_READ_CHUNK_BYTES],
            frame_buf: [0u8; MAX_EPO_FRAME_BYTES],
        }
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
    start_utc: u32,
    expires_utc: u32,
    probed_since_boot: bool,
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
            start_utc: 0,
            expires_utc: 0,
            probed_since_boot: false,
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
            start_utc: self.start_utc,
            expires_utc: self.expires_utc,
        }
    }
}

static LC76G_AGNSS: Mutex<CriticalSectionRawMutex, Lc76gAgnssState> =
    Mutex::new(Lc76gAgnssState::new());
static EPO_STAGE: Mutex<CriticalSectionRawMutex, EpoStageBuf> = Mutex::new(EpoStageBuf::new());
static EPO_CODEC: Mutex<CriticalSectionRawMutex, EpocV1Decoder> = Mutex::new(EpocV1Decoder::new());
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

pub async fn update_ref_from_fix(unix_ts: u32, lat: f64, lon: f64, alt_m: f32, now_ms: u64) {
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
    let utc = st.ref_utc_anchor.map(|(anchor_s, anchor_ms)| {
        anchor_s.saturating_add(now_ms.saturating_sub(anchor_ms) / 1000)
    });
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
            let ack =
                send_pair_and_wait_ack(uart, line_buf, &cmd[..len], 590, PAIR_CMD_TIMEOUT_MS).await;
            defmt::info!("LC76G $PAIR590 utc={} ack={:?}", utc, ack);
        }
    }

    if let Some((lat_e7, lon_e7, alt_dm, acc_m)) = pos_opt {
        if let Some(len) = format_pair600_pos(lat_e7, lon_e7, alt_dm, acc_m, &mut cmd) {
            let ack =
                send_pair_and_wait_ack(uart, line_buf, &cmd[..len], 600, PAIR_CMD_TIMEOUT_MS).await;
            defmt::info!(
                "LC76G $PAIR600 lat_e7={} lon_e7={} ack={:?}",
                lat_e7,
                lon_e7,
                ack
            );
        }
    }
}

async fn send_binary_frame_and_wait_ack<U: EpoUart>(
    uart: &mut U,
    ack_parser: &mut BinaryAckParser,
    frame: &[u8],
    expected_cmd_id: u16,
    timeout_ms: u64,
) -> Option<u16> {
    uart.write_all(frame).await;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut rx = [0u8; 64];
    let mut rx_total = 0u32;
    let mut tail_sample = [0u8; 16];
    let mut tail_len = 0usize;
    loop {
        let now = Instant::now();
        if now >= deadline {
            if rx_total > 0 {
                defmt::warn!(
                    "LC76G bin ACK timeout cmd={} rx_bytes={} sample={=[u8]:x}",
                    expected_cmd_id,
                    rx_total,
                    &tail_sample[..tail_len]
                );
            }
            return None;
        }
        match select(uart.read(&mut rx), Timer::after(deadline - now)).await {
            Either::First(Ok(n)) if n > 0 => {
                rx_total = rx_total.saturating_add(n as u32);
                let copy = n.min(tail_sample.len());
                tail_sample[..copy].copy_from_slice(&rx[n - copy..n]);
                tail_len = copy;
                for &b in &rx[..n] {
                    if let Some(ack) = ack_parser.push_byte(b) {
                        if ack.cmd_id == expected_cmd_id {
                            return Some(ack.result);
                        }
                        defmt::warn!(
                            "LC76G unexpected bin ACK cmd={} res={} (want {})",
                            ack.cmd_id,
                            ack.result,
                            expected_cmd_id
                        );
                    }
                }
            }
            Either::First(Ok(_)) => continue,
            Either::First(Err(_)) => {
                ack_parser.reset();
                continue;
            }
            Either::Second(()) => {
                if rx_total > 0 {
                    defmt::warn!(
                        "LC76G bin ACK timeout cmd={} rx_bytes={} sample={=[u8]:x}",
                        expected_cmd_id,
                        rx_total,
                        &tail_sample[..tail_len]
                    );
                }
                return None;
            }
        }
    }
}

async fn send_binary_frame_with_retry<U: EpoUart>(
    uart: &mut U,
    ack_parser: &mut BinaryAckParser,
    frame: &[u8],
    expected_cmd_id: u16,
    timeout_ms: u64,
) -> Option<u16> {
    if let Some(res) =
        send_binary_frame_and_wait_ack(uart, ack_parser, frame, expected_cmd_id, timeout_ms).await
    {
        return Some(res);
    }
    ack_parser.reset();
    send_binary_frame_and_wait_ack(uart, ack_parser, frame, expected_cmd_id, timeout_ms).await
}

async fn query_all_pair470<U: EpoUart>(
    uart: &mut U,
    line_buf: &mut NmeaLineBuffer,
    stage: &str,
) -> ([u16; 4], [Option<Pair470Status>; 4]) {
    let mut readback_sets = [0u16; 4];
    let mut statuses = [None; 4];
    for sys in EpoConstellation::ALL {
        let mut status = query_pair470(uart, line_buf, sys, PAIR470_QUERY_TIMEOUT_MS).await;
        if status.is_none() {
            status = query_pair470(uart, line_buf, sys, PAIR470_QUERY_TIMEOUT_MS).await;
        }
        if let Some(s) = status {
            readback_sets[sys.index()] = s.set_count;
            statuses[sys.index()] = Some(s);
            defmt::info!(
                "LC76G {} $PAIR470 sys={} sets={} fwn={}..lwn={}",
                stage,
                s.system_id,
                s.set_count,
                s.fwn,
                s.lwn
            );
        } else {
            defmt::warn!(
                "LC76G {} $PAIR470 sys={} timeout",
                stage,
                sys.pair470_system_id()
            );
        }
    }
    (readback_sets, statuses)
}

/// Query LC76G's internal Flash EPO status (`$PAIR470`) at most once after boot,
/// piggybacking on a normal LC76G power-on (zero extra wakeups, zero LittleFS writes).
#[allow(dead_code)]
pub(super) async fn probe_once_after_boot<U: EpoUart>(uart: &mut U, line_buf: &mut NmeaLineBuffer) {
    {
        let st = LC76G_AGNSS.lock().await;
        if st.probed_since_boot
            || st.injecting
            || st.pending_injection
            || st.state != AGNSS_STATE_IDLE
        {
            return;
        }
    }
    let (sets, statuses) = query_all_pair470(uart, line_buf, "boot-probe").await;
    let (start_utc, expires_utc) = aggregate_pair470_validity(&statuses);
    let mut st = LC76G_AGNSS.lock().await;
    st.probed_since_boot = true;
    if !st.injecting && !st.pending_injection && st.state == AGNSS_STATE_IDLE {
        st.verified_sets = sets;
        st.start_utc = start_utc;
        st.expires_utc = expires_utc;
        if sets.iter().any(|&c| c > 0) {
            st.state = AGNSS_STATE_VERIFIED_OK;
            st.last_error = AGNSS_ERR_NONE;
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

    // 0. Pre-scan staged file once to validate records, detect GAL/BDS 0xFE/0xFF headers,
    //    compute SV bitmasks, and plan per-constellation set caps within LC76G's 232 KiB
    //    (58-sector) shared Flash EPO budget BEFORE erasing existing Flash EPO.
    let mut scratch = EPO_INJECT_SCRATCH.lock().await;
    let mut has_gal_header = false;
    let mut has_bds_header = false;
    let mut gal_sv_mask = 0u64;
    let mut bds_sv_mask = 0u64;
    let mut avail_sets = [0u16; 4];
    let mut avail_recs = [0u32; 4];
    let mut scan_last_hour = [None::<u32>; 4];
    let mut total_dropped = 0u32;
    {
        let mut offset = 0u32;
        while offset < file_size {
            let want = (file_size - offset).min(EPO_READ_CHUNK_BYTES as u32) as usize;
            let Ok(n) = storage::epo_read_chunk(offset, &mut scratch.read_buf[..want]).await else {
                defmt::warn!("LC76G EPO pre-scan flash read error at {}", offset);
                drop(scratch);
                finish_injection_error(AGNSS_ERR_STORAGE).await;
                return;
            };
            if n == 0 || n % EPO_RECORD_BYTES != 0 {
                defmt::warn!(
                    "LC76G EPO pre-scan short/unaligned read {} at {}",
                    n,
                    offset
                );
                drop(scratch);
                finish_injection_error(AGNSS_ERR_STORAGE).await;
                return;
            }
            let rec_count = n / EPO_RECORD_BYTES;
            for i in 0..rec_count {
                let rec_off = i * EPO_RECORD_BYTES;
                let parsed = match validate_epo_record(
                    &scratch.read_buf[rec_off..rec_off + EPO_RECORD_BYTES],
                ) {
                    Ok(p) => p,
                    Err(err) => {
                        defmt::warn!("LC76G EPO record invalid: {:?}", defmt::Debug2Format(&err));
                        drop(scratch);
                        finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
                        return;
                    }
                };
                match parsed.constellation {
                    Some(sys) => {
                        let idx = sys.index();
                        avail_recs[idx] = avail_recs[idx].saturating_add(1);
                        if scan_last_hour[idx] != Some(parsed.gps_hour) {
                            scan_last_hour[idx] = Some(parsed.gps_hour);
                            avail_sets[idx] = avail_sets[idx].saturating_add(1);
                        }
                        if sys == EpoConstellation::Galileo {
                            if let Some(prn) = svid_to_bitmask_prn(sys, parsed.svid) {
                                gal_sv_mask |= 1u64 << (prn - 1);
                            }
                        } else if sys == EpoConstellation::Bds {
                            if let Some(prn) = svid_to_bitmask_prn(sys, parsed.svid) {
                                bds_sv_mask |= 1u64 << (prn - 1);
                            }
                        }
                    }
                    None if parsed.svid == 254 && parsed.gps_hour < 100_000 => {
                        has_gal_header = true;
                    }
                    None if parsed.svid == 255 => {
                        has_bds_header = true;
                    }
                    None => {
                        total_dropped = total_dropped.saturating_add(1);
                    }
                }
            }
            offset += n as u32;
        }
    }

    let mut svs_per_set = [0u16; 4];
    for i in 0..4 {
        if avail_sets[i] > 0 {
            svs_per_set[i] = ((avail_recs[i] + avail_sets[i] as u32 - 1) / avail_sets[i] as u32)
                .min(u16::MAX as u32) as u16;
        }
    }
    let set_caps = plan_flash_epo_set_caps(avail_sets, svs_per_set);
    let est_sectors = flash_epo_sectors_for(set_caps[0], svs_per_set[0], false)
        + flash_epo_sectors_for(set_caps[1], svs_per_set[1], false)
        + flash_epo_sectors_for(set_caps[2], svs_per_set[2], true)
        + flash_epo_sectors_for(set_caps[3], svs_per_set[3], true);
    let planned_records: u32 = (0..4)
        .map(|i| set_caps[i] as u32 * svs_per_set[i] as u32)
        .sum();
    {
        let mut st = LC76G_AGNSS.lock().await;
        st.total_records = planned_records.min(u16::MAX as u32) as u16;
    }
    defmt::info!(
        "LC76G EPO budget: avail={:?} svs={:?} caps={:?} est_sectors={} ({} KiB)",
        avail_sets,
        svs_per_set,
        set_caps,
        est_sectors,
        est_sectors * 4
    );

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
            defmt::info!("LC76G $PAIR472 attempt {} ack={:?}", attempt + 1, ack);
            if ack == Some(0) {
                erased = true;
                break;
            }
            Timer::after_millis(100).await;
        }
        if !erased {
            defmt::warn!("LC76G $PAIR472 failed; aborting EPO injection");
            drop(scratch);
            finish_injection_error(AGNSS_ERR_UART_TIMEOUT).await;
            return;
        }
    }

    // 3. Stream MsgID 1200/1201/1202 per constellation (G -> R -> E -> C) with 0x03E8 binary ACK
    //    handshake, matching Quectel LC76G AGNSS Application Note §3.1.2.1 & §6.1.
    let stream_start = Instant::now();
    let mut ack_parser = BinaryAckParser::new();
    let mut sent_sets = [0u16; 4];
    let mut total_sent = 0u32;
    let mut total_frames = 0u32;

    for target_sys in EpoConstellation::ALL {
        if set_caps[target_sys.index()] == 0 {
            continue;
        }
        let sys_start = Instant::now();
        let mut sys_started = false;
        let mut sys_recs = 0u32;
        let mut sys_nacks = 0u32;
        let mut sys_last_hour: Option<u32> = None;
        let mut offset = 0u32;

        while offset < file_size {
            if stream_start.elapsed().as_secs() >= EPO_STREAM_TIMEOUT_SECS {
                defmt::warn!(
                    "LC76G EPO stream timeout on sys={} at {}/{}",
                    target_sys.pair470_system_id(),
                    offset,
                    file_size
                );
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
                let parsed = match validate_epo_record(
                    &scratch.read_buf[rec_off..rec_off + EPO_RECORD_BYTES],
                ) {
                    Ok(p) => p,
                    Err(err) => {
                        defmt::warn!("LC76G EPO record invalid: {:?}", defmt::Debug2Format(&err));
                        drop(scratch);
                        finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
                        return;
                    }
                };

                // Map record to its constellation, preserving Galileo (0xFE) & BDS (0xFF) 72 B SV
                // bitmask headers per Quectel AGNSS Note §2.2.2.
                let record_sys = match parsed.constellation {
                    Some(s) => Some((s, false)),
                    None if parsed.svid == 254 && parsed.gps_hour < 100_000 => {
                        Some((EpoConstellation::Galileo, true))
                    }
                    None if parsed.svid == 255 => Some((EpoConstellation::Bds, true)),
                    None => None,
                };

                let Some((rec_sys, is_header)) = record_sys else {
                    continue;
                };
                if rec_sys != target_sys {
                    continue;
                }

                // Cap each constellation at the planned LC76G shared 232 KiB (58-sector) budget.
                if !is_header {
                    let idx = target_sys.index();
                    let is_new_hour = sys_last_hour != Some(parsed.gps_hour);
                    if is_new_hour && sent_sets[idx] >= set_caps[idx] {
                        continue;
                    }
                }

                if !sys_started {
                    let Some(len) = encode_start_frame(target_sys, &mut scratch.frame_buf) else {
                        drop(scratch);
                        finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
                        return;
                    };
                    ack_parser.reset();
                    let ack = send_binary_frame_with_retry(
                        uart,
                        &mut ack_parser,
                        &scratch.frame_buf[..len],
                        MSG_ID_EPO_START,
                        BINARY_CTRL_ACK_TIMEOUT_MS,
                    )
                    .await;
                    defmt::info!(
                        "LC76G EPO start sys={} ack={:?}",
                        target_sys.pair470_system_id(),
                        ack
                    );
                    if ack != Some(0) {
                        drop(scratch);
                        finish_injection_error(AGNSS_ERR_UART_TIMEOUT).await;
                        return;
                    }
                    sys_started = true;
                    total_frames = total_frames.saturating_add(1);

                    // Per Quectel LC76G AGNSS Note §2.2.2, Galileo (0xFE) and BDS (0xFF) Flash EPO
                    // streams MUST begin with their 72-byte SV available bitmask header.
                    let synth_mask = match target_sys {
                        EpoConstellation::Galileo if !has_gal_header && gal_sv_mask != 0 => {
                            Some(gal_sv_mask)
                        }
                        EpoConstellation::Bds if !has_bds_header && bds_sv_mask != 0 => {
                            Some(bds_sv_mask)
                        }
                        _ => None,
                    };
                    if let Some(mask) = synth_mask {
                        if let Some(hdr_rec) = build_sv_bitmask_header(target_sys, mask) {
                            let Some(hdr_len) = encode_data_frame(&hdr_rec, &mut scratch.frame_buf)
                            else {
                                drop(scratch);
                                finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
                                return;
                            };
                            let hdr_ack = send_binary_frame_with_retry(
                                uart,
                                &mut ack_parser,
                                &scratch.frame_buf[..hdr_len],
                                MSG_ID_EPO_DATA,
                                BINARY_DATA_ACK_TIMEOUT_MS,
                            )
                            .await;
                            defmt::info!(
                                "LC76G EPO synth header sys={} svs={} mask=0x{:x} ack={:?}",
                                target_sys.pair470_system_id(),
                                mask.count_ones(),
                                mask,
                                hdr_ack
                            );
                            if hdr_ack != Some(0) {
                                drop(scratch);
                                finish_injection_error(AGNSS_ERR_UART_TIMEOUT).await;
                                return;
                            }
                            total_frames = total_frames.saturating_add(1);
                        }
                    }
                }

                let data_len = {
                    let s = &mut *scratch;
                    encode_data_frame(
                        &s.read_buf[rec_off..rec_off + EPO_RECORD_BYTES],
                        &mut s.frame_buf,
                    )
                };
                let Some(len) = data_len else {
                    drop(scratch);
                    finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
                    return;
                };
                let ack = send_binary_frame_with_retry(
                    uart,
                    &mut ack_parser,
                    &scratch.frame_buf[..len],
                    MSG_ID_EPO_DATA,
                    BINARY_DATA_ACK_TIMEOUT_MS,
                )
                .await;
                if is_header {
                    defmt::info!(
                        "LC76G EPO header sys={} svid={} ack={:?}",
                        target_sys.pair470_system_id(),
                        parsed.svid,
                        ack
                    );
                }
                match ack {
                    Some(0) => {}
                    Some(code) => {
                        sys_nacks = sys_nacks.saturating_add(1);
                        if sys_nacks <= 3 {
                            defmt::warn!(
                                "LC76G EPO data NACK sys={} svid={} code={}",
                                target_sys.pair470_system_id(),
                                parsed.svid,
                                code
                            );
                        }
                    }
                    None => {
                        defmt::warn!(
                            "LC76G EPO data ACK timeout sys={} svid={} sent={} total_sent={}",
                            target_sys.pair470_system_id(),
                            parsed.svid,
                            sys_recs,
                            total_sent
                        );
                        // Best-effort 1202 close + $PAIR470 dump so LC76G leaves binary mode cleanly.
                        if let Some(end_len) = encode_end_frame(target_sys, &mut scratch.frame_buf)
                        {
                            let _ = send_binary_frame_and_wait_ack(
                                uart,
                                &mut ack_parser,
                                &scratch.frame_buf[..end_len],
                                MSG_ID_EPO_END,
                                300,
                            )
                            .await;
                        }
                        drop(scratch);
                        line_buf.reset();
                        let _ = query_all_pair470(uart, line_buf, "abort").await;
                        finish_injection_error(AGNSS_ERR_UART_TIMEOUT).await;
                        return;
                    }
                }

                sys_recs = sys_recs.saturating_add(1);
                total_sent = total_sent.saturating_add(1);
                total_frames = total_frames.saturating_add(1);
                if !is_header && sys_last_hour != Some(parsed.gps_hour) {
                    sys_last_hour = Some(parsed.gps_hour);
                    let idx = target_sys.index();
                    sent_sets[idx] = sent_sets[idx].saturating_add(1);
                }
            }

            if sys_started {
                let mut st = LC76G_AGNSS.lock().await;
                st.sent_records = total_sent.min(u16::MAX as u32) as u16;
            }
            offset += n as u32;
        }

        if sys_started {
            let Some(len) = encode_end_frame(target_sys, &mut scratch.frame_buf) else {
                drop(scratch);
                finish_injection_error(AGNSS_ERR_INVALID_FORMAT).await;
                return;
            };
            let ack = send_binary_frame_with_retry(
                uart,
                &mut ack_parser,
                &scratch.frame_buf[..len],
                MSG_ID_EPO_END,
                BINARY_CTRL_ACK_TIMEOUT_MS,
            )
            .await;
            total_frames = total_frames.saturating_add(1);
            defmt::info!(
                "LC76G EPO end sys={} recs={} sets={} nacks={} ack={:?} in {}ms",
                target_sys.pair470_system_id(),
                sys_recs,
                sent_sets[target_sys.index()],
                sys_nacks,
                ack,
                sys_start.elapsed().as_millis()
            );
            if ack != Some(0) {
                drop(scratch);
                finish_injection_error(AGNSS_ERR_UART_TIMEOUT).await;
                return;
            }
        }
    }
    drop(scratch);

    Timer::after_millis(100).await;
    line_buf.reset();
    defmt::info!(
        "LC76G EPO streamed: records={} dropped={} frames={} sets={:?} in {}ms",
        total_sent,
        total_dropped,
        total_frames,
        sent_sets,
        stream_start.elapsed().as_millis()
    );

    // 4. Closed-loop $PAIR470 readback immediately after 1202 (per Quectel AGNSS Note §3.1.3 & §6.1)
    let (mut readback_sets, mut readback_statuses) =
        query_all_pair470(uart, line_buf, "post-EPO").await;
    let mut verified = verify_pair470_against_sent(&sent_sets, &readback_sets);

    // 5. Restart GNSS subsystem ($PAIR003 -> $PAIR002) per Quectel AGNSS Note §3.1.3
    let mut restart_cmd = [0u8; 32];
    if let Some(len) = format_pair003_power_off(&mut restart_cmd) {
        let _ = send_pair_and_wait_ack(uart, line_buf, &restart_cmd[..len], 3, 500).await;
        Timer::after_millis(100).await;
    }
    if let Some(len) = format_pair002_power_on(&mut restart_cmd) {
        let _ = send_pair_and_wait_ack(uart, line_buf, &restart_cmd[..len], 2, 500).await;
        Timer::after_millis(300).await;
    }

    // 6. Re-send reference time & position ($PAIR590 / $PAIR600)
    send_ref_aiding(uart, line_buf).await;

    // Fallback: if immediate pre-restart $PAIR470 didn't pass, re-check once after restart.
    if !verified {
        (readback_sets, readback_statuses) =
            query_all_pair470(uart, line_buf, "post-restart").await;
        verified = verify_pair470_against_sent(&sent_sets, &readback_sets);
    }

    let (start_utc, expires_utc) = aggregate_pair470_validity(&readback_statuses);
    storage::epo_remove_staged().await;

    let mut st = LC76G_AGNSS.lock().await;
    st.injecting = false;
    st.probed_since_boot = true;
    st.verified_sets = readback_sets;
    st.start_utc = start_utc;
    st.expires_utc = expires_utc;
    st.sent_records = total_sent.min(u16::MAX as u32) as u16;
    if verified {
        st.state = AGNSS_STATE_VERIFIED_OK;
        st.last_error = AGNSS_ERR_NONE;
        defmt::info!(
            "LC76G Flash EPO verified OK: {:?} validity={}..{}",
            readback_sets,
            start_utc,
            expires_utc
        );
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

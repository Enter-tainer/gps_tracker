//! Traceveil BLE Protocol v2 command & bulk-upload handler.
//!
//! Operates on framed Mux v2 packets (`ble_mux`) over the single NUS GATT channel:
//! - `CH_RPC`: request/response with `seq` correlation and automatic fragmentation
//! - `CH_BULK_UP`: sliding-credit AGNSS / EPO upload (`UP_START`, `UP_DATA`, `UP_CREDIT`, `UP_FINISH`, `UP_ABORT`)
//!
//! `CH_BULK_DOWN` (file downloads) and `CH_TELEM` (SysInfo & NMEA push) are driven
//! concurrently by dedicated tasks in `ble.rs` so bulk transfers never block RPC.

#![allow(dead_code)]

use core::ops::AsyncFnMut;

use crate::battery;
use crate::ble_mux::{
    self, CAP_DISPLAY_BRIGHTNESS, CAP_GPSL0_DL, CAP_NMEA_TAP, CAP_TRACK_PROFILE, CH_BULK_UP,
    CH_RPC, ERR_BUSY, ERR_INTERNAL, ERR_INVALID_ARG, ERR_LOW_BATTERY, ERR_NOT_FOUND,
    ERR_OFFSET_MISMATCH, ERR_STORAGE, ERR_UNSUPPORTED, FLAG_MORE, FLAG_RESP, FrameHeader,
    MAX_GATT_PAYLOAD, MUX_HDR_LEN, OP_DELETE_FILE, OP_GET_AGNSS_INFO, OP_GET_BRIGHTNESS,
    OP_GET_FINDMY_STATUS, OP_GET_PROFILE, OP_GET_SYS_INFO, OP_GPS_KEEP_ALIVE, OP_GPS_WAKEUP,
    OP_HELLO, OP_LIST_DIR, OP_READ_FINDMY_KEYS, OP_SET_BRIGHTNESS, OP_SET_PROFILE,
    OP_SET_TELEMETRY, OP_WRITE_FINDMY_KEYS, PROTO_VERSION, UP_ABORT, UP_CREDIT, UP_DATA, UP_FINISH,
    UP_FRAME_OVERHEAD, UP_START, encode_err_frame, encode_frame, pack_dir_entry,
    parse_telemetry_req, parse_up_data, parse_up_start,
};
#[cfg(feature = "board-v1")]
use crate::bmp280;
use crate::display;
use crate::display_brightness::BrightnessMode;
#[cfg(feature = "findmy")]
use crate::findmy;
use crate::gnss as gps;
use crate::gnss::AGNSS_INFO_SERIALIZED_LEN;
use crate::gnss::nmea_tap;
use crate::storage;
use crate::system_info::{SYSTEM_INFO, SYSTEM_INFO_SERIALIZED_LEN, serialize_system_info};

#[cfg(feature = "gps-l76k")]
const CASIC_INIT_CREDIT_BYTES: u32 = 4096;
#[cfg(feature = "gps-l76k")]
const CASIC_REFILL_THRESHOLD_BYTES: u32 = 2048;

#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const LC76G_INIT_CREDIT_BYTES: u32 = 8192;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const LC76G_REFILL_THRESHOLD_BYTES: u32 = 4096;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const LC76G_MAX_CHUNK_BYTES: usize = 232;

/// Side-effect returned to `ble.rs` after handling an RPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpcEffect {
    None,
    /// Update periodic SysInfo push interval (deciseconds; `0` = off).
    SetSysInfoIntervalDs(u8),
}

/// Device capability bitmask advertised in `OP_HELLO`.
pub const fn device_capabilities() -> u32 {
    let mut caps = CAP_NMEA_TAP | CAP_GPSL0_DL | CAP_TRACK_PROFILE | CAP_DISPLAY_BRIGHTNESS;
    #[cfg(feature = "board-v2")]
    {
        caps |= ble_mux::CAP_BOARD_V2;
    }
    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    {
        caps |= ble_mux::CAP_LC76G_EPO | ble_mux::CAP_EPOC_V1;
    }
    #[cfg(feature = "findmy")]
    {
        caps |= ble_mux::CAP_FINDMY;
    }
    caps
}

/// Snapshot current `SystemInfo` (V2, 63 bytes) from RAM without waking peripherals.
pub async fn snapshot_sys_info(out: &mut [u8; SYSTEM_INFO_SERIALIZED_LEN]) -> usize {
    let mut info = { *SYSTEM_INFO.lock().await };
    info.keep_alive_remaining_s = gps::get_keep_alive_remaining_s().await;
    info.battery_percent = battery::estimate_battery_level(info.battery_voltage * 1000.0) as u8;
    #[cfg(feature = "board-v1")]
    {
        let bmp = bmp280::BMP280_DATA.lock().await;
        if bmp.ok {
            info.temperature_c = bmp.temperature_c;
            info.pressure_pa = bmp.pressure_pa;
        } else {
            info.temperature_c = f32::NAN;
            info.pressure_pa = f32::NAN;
        }
    }
    #[cfg(not(feature = "board-v1"))]
    {
        info.pressure_pa = f32::NAN;
    }
    serialize_system_info(&info, out)
}

#[cfg(any(
    feature = "gps-l76k",
    all(feature = "board-v2", feature = "gps-lc76g-pa")
))]
fn map_agnss_err(err_code: u8) -> u8 {
    match err_code {
        1 => ERR_STORAGE,
        2 => ERR_INVALID_ARG,
        3 => ERR_LOW_BATTERY,
        6 => ERR_BUSY,
        _ => ERR_INTERNAL,
    }
}

pub struct ProtocolState {
    up_active: bool,
    up_xfer_id: u8,
    up_expected_offset: u32,
    up_total_bytes: u32,
    up_unacked_bytes: u32,
    up_err: Option<u8>,
}

impl ProtocolState {
    pub const fn new() -> Self {
        Self {
            up_active: false,
            up_xfer_id: 0,
            up_expected_offset: 0,
            up_total_bytes: 0,
            up_unacked_bytes: 0,
            up_err: None,
        }
    }

    pub fn is_upload_active(&self) -> bool {
        self.up_active
    }

    pub fn reset(&mut self) {
        self.up_active = false;
        self.up_xfer_id = 0;
        self.up_expected_offset = 0;
        self.up_total_bytes = 0;
        self.up_unacked_bytes = 0;
        self.up_err = None;
        #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
        {
            gps::agnss_lc76g::request_abort_upload();
        }
    }

    /// Handle one complete (reassembled) `CH_RPC` request and emit 1+ response frames.
    pub async fn handle_rpc<E>(
        &mut self,
        hdr: FrameHeader,
        payload: &[u8],
        att_mtu: u16,
        max_payload: usize,
        mut emit: E,
    ) -> RpcEffect
    where
        E: AsyncFnMut(&[u8]),
    {
        let mut effect = RpcEffect::None;
        match hdr.op {
            OP_HELLO => {
                let mut buf = [0u8; 9];
                buf[0] = PROTO_VERSION;
                buf[1..3].copy_from_slice(&att_mtu.to_le_bytes());
                buf[3..5].copy_from_slice(&(max_payload as u16).to_le_bytes());
                buf[5..9].copy_from_slice(&device_capabilities().to_le_bytes());
                emit_rpc_payload(hdr.op, hdr.seq, &buf, max_payload, &mut emit).await;
            }
            OP_SET_TELEMETRY => {
                let Some(req) = parse_telemetry_req(payload) else {
                    emit_err(
                        CH_RPC,
                        FLAG_RESP,
                        hdr.op,
                        hdr.seq,
                        ERR_INVALID_ARG,
                        &mut emit,
                    )
                    .await;
                    return RpcEffect::None;
                };
                let eff_mask = nmea_tap::sanitize_mask(req.nmea_mask);
                let ok = gps::set_nmea_tap(eff_mask, req.nmea_wake_s).await;
                if !ok {
                    emit_err(CH_RPC, FLAG_RESP, hdr.op, hdr.seq, ERR_BUSY, &mut emit).await;
                    return RpcEffect::None;
                }
                let wake_active = u8::from(eff_mask != 0 && req.nmea_wake_s > 0);
                let rsp = [req.sysinfo_interval_ds, eff_mask, wake_active];
                emit_rpc_payload(hdr.op, hdr.seq, &rsp, max_payload, &mut emit).await;
                effect = RpcEffect::SetSysInfoIntervalDs(req.sysinfo_interval_ds);
            }
            OP_GET_SYS_INFO => {
                let mut buf = [0u8; SYSTEM_INFO_SERIALIZED_LEN];
                let len = snapshot_sys_info(&mut buf).await;
                emit_rpc_payload(hdr.op, hdr.seq, &buf[..len], max_payload, &mut emit).await;
            }
            OP_LIST_DIR => {
                let path = parse_path_bytes(payload);
                self.handle_list_dir(hdr.seq, path, max_payload, &mut emit)
                    .await;
            }
            OP_DELETE_FILE => {
                let path = parse_path_bytes(payload);
                if path.is_empty() || path == b"/" {
                    emit_err(
                        CH_RPC,
                        FLAG_RESP,
                        hdr.op,
                        hdr.seq,
                        ERR_INVALID_ARG,
                        &mut emit,
                    )
                    .await;
                } else if storage::delete_file(path).await {
                    emit_rpc_payload(hdr.op, hdr.seq, &[], max_payload, &mut emit).await;
                } else {
                    emit_err(CH_RPC, FLAG_RESP, hdr.op, hdr.seq, ERR_STORAGE, &mut emit).await;
                }
            }
            OP_GPS_WAKEUP => {
                gps::trigger_gps_wakeup().await;
                emit_rpc_payload(hdr.op, hdr.seq, &[], max_payload, &mut emit).await;
            }
            OP_GPS_KEEP_ALIVE => {
                if payload.len() < 2 {
                    emit_err(
                        CH_RPC,
                        FLAG_RESP,
                        hdr.op,
                        hdr.seq,
                        ERR_INVALID_ARG,
                        &mut emit,
                    )
                    .await;
                } else {
                    let minutes = u16::from_le_bytes([payload[0], payload[1]]);
                    gps::set_gps_keep_alive(minutes).await;
                    emit_rpc_payload(hdr.op, hdr.seq, &[], max_payload, &mut emit).await;
                }
            }
            OP_GET_AGNSS_INFO => {
                let snap = gps::get_agnss_info_snapshot().await;
                let mut buf = [0u8; AGNSS_INFO_SERIALIZED_LEN];
                let len = snap.serialize(&mut buf);
                emit_rpc_payload(hdr.op, hdr.seq, &buf[..len], max_payload, &mut emit).await;
            }
            OP_GET_PROFILE => {
                let id = gps::get_track_profile().as_u8();
                emit_rpc_payload(hdr.op, hdr.seq, &[id], max_payload, &mut emit).await;
            }
            OP_SET_PROFILE => {
                let Some(profile) = payload
                    .first()
                    .copied()
                    .and_then(gps::TrackProfile::from_u8)
                else {
                    emit_err(
                        CH_RPC,
                        FLAG_RESP,
                        hdr.op,
                        hdr.seq,
                        ERR_INVALID_ARG,
                        &mut emit,
                    )
                    .await;
                    return RpcEffect::None;
                };
                let id = profile.as_u8();
                if !storage::write_track_profile(id).await {
                    emit_err(CH_RPC, FLAG_RESP, hdr.op, hdr.seq, ERR_STORAGE, &mut emit).await;
                    return RpcEffect::None;
                }
                gps::set_track_profile(profile).await;
                emit_rpc_payload(hdr.op, hdr.seq, &[id], max_payload, &mut emit).await;
            }
            OP_GET_BRIGHTNESS => {
                let id = display::get_brightness_mode().as_u8();
                emit_rpc_payload(hdr.op, hdr.seq, &[id], max_payload, &mut emit).await;
            }
            OP_SET_BRIGHTNESS => {
                let Some(mode) = payload.first().copied().and_then(BrightnessMode::from_u8) else {
                    emit_err(
                        CH_RPC,
                        FLAG_RESP,
                        hdr.op,
                        hdr.seq,
                        ERR_INVALID_ARG,
                        &mut emit,
                    )
                    .await;
                    return RpcEffect::None;
                };
                let id = mode.as_u8();
                if !storage::write_display_brightness(id).await {
                    emit_err(CH_RPC, FLAG_RESP, hdr.op, hdr.seq, ERR_STORAGE, &mut emit).await;
                    return RpcEffect::None;
                }
                display::set_brightness_mode(mode);
                emit_rpc_payload(hdr.op, hdr.seq, &[id], max_payload, &mut emit).await;
            }
            #[cfg(feature = "findmy")]
            OP_WRITE_FINDMY_KEYS => {
                if payload.len() != storage::FINDMY_KEY_SIZE {
                    emit_err(
                        CH_RPC,
                        FLAG_RESP,
                        hdr.op,
                        hdr.seq,
                        ERR_INVALID_ARG,
                        &mut emit,
                    )
                    .await;
                } else {
                    let mut keys = [0u8; storage::FINDMY_KEY_SIZE];
                    keys.copy_from_slice(payload);
                    if !storage::write_findmy_keys(&keys).await {
                        emit_err(CH_RPC, FLAG_RESP, hdr.op, hdr.seq, ERR_STORAGE, &mut emit).await;
                    } else {
                        let mut pk = [0u8; 28];
                        let mut sk = [0u8; 32];
                        pk.copy_from_slice(&keys[..28]);
                        sk.copy_from_slice(&keys[28..60]);
                        let epoch = u64::from_le_bytes([
                            keys[60], keys[61], keys[62], keys[63], keys[64], keys[65], keys[66],
                            keys[67],
                        ]);
                        findmy::invalidate_sk_cache().await;
                        findmy::init(&pk, &sk, epoch);
                        findmy::set_enabled(true);
                        emit_rpc_payload(hdr.op, hdr.seq, &[], max_payload, &mut emit).await;
                    }
                }
            }
            #[cfg(feature = "findmy")]
            OP_READ_FINDMY_KEYS => {
                if let Some(keys) = storage::read_findmy_keys().await {
                    emit_rpc_payload(hdr.op, hdr.seq, &keys, max_payload, &mut emit).await;
                } else {
                    emit_err(CH_RPC, FLAG_RESP, hdr.op, hdr.seq, ERR_NOT_FOUND, &mut emit).await;
                }
            }
            #[cfg(feature = "findmy")]
            OP_GET_FINDMY_STATUS => {
                let enabled = u8::from(findmy::is_enabled());
                emit_rpc_payload(hdr.op, hdr.seq, &[enabled], max_payload, &mut emit).await;
            }
            #[cfg(not(feature = "findmy"))]
            OP_WRITE_FINDMY_KEYS | OP_READ_FINDMY_KEYS | OP_GET_FINDMY_STATUS => {
                emit_err(
                    CH_RPC,
                    FLAG_RESP,
                    hdr.op,
                    hdr.seq,
                    ERR_UNSUPPORTED,
                    &mut emit,
                )
                .await;
            }
            _ => {
                emit_err(
                    CH_RPC,
                    FLAG_RESP,
                    hdr.op,
                    hdr.seq,
                    ERR_UNSUPPORTED,
                    &mut emit,
                )
                .await;
            }
        }
        effect
    }

    async fn handle_list_dir<E>(&mut self, seq: u8, path: &[u8], max_payload: usize, emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
        let payload_cap = max_payload
            .saturating_sub(MUX_HDR_LEN)
            .min(ble_mux::MAX_MUX_PAYLOAD);
        let mut frame_buf = [0u8; MAX_GATT_PAYLOAD];
        let mut payload_buf = [0u8; ble_mux::MAX_MUX_PAYLOAD];
        let mut cursor = 0usize;

        loop {
            match storage::list_dir_next(path).await {
                storage::ListDirOutcome::Entry {
                    is_dir,
                    name,
                    name_len,
                    size,
                } => {
                    let safe_len = name_len.min(name.len());
                    let entry_slice = &name[..safe_len];
                    // If this entry doesn't fit in the current packet, flush the packet with FLAG_MORE first.
                    let entry_needed = 2 + safe_len.min(255) + if is_dir { 0 } else { 4 };
                    if cursor > 0 && cursor + entry_needed > payload_cap {
                        if let Some(n) = encode_frame(
                            FrameHeader::new(CH_RPC, FLAG_RESP | FLAG_MORE, OP_LIST_DIR, seq),
                            &payload_buf[..cursor],
                            &mut frame_buf,
                        ) {
                            emit(&frame_buf[..n]).await;
                        }
                        cursor = 0;
                    }
                    if let Some(written) = pack_dir_entry(
                        is_dir,
                        entry_slice,
                        size,
                        &mut payload_buf[cursor..payload_cap],
                    ) {
                        cursor += written;
                    }
                }
                storage::ListDirOutcome::Done => {
                    if let Some(n) = encode_frame(
                        FrameHeader::new(CH_RPC, FLAG_RESP, OP_LIST_DIR, seq),
                        &payload_buf[..cursor],
                        &mut frame_buf,
                    ) {
                        emit(&frame_buf[..n]).await;
                    }
                    return;
                }
                storage::ListDirOutcome::Error => {
                    emit_err(CH_RPC, FLAG_RESP, OP_LIST_DIR, seq, ERR_STORAGE, emit).await;
                    return;
                }
            }
        }
    }

    /// Handle one `CH_BULK_UP` frame (`UP_START`, `UP_DATA`, `UP_FINISH`, `UP_ABORT`).
    pub async fn handle_bulk_up<E>(
        &mut self,
        hdr: FrameHeader,
        payload: &[u8],
        max_payload: usize,
        mut emit: E,
    ) where
        E: AsyncFnMut(&[u8]),
    {
        match hdr.op {
            UP_START => {
                self.handle_up_start(hdr.seq, payload, max_payload, &mut emit)
                    .await;
            }
            UP_DATA => {
                self.handle_up_data(hdr.seq, payload, &mut emit).await;
            }
            UP_FINISH => {
                self.handle_up_finish(hdr.seq, &mut emit).await;
            }
            UP_ABORT => {
                self.reset();
                #[cfg(feature = "gps-l76k")]
                gps::abort_agnss_upload().await;
                emit_ctrl(CH_BULK_UP, FLAG_RESP, UP_ABORT, hdr.seq, &[], &mut emit).await;
            }
            _ => {
                emit_err(
                    CH_BULK_UP,
                    FLAG_RESP,
                    hdr.op,
                    hdr.seq,
                    ERR_UNSUPPORTED,
                    &mut emit,
                )
                .await;
            }
        }
    }

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    async fn handle_up_start<E>(
        &mut self,
        xfer_id: u8,
        payload: &[u8],
        max_payload: usize,
        emit: &mut E,
    ) where
        E: AsyncFnMut(&[u8]),
    {
        self.reset();
        let Some(req) = parse_up_start(payload) else {
            emit_err(
                CH_BULK_UP,
                FLAG_RESP,
                UP_START,
                xfer_id,
                ERR_INVALID_ARG,
                emit,
            )
            .await;
            return;
        };
        let want_compressed = (req.flags & ble_mux::UP_FLAG_COMPRESSED) != 0;
        match gps::agnss_lc76g::begin_upload(
            req.profile,
            req.total_bytes,
            want_compressed,
            req.ref_utc,
            req.ref_pos,
        )
        .await
        {
            Ok(()) => {
                self.up_active = true;
                self.up_xfer_id = xfer_id;
                self.up_expected_offset = 0;
                self.up_total_bytes = req.total_bytes;
                self.up_unacked_bytes = 0;
                self.up_err = None;
                let max_chunk = max_payload
                    .saturating_sub(UP_FRAME_OVERHEAD)
                    .clamp(16, LC76G_MAX_CHUNK_BYTES) as u16;
                let mut rsp = [0u8; 7];
                rsp[0..4].copy_from_slice(&LC76G_INIT_CREDIT_BYTES.to_le_bytes());
                rsp[4..6].copy_from_slice(&max_chunk.to_le_bytes());
                rsp[6] = u8::from(want_compressed);
                emit_ctrl(CH_BULK_UP, FLAG_RESP, UP_START, xfer_id, &rsp, emit).await;
            }
            Err(err_code) => {
                emit_err(
                    CH_BULK_UP,
                    FLAG_RESP,
                    UP_START,
                    xfer_id,
                    map_agnss_err(err_code),
                    emit,
                )
                .await;
            }
        }
    }

    #[cfg(feature = "gps-l76k")]
    async fn handle_up_start<E>(
        &mut self,
        xfer_id: u8,
        payload: &[u8],
        max_payload: usize,
        emit: &mut E,
    ) where
        E: AsyncFnMut(&[u8]),
    {
        self.reset();
        let Some(req) = parse_up_start(payload) else {
            emit_err(
                CH_BULK_UP,
                FLAG_RESP,
                UP_START,
                xfer_id,
                ERR_INVALID_ARG,
                emit,
            )
            .await;
            return;
        };
        if let Err(err_code) = gps::begin_agnss_upload().await {
            emit_err(
                CH_BULK_UP,
                FLAG_RESP,
                UP_START,
                xfer_id,
                map_agnss_err(err_code),
                emit,
            )
            .await;
            return;
        }
        self.up_active = true;
        self.up_xfer_id = xfer_id;
        self.up_expected_offset = 0;
        self.up_total_bytes = req.total_bytes;
        self.up_unacked_bytes = 0;
        self.up_err = None;
        let max_chunk = max_payload
            .saturating_sub(UP_FRAME_OVERHEAD)
            .clamp(16, gps::MAX_AGNSS_MESSAGE_SIZE) as u16;
        let mut rsp = [0u8; 7];
        rsp[0..4].copy_from_slice(&CASIC_INIT_CREDIT_BYTES.to_le_bytes());
        rsp[4..6].copy_from_slice(&max_chunk.to_le_bytes());
        rsp[6] = 0;
        emit_ctrl(CH_BULK_UP, FLAG_RESP, UP_START, xfer_id, &rsp, emit).await;
    }

    #[cfg(all(
        not(feature = "gps-l76k"),
        not(all(feature = "board-v2", feature = "gps-lc76g-pa"))
    ))]
    async fn handle_up_start<E>(
        &mut self,
        xfer_id: u8,
        _payload: &[u8],
        _max_payload: usize,
        emit: &mut E,
    ) where
        E: AsyncFnMut(&[u8]),
    {
        emit_err(
            CH_BULK_UP,
            FLAG_RESP,
            UP_START,
            xfer_id,
            ERR_UNSUPPORTED,
            emit,
        )
        .await;
    }

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    async fn handle_up_data<E>(&mut self, xfer_id: u8, payload: &[u8], emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
        if !self.up_active || self.up_xfer_id != xfer_id {
            return;
        }
        if self.up_err.is_some() {
            return;
        }
        let Some((offset, chunk)) = parse_up_data(payload) else {
            self.latch_up_err(xfer_id, ERR_INVALID_ARG, emit).await;
            return;
        };
        if chunk.is_empty() {
            self.latch_up_err(xfer_id, ERR_INVALID_ARG, emit).await;
            return;
        }
        if offset != self.up_expected_offset {
            self.latch_up_err(xfer_id, ERR_OFFSET_MISMATCH, emit).await;
            return;
        }
        match gps::agnss_lc76g::write_upload_chunk(chunk).await {
            Ok(_received) => {
                let n = chunk.len() as u32;
                self.up_expected_offset = self.up_expected_offset.saturating_add(n);
                self.up_unacked_bytes = self.up_unacked_bytes.saturating_add(n);
                if self.up_unacked_bytes >= LC76G_REFILL_THRESHOLD_BYTES {
                    let grant = self.up_unacked_bytes;
                    self.up_unacked_bytes = 0;
                    emit_up_credit(xfer_id, self.up_expected_offset, grant, emit).await;
                }
            }
            Err(err_code) => {
                self.latch_up_err(xfer_id, map_agnss_err(err_code), emit)
                    .await;
            }
        }
    }

    #[cfg(feature = "gps-l76k")]
    async fn handle_up_data<E>(&mut self, xfer_id: u8, payload: &[u8], emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
        if !self.up_active || self.up_xfer_id != xfer_id {
            return;
        }
        if self.up_err.is_some() {
            return;
        }
        let Some((offset, chunk)) = parse_up_data(payload) else {
            self.latch_up_err(xfer_id, ERR_INVALID_ARG, emit).await;
            return;
        };
        if chunk.is_empty() || chunk.len() > gps::MAX_AGNSS_MESSAGE_SIZE {
            self.latch_up_err(xfer_id, ERR_INVALID_ARG, emit).await;
            return;
        }
        if offset != self.up_expected_offset {
            self.latch_up_err(xfer_id, ERR_OFFSET_MISMATCH, emit).await;
            return;
        }
        if gps::push_agnss_upload_message(chunk).await.is_err() {
            self.latch_up_err(xfer_id, ERR_INVALID_ARG, emit).await;
            return;
        }
        let n = chunk.len() as u32;
        self.up_expected_offset = self.up_expected_offset.saturating_add(n);
        self.up_unacked_bytes = self.up_unacked_bytes.saturating_add(n);
        if self.up_unacked_bytes >= CASIC_REFILL_THRESHOLD_BYTES
            || (self.up_total_bytes > 0 && self.up_expected_offset >= self.up_total_bytes)
        {
            let grant = self.up_unacked_bytes;
            self.up_unacked_bytes = 0;
            emit_up_credit(xfer_id, self.up_expected_offset, grant, emit).await;
        }
    }

    #[cfg(all(
        not(feature = "gps-l76k"),
        not(all(feature = "board-v2", feature = "gps-lc76g-pa"))
    ))]
    async fn handle_up_data<E>(&mut self, _xfer_id: u8, _payload: &[u8], _emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
    }

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    async fn handle_up_finish<E>(&mut self, xfer_id: u8, emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
        if !self.up_active || self.up_xfer_id != xfer_id {
            emit_err(CH_BULK_UP, FLAG_RESP, UP_FINISH, xfer_id, ERR_BUSY, emit).await;
            return;
        }
        if let Some(err) = self.up_err.take() {
            self.up_active = false;
            emit_err(CH_BULK_UP, FLAG_RESP, UP_FINISH, xfer_id, err, emit).await;
            return;
        }
        self.up_active = false;
        match gps::agnss_lc76g::finish_upload().await {
            Ok(()) => {
                emit_ctrl(CH_BULK_UP, FLAG_RESP, UP_FINISH, xfer_id, &[], emit).await;
            }
            Err(err_code) => {
                emit_err(
                    CH_BULK_UP,
                    FLAG_RESP,
                    UP_FINISH,
                    xfer_id,
                    map_agnss_err(err_code),
                    emit,
                )
                .await;
            }
        }
    }

    #[cfg(feature = "gps-l76k")]
    async fn handle_up_finish<E>(&mut self, xfer_id: u8, emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
        if !self.up_active || self.up_xfer_id != xfer_id {
            emit_err(CH_BULK_UP, FLAG_RESP, UP_FINISH, xfer_id, ERR_BUSY, emit).await;
            return;
        }
        if let Some(err) = self.up_err.take() {
            self.up_active = false;
            gps::abort_agnss_upload().await;
            emit_err(CH_BULK_UP, FLAG_RESP, UP_FINISH, xfer_id, err, emit).await;
            return;
        }
        self.up_active = false;
        gps::finish_agnss_upload().await;
        emit_ctrl(CH_BULK_UP, FLAG_RESP, UP_FINISH, xfer_id, &[], emit).await;
    }

    #[cfg(all(
        not(feature = "gps-l76k"),
        not(all(feature = "board-v2", feature = "gps-lc76g-pa"))
    ))]
    async fn handle_up_finish<E>(&mut self, xfer_id: u8, emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
        self.up_active = false;
        emit_err(
            CH_BULK_UP,
            FLAG_RESP,
            UP_FINISH,
            xfer_id,
            ERR_UNSUPPORTED,
            emit,
        )
        .await;
    }

    async fn latch_up_err<E>(&mut self, xfer_id: u8, err: u8, emit: &mut E)
    where
        E: AsyncFnMut(&[u8]),
    {
        self.up_err = Some(err);
        emit_err(CH_BULK_UP, 0, UP_CREDIT, xfer_id, err, emit).await;
    }
}

fn parse_path_bytes(payload: &[u8]) -> &[u8] {
    if payload.is_empty() { b"/" } else { payload }
}

async fn emit_rpc_payload<E>(op: u8, seq: u8, data: &[u8], max_payload: usize, emit: &mut E)
where
    E: AsyncFnMut(&[u8]),
{
    let chunk_cap = max_payload
        .saturating_sub(MUX_HDR_LEN)
        .clamp(1, ble_mux::MAX_MUX_PAYLOAD);
    let mut frame = [0u8; MAX_GATT_PAYLOAD];
    if data.is_empty() {
        if let Some(n) = encode_frame(
            FrameHeader::new(CH_RPC, FLAG_RESP, op, seq),
            &[],
            &mut frame,
        ) {
            emit(&frame[..n]).await;
        }
        return;
    }
    let mut offset = 0usize;
    while offset < data.len() {
        let end = (offset + chunk_cap).min(data.len());
        let flags = if end < data.len() {
            FLAG_RESP | FLAG_MORE
        } else {
            FLAG_RESP
        };
        if let Some(n) = encode_frame(
            FrameHeader::new(CH_RPC, flags, op, seq),
            &data[offset..end],
            &mut frame,
        ) {
            emit(&frame[..n]).await;
        }
        offset = end;
    }
}

async fn emit_ctrl<E>(ch: u8, flags: u8, op: u8, seq: u8, payload: &[u8], emit: &mut E)
where
    E: AsyncFnMut(&[u8]),
{
    let mut frame = [0u8; MAX_GATT_PAYLOAD];
    if let Some(n) = encode_frame(FrameHeader::new(ch, flags, op, seq), payload, &mut frame) {
        emit(&frame[..n]).await;
    }
}

async fn emit_err<E>(ch: u8, extra_flags: u8, op: u8, seq: u8, err: u8, emit: &mut E)
where
    E: AsyncFnMut(&[u8]),
{
    let mut frame = [0u8; MAX_GATT_PAYLOAD];
    if let Some(n) = encode_err_frame(ch, extra_flags, op, seq, err, &mut frame) {
        emit(&frame[..n]).await;
    }
}

async fn emit_up_credit<E>(xfer_id: u8, acked_offset: u32, add_credit: u32, emit: &mut E)
where
    E: AsyncFnMut(&[u8]),
{
    let mut payload = [0u8; 8];
    payload[0..4].copy_from_slice(&acked_offset.to_le_bytes());
    payload[4..8].copy_from_slice(&add_credit.to_le_bytes());
    emit_ctrl(CH_BULK_UP, 0, UP_CREDIT, xfer_id, &payload, emit).await;
}

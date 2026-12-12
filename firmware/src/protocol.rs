use crate::battery;
use crate::ble_read_window::{
    encode_read_window_frame, parse_read_window_request, ReadWindowRequest,
    READ_WINDOW_FLAG_DONE, READ_WINDOW_FLAG_ERROR,
};
#[cfg(feature = "board-v1")]
use crate::bmp280;
#[cfg(feature = "findmy")]
use crate::findmy;
use crate::gnss as gps;
use crate::gnss::nmea_tap;
#[cfg(feature = "gps-l76k")]
use crate::gnss::AgnssMessage;
use crate::gnss::AGNSS_INFO_SERIALIZED_LEN;
use crate::storage;
use crate::system_info::{SYSTEM_INFO, SYSTEM_INFO_SERIALIZED_LEN, serialize_system_info};

const CMD_LIST_DIR: u8 = 0x01;
const CMD_OPEN_FILE: u8 = 0x02;
const CMD_READ_CHUNK: u8 = 0x03;
const CMD_CLOSE_FILE: u8 = 0x04;
const CMD_DELETE_FILE: u8 = 0x05;
const CMD_GET_SYS_INFO: u8 = 0x06;
const CMD_START_AGNSS_WRITE: u8 = 0x07;
const CMD_WRITE_AGNSS_CHUNK: u8 = 0x08;
const CMD_END_AGNSS_WRITE: u8 = 0x09;
const CMD_GPS_WAKEUP: u8 = 0x0A;
const CMD_GPS_KEEP_ALIVE: u8 = 0x0B;
#[cfg(feature = "findmy")]
const CMD_WRITE_FINDMY_KEYS: u8 = 0x0C;
#[cfg(feature = "findmy")]
const CMD_READ_FINDMY_KEYS: u8 = 0x0D;
#[cfg(feature = "findmy")]
const CMD_GET_FINDMY_STATUS: u8 = 0x0E;
const CMD_OPEN_FILE_COMPRESSED: u8 = 0x0F;
const CMD_GET_AGNSS_INFO: u8 = 0x10;
const CMD_READ_WINDOW: u8 = 0x11;
const CMD_NMEA_STREAM: u8 = 0x12;

const MAX_CMD_PAYLOAD: usize = 570;
const MAX_RESPONSE_PAYLOAD: usize = 256;
const MAX_RESPONSE_LEN: usize = 2 + MAX_RESPONSE_PAYLOAD;
/// Fit `2B header + 2B actual_len + data` within a single 244 B GATT notification (`ATT_MTU = 247`).
const READ_CHUNK_MAX_DATA: usize = 240;
const LIST_DIR_RESPONSE_MAX: usize = 128;
#[cfg(feature = "gps-l76k")]
const MAX_AGNSS_MESSAGES: usize = 70;
#[cfg(feature = "gps-l76k")]
const CASIC_PIPELINE_MAX_WINDOW_CHUNKS: u8 = 32;
#[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
const AGNSS_FLAG_PIPELINED: u8 = 0x04;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const AGNSS_FLAG_COMPRESSED: u8 = 0x08;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const AGNSS_CAP_EPOC_V1: u8 = 0x01;
#[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
const AGNSS_CHUNK_FLAG_NO_ACK: u16 = 0x8000;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const AGNSS_PIPELINE_MAX_WINDOW_CHUNKS: u8 = 36;
#[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
const AGNSS_PIPELINE_MAX_CHUNK_BYTES: u16 = 232;

#[allow(dead_code)]
pub enum ProtocolAction {
    None,
    Respond(usize),
    StreamReadWindow(ReadWindowRequest),
}

#[derive(Clone, Copy)]
enum CommandState {
    WaitCmdId,
    WaitPayloadLenLsb,
    WaitPayloadLenMsb,
    WaitPayload,
    DrainOversize { remaining: u16 },
    ProcessCommand,
}

pub struct FileTransferProtocol {
    cmd_state: CommandState,
    cmd_id: u8,
    payload_len: u16,
    bytes_read: u16,
    buffer: [u8; MAX_CMD_PAYLOAD],
    response: [u8; MAX_RESPONSE_LEN],
    #[cfg(feature = "gps-l76k")]
    agnss_messages: [AgnssMessage; MAX_AGNSS_MESSAGES],
    #[cfg(feature = "gps-l76k")]
    agnss_received_bytes: u32,
    agnss_len: usize,
    agnss_write_in_progress: bool,
    #[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
    agnss_pipelined: bool,
    #[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
    agnss_pipelined_err: Option<u8>,
}

impl FileTransferProtocol {
    pub const fn new() -> Self {
        Self {
            cmd_state: CommandState::WaitCmdId,
            cmd_id: 0,
            payload_len: 0,
            bytes_read: 0,
            buffer: [0; MAX_CMD_PAYLOAD],
            response: [0; MAX_RESPONSE_LEN],
            #[cfg(feature = "gps-l76k")]
            agnss_messages: [AgnssMessage::empty(); MAX_AGNSS_MESSAGES],
            #[cfg(feature = "gps-l76k")]
            agnss_received_bytes: 0,
            agnss_len: 0,
            agnss_write_in_progress: false,
            #[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
            agnss_pipelined: false,
            #[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
            agnss_pipelined_err: None,
        }
    }

    pub fn response(&self, len: usize) -> &[u8] {
        &self.response[..len]
    }

    pub fn reset(&mut self) {
        self.reset_state();
        self.agnss_len = 0;
        self.agnss_write_in_progress = false;
        #[cfg(feature = "gps-l76k")]
        {
            self.agnss_received_bytes = 0;
        }
        #[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
        {
            self.agnss_pipelined = false;
            self.agnss_pipelined_err = None;
        }
        #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
        {
            gps::agnss_lc76g::request_abort_upload();
        }
    }

    pub async fn push_byte(&mut self, byte: u8) -> ProtocolAction {
        match self.cmd_state {
            CommandState::WaitCmdId => {
                self.cmd_id = byte;
                self.cmd_state = CommandState::WaitPayloadLenLsb;
            }
            CommandState::WaitPayloadLenLsb => {
                self.payload_len = byte as u16;
                self.cmd_state = CommandState::WaitPayloadLenMsb;
            }
            CommandState::WaitPayloadLenMsb => {
                self.payload_len |= (byte as u16) << 8;
                if self.payload_len as usize > MAX_CMD_PAYLOAD {
                    defmt::warn!("BLE cmd 0x{:02X} oversize len={}, draining", self.cmd_id, self.payload_len);
                    self.cmd_state = CommandState::DrainOversize {
                        remaining: self.payload_len,
                    };
                    return ProtocolAction::None;
                }
                if self.payload_len == 0 {
                    self.cmd_state = CommandState::ProcessCommand;
                    return self.handle_command().await;
                }
                self.bytes_read = 0;
                self.cmd_state = CommandState::WaitPayload;
            }
            CommandState::WaitPayload => {
                if (self.bytes_read as usize) < self.buffer.len() {
                    self.buffer[self.bytes_read as usize] = byte;
                }
                self.bytes_read = self.bytes_read.saturating_add(1);
                if self.bytes_read == self.payload_len {
                    self.cmd_state = CommandState::ProcessCommand;
                    return self.handle_command().await;
                }
            }
            CommandState::DrainOversize { remaining } => {
                let next = remaining.saturating_sub(1);
                if next == 0 {
                    self.reset_state();
                } else {
                    self.cmd_state = CommandState::DrainOversize { remaining: next };
                }
            }
            CommandState::ProcessCommand => {
                self.reset_state();
            }
        }
        ProtocolAction::None
    }

    fn reset_state(&mut self) {
        self.cmd_state = CommandState::WaitCmdId;
        self.cmd_id = 0;
        self.payload_len = 0;
        self.bytes_read = 0;
    }

    async fn handle_command(&mut self) -> ProtocolAction {
        let payload_len = self.payload_len as usize;
        // Copy payload to a separate buffer so we can pass it to &mut self methods
        // without conflicting borrows on self.buffer.
        let mut payload_buf = [0u8; MAX_CMD_PAYLOAD];
        if payload_len > 0 {
            payload_buf[..payload_len].copy_from_slice(&self.buffer[..payload_len]);
        }
        let payload = &payload_buf[..payload_len];

        let action = match self.cmd_id {
            CMD_READ_WINDOW => {
                if let Some(req) = parse_read_window_request(payload) {
                    ProtocolAction::StreamReadWindow(req)
                } else {
                    let len = encode_read_window_frame(
                        0,
                        READ_WINDOW_FLAG_DONE | READ_WINDOW_FLAG_ERROR,
                        &[],
                        &mut self.response,
                    );
                    ProtocolAction::Respond(len)
                }
            }
            _ => {
                let response_len = match self.cmd_id {
                    CMD_LIST_DIR => self.handle_list_dir(payload).await,
                    CMD_OPEN_FILE => self.handle_open_file(payload).await,
                    CMD_READ_CHUNK => self.handle_read_chunk(payload).await,
                    CMD_CLOSE_FILE => Some(self.encode_empty_response()),
                    CMD_DELETE_FILE => Some(self.encode_empty_response()),
                    CMD_GET_SYS_INFO => self.handle_get_sys_info().await,
                    CMD_START_AGNSS_WRITE => self.handle_start_agnss_write(payload).await,
                    CMD_WRITE_AGNSS_CHUNK => self.handle_write_agnss_chunk(payload).await,
                    CMD_END_AGNSS_WRITE => self.handle_end_agnss_write().await,
                    CMD_GPS_WAKEUP => self.handle_gps_wakeup().await,
                    CMD_GPS_KEEP_ALIVE => self.handle_gps_keep_alive(payload).await,
                    #[cfg(feature = "findmy")]
                    CMD_WRITE_FINDMY_KEYS => self.handle_write_findmy_keys(payload).await,
                    #[cfg(feature = "findmy")]
                    CMD_READ_FINDMY_KEYS => self.handle_read_findmy_keys().await,
                    #[cfg(feature = "findmy")]
                    CMD_GET_FINDMY_STATUS => self.handle_get_findmy_status().await,
                    CMD_OPEN_FILE_COMPRESSED => self.handle_open_file_compressed(payload).await,
                    CMD_GET_AGNSS_INFO => self.handle_get_agnss_info().await,
                    CMD_NMEA_STREAM => self.handle_nmea_stream(payload).await,
                    _ => Some(self.encode_empty_response()),
                };

                if self.cmd_id == CMD_CLOSE_FILE {
                    let _ = storage::close_file().await;
                } else if self.cmd_id == CMD_DELETE_FILE {
                    let path = extract_path(payload);
                    let _ = storage::delete_file(path).await;
                }

                match response_len {
                    Some(len) => ProtocolAction::Respond(len),
                    None => ProtocolAction::None,
                }
            }
        };

        self.reset_state();
        action
    }

    async fn handle_list_dir(&mut self, payload: &[u8]) -> Option<usize> {
        let path = extract_path(payload);

        match storage::list_dir_next(path).await {
            storage::ListDirOutcome::Entry {
                is_dir,
                name,
                name_len,
                size,
            } => {
                let mut cursor = 0usize;
                self.response[2] = 0x01;
                cursor += 1;
                self.response[2 + cursor] = if is_dir { 0x01 } else { 0x00 };
                cursor += 1;
                let max_name_len = LIST_DIR_RESPONSE_MAX
                    .saturating_sub(3)
                    .saturating_sub(if is_dir { 0 } else { 4 });
                let safe_name_len = core::cmp::min(name_len, max_name_len);
                self.response[2 + cursor] = safe_name_len as u8;
                cursor += 1;
                if safe_name_len > 0 {
                    self.response[2 + cursor..2 + cursor + safe_name_len]
                        .copy_from_slice(&name[..safe_name_len]);
                    cursor += safe_name_len;
                }
                if !is_dir {
                    self.response[2 + cursor..2 + cursor + 4].copy_from_slice(&size.to_le_bytes());
                    cursor += 4;
                }
                Some(self.encode_response(cursor))
            }
            storage::ListDirOutcome::Done => {
                self.response[2] = 0x00;
                Some(self.encode_response(1))
            }
            storage::ListDirOutcome::Error => Some(self.encode_empty_response()),
        }
    }

    async fn handle_open_file(&mut self, payload: &[u8]) -> Option<usize> {
        let path = extract_path(payload);

        let Some(size) = storage::open_file(path).await else {
            return Some(self.encode_empty_response());
        };
        self.response[2..6].copy_from_slice(&size.to_le_bytes());
        Some(self.encode_response(4))
    }

    async fn handle_open_file_compressed(&mut self, payload: &[u8]) -> Option<usize> {
        let path = extract_path(payload);

        let Some(size) = storage::open_file_compressed(path).await else {
            return Some(self.encode_empty_response());
        };
        self.response[2..6].copy_from_slice(&size.to_le_bytes());
        Some(self.encode_response(4))
    }

    async fn handle_read_chunk(&mut self, payload: &[u8]) -> Option<usize> {
        if payload.len() < 6 {
            self.response[2] = 0;
            self.response[3] = 0;
            return Some(self.encode_response(2));
        }

        let mut offset_bytes = [0u8; 4];
        offset_bytes.copy_from_slice(&payload[0..4]);
        let offset = u32::from_le_bytes(offset_bytes);

        let mut size_bytes = [0u8; 2];
        size_bytes.copy_from_slice(&payload[4..6]);
        let mut bytes_to_read = u16::from_le_bytes(size_bytes) as usize;
        bytes_to_read = core::cmp::min(bytes_to_read, READ_CHUNK_MAX_DATA);

        let actual = match storage::read_file(offset, &mut self.response[4..4 + bytes_to_read]).await
        {
            Ok(n) => n,
            Err(_) => 0,
        };

        let actual_u16 = actual as u16;
        self.response[2..4].copy_from_slice(&actual_u16.to_le_bytes());
        Some(self.encode_response(2 + actual))
    }

    async fn handle_get_sys_info(&mut self) -> Option<usize> {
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
            // v2.1 has no barometer (temperature_c comes from LIS2DW12 internal sensor in SYSTEM_INFO)
            info.pressure_pa = f32::NAN;
        }
        let mut payload = [0u8; SYSTEM_INFO_SERIALIZED_LEN];
        let payload_len = serialize_system_info(&info, &mut payload);
        self.response[2..2 + payload_len].copy_from_slice(&payload[..payload_len]);
        Some(self.encode_response(payload_len))
    }

    async fn handle_get_agnss_info(&mut self) -> Option<usize> {
        let snap = gps::get_agnss_info_snapshot().await;
        let mut payload = [0u8; AGNSS_INFO_SERIALIZED_LEN];
        let payload_len = snap.serialize(&mut payload);
        self.response[2..2 + payload_len].copy_from_slice(&payload[..payload_len]);
        Some(self.encode_response(payload_len))
    }

    #[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
    fn encode_agnss_error(&mut self, err_code: u8) -> Option<usize> {
        self.response[2] = err_code;
        Some(self.encode_response(1))
    }

    #[cfg(any(feature = "gps-l76k", all(feature = "board-v2", feature = "gps-lc76g-pa")))]
    fn finish_agnss_chunk_error(&mut self, no_ack: bool, err_code: u8) -> Option<usize> {
        self.agnss_write_in_progress = false;
        if no_ack {
            self.agnss_pipelined_err = Some(err_code);
            None
        } else {
            self.encode_agnss_error(err_code)
        }
    }

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    async fn handle_start_agnss_write(&mut self, payload: &[u8]) -> Option<usize> {
        self.agnss_pipelined = false;
        self.agnss_pipelined_err = None;
        let (profile, want_pipelined, want_compressed, total_bytes, ref_utc, ref_pos) =
            if payload.is_empty() {
                (0u8, false, false, 0u32, None, None)
            } else if payload.len() >= 26 {
                let profile = payload[0];
                let flags = payload[1];
                let want_pipelined = (flags & AGNSS_FLAG_PIPELINED) != 0;
                let want_compressed = (flags & AGNSS_FLAG_COMPRESSED) != 0;
                let total_bytes =
                    u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]);
                let ref_utc = if (flags & 0x01) != 0 {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&payload[6..14]);
                    Some(u64::from_le_bytes(b))
                } else {
                    None
                };
                let ref_pos = if (flags & 0x02) != 0 {
                    let lat = i32::from_le_bytes([payload[14], payload[15], payload[16], payload[17]]);
                    let lon = i32::from_le_bytes([payload[18], payload[19], payload[20], payload[21]]);
                    let alt = i32::from_le_bytes([payload[22], payload[23], payload[24], payload[25]]);
                    Some((lat, lon, alt))
                } else {
                    None
                };
                (profile, want_pipelined, want_compressed, total_bytes, ref_utc, ref_pos)
            } else {
                return self.encode_agnss_error(gps::agnss::AGNSS_ERR_INVALID_FORMAT);
            };

        if want_compressed && !want_pipelined {
            return self.encode_agnss_error(gps::agnss::AGNSS_ERR_INVALID_FORMAT);
        }

        self.agnss_len = 0;
        match gps::agnss_lc76g::begin_upload(profile, total_bytes, want_compressed, ref_utc, ref_pos)
            .await
        {
            Ok(()) => {
                self.agnss_write_in_progress = true;
                if want_pipelined {
                    self.agnss_pipelined = true;
                    let max_chunk = AGNSS_PIPELINE_MAX_CHUNK_BYTES.to_le_bytes();
                    self.response[2] = 0x00;
                    self.response[3] = AGNSS_PIPELINE_MAX_WINDOW_CHUNKS;
                    self.response[4] = max_chunk[0];
                    self.response[5] = max_chunk[1];
                    if want_compressed {
                        self.response[6] = AGNSS_CAP_EPOC_V1;
                        Some(self.encode_response(5))
                    } else {
                        Some(self.encode_response(4))
                    }
                } else {
                    Some(self.encode_empty_response())
                }
            }
            Err(err_code) => {
                self.agnss_write_in_progress = false;
                self.encode_agnss_error(err_code)
            }
        }
    }

    #[cfg(feature = "gps-l76k")]
    async fn handle_start_agnss_write(&mut self, payload: &[u8]) -> Option<usize> {
        self.agnss_len = 0;
        self.agnss_received_bytes = 0;
        self.agnss_pipelined = false;
        self.agnss_pipelined_err = None;
        self.agnss_write_in_progress = true;

        let want_pipelined = payload.len() >= 26 && (payload[1] & AGNSS_FLAG_PIPELINED) != 0;
        if want_pipelined {
            self.agnss_pipelined = true;
            let max_chunk = (gps::MAX_AGNSS_MESSAGE_SIZE as u16).to_le_bytes();
            self.response[2] = 0x00;
            self.response[3] = CASIC_PIPELINE_MAX_WINDOW_CHUNKS;
            self.response[4] = max_chunk[0];
            self.response[5] = max_chunk[1];
            defmt::info!(
                "CASIC AGNSS write start (pipelined: win={}, maxChunk={})",
                CASIC_PIPELINE_MAX_WINDOW_CHUNKS,
                gps::MAX_AGNSS_MESSAGE_SIZE
            );
            Some(self.encode_response(4))
        } else {
            defmt::info!("AGNSS write start");
            Some(self.encode_empty_response())
        }
    }

    #[cfg(all(not(feature = "gps-l76k"), not(all(feature = "board-v2", feature = "gps-lc76g-pa"))))]
    async fn handle_start_agnss_write(&mut self, _payload: &[u8]) -> Option<usize> {
        self.agnss_len = 0;
        self.agnss_write_in_progress = true;
        defmt::info!("AGNSS write start");
        Some(self.encode_empty_response())
    }

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    async fn handle_write_agnss_chunk(&mut self, payload: &[u8]) -> Option<usize> {
        if payload.len() < 2 {
            let err_code = self
                .agnss_pipelined_err
                .take()
                .unwrap_or(gps::agnss::AGNSS_ERR_INVALID_FORMAT);
            self.agnss_write_in_progress = false;
            return self.encode_agnss_error(err_code);
        }
        let raw_size = u16::from_le_bytes([payload[0], payload[1]]);
        let no_ack = self.agnss_pipelined && (raw_size & AGNSS_CHUNK_FLAG_NO_ACK) != 0;
        let chunk_size = if self.agnss_pipelined {
            (raw_size & !AGNSS_CHUNK_FLAG_NO_ACK) as usize
        } else {
            raw_size as usize
        };

        if let Some(err_code) = self.agnss_pipelined_err {
            if no_ack {
                return None;
            }
            self.agnss_pipelined_err = None;
            return self.encode_agnss_error(err_code);
        }
        if !self.agnss_write_in_progress {
            return self.finish_agnss_chunk_error(no_ack, gps::agnss::AGNSS_ERR_BUSY);
        }
        if chunk_size == 0 || chunk_size > payload.len().saturating_sub(2) {
            return self.finish_agnss_chunk_error(no_ack, gps::agnss::AGNSS_ERR_INVALID_FORMAT);
        }

        match gps::agnss_lc76g::write_upload_chunk(&payload[2..2 + chunk_size]).await {
            Ok(received_bytes) => {
                if no_ack {
                    None
                } else if self.agnss_pipelined {
                    self.response[2] = 0x00;
                    self.response[3..7].copy_from_slice(&received_bytes.to_le_bytes());
                    Some(self.encode_response(5))
                } else {
                    Some(self.encode_empty_response())
                }
            }
            Err(err_code) => self.finish_agnss_chunk_error(no_ack, err_code),
        }
    }

    #[cfg(feature = "gps-l76k")]
    async fn handle_write_agnss_chunk(&mut self, payload: &[u8]) -> Option<usize> {
        if let Some(err_code) = self.agnss_pipelined_err {
            let no_ack = self.agnss_pipelined
                && payload.len() >= 2
                && (u16::from_le_bytes([payload[0], payload[1]]) & AGNSS_CHUNK_FLAG_NO_ACK) != 0;
            if no_ack {
                return None;
            }
            self.agnss_pipelined_err = None;
            return self.encode_agnss_error(err_code);
        }

        if payload.len() < 2 {
            defmt::warn!("AGNSS write chunk ignored: payload too short");
            if self.agnss_pipelined {
                return self.finish_agnss_chunk_error(false, gps::agnss::AGNSS_ERR_INVALID_FORMAT);
            }
            return Some(self.encode_empty_response());
        }

        let raw_size = u16::from_le_bytes([payload[0], payload[1]]);
        let no_ack = self.agnss_pipelined && (raw_size & AGNSS_CHUNK_FLAG_NO_ACK) != 0;
        let chunk_size = if self.agnss_pipelined {
            (raw_size & !AGNSS_CHUNK_FLAG_NO_ACK) as usize
        } else {
            raw_size as usize
        };

        if !self.agnss_write_in_progress {
            defmt::warn!("AGNSS write chunk ignored: not in progress");
            if self.agnss_pipelined {
                return self.finish_agnss_chunk_error(no_ack, gps::agnss::AGNSS_ERR_BUSY);
            }
            return Some(self.encode_empty_response());
        }
        if chunk_size == 0
            || chunk_size > payload.len().saturating_sub(2)
            || chunk_size > gps::MAX_AGNSS_MESSAGE_SIZE
            || self.agnss_len >= self.agnss_messages.len()
        {
            defmt::warn!(
                "AGNSS write chunk rejected: size {} payload {} count {}",
                chunk_size,
                payload.len(),
                self.agnss_len
            );
            if self.agnss_pipelined {
                return self.finish_agnss_chunk_error(no_ack, gps::agnss::AGNSS_ERR_INVALID_FORMAT);
            }
            return Some(self.encode_empty_response());
        }

        let slot = &mut self.agnss_messages[self.agnss_len];
        slot.len = chunk_size;
        slot.data[..chunk_size].copy_from_slice(&payload[2..2 + chunk_size]);
        self.agnss_len += 1;
        self.agnss_received_bytes = self.agnss_received_bytes.saturating_add(chunk_size as u32);
        defmt::debug!(
            "AGNSS chunk stored: {} bytes (count {}/{})",
            chunk_size,
            self.agnss_len,
            self.agnss_messages.len()
        );

        if no_ack {
            None
        } else if self.agnss_pipelined {
            self.response[2] = 0x00;
            self.response[3..7].copy_from_slice(&self.agnss_received_bytes.to_le_bytes());
            Some(self.encode_response(5))
        } else {
            Some(self.encode_empty_response())
        }
    }

    #[cfg(all(not(feature = "gps-l76k"), not(all(feature = "board-v2", feature = "gps-lc76g-pa"))))]
    async fn handle_write_agnss_chunk(&mut self, _payload: &[u8]) -> Option<usize> {
        Some(self.encode_empty_response())
    }

    #[cfg(all(feature = "board-v2", feature = "gps-lc76g-pa"))]
    async fn handle_end_agnss_write(&mut self) -> Option<usize> {
        if let Some(err_code) = self.agnss_pipelined_err.take() {
            self.agnss_write_in_progress = false;
            self.agnss_pipelined = false;
            return self.encode_agnss_error(err_code);
        }
        if !self.agnss_write_in_progress {
            self.agnss_pipelined = false;
            return self.encode_agnss_error(gps::agnss::AGNSS_ERR_BUSY);
        }
        self.agnss_write_in_progress = false;
        self.agnss_pipelined = false;
        match gps::agnss_lc76g::finish_upload().await {
            Ok(()) => Some(self.encode_empty_response()),
            Err(err_code) => self.encode_agnss_error(err_code),
        }
    }

    #[cfg(feature = "gps-l76k")]
    async fn handle_end_agnss_write(&mut self) -> Option<usize> {
        if let Some(err_code) = self.agnss_pipelined_err.take() {
            self.agnss_write_in_progress = false;
            self.agnss_pipelined = false;
            self.agnss_received_bytes = 0;
            return self.encode_agnss_error(err_code);
        }
        if !self.agnss_write_in_progress {
            self.agnss_pipelined = false;
            defmt::warn!("AGNSS write end ignored: not in progress");
            return Some(self.encode_empty_response());
        }
        self.agnss_write_in_progress = false;
        self.agnss_pipelined = false;
        self.agnss_received_bytes = 0;

        let mut ready: [&[u8]; MAX_AGNSS_MESSAGES] = [&[]; MAX_AGNSS_MESSAGES];
        let count = self.agnss_len.min(MAX_AGNSS_MESSAGES);
        for (i, msg) in self.agnss_messages.iter().take(count).enumerate() {
            ready[i] = &msg.data[..msg.len];
        }

        defmt::info!("AGNSS write end: {} messages", count);
        match gps::set_agnss_message_queue(&ready[..count]).await {
            Ok(()) => {
                defmt::info!("AGNSS queue set");
            }
            Err(err) => {
                let err_tag = match err {
                    gps::AgnssQueueError::TooManyMessages => "TooManyMessages",
                    gps::AgnssQueueError::MessageTooLarge => "MessageTooLarge",
                };
                defmt::warn!("AGNSS queue set failed: {}", err_tag);
            }
        }
        Some(self.encode_empty_response())
    }

    #[cfg(all(not(feature = "gps-l76k"), not(all(feature = "board-v2", feature = "gps-lc76g-pa"))))]
    async fn handle_end_agnss_write(&mut self) -> Option<usize> {
        self.agnss_write_in_progress = false;
        let _ = gps::set_agnss_message_queue(&[]).await;
        Some(self.encode_empty_response())
    }

    async fn handle_gps_wakeup(&mut self) -> Option<usize> {
        gps::trigger_gps_wakeup().await;
        Some(self.encode_empty_response())
    }

    async fn handle_gps_keep_alive(&mut self, payload: &[u8]) -> Option<usize> {
        let duration_minutes = if payload.len() >= 2 {
            u16::from_le_bytes([payload[0], payload[1]])
        } else {
            0
        };
        gps::set_gps_keep_alive(duration_minutes).await;
        Some(self.encode_empty_response())
    }

    /// `CMD_NMEA_STREAM` (`0x12`): opt-in raw NMEA passthrough for antenna
    /// diagnostics. Off by default — nothing is forwarded and the receiver keeps
    /// its normal sleep schedule until a host asks for a window.
    ///
    /// Request: `[on:1B][mask:1B][seconds:2B LE]` (shorter forms take defaults).
    /// Response: `[accepted:1B][mask:1B]`; `accepted = 0` means the receiver
    /// task's command queue was full, so the host should retry.
    async fn handle_nmea_stream(&mut self, payload: &[u8]) -> Option<usize> {
        let Some(req) = nmea_tap::parse_request(payload) else {
            self.response[2] = 0;
            self.response[3] = 0;
            return Some(self.encode_response(2));
        };
        if req.on {
            let accepted = gps::set_nmea_tap(req.mask, req.seconds).await;
            self.response[2] = u8::from(accepted);
            self.response[3] = if accepted {
                nmea_tap::normalize_mask(req.mask)
            } else {
                0
            };
        } else {
            gps::clear_nmea_tap().await;
            self.response[2] = 1;
            self.response[3] = 0;
        }
        Some(self.encode_response(2))
    }

    #[cfg(feature = "findmy")]
    async fn handle_write_findmy_keys(&mut self, payload: &[u8]) -> Option<usize> {
        if payload.len() != storage::FINDMY_KEY_SIZE {
            defmt::warn!(
                "WRITE_FINDMY_KEYS: bad size {} (expected {})",
                payload.len(),
                storage::FINDMY_KEY_SIZE
            );
            return Some(self.encode_empty_response());
        }
        let mut keys = [0u8; storage::FINDMY_KEY_SIZE];
        keys.copy_from_slice(payload);
        if !storage::write_findmy_keys(&keys).await {
            defmt::warn!("WRITE_FINDMY_KEYS: SD write failed");
            return Some(self.encode_empty_response());
        }
        // Activate immediately.
        let mut pk = [0u8; 28];
        let mut sk = [0u8; 32];
        pk.copy_from_slice(&keys[..28]);
        sk.copy_from_slice(&keys[28..60]);
        let epoch = u64::from_le_bytes({
            let mut b = [0u8; 8];
            b.copy_from_slice(&keys[60..68]);
            b
        });
        findmy::invalidate_sk_cache().await;
        findmy::init(&pk, &sk, epoch);
        findmy::set_enabled(true);
        defmt::info!("WRITE_FINDMY_KEYS: OK, epoch={}", epoch);
        self.response[2] = 0x01; // success flag
        Some(self.encode_response(1))
    }

    #[cfg(feature = "findmy")]
    async fn handle_read_findmy_keys(&mut self) -> Option<usize> {
        let Some(keys) = storage::read_findmy_keys().await else {
            defmt::info!("READ_FINDMY_KEYS: no keys on SD");
            return Some(self.encode_empty_response());
        };
        self.response[2..2 + storage::FINDMY_KEY_SIZE].copy_from_slice(&keys);
        Some(self.encode_response(storage::FINDMY_KEY_SIZE))
    }

    #[cfg(feature = "findmy")]
    async fn handle_get_findmy_status(&mut self) -> Option<usize> {
        // Response: [enabled: 1B]
        self.response[2] = if findmy::is_enabled() { 0x01 } else { 0x00 };
        Some(self.encode_response(1))
    }

    fn encode_response(&mut self, payload_len: usize) -> usize {
        let payload_len = core::cmp::min(payload_len, MAX_RESPONSE_PAYLOAD);
        let len_bytes = (payload_len as u16).to_le_bytes();
        self.response[0] = len_bytes[0];
        self.response[1] = len_bytes[1];
        2 + payload_len
    }

    fn encode_empty_response(&mut self) -> usize {
        self.response[0] = 0;
        self.response[1] = 0;
        2
    }
}

fn extract_path(payload: &[u8]) -> &[u8] {
    let Some((&raw_len, rest)) = payload.split_first() else {
        return &[];
    };
    let path_len = core::cmp::min(raw_len as usize, rest.len());
    &rest[..path_len]
}

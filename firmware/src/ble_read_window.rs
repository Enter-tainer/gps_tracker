//! Windowed BLE file download (`CMD_READ_WINDOW = 0x11`) core framing & streaming loop.
//!
//! Pure `#![no_std]` with zero hardware/Embassy dependencies so both firmware and host
//! simulator tests execute the exact same streaming state machine.

#![allow(dead_code)]

use core::ops::AsyncFnMut;

pub const READ_WINDOW_REQ_LEN: usize = 10;
pub const READ_WINDOW_HDR_LEN: usize = 7;
pub const READ_WINDOW_FRAME_OVERHEAD: usize = 2 + READ_WINDOW_HDR_LEN;
pub const READ_WINDOW_MAX_CHUNK_DATA: usize = 235;
pub const READ_WINDOW_MAX_FRAME_LEN: usize =
    READ_WINDOW_FRAME_OVERHEAD + READ_WINDOW_MAX_CHUNK_DATA;
pub const READ_WINDOW_FLAG_DONE: u8 = 0x01;
pub const READ_WINDOW_FLAG_ERROR: u8 = 0x02;
pub const READ_WINDOW_MAX_BYTES: u32 = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadWindowRequest {
    pub offset: u32,
    pub window_len: u32,
    pub max_chunk_bytes: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamSummary {
    pub bytes_sent: u32,
    pub packets_sent: u32,
    pub eof: bool,
    pub error: bool,
    pub aborted: bool,
}

pub fn parse_read_window_request(payload: &[u8]) -> Option<ReadWindowRequest> {
    if payload.len() < READ_WINDOW_REQ_LEN {
        return None;
    }
    let offset = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let window_len = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let max_chunk_bytes = u16::from_le_bytes([payload[8], payload[9]]);
    Some(ReadWindowRequest {
        offset,
        window_len,
        max_chunk_bytes,
    })
}

pub fn encode_read_window_frame(offset: u32, flags: u8, data: &[u8], out: &mut [u8]) -> usize {
    let max_data = out.len().saturating_sub(READ_WINDOW_FRAME_OVERHEAD);
    let data_len = data.len().min(max_data).min(READ_WINDOW_MAX_CHUNK_DATA);
    let outer_len = (READ_WINDOW_HDR_LEN + data_len) as u16;
    let outer_bytes = outer_len.to_le_bytes();
    let offset_bytes = offset.to_le_bytes();
    let data_len_bytes = (data_len as u16).to_le_bytes();

    out[0] = outer_bytes[0];
    out[1] = outer_bytes[1];
    out[2] = offset_bytes[0];
    out[3] = offset_bytes[1];
    out[4] = offset_bytes[2];
    out[5] = offset_bytes[3];
    out[6] = flags;
    out[7] = data_len_bytes[0];
    out[8] = data_len_bytes[1];
    if data_len > 0 {
        out[READ_WINDOW_FRAME_OVERHEAD..READ_WINDOW_FRAME_OVERHEAD + data_len]
            .copy_from_slice(&data[..data_len]);
    }
    READ_WINDOW_FRAME_OVERHEAD + data_len
}

pub async fn stream_read_window<R, S>(
    req: ReadWindowRequest,
    max_gatt_payload: usize,
    page_buf: &mut [u8],
    mut read_file: R,
    mut send_frame: S,
) -> StreamSummary
where
    R: AsyncFnMut(u32, &mut [u8]) -> Result<usize, ()>,
    S: AsyncFnMut(&[u8]) -> Result<(), ()>,
{
    let mut summary = StreamSummary {
        bytes_sent: 0,
        packets_sent: 0,
        eof: false,
        error: false,
        aborted: false,
    };

    let mtu_data_cap = max_gatt_payload.saturating_sub(READ_WINDOW_FRAME_OVERHEAD);
    if mtu_data_cap == 0 || page_buf.is_empty() {
        summary.aborted = true;
        return summary;
    }

    let req_chunk = if req.max_chunk_bytes == 0 {
        READ_WINDOW_MAX_CHUNK_DATA
    } else {
        req.max_chunk_bytes as usize
    };
    let chunk_cap = req_chunk
        .min(mtu_data_cap)
        .min(READ_WINDOW_MAX_CHUNK_DATA)
        .max(1);

    let mut frame = [0u8; READ_WINDOW_MAX_FRAME_LEN];
    let mut remaining = req.window_len.min(READ_WINDOW_MAX_BYTES) as usize;
    let mut cur_offset = req.offset;

    if remaining == 0 {
        let n = encode_read_window_frame(cur_offset, READ_WINDOW_FLAG_DONE, &[], &mut frame);
        if send_frame(&frame[..n]).await.is_err() {
            summary.aborted = true;
        } else {
            summary.packets_sent = 1;
        }
        return summary;
    }

    while remaining > 0 {
        let want = remaining.min(page_buf.len());
        let mut filled = 0usize;
        let mut eof = false;
        let mut read_err = false;

        while filled < want {
            let Some(read_off) = cur_offset.checked_add(filled as u32) else {
                read_err = true;
                break;
            };
            match read_file(read_off, &mut page_buf[filled..want]).await {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => {
                    let take = n.min(want - filled);
                    if take == 0 {
                        eof = true;
                        break;
                    }
                    filled += take;
                }
                Err(()) => {
                    read_err = true;
                    break;
                }
            }
        }

        if read_err {
            let n = encode_read_window_frame(
                cur_offset,
                READ_WINDOW_FLAG_DONE | READ_WINDOW_FLAG_ERROR,
                &[],
                &mut frame,
            );
            if send_frame(&frame[..n]).await.is_err() {
                summary.aborted = true;
            } else {
                summary.packets_sent += 1;
                summary.error = true;
            }
            return summary;
        }

        if filled == 0 {
            let n = encode_read_window_frame(cur_offset, READ_WINDOW_FLAG_DONE, &[], &mut frame);
            if send_frame(&frame[..n]).await.is_err() {
                summary.aborted = true;
            } else {
                summary.packets_sent += 1;
                summary.eof = true;
            }
            return summary;
        }

        let is_final_page = eof || filled >= remaining;
        let mut pos = 0usize;
        while pos < filled {
            let slice_len = (filled - pos).min(chunk_cap);
            let is_last_pkt = pos + slice_len == filled;
            let flags = if is_final_page && is_last_pkt {
                READ_WINDOW_FLAG_DONE
            } else {
                0
            };
            let pkt_offset = cur_offset + pos as u32;
            let frame_len =
                encode_read_window_frame(pkt_offset, flags, &page_buf[pos..pos + slice_len], &mut frame);
            if send_frame(&frame[..frame_len]).await.is_err() {
                summary.aborted = true;
                return summary;
            }
            summary.bytes_sent += slice_len as u32;
            summary.packets_sent += 1;
            pos += slice_len;
        }

        cur_offset += filled as u32;
        remaining = remaining.saturating_sub(filled);
        if eof {
            summary.eof = true;
        }
        if is_final_page {
            break;
        }
    }

    summary
}

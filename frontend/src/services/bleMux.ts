import { CONSTANTS, ENTRY_TYPE } from "../constants";
import type { AgnssInfo, FileEntry, HelloInfo, SysInfo, TelemetryConfig, TelemetryStatus } from "../types/ble";

export const PROTO_VERSION = 2;
export const MUX_HDR_LEN = 3;
export const MAX_GATT_PAYLOAD = 244;

// Logical channels (high nibble of byte 0)
export const CH_RPC = 0;
export const CH_BULK_DOWN = 1;
export const CH_BULK_UP = 2;
export const CH_TELEM = 3;

// Universal flags (low nibble of byte 0)
export const FLAG_FIN = 0x01;
export const FLAG_ERR = 0x02;
export const FLAG_MORE = 0x04;
export const FLAG_RESP = 0x08;

// Unified error codes (payload[0] when FLAG_ERR is set)
export const ERR_INVALID_ARG = 1;
export const ERR_NOT_FOUND = 2;
export const ERR_BUSY = 3;
export const ERR_STORAGE = 4;
export const ERR_LOW_BATTERY = 5;
export const ERR_OFFSET_MISMATCH = 6;
export const ERR_ABORTED = 7;
export const ERR_UNSUPPORTED = 8;
export const ERR_INTERNAL = 9;

// Device capability bits from OP_HELLO
export const CAP_BOARD_V2 = 1 << 0;
export const CAP_LC76G_EPO = 1 << 1;
export const CAP_EPOC_V1 = 1 << 2;
export const CAP_FINDMY = 1 << 3;
export const CAP_NMEA_TAP = 1 << 4;
export const CAP_GPSL0_DL = 1 << 5;
export const CAP_TRACK_PROFILE = 1 << 6;
export const CAP_DISPLAY_BRIGHTNESS = 1 << 7;

// CH_RPC ops
export const OP_HELLO = 0x01;
export const OP_SET_TELEMETRY = 0x02;
export const OP_GET_SYS_INFO = 0x03;
export const OP_LIST_DIR = 0x04;
export const OP_DELETE_FILE = 0x05;
export const OP_GPS_WAKEUP = 0x06;
export const OP_GPS_KEEP_ALIVE = 0x07;
export const OP_GET_AGNSS_INFO = 0x08;
export const OP_WRITE_FINDMY_KEYS = 0x09;
export const OP_READ_FINDMY_KEYS = 0x0a;
export const OP_GET_FINDMY_STATUS = 0x0b;
export const OP_GET_PROFILE = 0x0c;
export const OP_SET_PROFILE = 0x0d;
export const OP_GET_BRIGHTNESS = 0x0e;
export const OP_SET_BRIGHTNESS = 0x0f;

// CH_BULK_DOWN ops
export const DOWN_OPEN = 0x01;
export const DOWN_CREDIT = 0x02;
export const DOWN_DATA = 0x03;
export const DOWN_ABORT = 0x04;
export const DOWN_FLAG_PREFER_COMPRESSED = 0x01;
export const DEFAULT_DOWN_CREDIT_BYTES = 16384;
export const DOWN_CREDIT_REFILL_THRESHOLD = 8192;

// CH_BULK_UP ops
export const UP_START = 0x01;
export const UP_DATA = 0x02;
export const UP_CREDIT = 0x03;
export const UP_FINISH = 0x04;
export const UP_ABORT = 0x05;
export const UP_FLAG_HAS_UTC = 0x01;
export const UP_FLAG_HAS_POS = 0x02;
export const UP_FLAG_COMPRESSED = 0x04;
export const UP_FRAME_OVERHEAD = MUX_HDR_LEN + 4;

// CH_TELEM ops
export const TELEM_SYS_INFO = 0x01;
export const TELEM_NMEA = 0x02;

export type DecodedFrame = {
  ch: number;
  flags: number;
  op: number;
  seq: number;
  /** Copied byte slice safe from GATT notification buffer reuse. */
  payload: Uint8Array;
};

const ERROR_NAMES: Record<number, string> = {
  [ERR_INVALID_ARG]: "INVALID_ARG",
  [ERR_NOT_FOUND]: "NOT_FOUND",
  [ERR_BUSY]: "BUSY",
  [ERR_STORAGE]: "STORAGE",
  [ERR_LOW_BATTERY]: "LOW_BATTERY",
  [ERR_OFFSET_MISMATCH]: "OFFSET_MISMATCH",
  [ERR_ABORTED]: "ABORTED",
  [ERR_UNSUPPORTED]: "UNSUPPORTED",
  [ERR_INTERNAL]: "INTERNAL"
};

export function errorCodeName(code: number): string {
  return ERROR_NAMES[code] ?? `ERR_${code}`;
}

export function encodeFrame(
  ch: number,
  flags: number,
  op: number,
  seq: number,
  payload?: Uint8Array
): Uint8Array {
  const payloadLen = payload ? payload.byteLength : 0;
  const out = new Uint8Array(MUX_HDR_LEN + payloadLen);
  out[0] = ((ch & 0x0f) << 4) | (flags & 0x0f);
  out[1] = op & 0xff;
  out[2] = seq & 0xff;
  if (payload && payloadLen > 0) {
    out.set(payload, MUX_HDR_LEN);
  }
  return out;
}

export function decodeFrame(value: DataView): DecodedFrame | null {
  if (value.byteLength < MUX_HDR_LEN) {
    return null;
  }
  const b0 = value.getUint8(0);
  const ch = (b0 >> 4) & 0x0f;
  const flags = b0 & 0x0f;
  const op = value.getUint8(1);
  const seq = value.getUint8(2);
  const payload = new Uint8Array(
    value.buffer,
    value.byteOffset + MUX_HDR_LEN,
    value.byteLength - MUX_HDR_LEN
  ).slice();
  return { ch, flags, op, seq, payload };
}

export function encodeRpcFrames(
  op: number,
  seq: number,
  payload: Uint8Array,
  maxPayload: number
): Uint8Array[] {
  const chunkCap = Math.max(1, Math.min(maxPayload, MAX_GATT_PAYLOAD) - MUX_HDR_LEN);
  if (payload.byteLength <= chunkCap) {
    return [encodeFrame(CH_RPC, 0, op, seq, payload)];
  }
  const frames: Uint8Array[] = [];
  let offset = 0;
  while (offset < payload.byteLength) {
    const end = Math.min(offset + chunkCap, payload.byteLength);
    const flags = end < payload.byteLength ? FLAG_MORE : 0;
    frames.push(encodeFrame(CH_RPC, flags, op, seq, payload.subarray(offset, end)));
    offset = end;
  }
  return frames;
}

export function encodeTelemetryPayload(cfg: TelemetryConfig): Uint8Array {
  const out = new Uint8Array(4);
  const view = new DataView(out.buffer);
  view.setUint8(0, cfg.sysinfoIntervalDs & 0xff);
  view.setUint8(1, cfg.nmeaMask & 0xff);
  view.setUint16(2, cfg.nmeaWakeS & 0xffff, true);
  return out;
}

export function parseTelemetryStatus(payload: Uint8Array): TelemetryStatus {
  if (payload.byteLength < 3) {
    throw new Error(`Invalid SET_TELEMETRY response length: ${payload.byteLength}`);
  }
  return {
    sysinfoIntervalDs: payload[0],
    nmeaMask: payload[1],
    wakeActive: payload[2] !== 0
  };
}

export function parseHelloPayload(payload: Uint8Array): HelloInfo {
  if (payload.byteLength < 9) {
    throw new Error(`Invalid HELLO response length: ${payload.byteLength}`);
  }
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  return {
    protoVersion: view.getUint8(0),
    attMtu: view.getUint16(1, true),
    maxPayload: view.getUint16(3, true),
    capabilities: view.getUint32(5, true)
  };
}

export function parseSysInfoPayload(payload: Uint8Array): SysInfo {
  if (payload.byteLength < CONSTANTS.SYSINFO_PAYLOAD_LEN) {
    throw new Error(`Invalid SysInfo length: ${payload.byteLength}`);
  }
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  let offset = 0;
  const u8 = () => view.getUint8(offset++);
  const u16 = () => {
    const v = view.getUint16(offset, true);
    offset += 2;
    return v;
  };
  const u32 = () => {
    const v = view.getUint32(offset, true);
    offset += 4;
    return v;
  };
  const f32 = () => {
    const v = view.getFloat32(offset, true);
    offset += 4;
    return v;
  };
  const f64 = () => {
    const v = view.getFloat64(offset, true);
    offset += 8;
    return v;
  };

  const version = u8();
  const latitude = f64();
  const longitude = f64();
  const altitude = f32();
  const satellites = u32();
  const hdop = f32();
  const speed = f32();
  const course = f32();
  const year = u16();
  const month = u8();
  const day = u8();
  const hour = u8();
  const minute = u8();
  const second = u8();
  const locationValid = u8();
  const dateTimeValid = u8();
  const batteryVoltage = f32();
  const gpsState = u8();
  const keepAliveRemainingS = u16();
  const batteryPercent = u8();
  const isStationary = u8();
  const temperatureC = f32();
  const pressurePa = f32();

  return {
    version,
    latitude,
    longitude,
    altitude,
    satellites,
    hdop,
    speed,
    course,
    year,
    month,
    day,
    hour,
    minute,
    second,
    locationValid,
    dateTimeValid,
    batteryVoltage,
    gpsState,
    keepAliveRemainingS,
    batteryPercent,
    isStationary,
    temperatureC,
    pressurePa
  };
}

export function parseAgnssInfoPayload(payload: Uint8Array): AgnssInfo {
  if (payload.byteLength < 16) {
    throw new Error(`Invalid AGNSS info length: ${payload.byteLength}`);
  }
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const startUtc = payload.byteLength >= 24 ? view.getUint32(16, true) : 0;
  const expiresUtc = payload.byteLength >= 24 ? view.getUint32(20, true) : 0;
  return {
    supported: true,
    version: view.getUint8(0),
    protocol: view.getUint8(1),
    state: view.getUint8(2),
    lastError: view.getUint8(3),
    totalRecords: view.getUint16(4, true),
    sentRecords: view.getUint16(6, true),
    verifiedSets: {
      gps: view.getUint16(8, true),
      glonass: view.getUint16(10, true),
      galileo: view.getUint16(12, true),
      bds: view.getUint16(14, true)
    },
    startUtc,
    expiresUtc
  };
}

export function parseDirEntries(payload: Uint8Array, dirPath: string): FileEntry[] {
  const entries: FileEntry[] = [];
  const decoder = new TextDecoder();
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  let offset = 0;

  while (offset + 2 <= payload.byteLength) {
    const isDir = view.getUint8(offset++) !== 0;
    const nameLen = view.getUint8(offset++);
    if (offset + nameLen > payload.byteLength) {
      break;
    }
    const name = decoder.decode(payload.subarray(offset, offset + nameLen));
    offset += nameLen;

    let size: number | null = null;
    if (!isDir) {
      if (offset + 4 > payload.byteLength) {
        break;
      }
      size = view.getUint32(offset, true);
      offset += 4;
    }

    const fullPath = ((dirPath === "/" ? "/" : `${dirPath}/`) + name).replace(/\/\//g, "/");
    entries.push({
      name,
      type: isDir ? ENTRY_TYPE.DIRECTORY : ENTRY_TYPE.FILE,
      size,
      path: fullPath
    });
  }

  return entries;
}

export function encodeDownOpenPayload(
  path: string,
  preferCompressed: boolean,
  startOffset: number,
  initialCredit: number
): Uint8Array {
  const pathBytes = new TextEncoder().encode(path);
  const out = new Uint8Array(9 + pathBytes.byteLength);
  const view = new DataView(out.buffer);
  view.setUint8(0, preferCompressed ? DOWN_FLAG_PREFER_COMPRESSED : 0);
  view.setUint32(1, startOffset >>> 0, true);
  view.setUint32(5, initialCredit >>> 0, true);
  out.set(pathBytes, 9);
  return out;
}

export function encodeDownCreditPayload(addBytes: number): Uint8Array {
  const out = new Uint8Array(4);
  new DataView(out.buffer).setUint32(0, addBytes >>> 0, true);
  return out;
}

export function parseDownOpenResp(payload: Uint8Array): { totalSize: number; actualFlags: number } {
  if (payload.byteLength < 5) {
    throw new Error(`Invalid DOWN_OPEN response length: ${payload.byteLength}`);
  }
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  return {
    totalSize: view.getUint32(0, true),
    actualFlags: view.getUint8(4)
  };
}

export function parseDownDataPayload(
  payload: Uint8Array
): { offset: number; data: Uint8Array } | null {
  if (payload.byteLength < 4) {
    return null;
  }
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const offset = view.getUint32(0, true);
  return {
    offset,
    data: payload.subarray(4)
  };
}

export function encodeUpStartPayload(opts: {
  profileCode: number;
  totalBytes: number;
  compressed?: boolean;
  refUtcSec?: number;
  refLat?: number;
  refLon?: number;
  refAltM?: number;
}): Uint8Array {
  const out = new Uint8Array(26);
  const view = new DataView(out.buffer);
  const hasUtc =
    typeof opts.refUtcSec === "number" && Number.isFinite(opts.refUtcSec) && opts.refUtcSec > 0;
  const hasPos =
    typeof opts.refLat === "number" &&
    Number.isFinite(opts.refLat) &&
    typeof opts.refLon === "number" &&
    Number.isFinite(opts.refLon);
  let flags = 0;
  if (hasUtc) flags |= UP_FLAG_HAS_UTC;
  if (hasPos) flags |= UP_FLAG_HAS_POS;
  if (opts.compressed) flags |= UP_FLAG_COMPRESSED;

  view.setUint8(0, opts.profileCode & 0xff);
  view.setUint8(1, flags);
  view.setUint32(2, opts.totalBytes >>> 0, true);
  view.setBigUint64(6, hasUtc ? BigInt(Math.floor(opts.refUtcSec!)) : 0n, true);
  view.setInt32(14, hasPos ? Math.round(opts.refLat! * 1e7) : 0, true);
  view.setInt32(18, hasPos ? Math.round(opts.refLon! * 1e7) : 0, true);
  view.setInt32(
    22,
    hasPos && typeof opts.refAltM === "number" && Number.isFinite(opts.refAltM)
      ? Math.round(opts.refAltM * 10)
      : 0,
    true
  );
  return out;
}

export function parseUpStartResp(
  payload: Uint8Array
): { initialCredit: number; maxChunkBytes: number; compressed: boolean } {
  if (payload.byteLength < 7) {
    throw new Error(`Invalid UP_START response length: ${payload.byteLength}`);
  }
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  return {
    initialCredit: view.getUint32(0, true),
    maxChunkBytes: view.getUint16(4, true),
    compressed: view.getUint8(6) !== 0
  };
}

export function encodeUpDataPayload(offset: number, chunk: Uint8Array): Uint8Array {
  const out = new Uint8Array(4 + chunk.byteLength);
  new DataView(out.buffer).setUint32(0, offset >>> 0, true);
  out.set(chunk, 4);
  return out;
}

export function parseUpCreditPayload(
  payload: Uint8Array
): { ackedOffset: number; addCredit: number } | null {
  if (payload.byteLength < 8) {
    return null;
  }
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  return {
    ackedOffset: view.getUint32(0, true),
    addCredit: view.getUint32(4, true)
  };
}

export function concatChunks(chunks: Uint8Array[]): Uint8Array {
  if (chunks.length === 0) return new Uint8Array(0);
  if (chunks.length === 1) return chunks[0];
  let total = 0;
  for (const c of chunks) total += c.byteLength;
  const out = new Uint8Array(total);
  let pos = 0;
  for (const c of chunks) {
    out.set(c, pos);
    pos += c.byteLength;
  }
  return out;
}

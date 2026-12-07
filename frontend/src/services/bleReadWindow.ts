export const CMD_READ_WINDOW = 0x11;
export const READ_WINDOW_HDR_LEN = 7;
export const READ_WINDOW_FLAG_DONE = 0x01;
export const READ_WINDOW_FLAG_ERROR = 0x02;
export const DEFAULT_READ_WINDOW_BYTES = 16384;
export const READ_WINDOW_MAX_CHUNK_DATA = 235;

export type ReadWindowFrame =
  | { kind: "unsupported" }
  | { kind: "malformed"; reason: string }
  | { kind: "data"; offset: number; flags: number; data: Uint8Array };

export type ReadWindowResult = {
  supported: boolean;
  bytesRead: number;
  data: Uint8Array;
  eof: boolean;
};

export type ReadWindowPushOutcome =
  | { status: "unsupported" }
  | { status: "error"; message: string }
  | { status: "more"; receivedBytes: number; nextOffset: number }
  | { status: "done"; bytesRead: number; data: Uint8Array; eof: boolean };

export type ReadWindowAssembler = {
  push: (frame: ReadWindowFrame) => ReadWindowPushOutcome;
};

export function computeMaxReadWindowChunk(mtuSize: number): number {
  return Math.max(16, Math.min(READ_WINDOW_MAX_CHUNK_DATA, mtuSize - 12));
}

export function encodeReadWindowCommand(
  offset: number,
  windowLen: number,
  maxChunkBytes: number
): ArrayBuffer {
  const payloadLength = 10;
  const buffer = new ArrayBuffer(1 + 2 + payloadLength);
  const view = new DataView(buffer);
  view.setUint8(0, CMD_READ_WINDOW);
  view.setUint16(1, payloadLength, true);
  view.setUint32(3, offset >>> 0, true);
  view.setUint32(7, windowLen >>> 0, true);
  view.setUint16(11, maxChunkBytes & 0xffff, true);
  return buffer;
}

export function parseReadWindowFrame(payload: DataView): ReadWindowFrame {
  if (payload.byteLength === 0) {
    return { kind: "unsupported" };
  }
  if (payload.byteLength < READ_WINDOW_HDR_LEN) {
    return {
      kind: "malformed",
      reason: `READ_WINDOW_RSP too short: ${payload.byteLength} B`
    };
  }
  const offset = payload.getUint32(0, true);
  const flags = payload.getUint8(4);
  const dataLen = payload.getUint16(5, true);
  if (READ_WINDOW_HDR_LEN + dataLen !== payload.byteLength) {
    return {
      kind: "malformed",
      reason: `READ_WINDOW_RSP length mismatch: hdr+dataLen=${READ_WINDOW_HDR_LEN + dataLen} vs payload=${payload.byteLength}`
    };
  }
  // Copy slice so GATT notification buffer reuse cannot overwrite received bytes.
  const data = new Uint8Array(
    payload.buffer,
    payload.byteOffset + READ_WINDOW_HDR_LEN,
    dataLen
  ).slice();
  return { kind: "data", offset, flags, data };
}

export function createReadWindowAssembler(
  startOffset: number,
  requestedBytes: number
): ReadWindowAssembler {
  let expectedOffset = startOffset >>> 0;
  let totalReceived = 0;
  const chunks: Uint8Array[] = [];
  let finished = false;

  return {
    push(frame: ReadWindowFrame): ReadWindowPushOutcome {
      if (finished) {
        return { status: "error", message: "READ_WINDOW already finished" };
      }
      if (frame.kind === "unsupported") {
        finished = true;
        return { status: "unsupported" };
      }
      if (frame.kind === "malformed") {
        finished = true;
        return { status: "error", message: frame.reason };
      }

      if ((frame.flags & READ_WINDOW_FLAG_ERROR) !== 0) {
        finished = true;
        return {
          status: "error",
          message: `Device read error in READ_WINDOW at offset ${frame.offset}`
        };
      }

      if (frame.offset !== expectedOffset) {
        finished = true;
        return {
          status: "error",
          message: `READ_WINDOW offset mismatch: expected ${expectedOffset}, got ${frame.offset}`
        };
      }

      if (totalReceived + frame.data.byteLength > requestedBytes) {
        finished = true;
        return {
          status: "error",
          message: `READ_WINDOW overflow: received ${totalReceived + frame.data.byteLength} > requested ${requestedBytes}`
        };
      }

      if (frame.data.byteLength > 0) {
        chunks.push(frame.data);
        totalReceived += frame.data.byteLength;
        expectedOffset = (expectedOffset + frame.data.byteLength) >>> 0;
      }

      const isDone = (frame.flags & READ_WINDOW_FLAG_DONE) !== 0;
      if (!isDone) {
        if (frame.data.byteLength === 0) {
          finished = true;
          return {
            status: "error",
            message: `Empty non-terminal READ_WINDOW packet at offset ${frame.offset}`
          };
        }
        return {
          status: "more",
          receivedBytes: totalReceived,
          nextOffset: expectedOffset
        };
      }

      finished = true;
      const merged = new Uint8Array(totalReceived);
      let pos = 0;
      for (const chunk of chunks) {
        merged.set(chunk, pos);
        pos += chunk.byteLength;
      }
      return {
        status: "done",
        bytesRead: totalReceived,
        data: merged,
        eof: totalReceived < requestedBytes
      };
    }
  };
}

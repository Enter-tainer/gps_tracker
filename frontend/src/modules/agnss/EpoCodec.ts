import { constellationOf, EPO_RECORD_BYTES, validateEpoRecord, type EpoConstellationCode } from "./Lc76gEpoProcessor";

export const EPOC_MAGIC = new Uint8Array([0x45, 0x50, 0x43, 0x31]); // "EPC1"
export const EPOC_VERSION = 1;
export const EPOC_MAX_BLOCK_RECORDS = 64;
export const EPOC_BUF_BYTES = 4608;
export const BLOCK_FLAG_LZ4 = 0x01;
export const BLOCK_FLAG_RESET_PREV = 0x02;

const CONSTELLATION_TO_ID: Record<EpoConstellationCode, number> = {
  G: 0,
  R: 1,
  E: 2,
  C: 3
};

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

export function crc32Update(crc: number, data: Uint8Array): number {
  let c = (crc ^ 0xffffffff) >>> 0;
  for (let i = 0; i < data.length; i++) {
    c = (CRC32_TABLE[(c ^ data[i]) & 0xff] ^ (c >>> 8)) >>> 0;
  }
  return (c ^ 0xffffffff) >>> 0;
}

export function slotOf(constellationId: number, svid: number): number {
  if (constellationId === 0 && svid >= 1 && svid <= 32) return svid - 1;
  if (constellationId === 1 && svid >= 65 && svid <= 88) return svid - 65;
  if (constellationId === 2 && svid >= 101 && svid <= 136) return svid - 101;
  if (constellationId === 3 && svid >= 190 && svid <= 253) return svid - 190;
  throw new Error(`Invalid SVID ${svid} for constellation ${constellationId}`);
}

export function lz4CompressBlock(src: Uint8Array): Uint8Array {
  const n = src.length;
  const out: number[] = [];

  const emitLen = (len: number) => {
    let rem = len;
    while (rem >= 255) {
      out.push(255);
      rem -= 255;
    }
    out.push(rem);
  };

  if (n <= 12) {
    out.push(Math.min(n, 15) << 4);
    if (n >= 15) emitLen(n - 15);
    for (let k = 0; k < n; k++) out.push(src[k]);
    return new Uint8Array(out);
  }

  const HASH_BITS = 13;
  const HASH_SIZE = 1 << HASH_BITS;
  const head = new Int32Array(HASH_SIZE).fill(-1);
  const prev = new Int32Array(n).fill(-1);

  const hash4 = (idx: number): number => {
    const v =
      (src[idx] |
        (src[idx + 1] << 8) |
        (src[idx + 2] << 16) |
        (src[idx + 3] << 24)) >>>
      0;
    return ((Math.imul(v, 2654435761) >>> (32 - HASH_BITS)) & (HASH_SIZE - 1)) >>> 0;
  };

  const insertAt = (idx: number) => {
    const h = hash4(idx);
    prev[idx] = head[h];
    head[h] = idx;
  };

  let anchor = 0;
  let i = 0;
  const mfLimit = n - 12;
  const matchLimit = n - 5;

  while (i <= mfLimit) {
    const h = hash4(i);
    let cand = head[h];
    prev[i] = cand;
    head[h] = i;

    let bestPos = -1;
    let bestLen = 3;
    let steps = 0;
    while (cand >= 0 && steps < 16) {
      const dist = i - cand;
      if (dist <= 0 || dist > 65535) break;
      if (
        src[cand] === src[i] &&
        src[cand + 1] === src[i + 1] &&
        src[cand + 2] === src[i + 2] &&
        src[cand + 3] === src[i + 3]
      ) {
        let ml = 4;
        while (i + ml < matchLimit && src[cand + ml] === src[i + ml]) {
          ml++;
        }
        if (ml > bestLen) {
          bestLen = ml;
          bestPos = cand;
        }
      }
      cand = prev[cand];
      steps++;
    }

    if (bestPos >= 0) {
      const litLen = i - anchor;
      const mCode = bestLen - 4;
      out.push(((Math.min(litLen, 15) << 4) | Math.min(mCode, 15)) & 0xff);
      if (litLen >= 15) emitLen(litLen - 15);
      for (let k = anchor; k < i; k++) out.push(src[k]);

      const off = i - bestPos;
      out.push(off & 0xff, (off >>> 8) & 0xff);
      if (mCode >= 15) emitLen(mCode - 15);

      const endMatch = i + bestLen;
      for (let k = i + 1; k < endMatch && k <= mfLimit; k++) {
        insertAt(k);
      }
      i = endMatch;
      anchor = i;
    } else {
      i++;
    }
  }

  const tailLit = n - anchor;
  out.push((Math.min(tailLit, 15) << 4) & 0xff);
  if (tailLit >= 15) emitLen(tailLit - 15);
  for (let k = anchor; k < n; k++) out.push(src[k]);
  return new Uint8Array(out);
}

export function lz4DecompressBlock(src: Uint8Array, expectedLen: number): Uint8Array {
  const dst = new Uint8Array(expectedLen);
  let sp = 0;
  let dp = 0;

  while (sp < src.length) {
    const token = src[sp++];
    let litLen = token >>> 4;
    if (litLen === 15) {
      while (true) {
        if (sp >= src.length) throw new Error("LZ4 truncated literal length");
        const ext = src[sp++];
        litLen += ext;
        if (ext !== 255) break;
      }
    }
    if (sp + litLen > src.length || dp + litLen > expectedLen) {
      throw new Error("LZ4 literal out of bounds");
    }
    dst.set(src.subarray(sp, sp + litLen), dp);
    sp += litLen;
    dp += litLen;

    if (sp >= src.length) break;
    if (sp + 2 > src.length) throw new Error("LZ4 truncated match offset");
    const offset = src[sp] | (src[sp + 1] << 8);
    sp += 2;
    if (offset === 0 || offset > dp) throw new Error("LZ4 invalid match offset");

    let matchLen = (token & 0x0f) + 4;
    if ((token & 0x0f) === 15) {
      while (true) {
        if (sp >= src.length) throw new Error("LZ4 truncated match length");
        const ext = src[sp++];
        matchLen += ext;
        if (ext !== 255) break;
      }
    }
    if (dp + matchLen > expectedLen) {
      throw new Error("LZ4 match exceeds output buffer");
    }
    for (let k = 0; k < matchLen; k++) {
      dst[dp] = dst[dp - offset];
      dp++;
    }
  }

  if (dp !== expectedLen) {
    throw new Error(`LZ4 output length mismatch: ${dp} !== ${expectedLen}`);
  }
  return dst;
}

type SetGroup = {
  hour: number;
  items: { svid: number; body: Uint8Array; raw72: Uint8Array }[];
};

export function compressEpoToEpocV1(
  rawRecords: Uint8Array,
  maxBlockRecords = EPOC_MAX_BLOCK_RECORDS
): Uint8Array {
  if (rawRecords.byteLength === 0 || rawRecords.byteLength % EPO_RECORD_BYTES !== 0) {
    throw new Error(`Invalid raw EPO length: ${rawRecords.byteLength}`);
  }
  if (maxBlockRecords < 1 || maxBlockRecords > EPOC_MAX_BLOCK_RECORDS) {
    throw new Error(`Invalid maxBlockRecords: ${maxBlockRecords}`);
  }

  const view = new DataView(rawRecords.buffer, rawRecords.byteOffset, rawRecords.byteLength);
  const bySys: SetGroup[][] = [[], [], [], []];

  for (let off = 0; off < rawRecords.byteLength; off += EPO_RECORD_BYTES) {
    const info = validateEpoRecord(view, off);
    const sysCode = constellationOf(info.svid);
    if (!sysCode) {
      throw new Error(`Unsupported sentinel SVID ${info.svid} at offset ${off}`);
    }
    const sysId = CONSTELLATION_TO_ID[sysCode];
    const groups = bySys[sysId];
    const last = groups[groups.length - 1];
    const rec = {
      svid: info.svid,
      body: rawRecords.subarray(off + 4, off + 68),
      raw72: rawRecords.subarray(off, off + EPO_RECORD_BYTES)
    };
    if (!last || last.hour !== info.hour) {
      groups.push({ hour: info.hour, items: [rec] });
    } else {
      last.items.push(rec);
    }
  }

  const chunks: Uint8Array[] = [];
  const streamHdr = new Uint8Array(12);
  streamHdr.set(EPOC_MAGIC, 0);
  streamHdr[4] = EPOC_VERSION;
  streamHdr[5] = 0;
  const hdrDv = new DataView(streamHdr.buffer);
  hdrDv.setUint16(6, maxBlockRecords, true);
  hdrDv.setUint32(8, rawRecords.byteLength, true);
  chunks.push(streamHdr);

  let crc = 0;

  for (let sysId = 0; sysId < 4; sysId++) {
    const sets = bySys[sysId];
    if (sets.length === 0) continue;

    const prevValid = new Uint8Array(64);
    const prevBody = Array.from({ length: 64 }, () => new Uint8Array(64));

    let sIdx = 0;
    while (sIdx < sets.length) {
      const blockSets: SetGroup[] = [];
      let blockRecs = 0;
      let headerBytes = 1;

      while (sIdx < sets.length && blockSets.length < 255) {
        const candidate = sets[sIdx];
        const candRecs = candidate.items.length;
        if (candRecs > maxBlockRecords) {
          // Split oversize set across blocks so every block obeys <= maxBlockRecords.
          let itemOff = 0;
          if (blockSets.length > 0) break;
          while (itemOff < candRecs) {
            const take = Math.min(maxBlockRecords, candRecs - itemOff);
            blockSets.push({
              hour: candidate.hour,
              items: candidate.items.slice(itemOff, itemOff + take)
            });
            itemOff += take;
            break;
          }
          if (itemOff < candRecs) {
            sets[sIdx] = {
              hour: candidate.hour,
              items: candidate.items.slice(itemOff)
            };
          } else {
            sIdx++;
          }
          blockRecs = blockSets[0].items.length;
          headerBytes = 1 + 5 + blockRecs;
          break;
        }
        const nextRecs = blockRecs + candRecs;
        const nextHeaderBytes = headerBytes + 5 + candRecs;
        const nextPlainBytes = nextHeaderBytes + nextRecs * 64;
        if (blockSets.length > 0 && (nextRecs > maxBlockRecords || nextPlainBytes > EPOC_BUF_BYTES)) {
          break;
        }
        blockSets.push(candidate);
        blockRecs = nextRecs;
        headerBytes = nextHeaderBytes;
        sIdx++;
      }

      const plainLen = headerBytes + blockRecs * 64;
      const plain = new Uint8Array(plainLen);
      plain[0] = blockSets.length;
      let cursor = 1;
      const deltas: Uint8Array[] = [];

      for (const grp of blockSets) {
        const gDv = new DataView(plain.buffer, cursor, 5);
        gDv.setUint32(0, grp.hour, true);
        plain[cursor + 4] = grp.items.length;
        cursor += 5;
        for (const item of grp.items) {
          plain[cursor++] = item.svid;
          const slot = slotOf(sysId, item.svid);
          const d = new Uint8Array(64);
          if (prevValid[slot]) {
            const p = prevBody[slot];
            for (let b = 0; b < 64; b++) d[b] = item.body[b] ^ p[b];
          } else {
            d.set(item.body);
          }
          prevBody[slot].set(item.body);
          prevValid[slot] = 1;
          deltas.push(d);
          crc = crc32Update(crc, item.raw72);
        }
      }

      for (let b = 0; b < 64; b++) {
        const laneOff = cursor + b * blockRecs;
        for (let r = 0; r < blockRecs; r++) {
          plain[laneOff + r] = deltas[r][b];
        }
      }

      const lz4 = lz4CompressBlock(plain);
      const useLz4 = lz4.byteLength < plain.byteLength;
      const payload = useLz4 ? lz4 : plain;

      const blkHdr = new Uint8Array(6);
      blkHdr[0] = sysId;
      blkHdr[1] = useLz4 ? BLOCK_FLAG_LZ4 : 0;
      const blkDv = new DataView(blkHdr.buffer);
      blkDv.setUint16(2, plain.byteLength, true);
      blkDv.setUint16(4, payload.byteLength, true);
      chunks.push(blkHdr, payload);
    }
  }

  const trailer = new Uint8Array(4);
  new DataView(trailer.buffer).setUint32(0, crc >>> 0, true);
  chunks.push(trailer);

  const totalLen = chunks.reduce((acc, c) => acc + c.byteLength, 0);
  const out = new Uint8Array(totalLen);
  let pos = 0;
  for (const c of chunks) {
    out.set(c, pos);
    pos += c.byteLength;
  }
  return out;
}

export function decompressEpocV1(epocBytes: Uint8Array): Uint8Array {
  if (epocBytes.byteLength < 16) {
    throw new Error("EPOC stream too short");
  }
  for (let i = 0; i < 4; i++) {
    if (epocBytes[i] !== EPOC_MAGIC[i]) {
      throw new Error("Invalid EPOC magic");
    }
  }
  if (epocBytes[4] !== EPOC_VERSION || epocBytes[5] !== 0) {
    throw new Error("Unsupported EPOC header version or flags");
  }
  const hdrDv = new DataView(epocBytes.buffer, epocBytes.byteOffset, epocBytes.byteLength);
  const maxBlockRecs = hdrDv.getUint16(6, true);
  const expectedRawBytes = hdrDv.getUint32(8, true);
  if (
    maxBlockRecs < 1 ||
    maxBlockRecs > EPOC_MAX_BLOCK_RECORDS ||
    expectedRawBytes === 0 ||
    expectedRawBytes % EPO_RECORD_BYTES !== 0
  ) {
    throw new Error("Invalid EPOC stream header dimensions");
  }

  const out = new Uint8Array(expectedRawBytes);
  const prevValid = new Uint8Array(64);
  const prevBody = Array.from({ length: 64 }, () => new Uint8Array(64));
  let activeSys = -1;
  let pos = 12;
  let outOff = 0;
  let crc = 0;

  while (outOff < expectedRawBytes) {
    if (pos + 6 > epocBytes.byteLength) {
      throw new Error("Truncated EPOC block header");
    }
    const sysId = epocBytes[pos];
    const flags = epocBytes[pos + 1];
    const plainLen = hdrDv.getUint16(pos + 2, true);
    const compLen = hdrDv.getUint16(pos + 4, true);
    pos += 6;
    if (
      sysId > 3 ||
      (flags & ~(BLOCK_FLAG_LZ4 | BLOCK_FLAG_RESET_PREV)) !== 0 ||
      plainLen === 0 ||
      plainLen > EPOC_BUF_BYTES ||
      compLen === 0 ||
      compLen > EPOC_BUF_BYTES ||
      pos + compLen > epocBytes.byteLength
    ) {
      throw new Error("Invalid EPOC block header");
    }

    if (activeSys !== sysId || (flags & BLOCK_FLAG_RESET_PREV) !== 0) {
      prevValid.fill(0);
      activeSys = sysId;
    }

    const compSlice = epocBytes.subarray(pos, pos + compLen);
    pos += compLen;
    let plain: Uint8Array;
    if ((flags & BLOCK_FLAG_LZ4) !== 0) {
      plain = lz4DecompressBlock(compSlice, plainLen);
    } else {
      if (compLen !== plainLen) throw new Error("Uncompressed EPOC block size mismatch");
      plain = compSlice;
    }

    const pDv = new DataView(plain.buffer, plain.byteOffset, plain.byteLength);
    const numSets = plain[0];
    if (numSets === 0) throw new Error("Empty EPOC block");
    let cursor = 1;
    const recMeta: { hour: number; svid: number }[] = [];
    for (let s = 0; s < numSets; s++) {
      if (cursor + 5 > plainLen) throw new Error("Truncated EPOC set header");
      const hour = pDv.getUint32(cursor, true);
      const count = plain[cursor + 4];
      cursor += 5;
      if ((hour & 0xff000000) !== 0 || count === 0 || cursor + count > plainLen) {
        throw new Error("Invalid EPOC set header");
      }
      for (let i = 0; i < count; i++) {
        const svid = plain[cursor++];
        slotOf(sysId, svid);
        recMeta.push({ hour, svid });
      }
    }

    const m = recMeta.length;
    if (m === 0 || m > maxBlockRecs || cursor + m * 64 !== plainLen) {
      throw new Error("EPOC block record count mismatch");
    }

    for (let r = 0; r < m; r++) {
      if (outOff + EPO_RECORD_BYTES > expectedRawBytes) {
        throw new Error("Decoded EPOC records exceed expectedRawBytes");
      }
      const { hour, svid } = recMeta[r];
      const slot = slotOf(sysId, svid);
      const rec = out.subarray(outOff, outOff + EPO_RECORD_BYTES);
      const rDv = new DataView(out.buffer, out.byteOffset + outOff, EPO_RECORD_BYTES);
      const w0 = (((svid & 0xff) << 24) | (hour & 0x00ffffff)) >>> 0;
      rDv.setUint32(0, w0, true);

      const hasPrev = prevValid[slot] !== 0;
      const p = prevBody[slot];
      for (let b = 0; b < 64; b++) {
        const delta = plain[cursor + b * m + r];
        const val = hasPrev ? p[b] ^ delta : delta;
        p[b] = val;
        rec[4 + b] = val;
      }
      prevValid[slot] = 1;

      let xor = w0;
      for (let w = 1; w < 17; w++) {
        xor = (xor ^ rDv.getUint32(w * 4, true)) >>> 0;
      }
      rDv.setUint32(68, xor, true);
      crc = crc32Update(crc, rec);
      outOff += EPO_RECORD_BYTES;
    }
  }

  if (pos + 4 !== epocBytes.byteLength) {
    throw new Error("Invalid EPOC stream trailer length");
  }
  const storedCrc = hdrDv.getUint32(pos, true);
  if ((storedCrc >>> 0) !== (crc >>> 0)) {
    throw new Error(`EPOC CRC mismatch: 0x${storedCrc.toString(16)} !== 0x${crc.toString(16)}`);
  }
  return out;
}

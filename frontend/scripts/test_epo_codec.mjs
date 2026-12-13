import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";
import { build } from "esbuild";

const WORKSPACE_ROOT = path.resolve(import.meta.dirname, "..");

async function loadModules() {
  const entrySource = `
    export * from "./src/modules/agnss/EpoCodec.ts";
    export * from "./src/modules/agnss/Lc76gEpoProcessor.ts";
    export { createBleService } from "./src/services/bleService.ts";
  `;
  const result = await build({
    stdin: {
      contents: entrySource,
      resolveDir: WORKSPACE_ROOT,
      loader: "ts"
    },
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    define: {
      "import.meta.url": JSON.stringify("file:///mock/epoCodecTest.js")
    },
    sourcemap: false
  });
  const code = result.outputFiles[0].text;
  const req = createRequire(import.meta.url);
  const mod = { exports: {} };
  const fn = new Function("exports", "require", "module", code);
  fn(mod.exports, req, mod);
  return mod.exports;
}

const mods = await loadModules();
const {
  BLOCK_FLAG_LZ4,
  EPO_RECORD_BYTES,
  compressEpoToEpocV1,
  decompressEpocV1,
  lz4CompressBlock,
  lz4DecompressBlock,
  selectEpoProfile,
  validateEpoRecord,
  createBleService
} = mods;

function makeRecord(svid, hour, wordsFn) {
  const rec = new Uint8Array(EPO_RECORD_BYTES);
  const dv = new DataView(rec.buffer);
  const w0 = (((svid & 0xff) << 24) | (hour & 0x00ffffff)) >>> 0;
  dv.setUint32(0, w0, true);
  let xor = w0;
  for (let w = 1; w <= 16; w++) {
    const val = wordsFn(w) >>> 0;
    dv.setUint32(w * 4, val, true);
    xor = (xor ^ val) >>> 0;
  }
  dv.setUint32(68, xor, true);
  return rec;
}

function concatRecords(records) {
  const out = new Uint8Array(records.length * EPO_RECORD_BYTES);
  for (let i = 0; i < records.length; i++) {
    out.set(records[i], i * EPO_RECORD_BYTES);
  }
  return out;
}

test("EPOC v1 single record and multi-constellation 3d/14d round-trip", () => {
  const single = makeRecord(1, 411_264, (w) => 0x1020_3000 + w);
  const compSingle = compressEpoToEpocV1(single);
  const decSingle = decompressEpocV1(compSingle);
  assert.deepEqual(decSingle, single);

  // Interleaved hours with smooth per-SVID drift + non-6h gap (jumps +12h once)
  const recs = [];
  const baseHour = 411_000;
  const hourOffsets = [0, 6, 12, 24, 30, 36]; // non-6h jump at 12->24
  for (const hOff of hourOffsets) {
    const h = baseHour + hOff;
    for (const svid of [1, 2, 12, 32]) {
      recs.push(
        makeRecord(svid, h, (w) => {
          if (w === 15) return 0; // slow zero word
          return (svid * 0x0101_0000 + w * 0x1111 + hOff * 3) >>> 0;
        })
      );
    }
    for (const svid of [65, 70, 88]) {
      recs.push(makeRecord(svid, h, (w) => (svid * 0x0200_0001 + hOff * 5 + w) >>> 0));
    }
    for (const svid of [101, 115]) {
      recs.push(makeRecord(svid, h, (w) => (svid * 0x0300_0100 + hOff + w * 17) >>> 0));
    }
    for (const svid of [190, 210, 253]) {
      recs.push(makeRecord(svid, h, (w) => (svid * 0x0401_0003 + hOff * 2 + w) >>> 0));
    }
  }
  const raw = concatRecords(recs);
  const comp = compressEpoToEpocV1(raw);
  assert.ok(comp.byteLength < raw.byteLength * 0.65, `expected good ratio, got ${comp.byteLength}/${raw.byteLength}`);
  const dec = decompressEpocV1(comp);
  assert.equal(dec.byteLength, raw.byteLength);

  // Verify decoded records preserve exact per-constellation record sequence and W17 XOR checksum
  const dv = new DataView(dec.buffer);
  for (let off = 0; off < dec.byteLength; off += EPO_RECORD_BYTES) {
    validateEpoRecord(dv, off);
  }
  // Expected constellation order: G (24), R (18), E (12), C (18)
  const expectedBySys = [];
  for (const filterFn of [
    (sv) => sv <= 32,
    (sv) => sv >= 65 && sv <= 88,
    (sv) => sv >= 101 && sv <= 136,
    (sv) => sv >= 190 && sv <= 253
  ]) {
    for (const r of recs) {
      const sv = new DataView(r.buffer).getUint32(0, true) >>> 24;
      if (filterFn(sv)) expectedBySys.push(r);
    }
  }
  assert.deepEqual(dec, concatRecords(expectedBySys));
});

test("EPOC v1 incompressible random data triggers raw block fallback losslessly", () => {
  let state = 0x1234_5678;
  const nextU32 = () => {
    state ^= state << 13;
    state ^= state >>> 17;
    state ^= state << 5;
    return state >>> 0;
  };
  const recs = [];
  for (let svid = 1; svid <= 8; svid++) {
    recs.push(makeRecord(svid, 412_000, () => nextU32()));
  }
  const raw = concatRecords(recs);
  const comp = compressEpoToEpocV1(raw);
  // Expect at least one raw fallback block (blockFlags & BLOCK_FLAG_LZ4 === 0)
  assert.equal(comp[12 + 1] & BLOCK_FLAG_LZ4, 0);
  const dec = decompressEpocV1(comp);
  assert.deepEqual(dec, raw);
});

test("LZ4 overlapping match and EPOC corruption detection", () => {
  // Overlapping repeat pattern (`offset < match_len`, RLE-style expansion)
  const rle = new Uint8Array(256);
  for (let i = 0; i < rle.length; i++) rle[i] = i & 3;
  const lz4 = lz4CompressBlock(rle);
  assert.ok(lz4.byteLength < 30);
  assert.deepEqual(lz4DecompressBlock(lz4, rle.length), rle);

  const raw = concatRecords([
    makeRecord(1, 411_264, (w) => w * 13),
    makeRecord(2, 411_264, (w) => w * 29)
  ]);
  const comp = compressEpoToEpocV1(raw);

  const badMagic = comp.slice();
  badMagic[0] ^= 0xff;
  assert.throws(() => decompressEpocV1(badMagic), /Invalid EPOC magic/);

  const badCrc = comp.slice();
  badCrc[badCrc.length - 1] ^= 0x01;
  assert.throws(() => decompressEpocV1(badCrc), /CRC mismatch/);

  const truncated = comp.subarray(0, comp.length - 5);
  assert.throws(() => decompressEpocV1(truncated));
});

test("bleService uploads EPOC v1 compressed payload over Mux v2 CH_BULK_UP", async () => {
  const recs = [];
  for (let i = 0; i < 32; i++) {
    recs.push(makeRecord((i % 8) + 1, 411_000 + Math.floor(i / 8) * 6, (w) => 0x1000_0000 + w * 17 + i));
  }
  const raw = concatRecords(recs);
  const compressed = compressEpoToEpocV1(raw);

  const rxListeners = [];
  const receivedChunks = [];
  let startFlags = -1;
  let connected = true;

  const emit = (bytes) => {
    queueMicrotask(() => {
      if (!connected) return;
      const ev = { target: { value: new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength) } };
      for (const fn of rxListeners) fn(ev);
    });
  };

  const txChar = {
    async writeValueWithoutResponse(data) {
      const b = new Uint8Array(data);
      const ch = b[0] >> 4;
      const op = b[1];
      const seq = b[2];
      const payload = b.subarray(3);

      if (ch === 0 && op === 0x01) {
        // OP_HELLO -> CAP_EPOC_V1 (1 << 2)
        const rsp = new Uint8Array(12);
        const dv = new DataView(rsp.buffer);
        rsp[0] = (0 << 4) | 0x08;
        rsp[1] = 0x01;
        rsp[2] = seq;
        dv.setUint8(3, 2);
        dv.setUint16(4, 247, true);
        dv.setUint16(6, 244, true);
        dv.setUint32(8, 0x3f, true);
        emit(rsp);
      } else if (ch === 0 && op === 0x02) {
        // OP_SET_TELEMETRY
        emit(new Uint8Array([(0 << 4) | 0x08, 0x02, seq, payload[0], payload[1], 0]));
      } else if (ch === 2 && op === 0x01) {
        // UP_START
        startFlags = payload[1];
        const rsp = new Uint8Array(10);
        const dv = new DataView(rsp.buffer);
        rsp[0] = (2 << 4) | 0x08;
        rsp[1] = 0x01;
        rsp[2] = seq;
        dv.setUint32(3, 8192, true);
        dv.setUint16(7, 232, true);
        dv.setUint8(9, 1);
        emit(rsp);
      } else if (ch === 2 && op === 0x02) {
        // UP_DATA
        receivedChunks.push(payload.subarray(4).slice());
      } else if (ch === 2 && op === 0x04) {
        // UP_FINISH
        emit(new Uint8Array([(2 << 4) | 0x08, 0x04, seq]));
      }
    }
  };
  const rxChar = {
    async startNotifications() {},
    addEventListener(name, fn) {
      if (name === "characteristicvaluechanged") rxListeners.push(fn);
    }
  };
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      bluetooth: {
        async requestDevice() {
          return {
            name: "MGT GPS Tracker",
            addEventListener() {},
            gatt: {
              connected: true,
              disconnect() {
                connected = false;
              },
              async connect() {
                return this;
              },
              async getPrimaryService() {
                return {
                  async getCharacteristic(uuid) {
                    return uuid.startsWith("6e400002") ? txChar : rxChar;
                  }
                };
              }
            }
          };
        }
      }
    }
  });

  const ble = createBleService({ log() {}, success() {}, error() {} });
  await ble.connect();
  await ble.uploadAgnssStream({
    profileCode: 0,
    totalBytes: raw.byteLength,
    compressed: true,
    payload: compressed
  });
  assert.equal(startFlags & 0x04, 0x04); // UP_FLAG_COMPRESSED
  const totalWire = receivedChunks.reduce((a, c) => a + c.byteLength, 0);
  const wire = new Uint8Array(totalWire);
  let p = 0;
  for (const c of receivedChunks) {
    wire.set(c, p);
    p += c.byteLength;
  }
  assert.deepEqual(decompressEpocV1(wire), raw);
  ble.disconnect();
});

test("live /api/epo compression benchmark & lossless verification (when cached locally)", () => {
  const cachedPath = path.join(os.tmpdir(), "epo_bench.bin");
  if (!fs.existsSync(cachedPath)) {
    return;
  }
  const rawBundle = new Uint8Array(fs.readFileSync(cachedPath));
  const selected14d = selectEpoProfile(rawBundle, { version: 1, sources: [] }, "14d");
  const selected3d = selectEpoProfile(rawBundle, { version: 1, sources: [] }, "3d");

  const comp14d = compressEpoToEpocV1(selected14d.payload);
  const comp3d = compressEpoToEpocV1(selected3d.payload);

  const dec14d = decompressEpocV1(comp14d);
  const dec3d = decompressEpocV1(comp3d);
  assert.equal(dec14d.byteLength, selected14d.payload.byteLength);
  assert.equal(dec3d.byteLength, selected3d.payload.byteLength);
  assert.ok(comp14d.byteLength < selected14d.payload.byteLength * 0.6);
  assert.ok(comp3d.byteLength < selected3d.payload.byteLength * 0.65);

  // Verify decoded records preserve 100% identical constellation+hour+svid set membership
  const keySet = (buf) => {
    const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
    const map = new Map();
    for (let off = 0; off < buf.byteLength; off += EPO_RECORD_BYTES) {
      const w0 = dv.getUint32(off, true);
      map.set(w0 >>> 0, Buffer.from(buf.subarray(off, off + EPO_RECORD_BYTES)).toString("hex"));
    }
    return map;
  };
  assert.deepEqual(keySet(dec14d), keySet(selected14d.payload));
  assert.deepEqual(keySet(dec3d), keySet(selected3d.payload));

  console.log(
    `[Live EPOC v1] 14d: ${selected14d.payload.byteLength} B -> ${comp14d.byteLength} B (${((comp14d.byteLength * 100) / selected14d.payload.byteLength).toFixed(1)}%), 3d: ${selected3d.payload.byteLength} B -> ${comp3d.byteLength} B (${((comp3d.byteLength * 100) / selected3d.payload.byteLength).toFixed(1)}%)`
  );
});

import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { createRequire } from "node:module";
import { build } from "esbuild";

const WORKSPACE_ROOT = path.resolve(import.meta.dirname, "..");

async function loadFrontendModules() {
  const entrySource = `
    export * from "./src/services/bleMux.ts";
    export { createBleService } from "./src/services/bleService.ts";
    export { createFileService } from "./src/services/fileService.ts";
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
      "import.meta.url": JSON.stringify("file:///mock/wasmLoader.js")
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

const mods = await loadFrontendModules();
const {
  PROTO_VERSION,
  CH_RPC,
  CH_BULK_DOWN,
  CH_BULK_UP,
  CH_TELEM,
  FLAG_FIN,
  FLAG_ERR,
  FLAG_MORE,
  FLAG_RESP,
  CAP_BOARD_V2,
  CAP_LC76G_EPO,
  CAP_EPOC_V1,
  CAP_FINDMY,
  CAP_NMEA_TAP,
  CAP_GPSL0_DL,
  OP_HELLO,
  OP_SET_TELEMETRY,
  OP_GET_SYS_INFO,
  OP_LIST_DIR,
  OP_DELETE_FILE,
  OP_GPS_WAKEUP,
  OP_GET_AGNSS_INFO,
  OP_WRITE_FINDMY_KEYS,
  OP_READ_FINDMY_KEYS,
  DOWN_OPEN,
  DOWN_CREDIT,
  DOWN_DATA,
  DOWN_ABORT,
  UP_START,
  UP_DATA,
  UP_CREDIT,
  UP_FINISH,
  UP_ABORT,
  TELEM_SYS_INFO,
  TELEM_NMEA,
  ERR_NOT_FOUND,
  ERR_OFFSET_MISMATCH,
  encodeFrame,
  decodeFrame,
  createBleService,
  createFileService
} = mods;

function createMockLogger() {
  const logs = [];
  const errors = [];
  return {
    logs,
    errors,
    log(msg) {
      logs.push(msg);
    },
    success(msg) {
      logs.push(msg);
    },
    error(msg) {
      errors.push(msg);
    }
  };
}

function makePatternBytes(length) {
  const out = new Uint8Array(length);
  for (let i = 0; i < length; i++) {
    out[i] = (i * 41 + (i >> 3) + 7) & 0xff;
  }
  return out;
}

function makeSysInfoBytes(second = 12, gpsState = 3, batteryPercent = 84) {
  const out = new Uint8Array(63);
  const view = new DataView(out.buffer);
  view.setUint8(0, 2); // version
  view.setFloat64(1, 30.9074, true);
  view.setFloat64(9, 101.0, true);
  view.setFloat32(17, 3600, true);
  view.setUint32(21, 12, true);
  view.setFloat32(25, 0.8, true);
  view.setFloat32(29, 4.2, true);
  view.setFloat32(33, 90.0, true);
  view.setUint16(37, 2026, true);
  view.setUint8(39, 12);
  view.setUint8(40, 13);
  view.setUint8(41, 22);
  view.setUint8(42, 30);
  view.setUint8(43, second & 0xff);
  view.setUint8(44, 1);
  view.setUint8(45, 1);
  view.setFloat32(46, 3.92, true);
  view.setUint8(50, gpsState);
  view.setUint16(51, 0, true);
  view.setUint8(53, batteryPercent);
  view.setUint8(54, 1);
  view.setFloat32(55, 24.5, true);
  view.setFloat32(59, Number.NaN, true);
  return out;
}

/**
 * Full Mux v2 Mock Peripheral with:
 * - configurable ATT_MTU (23, 185, 247)
 * - shared non-zero-offset backing buffer overwrite (catches aliasing bugs)
 * - strict concurrent-write detector (throws GATT operation already in progress if JS overlaps writes!)
 * - full RPC, fragmented RPC, multi-frame packed LIST_DIR, sliding-credit BULK_DOWN, BULK_UP, and TELEM push
 */
function createMockMuxDevice({
  attMtu = 247,
  files = new Map(),
  dirEntries = [],
  reuseSharedBuffer = true
} = {}) {
  const maxPayload = Math.min(Math.max(20, attMtu - 3), 244);
  const notifyListeners = new Set();
  const disconnectListeners = new Set();
  const sharedScratch = new Uint8Array(512);
  let writeInProgress = false;
  let connected = false;

  // Device state
  let telemetryConfig = { sysinfoIntervalDs: 0, nmeaMask: 0, nmeaWakeS: 0 };
  let storedFindMyKeys = null;
  let rpcFragBuf = [];
  let rpcFragMeta = null;

  let activeDown = null;
  let downTimer = null;

  let activeUp = null;
  let upReceivedChunks = [];
  let upReceivedBytes = new Uint8Array(0);

  function emitNotify(rawPacket) {
    if (!connected) return;
    assert.ok(
      rawPacket.byteLength <= maxPayload,
      `device packet ${rawPacket.byteLength} exceeds maxPayload ${maxPayload}`
    );
    let dv;
    if (reuseSharedBuffer) {
      const byteOffset = 17;
      sharedScratch.set(rawPacket, byteOffset);
      dv = new DataView(sharedScratch.buffer, byteOffset, rawPacket.byteLength);
    } else {
      dv = new DataView(rawPacket.buffer, rawPacket.byteOffset, rawPacket.byteLength);
    }
    const event = { target: { value: dv } };
    for (const fn of notifyListeners) fn(event);
    if (reuseSharedBuffer) {
      sharedScratch.fill(0xff, 17, 17 + rawPacket.byteLength);
    }
  }

  function emitRpcPayload(op, seq, data) {
    const cap = maxPayload - 3;
    if (data.byteLength <= cap) {
      emitNotify(encodeFrame(CH_RPC, FLAG_RESP, op, seq, data));
      return;
    }
    for (let off = 0; off < data.byteLength; off += cap) {
      const end = Math.min(off + cap, data.byteLength);
      const flags = end < data.byteLength ? FLAG_RESP | FLAG_MORE : FLAG_RESP;
      emitNotify(encodeFrame(CH_RPC, flags, op, seq, data.subarray(off, end)));
    }
  }

  function pumpDownload() {
    if (!activeDown || !connected) return;
    if (downTimer) return;
    downTimer = setTimeout(() => {
      downTimer = null;
      if (!activeDown || !connected) return;
      const dl = activeDown;
      if (dl.aborted) {
        activeDown = null;
        emitNotify(encodeFrame(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, dl.xferId));
        return;
      }
      if (dl.offset >= dl.data.byteLength) {
        const body = new Uint8Array(4);
        new DataView(body.buffer).setUint32(0, dl.offset >>> 0, true);
        emitNotify(encodeFrame(CH_BULK_DOWN, FLAG_FIN, DOWN_DATA, dl.xferId, body));
        activeDown = null;
        return;
      }
      const chunkCap = Math.max(1, maxPayload - 7);
      let burst = 0;
      while (dl.credit > 0 && dl.offset < dl.data.byteLength && burst < 8) {
        const take = Math.min(chunkCap, dl.credit, dl.data.byteLength - dl.offset);
        const isFin = dl.offset + take >= dl.data.byteLength;
        const body = new Uint8Array(4 + take);
        new DataView(body.buffer).setUint32(0, dl.offset >>> 0, true);
        body.set(dl.data.subarray(dl.offset, dl.offset + take), 4);
        emitNotify(encodeFrame(CH_BULK_DOWN, isFin ? FLAG_FIN : 0, DOWN_DATA, dl.xferId, body));
        dl.offset += take;
        dl.credit -= take;
        burst += 1;
        if (isFin) {
          activeDown = null;
          return;
        }
      }
      if (activeDown && activeDown.credit > 0) {
        pumpDownload();
      }
    }, 0);
  }

  function handleIncomingPacket(bytes) {
    assert.ok(bytes.byteLength <= maxPayload, `host write ${bytes.byteLength} > maxPayload ${maxPayload}`);
    const frame = decodeFrame(new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength));
    assert.ok(frame, "valid mux frame");

    if (frame.ch === CH_RPC) {
      if ((frame.flags & FLAG_MORE) !== 0) {
        if (!rpcFragMeta || rpcFragMeta.op !== frame.op || rpcFragMeta.seq !== frame.seq) {
          rpcFragBuf = [];
          rpcFragMeta = { op: frame.op, seq: frame.seq };
        }
        rpcFragBuf.push(frame.payload);
        return;
      }
      let fullPayload = frame.payload;
      if (rpcFragMeta && rpcFragMeta.op === frame.op && rpcFragMeta.seq === frame.seq) {
        rpcFragBuf.push(frame.payload);
        const total = rpcFragBuf.reduce((a, b) => a + b.byteLength, 0);
        fullPayload = new Uint8Array(total);
        let p = 0;
        for (const c of rpcFragBuf) {
          fullPayload.set(c, p);
          p += c.byteLength;
        }
        rpcFragBuf = [];
        rpcFragMeta = null;
      }

      setTimeout(() => {
        if (!connected) return;
        switch (frame.op) {
          case OP_HELLO: {
            const rsp = new Uint8Array(9);
            const dv = new DataView(rsp.buffer);
            dv.setUint8(0, PROTO_VERSION);
            dv.setUint16(1, attMtu, true);
            dv.setUint16(3, maxPayload, true);
            dv.setUint32(
              5,
              CAP_BOARD_V2 | CAP_LC76G_EPO | CAP_EPOC_V1 | CAP_FINDMY | CAP_NMEA_TAP | CAP_GPSL0_DL,
              true
            );
            emitRpcPayload(OP_HELLO, frame.seq, rsp);
            break;
          }
          case OP_SET_TELEMETRY: {
            const dv = new DataView(fullPayload.buffer, fullPayload.byteOffset, fullPayload.byteLength);
            telemetryConfig = {
              sysinfoIntervalDs: dv.getUint8(0),
              nmeaMask: dv.getUint8(1),
              nmeaWakeS: dv.getUint16(2, true)
            };
            emitRpcPayload(
              OP_SET_TELEMETRY,
              frame.seq,
              new Uint8Array([
                telemetryConfig.sysinfoIntervalDs,
                telemetryConfig.nmeaMask,
                telemetryConfig.nmeaMask !== 0 && telemetryConfig.nmeaWakeS > 0 ? 1 : 0
              ])
            );
            break;
          }
          case OP_GET_SYS_INFO:
            emitRpcPayload(OP_GET_SYS_INFO, frame.seq, makeSysInfoBytes(frame.seq % 60, 3, 84));
            break;
          case OP_LIST_DIR: {
            const enc = new TextEncoder();
            const cap = maxPayload - 3;
            let cur = [];
            let curLen = 0;
            const flush = (more) => {
              const buf = new Uint8Array(curLen);
              let pos = 0;
              for (const item of cur) {
                buf.set(item, pos);
                pos += item.byteLength;
              }
              emitNotify(
                encodeFrame(CH_RPC, more ? FLAG_RESP | FLAG_MORE : FLAG_RESP, OP_LIST_DIR, frame.seq, buf)
              );
              cur = [];
              curLen = 0;
            };
            for (const entry of dirEntries) {
              const nb = enc.encode(entry.name);
              const ebuf = new Uint8Array(2 + nb.byteLength + (entry.isDir ? 0 : 4));
              ebuf[0] = entry.isDir ? 1 : 0;
              ebuf[1] = nb.byteLength;
              ebuf.set(nb, 2);
              if (!entry.isDir) {
                new DataView(ebuf.buffer).setUint32(2 + nb.byteLength, entry.size >>> 0, true);
              }
              if (curLen > 0 && curLen + ebuf.byteLength > cap) {
                flush(true);
              }
              cur.push(ebuf);
              curLen += ebuf.byteLength;
            }
            flush(false);
            break;
          }
          case OP_DELETE_FILE:
          case OP_GPS_WAKEUP:
            emitRpcPayload(frame.op, frame.seq, new Uint8Array(0));
            break;
          case OP_GET_AGNSS_INFO: {
            const rsp = new Uint8Array(24);
            const dv = new DataView(rsp.buffer);
            rsp[0] = 2; // version v2
            rsp[1] = 1; // LC76G
            rsp[2] = 3; // VERIFIED_OK
            dv.setUint16(8, 12, true); // gps sets
            dv.setUint16(10, 12, true); // glo sets
            dv.setUint16(12, 12, true); // gal sets
            dv.setUint16(14, 12, true); // bds sets
            dv.setUint32(16, 1796558400, true); // startUtc
            dv.setUint32(20, 1796817600, true); // expiresUtc
            emitRpcPayload(OP_GET_AGNSS_INFO, frame.seq, rsp);
            break;
          }
          case OP_WRITE_FINDMY_KEYS:
            storedFindMyKeys = fullPayload.slice();
            emitRpcPayload(OP_WRITE_FINDMY_KEYS, frame.seq, new Uint8Array(0));
            break;
          case OP_READ_FINDMY_KEYS:
            if (storedFindMyKeys) {
              emitRpcPayload(OP_READ_FINDMY_KEYS, frame.seq, storedFindMyKeys);
            } else {
              emitNotify(encodeFrame(CH_RPC, FLAG_RESP | FLAG_ERR, OP_READ_FINDMY_KEYS, frame.seq, new Uint8Array([ERR_NOT_FOUND])));
            }
            break;
        }
      }, 0);
      return;
    }

    if (frame.ch === CH_BULK_DOWN) {
      if (frame.op === DOWN_OPEN) {
        const dv = new DataView(frame.payload.buffer, frame.payload.byteOffset, frame.payload.byteLength);
        const flags = dv.getUint8(0);
        const startOffset = dv.getUint32(1, true);
        const initCredit = dv.getUint32(5, true);
        const filePath = new TextDecoder().decode(frame.payload.subarray(9));
        const data = files.get(filePath);
        if (!data) {
          setTimeout(() => {
            emitNotify(
              encodeFrame(CH_BULK_DOWN, FLAG_RESP | FLAG_ERR, DOWN_OPEN, frame.seq, new Uint8Array([ERR_NOT_FOUND]))
            );
          }, 0);
          return;
        }
        const rsp = new Uint8Array(5);
        new DataView(rsp.buffer).setUint32(0, data.byteLength >>> 0, true);
        rsp[4] = flags;
        activeDown = {
          xferId: frame.seq,
          data,
          offset: Math.min(startOffset, data.byteLength),
          credit: initCredit,
          aborted: false
        };
        setTimeout(() => {
          emitNotify(encodeFrame(CH_BULK_DOWN, FLAG_RESP, DOWN_OPEN, frame.seq, rsp));
          pumpDownload();
        }, 0);
        return;
      }
      if (frame.op === DOWN_CREDIT) {
        if (activeDown && activeDown.xferId === frame.seq && !activeDown.aborted) {
          const add = new DataView(frame.payload.buffer, frame.payload.byteOffset, 4).getUint32(0, true);
          activeDown.credit += add;
          pumpDownload();
        }
        return;
      }
      if (frame.op === DOWN_ABORT) {
        if (activeDown && activeDown.xferId === frame.seq) {
          activeDown.aborted = true;
          pumpDownload();
        } else {
          setTimeout(() => {
            emitNotify(encodeFrame(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, frame.seq));
          }, 0);
        }
        return;
      }
    }

    if (frame.ch === CH_BULK_UP) {
      if (frame.op === UP_START) {
        activeUp = {
          xferId: frame.seq,
          expectedOffset: 0,
          unacked: 0
        };
        upReceivedChunks = [];
        const rsp = new Uint8Array(7);
        const dv = new DataView(rsp.buffer);
        dv.setUint32(0, 8192, true);
        dv.setUint16(4, Math.min(232, maxPayload - 7), true);
        dv.setUint8(6, 0);
        setTimeout(() => {
          emitNotify(encodeFrame(CH_BULK_UP, FLAG_RESP, UP_START, frame.seq, rsp));
        }, 0);
        return;
      }
      if (frame.op === UP_DATA && activeUp && activeUp.xferId === frame.seq) {
        const dv = new DataView(frame.payload.buffer, frame.payload.byteOffset, frame.payload.byteLength);
        const offset = dv.getUint32(0, true);
        const chunk = frame.payload.subarray(4);
        if (offset !== activeUp.expectedOffset) {
          emitNotify(
            encodeFrame(CH_BULK_UP, FLAG_ERR, UP_CREDIT, frame.seq, new Uint8Array([ERR_OFFSET_MISMATCH]))
          );
          return;
        }
        upReceivedChunks.push(chunk.slice());
        activeUp.expectedOffset += chunk.byteLength;
        activeUp.unacked += chunk.byteLength;
        if (activeUp.unacked >= 4096) {
          const grant = activeUp.unacked;
          activeUp.unacked = 0;
          const cred = new Uint8Array(8);
          const cdv = new DataView(cred.buffer);
          cdv.setUint32(0, activeUp.expectedOffset >>> 0, true);
          cdv.setUint32(4, grant >>> 0, true);
          setTimeout(() => {
            emitNotify(encodeFrame(CH_BULK_UP, 0, UP_CREDIT, frame.seq, cred));
          }, 0);
        }
        return;
      }
      if (frame.op === UP_FINISH && activeUp && activeUp.xferId === frame.seq) {
        const total = upReceivedChunks.reduce((a, b) => a + b.byteLength, 0);
        upReceivedBytes = new Uint8Array(total);
        let p = 0;
        for (const c of upReceivedChunks) {
          upReceivedBytes.set(c, p);
          p += c.byteLength;
        }
        activeUp = null;
        setTimeout(() => {
          emitNotify(encodeFrame(CH_BULK_UP, FLAG_RESP, UP_FINISH, frame.seq));
        }, 0);
        return;
      }
      if (frame.op === UP_ABORT) {
        activeUp = null;
        setTimeout(() => {
          emitNotify(encodeFrame(CH_BULK_UP, FLAG_RESP, UP_ABORT, frame.seq));
        }, 0);
      }
    }
  }

  const txChar = {
    async writeValueWithoutResponse(buf) {
      if (writeInProgress) {
        throw new Error("GATT operation already in progress");
      }
      writeInProgress = true;
      await Promise.resolve();
      const copy = new Uint8Array(buf).slice();
      writeInProgress = false;
      handleIncomingPacket(copy);
    }
  };

  const rxChar = {
    async startNotifications() {},
    addEventListener(name, fn) {
      if (name === "characteristicvaluechanged") notifyListeners.add(fn);
    }
  };

  const gattServer = {
    connected: false,
    async connect() {
      connected = true;
      gattServer.connected = true;
      return gattServer;
    },
    disconnect() {
      connected = false;
      gattServer.connected = false;
      for (const fn of disconnectListeners) fn();
    },
    async getPrimaryService(uuid) {
      assert.equal(uuid, "6e400001-b5a3-f393-e0a9-e50e24dcca9e");
      return {
        async getCharacteristic(cuuid) {
          if (cuuid === "6e400002-b5a3-f393-e0a9-e50e24dcca9e") return txChar;
          if (cuuid === "6e400003-b5a3-f393-e0a9-e50e24dcca9e") return rxChar;
          throw new Error(`Unknown characteristic ${cuuid}`);
        }
      };
    }
  };

  const mockDevice = {
    name: "MGT GPS Tracker",
    id: "mock-id",
    gatt: gattServer,
    addEventListener(name, fn) {
      if (name === "gattserverdisconnected") disconnectListeners.add(fn);
    }
  };

  return {
    install() {
      Object.defineProperty(globalThis, "navigator", {
        configurable: true,
        value: {
          bluetooth: {
            async requestDevice(opts) {
              // Confirm no optionalServices / GpsDiagService needed anymore!
              assert.equal(opts.optionalServices, undefined);
              return mockDevice;
            }
          }
        }
      });
    },
    getTelemetryConfig: () => telemetryConfig,
    getUploadedBytes: () => upReceivedBytes,
    getUploadedChunks: () => upReceivedChunks,
    pushSysInfo(second = 33, gpsState = 3, batteryPercent = 91) {
      const data = makeSysInfoBytes(second, gpsState, batteryPercent);
      const cap = maxPayload - 3;
      for (let off = 0; off < data.byteLength; off += cap) {
        const end = Math.min(off + cap, data.byteLength);
        const flags = end < data.byteLength ? FLAG_MORE : 0;
        emitNotify(encodeFrame(CH_TELEM, flags, TELEM_SYS_INFO, 0, data.subarray(off, end)));
      }
    },
    pushNmea(line) {
      const bytes = new TextEncoder().encode(line);
      const cap = maxPayload - 3;
      for (let off = 0; off < bytes.byteLength; off += cap) {
        emitNotify(encodeFrame(CH_TELEM, 0, TELEM_NMEA, 0, bytes.subarray(off, Math.min(off + cap, bytes.byteLength))));
      }
    },
    injectStaleDownFrame(staleXferId) {
      const body = new Uint8Array(12);
      emitNotify(encodeFrame(CH_BULK_DOWN, 0, DOWN_DATA, staleXferId, body));
    }
  };
}

test("connect handshakes real MTU (23, 185, 247), arms default telemetry, and handles fragmented RPC + telemetry", async () => {
  for (const attMtu of [23, 185, 247]) {
    const mock = createMockMuxDevice({ attMtu });
    mock.install();
    const logger = createMockLogger();
    const ble = createBleService(logger);

    const sysInfos = [];
    const nmeaLines = [];
    ble.onSysInfo((i) => sysInfos.push(i));
    ble.onNmeaStream((l) => nmeaLines.push(l));

    assert.equal(await ble.connect(), true);
    assert.equal(ble.getMtuSize(), attMtu);
    assert.deepEqual(mock.getTelemetryConfig(), {
      sysinfoIntervalDs: 10,
      nmeaMask: 0x17,
      nmeaWakeS: 0
    });

    // Fragmented 68-byte FindMy write & read even at MTU=23!
    const keys = makePatternBytes(68);
    assert.deepEqual(await ble.writeFindMyKeys(keys), { success: true });
    const dumped = await ble.readFindMyKeys();
    assert.equal(dumped.success, true);
    assert.deepEqual(dumped.keys, keys);

    // Fragmented SysInfo + chunked NMEA telemetry push even at MTU=23!
    mock.pushSysInfo(45, 3, 92);
    mock.pushNmea("$GPGSV,1,1,02,02,67,229,45,05,41,192,41*00\r\n");
    assert.equal(sysInfos.length, 1);
    assert.equal(sysInfos[0].second, 45);
    assert.equal(sysInfos[0].batteryPercent, 92);
    assert.deepEqual(nmeaLines, ["$GPGSV,1,1,02,02,67,229,45,05,41,192,41*00"]);

    ble.disconnect();
  }
});

test("telemetry demand pauses 1 Hz SysInfo/NMEA on hidden or non-live tabs and resumes", async () => {
  const mock = createMockMuxDevice({ attMtu: 247 });
  mock.install();
  const logger = createMockLogger();
  const ble = createBleService(logger);

  assert.equal(await ble.connect(), true);
  assert.deepEqual(mock.getTelemetryConfig(), {
    sysinfoIntervalDs: 10,
    nmeaMask: 0x17,
    nmeaWakeS: 0
  });

  try {
    // Browser tab hidden / app backgrounded.
    await ble.updateTelemetryDemand({ appInForeground: false });
    assert.deepEqual(mock.getTelemetryConfig(), {
      sysinfoIntervalDs: 0,
      nmeaMask: 0,
      nmeaWakeS: 0
    });

    // Visible again, but on a non-live tab (upload / Find My / logs).
    await ble.updateTelemetryDemand({ appInForeground: true, liveTabVisible: false });
    assert.deepEqual(mock.getTelemetryConfig(), {
      sysinfoIntervalDs: 0,
      nmeaMask: 0,
      nmeaWakeS: 0
    });

    // Back on the BLE dashboard or GNSS signal tab.
    await ble.updateTelemetryDemand({ appInForeground: true, liveTabVisible: true });
    assert.deepEqual(mock.getTelemetryConfig(), {
      sysinfoIntervalDs: 10,
      nmeaMask: 0x17,
      nmeaWakeS: 0
    });
  } finally {
    ble.disconnect();
  }
});

test("telemetry demand is remembered across connect and never wakes GPS", async () => {
  const mock = createMockMuxDevice({ attMtu: 247 });
  mock.install();
  const logger = createMockLogger();
  const ble = createBleService(logger);

  // Page is on /map or a non-live tab when the device connects.
  await ble.updateTelemetryDemand({ appInForeground: true, liveTabVisible: false });
  assert.equal(await ble.connect(), true);
  assert.deepEqual(mock.getTelemetryConfig(), {
    sysinfoIntervalDs: 0,
    nmeaMask: 0,
    nmeaWakeS: 0
  });

  try {
    await ble.updateTelemetryDemand({ liveTabVisible: true });
    assert.deepEqual(mock.getTelemetryConfig(), {
      sysinfoIntervalDs: 10,
      nmeaMask: 0x17,
      nmeaWakeS: 0
    });
  } finally {
    ble.disconnect();
  }
});

test("zero deadlocks under 20 concurrent RPCs + 128 KiB download + live SysInfo & NMEA push", async () => {
  const bigFile = makePatternBytes(128 * 1024 + 333);
  const dirEntries = Array.from({ length: 40 }, (_, i) => ({
    name: `202612${String(i).padStart(2, "0")}.gpz`,
    isDir: i === 0,
    size: i === 0 ? 0 : 1000 + i * 77
  }));

  const mock = createMockMuxDevice({
    attMtu: 185, // iOS CoreBluetooth typical MTU
    files: new Map([["/big.gpz", bigFile]]),
    dirEntries,
    reuseSharedBuffer: true
  });
  mock.install();

  const logger = createMockLogger();
  const ble = createBleService(logger);
  const fileSvc = createFileService(ble, logger);

  let telemSysCount = 0;
  let telemNmeaCount = 0;
  ble.onSysInfo(() => {
    telemSysCount += 1;
  });
  ble.onNmeaStream(() => {
    telemNmeaCount += 1;
  });

  assert.equal(await ble.connect(), true);

  // Blast telemetry continuously during concurrent RPCs + download!
  const telemTimer = setInterval(() => {
    mock.pushSysInfo(11, 3, 80);
    mock.pushNmea("$GNGGA,120000.00,3054.4440,N,10100.0000,E,1,12,0.8,3600.0,M,0.0,M,,*00\r\n");
  }, 2);

  try {
    const [downloaded, listed, ...rpcs] = await Promise.all([
      fileSvc.downloadRawBuffer("/big.gpz", "big.gpz", bigFile.byteLength, { preferCompressed: false }),
      fileSvc.listDirectory("/"),
      ...Array.from({ length: 10 }, () => ble.getSysInfo()),
      ...Array.from({ length: 5 }, () => ble.getAgnssInfo()),
      ...Array.from({ length: 5 }, () => ble.triggerGpsWakeup())
    ]);

    assert.deepEqual(new Uint8Array(downloaded), bigFile);
    assert.equal(listed.length, 40);
    assert.equal(listed[0].type, 1);
    assert.equal(listed[39].name, "20261239.gpz");
    assert.equal(rpcs.length, 20);
    assert.ok(telemSysCount > 0, "SysInfo telemetry received concurrently");
    assert.ok(telemNmeaCount > 0, "NMEA telemetry received concurrently");
  } finally {
    clearInterval(telemTimer);
    ble.disconnect();
  }
});

test("mid-download abort ignores stale xferId frames and allows clean immediate restart", async () => {
  const fileA = makePatternBytes(64 * 1024);
  const fileB = makePatternBytes(12 * 1024);
  const mock = createMockMuxDevice({
    attMtu: 247,
    files: new Map([
      ["/a.gpz", fileA],
      ["/b.gpz", fileB]
    ])
  });
  mock.install();

  const logger = createMockLogger();
  const ble = createBleService(logger);
  assert.equal(await ble.connect(), true);

  let abortedOnce = false;
  await assert.rejects(
    () =>
      ble.downloadFileStream("/a.gpz", {
        onProgress: (recv) => {
          if (!abortedOnce && recv >= 1000) {
            abortedOnce = true;
            void ble.abortDownload();
          }
        }
      }),
    /aborted/i
  );

  // Inject a stale xferId=1 frame right before starting xferId=2 -> must be ignored!
  mock.injectStaleDownFrame(1);
  const resB = await ble.downloadFileStream("/b.gpz");
  assert.deepEqual(resB.data, fileB);

  const info = await ble.getAgnssInfo();
  assert.equal(info.version, 2);
  assert.equal(info.verifiedSets.gps, 12);
  assert.equal(info.startUtc, 1796558400);
  assert.equal(info.expiresUtc, 1796817600);

  ble.disconnect();
});

test("credit-based uploadAgnssStream handles both 64 KiB contiguous EPO and 40 discrete CASIC messages", async () => {
  const mock = createMockMuxDevice({ attMtu: 185 });
  mock.install();
  const logger = createMockLogger();
  const ble = createBleService(logger);
  assert.equal(await ble.connect(), true);

  // 1. Contiguous 64 KiB EPO buffer
  const epo = makePatternBytes(64 * 1024);
  let lastProgress = 0;
  await ble.uploadAgnssStream({
    profileCode: 1,
    totalBytes: epo.byteLength,
    payload: epo,
    onProgress: (sent) => {
      lastProgress = sent;
    }
  });
  assert.equal(lastProgress, epo.byteLength);
  assert.deepEqual(mock.getUploadedBytes(), epo);

  // 2. 40 discrete CASIC messages
  const msgs = Array.from({ length: 40 }, (_, i) => makePatternBytes(72 + (i % 40)));
  await ble.uploadAgnssStream({
    profileCode: 0,
    totalBytes: msgs.reduce((a, m) => a + m.byteLength, 0),
    payload: msgs
  });
  assert.equal(mock.getUploadedChunks().length, 40);
  assert.deepEqual(mock.getUploadedChunks()[17], msgs[17]);

  const info = await ble.getAgnssInfo();
  assert.equal(info.version, 2);
  assert.equal(info.verifiedSets.gps, 12);
  assert.equal(info.startUtc, 1796558400);
  assert.equal(info.expiresUtc, 1796817600);

  ble.disconnect();
});

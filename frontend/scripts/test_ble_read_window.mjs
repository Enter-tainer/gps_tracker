import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { createRequire } from "node:module";
import { build } from "esbuild";

const WORKSPACE_ROOT = path.resolve(import.meta.dirname, "..");

async function loadFrontendModules() {
  const entrySource = `
    export * from "./src/services/bleReadWindow.ts";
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
  CMD_READ_WINDOW,
  READ_WINDOW_FLAG_DONE,
  READ_WINDOW_FLAG_ERROR,
  computeMaxReadWindowChunk,
  encodeReadWindowCommand,
  parseReadWindowFrame,
  createReadWindowAssembler,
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

function encodeEnvelope(payload) {
  const buf = new ArrayBuffer(2 + payload.byteLength);
  const view = new DataView(buf);
  view.setUint16(0, payload.byteLength, true);
  new Uint8Array(buf, 2).set(payload);
  return new Uint8Array(buf);
}

function encodeWindowFramePacket(offset, flags, slice) {
  const payload = new Uint8Array(7 + slice.byteLength);
  const view = new DataView(payload.buffer);
  view.setUint32(0, offset >>> 0, true);
  view.setUint8(4, flags);
  view.setUint16(5, slice.byteLength, true);
  payload.set(slice, 7);
  return encodeEnvelope(payload);
}

/**
 * Simulates the Nordic NUS GATT server with configurable:
 * - MTU size (affects max Notify packet size and dataView byteOffset testing)
 * - legacyMode: returns 0-byte payload to 0x11
 * - reuseSharedBuffer: copies notifications into a shared non-zero-offset backing ArrayBuffer
 *   and overwrites it with 0xFF right after dispatching the event (catches buffer aliasing bugs!)
 * - dropPacketPredicate / errorAtOffset / disconnectAfterWindows hooks
 */
function createMockBleEnv(filesMap, opts = {}) {
  let mtu = opts.mtu ?? 247;
  let connected = false;
  let openedFile = null;
  const cmdHistory = [];
  const rxListeners = new Map();
  const deviceListeners = new Map();

  // Optional shared backing buffer with non-zero byteOffset to verify DataView.byteOffset & .slice()
  const sharedRaw = new Uint8Array(512);
  const sharedOffset = opts.nonZeroByteOffset ? 17 : 0;

  function emitRxPacket(pktBytes) {
    queueMicrotask(() => {
      if (!connected) return;
      const listeners = rxListeners.get("characteristicvaluechanged") ?? [];
      let value;
      if (opts.reuseSharedBuffer || opts.nonZeroByteOffset) {
        sharedRaw.fill(0xcc);
        sharedRaw.set(pktBytes, sharedOffset);
        value = new DataView(sharedRaw.buffer, sharedOffset, pktBytes.byteLength);
      } else {
        value = new DataView(pktBytes.buffer, pktBytes.byteOffset, pktBytes.byteLength);
      }
      const ev = { target: { value } };
      for (const fn of listeners) fn(ev);
      if (opts.reuseSharedBuffer) {
        sharedRaw.fill(0xff);
      }
    });
  }

  let rxBuf = new Uint8Array(0);
  let windowCalls = 0;

  function processIncomingBytes(bytes) {
    const merged = new Uint8Array(rxBuf.byteLength + bytes.byteLength);
    merged.set(rxBuf, 0);
    merged.set(bytes, rxBuf.byteLength);
    rxBuf = merged;

    while (rxBuf.byteLength >= 3) {
      const cmdId = rxBuf[0];
      const payloadLen = rxBuf[1] | (rxBuf[2] << 8);
      if (rxBuf.byteLength < 3 + payloadLen) break;
      const payload = rxBuf.subarray(3, 3 + payloadLen);
      rxBuf = rxBuf.subarray(3 + payloadLen);
      handleCommand(cmdId, payload);
    }
  }

  function handleCommand(cmdId, payload) {
    cmdHistory.push(cmdId);
    const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);

    if (cmdId === 0x02 || cmdId === 0x0f) {
      // OPEN_FILE / OPEN_FILE_COMPRESSED
      const pathLen = payload[0];
      const filePath = new TextDecoder().decode(payload.subarray(1, 1 + pathLen));
      const data =
        cmdId === 0x0f && opts.compressedMap?.has(filePath)
          ? opts.compressedMap.get(filePath)
          : filesMap.get(filePath);
      if (!data) {
        emitRxPacket(encodeEnvelope(new Uint8Array(0)));
        return;
      }
      openedFile = data;
      const rsp = new Uint8Array(4);
      new DataView(rsp.buffer).setUint32(0, data.byteLength, true);
      emitRxPacket(encodeEnvelope(rsp));
      return;
    }

    if (cmdId === 0x04) {
      // CLOSE_FILE
      openedFile = null;
      emitRxPacket(encodeEnvelope(new Uint8Array(0)));
      return;
    }

    if (cmdId === 0x03) {
      // READ_CHUNK
      if (!openedFile || payload.byteLength < 6) {
        emitRxPacket(encodeEnvelope(new Uint8Array([0, 0])));
        return;
      }
      const offset = dv.getUint32(0, true);
      const maxAttData = Math.min(240, Math.max(1, mtu - 7));
      const want = Math.min(dv.getUint16(4, true), maxAttData);
      const avail = offset < openedFile.byteLength ? Math.min(want, openedFile.byteLength - offset) : 0;
      const rsp = new Uint8Array(2 + avail);
      new DataView(rsp.buffer).setUint16(0, avail, true);
      if (avail > 0) {
        rsp.set(openedFile.subarray(offset, offset + avail), 2);
      }
      emitRxPacket(encodeEnvelope(rsp));
      return;
    }

    if (cmdId === CMD_READ_WINDOW) {
      windowCalls += 1;
      if (opts.legacyMode) {
        emitRxPacket(encodeEnvelope(new Uint8Array(0)));
        return;
      }
      if (!openedFile || payload.byteLength < 10) {
        emitRxPacket(encodeWindowFramePacket(0, READ_WINDOW_FLAG_DONE | READ_WINDOW_FLAG_ERROR, new Uint8Array(0)));
        return;
      }
      const startOffset = dv.getUint32(0, true);
      const winLen = dv.getUint32(4, true);
      const reqMaxChunk = dv.getUint16(8, true) || 235;
      const attCap = Math.max(1, mtu - 12);
      const chunkCap = Math.min(reqMaxChunk, attCap, 235);

      const endOffset = Math.min(openedFile.byteLength, startOffset + winLen);
      const totalToSend = Math.max(0, endOffset - startOffset);

      if (opts.errorAtOffset !== undefined && startOffset <= opts.errorAtOffset && endOffset > opts.errorAtOffset) {
        // Send packets up to errorAtOffset then send ERROR|DONE
        let pos = startOffset;
        while (pos < opts.errorAtOffset) {
          const take = Math.min(chunkCap, opts.errorAtOffset - pos);
          emitRxPacket(encodeWindowFramePacket(pos, 0, openedFile.subarray(pos, pos + take)));
          pos += take;
        }
        emitRxPacket(encodeWindowFramePacket(pos, READ_WINDOW_FLAG_DONE | READ_WINDOW_FLAG_ERROR, new Uint8Array(0)));
        return;
      }

      if (totalToSend === 0) {
        emitRxPacket(encodeWindowFramePacket(startOffset, READ_WINDOW_FLAG_DONE, new Uint8Array(0)));
        return;
      }

      let pos = startOffset;
      let pktIdx = 0;
      while (pos < endOffset) {
        const take = Math.min(chunkCap, endOffset - pos);
        const isLast = pos + take === endOffset;
        if (opts.disconnectAfterPacket !== undefined && pktIdx === opts.disconnectAfterPacket) {
          opts.disconnectAfterPacket = undefined; // trigger once
          queueMicrotask(() => mockDevice.gatt.disconnect());
          return;
        }
        const shouldDrop = opts.shouldDropPacket?.(windowCalls, pktIdx, pos) ?? false;
        if (!shouldDrop) {
          emitRxPacket(
            encodeWindowFramePacket(
              pos,
              isLast ? READ_WINDOW_FLAG_DONE : 0,
              openedFile.subarray(pos, pos + take)
            )
          );
        }
        pos += take;
        pktIdx += 1;
      }
      return;
    }

    if (opts.onCustomCommand) {
      const handled = opts.onCustomCommand(cmdId, payload, dv, emitRxPacket, encodeEnvelope);
      if (handled) return;
    }

    emitRxPacket(encodeEnvelope(new Uint8Array(0)));
  }

  const txChar = {
    async writeValueWithoutResponse(data) {
      processIncomingBytes(new Uint8Array(data));
    }
  };

  const rxChar = {
    async startNotifications() {},
    addEventListener(name, fn) {
      if (!rxListeners.has(name)) rxListeners.set(name, []);
      rxListeners.get(name).push(fn);
    }
  };

  const mockService = {
    async getCharacteristic(uuid) {
      if (uuid.startsWith("6e400002")) return txChar;
      if (uuid.startsWith("6e400003")) return rxChar;
      throw new Error(`Unknown characteristic ${uuid}`);
    }
  };

  const mockDevice = {
    id: "mock-gps",
    name: "MGT GPS Tracker",
    addEventListener(name, fn) {
      if (!deviceListeners.has(name)) deviceListeners.set(name, []);
      deviceListeners.get(name).push(fn);
    },
    gatt: {
      get connected() {
        return connected;
      },
      get mtu() {
        return mtu;
      },
      async connect() {
        connected = true;
        rxBuf = new Uint8Array(0);
        return {
          get mtu() {
            return mtu;
          },
          async getPrimaryService() {
            return mockService;
          }
        };
      },
      disconnect() {
        if (!connected) return;
        connected = false;
        const listeners = deviceListeners.get("gattserverdisconnected") ?? [];
        for (const fn of listeners) fn({});
      }
    }
  };

  Object.defineProperty(globalThis.navigator, "bluetooth", {
    value: {
      async requestDevice() {
        return mockDevice;
      }
    },
    configurable: true,
    writable: true
  });

  return {
    cmdHistory,
    setMtu(v) {
      mtu = v;
    },
    mockDevice
  };
}

test("bleReadWindow codec & assembler reject malformed, gap, overflow, and aliasing", () => {
  const cmd = new DataView(encodeReadWindowCommand(0x10203040, 8192, 235));
  assert.equal(cmd.getUint8(0), CMD_READ_WINDOW);
  assert.equal(cmd.getUint16(1, true), 10);
  assert.equal(cmd.getUint32(3, true), 0x10203040);
  assert.equal(cmd.getUint32(7, true), 8192);
  assert.equal(cmd.getUint16(11, true), 235);

  assert.deepEqual(parseReadWindowFrame(new DataView(new ArrayBuffer(0))), { kind: "unsupported" });
  assert.equal(parseReadWindowFrame(new DataView(new ArrayBuffer(6))).kind, "malformed");

  // Shared non-zero-byteOffset DataView buffer mutation test
  const backing = new Uint8Array(64);
  const srcBytes = new Uint8Array([10, 20, 30, 40]);
  backing.set([0x40, 0x00, 0x00, 0x00, READ_WINDOW_FLAG_DONE, 4, 0, ...srcBytes], 5);
  const frame = parseReadWindowFrame(new DataView(backing.buffer, 5, 7 + 4));
  backing.fill(0xff); // mutate original backing buffer!
  assert.equal(frame.kind, "data");
  assert.deepEqual(Array.from(frame.data), [10, 20, 30, 40]);

  // Gap detection
  const asm = createReadWindowAssembler(100, 500);
  assert.equal(
    asm.push({ kind: "data", offset: 100, flags: 0, data: new Uint8Array(10) }).status,
    "more"
  );
  const gapRes = asm.push({ kind: "data", offset: 120, flags: 0, data: new Uint8Array(10) });
  assert.equal(gapRes.status, "error");
  assert.match(gapRes.message, /offset mismatch/);

  // Overflow detection
  const asm2 = createReadWindowAssembler(0, 5);
  assert.equal(
    asm2.push({ kind: "data", offset: 0, flags: READ_WINDOW_FLAG_DONE, data: new Uint8Array(6) }).status,
    "error"
  );
});

test("e2e READ_WINDOW downloads multi-window, tiny, and empty files byte-exact", async () => {
  const files = new Map([
    ["/16k.bin", makePatternBytes(16384)],
    ["/20k.bin", makePatternBytes(20000)],
    ["/tiny.bin", makePatternBytes(50)],
    ["/empty.bin", new Uint8Array(0)]
  ]);
  const env = createMockBleEnv(files, {
    mtu: 247,
    reuseSharedBuffer: true,
    nonZeroByteOffset: true
  });
  const logger = createMockLogger();
  const ble = createBleService(logger);
  const fsSvc = createFileService(ble, logger);

  assert.equal(await ble.connect(), true);

  for (const [filePath, expected] of files.entries()) {
    const startIdx = env.cmdHistory.length;
    const raw = await fsSvc.downloadRawBuffer(filePath, filePath.slice(1), expected.byteLength, {
      preferCompressed: false
    });
    assert.deepEqual(new Uint8Array(raw), expected, `mismatch for ${filePath}`);
    const cmds = env.cmdHistory.slice(startIdx);
    assert.equal(cmds[0], 0x02); // OPEN_FILE
    assert.equal(cmds[cmds.length - 1], 0x04); // CLOSE_FILE
    if (expected.byteLength === 20000) {
      // 20000 B across 16384 B windows => only 2 READ_WINDOW commands!
      const rwCount = cmds.filter((c) => c === CMD_READ_WINDOW).length;
      assert.equal(rwCount, 2);
    }
  }
  ble.disconnect();
});

test("e2e automatic fallback to READ_CHUNK on legacy firmware", async () => {
  const expected = makePatternBytes(3000);
  const files = new Map([["/legacy.bin", expected]]);
  const env = createMockBleEnv(files, { mtu: 247, legacyMode: true, reuseSharedBuffer: true });
  const logger = createMockLogger();
  const ble = createBleService(logger);
  const fsSvc = createFileService(ble, logger);

  await ble.connect();
  const raw = await fsSvc.downloadRawBuffer("/legacy.bin", "legacy.bin", expected.byteLength, {
    preferCompressed: false
  });
  assert.deepEqual(new Uint8Array(raw), expected);

  // Only probed 0x11 once, then stayed on 0x03 for all remaining chunks (even on second file!).
  assert.equal(env.cmdHistory.filter((c) => c === CMD_READ_WINDOW).length, 1);
  assert.ok(env.cmdHistory.filter((c) => c === 0x03).length > 5);

  const beforeSecond = env.cmdHistory.length;
  await fsSvc.downloadRawBuffer("/legacy.bin", "legacy.bin", expected.byteLength, {
    preferCompressed: false
  });
  assert.equal(
    env.cmdHistory.slice(beforeSecond).filter((c) => c === CMD_READ_WINDOW).length,
    0
  );
  ble.disconnect();
});

test("e2e transient dropped Notify packet mid-window triggers retry and recovers cleanly", async () => {
  const expected = makePatternBytes(20000);
  const files = new Map([["/drop.bin", expected]]);
  let droppedOnce = false;
  const env = createMockBleEnv(files, {
    mtu: 247,
    shouldDropPacket(winCall, pktIdx) {
      if (!droppedOnce && winCall === 1 && pktIdx === 5) {
        droppedOnce = true;
        return true;
      }
      return false;
    }
  });
  const logger = createMockLogger();
  const ble = createBleService(logger);
  const fsSvc = createFileService(ble, logger);

  await ble.connect();
  const raw = await fsSvc.downloadRawBuffer("/drop.bin", "drop.bin", expected.byteLength, {
    preferCompressed: false
  });
  assert.equal(droppedOnce, true);
  assert.deepEqual(new Uint8Array(raw), expected);
  // Window 1 ran twice (dropped + retry) + Window 2 ran once = 3 READ_WINDOW commands
  assert.equal(env.cmdHistory.filter((c) => c === CMD_READ_WINDOW).length, 3);
  ble.disconnect();
});

test("e2e mid-transfer ERROR or disconnect preserves partial cache and resumes cleanly on reconnect", async () => {
  const expected = makePatternBytes(24000);
  const files = new Map([["/resume.bin", expected]]);
  const env = createMockBleEnv(files, {
    mtu: 247,
    disconnectAfterPacket: 10 // disconnect inside first 16 KiB window, or we'll test after 1 window
  });
  // Actually let's succeed window 1 (16384 B), then fail during window 2 by arming error on offset >= 16384!
  const logger = createMockLogger();
  const ble = createBleService(logger);
  const fsSvc = createFileService(ble, logger);

  // Use errorAtOffset at 17000 first: window 1 (0..16384) succeeds, window 2 fails after retry -> partialDownloads saves 16384 B!
  const env2 = createMockBleEnv(files, { mtu: 247, errorAtOffset: 17000 });
  await ble.connect();
  await assert.rejects(() =>
    fsSvc.downloadRawBuffer("/resume.bin", "resume.bin", expected.byteLength, {
      preferCompressed: false
    })
  );
  ble.disconnect();

  // Reconnect with clean flash (errorAtOffset cleared) -> should probe header36 at 0 then READ_WINDOW from 16384!
  const envClean = createMockBleEnv(files, { mtu: 185, reuseSharedBuffer: true });
  await ble.connect();
  const resumed = await fsSvc.downloadRawBuffer("/resume.bin", "resume.bin", expected.byteLength, {
    preferCompressed: false
  });
  assert.deepEqual(new Uint8Array(resumed), expected);
  // Resumed via 36-byte header probe (0x03) + a single remaining READ_WINDOW (0x11) for 16384..24000!
  assert.equal(envClean.cmdHistory.filter((c) => c === 0x03).length, 1);
  assert.equal(envClean.cmdHistory.filter((c) => c === CMD_READ_WINDOW).length, 1);
  assert.ok(logger.logs.some((l) => l.includes("Resuming resume.bin from 16384 / 24000 bytes")));
  ble.disconnect();
  void env;
  void env2;
});

test("e2e works under minimum BLE MTU = 23 and disconnect mid-window rejects cleanly", async () => {
  const expected = makePatternBytes(400);
  const files = new Map([["/mtu23.bin", expected]]);
  const env = createMockBleEnv(files, { mtu: 23, reuseSharedBuffer: true });
  const logger = createMockLogger();
  const ble = createBleService(logger);
  const fsSvc = createFileService(ble, logger);

  assert.equal(computeMaxReadWindowChunk(23), 16);
  await ble.connect();
  const raw = await fsSvc.downloadRawBuffer("/mtu23.bin", "mtu23.bin", expected.byteLength, {
    preferCompressed: false
  });
  assert.deepEqual(new Uint8Array(raw), expected);
  ble.disconnect();

  // Mid-window disconnect rejects cleanly without hanging timers
  const big = makePatternBytes(10000);
  createMockBleEnv(new Map([["/dc.bin", big]]), { mtu: 247, disconnectAfterPacket: 4 });
  await ble.connect();
  await assert.rejects(
    () => fsSvc.downloadRawBuffer("/dc.bin", "dc.bin", big.byteLength, { preferCompressed: false }),
    /Device disconnected/
  );
  assert.equal(ble.isConnected(), false);
  void env;
});

test("e2e OPEN_FILE_COMPRESSED (0x0F) composes seamlessly with READ_WINDOW (0x11)", async () => {
  const gpzOrigSize = 65536;
  const compressed = makePatternBytes(20000);
  const env = createMockBleEnv(new Map(), {
    mtu: 247,
    compressedMap: new Map([["/20261206.gpz", compressed]]),
    reuseSharedBuffer: true
  });
  const logger = createMockLogger();
  const ble = createBleService(logger);
  const fsSvc = createFileService(ble, logger);

  await ble.connect();
  const out = await fsSvc.downloadRawBuffer("/20261206.gpz", "20261206.gpz", gpzOrigSize);
  assert.deepEqual(new Uint8Array(out), compressed);
  assert.equal(env.cmdHistory[0], 0x0f);
  assert.equal(env.cmdHistory.filter((c) => c === CMD_READ_WINDOW).length, 2);
  ble.disconnect();
});

test("e2e AGNSS pipelined write negotiation, NO_ACK chunks, and legacy fallback", async () => {
  const receivedChunks = [];
  let agnssPipelined = false;
  let agnssTotal = 0;

  const envPipelined = createMockBleEnv(new Map(), {
    mtu: 247,
    onCustomCommand(cmdId, payload, dv, emitRxPacket, encodeEnvelope) {
      if (cmdId === 0x07) {
        const wantPipe = payload.byteLength >= 26 && (payload[1] & 0x04) !== 0;
        agnssPipelined = wantPipe;
        agnssTotal = 0;
        receivedChunks.length = 0;
        const rsp = new Uint8Array(4);
        rsp[0] = 0;
        rsp[1] = 16;
        new DataView(rsp.buffer).setUint16(2, 128, true);
        emitRxPacket(encodeEnvelope(rsp));
        return true;
      }
      if (cmdId === 0x08) {
        const rawSize = dv.getUint16(0, true);
        const noAck = agnssPipelined && (rawSize & 0x8000) !== 0;
        const size = rawSize & 0x7fff;
        receivedChunks.push({ noAck, data: new Uint8Array(payload.subarray(2, 2 + size)) });
        agnssTotal += size;
        if (!noAck) {
          const rsp = new Uint8Array(5);
          rsp[0] = 0;
          new DataView(rsp.buffer).setUint32(1, agnssTotal, true);
          emitRxPacket(encodeEnvelope(rsp));
        }
        return true;
      }
      if (cmdId === 0x09) {
        emitRxPacket(encodeEnvelope(new Uint8Array(0)));
        return true;
      }
      return false;
    }
  });

  const logger = createMockLogger();
  const ble = createBleService(logger);
  await ble.connect();

  const startRes = await ble.startAgnssWrite({ profileCode: 0, totalBytes: 82 * 16, pipelined: true });
  assert.deepEqual(startRes, {
    pipelined: true,
    compressed: false,
    maxWindowChunks: 16,
    maxChunkBytes: 128
  });

  let expectedBytes = 0;
  for (let i = 0; i < 15; i++) {
    const msg = new Uint8Array(82).fill(i + 1);
    await ble.writeAgnssChunkNoAck(msg, true);
    expectedBytes += msg.byteLength;
  }
  const tailMsg = new Uint8Array(66).fill(0xaa);
  const ack = await ble.writeAgnssChunk(tailMsg, true);
  expectedBytes += tailMsg.byteLength;
  assert.equal(ack.receivedBytes, expectedBytes);
  await ble.endAgnssWrite();

  assert.equal(receivedChunks.length, 16);
  assert.equal(receivedChunks.filter((c) => c.noAck).length, 15);
  assert.equal(receivedChunks[15].noAck, false);
  ble.disconnect();

  // Legacy empty-ACK fallback (pipelined: false)
  const envLegacy = createMockBleEnv(new Map(), {
    mtu: 247,
    onCustomCommand(cmdId, _payload, _dv, emitRxPacket, encodeEnvelope) {
      if (cmdId === 0x07) {
        emitRxPacket(encodeEnvelope(new Uint8Array(0)));
        return true;
      }
      return false;
    }
  });
  await ble.connect();
  const legacyRes = await ble.startAgnssWrite({ profileCode: 0, totalBytes: 164, pipelined: true });
  assert.equal(legacyRes.pipelined, false);
  ble.disconnect();
  void envPipelined;
  void envLegacy;
});

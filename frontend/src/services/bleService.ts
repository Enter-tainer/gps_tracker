import { CONSTANTS } from "../constants";
import type { Logger } from "../hooks/useLogger";
import type {
  AgnssInfo,
  BulkDownloadOptions,
  BulkDownloadResult,
  BulkUploadOptions,
  DisplayBrightnessMode,
  FileEntry,
  HelloInfo,
  SysInfo,
  TelemetryDemand,
  TelemetryConfig,
  TelemetryStatus,
  TrackProfile
} from "../types/ble";
import {
  CAP_DISPLAY_BRIGHTNESS,
  CAP_NMEA_TAP,
  CAP_TRACK_PROFILE,
  CH_BULK_DOWN,
  CH_BULK_UP,
  CH_RPC,
  CH_TELEM,
  DEFAULT_DOWN_CREDIT_BYTES,
  DOWN_ABORT,
  DOWN_CREDIT,
  DOWN_CREDIT_REFILL_THRESHOLD,
  DOWN_DATA,
  DOWN_OPEN,
  ERR_ABORTED,
  FLAG_ERR,
  FLAG_FIN,
  FLAG_MORE,
  FLAG_RESP,
  MAX_GATT_PAYLOAD,
  OP_DELETE_FILE,
  OP_GET_AGNSS_INFO,
  OP_GET_BRIGHTNESS,
  OP_GET_FINDMY_STATUS,
  OP_GET_PROFILE,
  OP_GET_SYS_INFO,
  OP_GPS_KEEP_ALIVE,
  OP_GPS_WAKEUP,
  OP_HELLO,
  OP_LIST_DIR,
  OP_READ_FINDMY_KEYS,
  OP_SET_BRIGHTNESS,
  OP_SET_PROFILE,
  OP_SET_TELEMETRY,
  OP_WRITE_FINDMY_KEYS,
  PROTO_VERSION,
  TELEM_NMEA,
  TELEM_SYS_INFO,
  UP_ABORT,
  UP_CREDIT,
  UP_DATA,
  UP_FINISH,
  UP_START,
  concatChunks,
  decodeFrame,
  encodeDownCreditPayload,
  encodeDownOpenPayload,
  encodeFrame,
  encodeRpcFrames,
  encodeTelemetryPayload,
  encodeUpDataPayload,
  encodeUpStartPayload,
  errorCodeName,
  parseAgnssInfoPayload,
  parseDirEntries,
  parseDownDataPayload,
  parseDownOpenResp,
  parseHelloPayload,
  parseSysInfoPayload,
  parseTelemetryStatus,
  parseUpCreditPayload,
  parseUpStartResp,
  type DecodedFrame
} from "./bleMux";

type ConnectionChangedCallback = (isConnected: boolean, deviceName?: string) => void;

type PendingRpc = {
  op: number;
  fragments: Uint8Array[];
  timer: ReturnType<typeof setTimeout>;
  resolve: (payload: Uint8Array) => void;
  reject: (err: Error) => void;
};

type ActiveDownload = {
  xferId: number;
  expectedOffset: number;
  totalSize: number;
  opened: boolean;
  bytesSinceCredit: number;
  chunks: Uint8Array[];
  onMeta?: (totalSize: number, actualFlags: number) => void;
  onProgress?: (receivedBytes: number, totalSize: number) => void;
  watchdog: ReturnType<typeof setTimeout> | null;
  resetWatchdog: () => void;
  resolveOpen?: (meta: { totalSize: number; actualFlags: number }) => void;
  rejectOpen?: (err: Error) => void;
  resolveDone: (res: BulkDownloadResult) => void;
  rejectDone: (err: Error) => void;
  abortPromise?: { resolve: () => void; reject: (err: Error) => void; timer: ReturnType<typeof setTimeout> };
};

type ActiveUpload = {
  xferId: number;
  credit: number;
  ackedOffset: number;
  error: Error | null;
  waiters: Array<() => void>;
  startPromise?: {
    resolve: (res: { initialCredit: number; maxChunkBytes: number; compressed: boolean }) => void;
    reject: (err: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  };
  finishPromise?: {
    resolve: () => void;
    reject: (err: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  };
  abortPromise?: {
    resolve: () => void;
    reject: (err: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  };
};

export function createBleService(logger: Logger) {
  let bleDevice: BluetoothDevice | null = null;
  let txCharacteristic: BluetoothRemoteGATTCharacteristic | null = null;
  let rxCharacteristic: BluetoothRemoteGATTCharacteristic | null = null;
  let isConnected = false;

  let mtuSize: number = CONSTANTS.DEFAULT_MTU_SIZE;
  let maxPayload: number = 20;
  let capabilities = 0;
  let telemetryStatus: TelemetryStatus | null = null;
  let telemetryDemand = {
    appInForeground: true,
    liveTabVisible: true
  };
  let telemetrySyncChain: Promise<void> = Promise.resolve();

  let connectionChangedCallback: ConnectionChangedCallback | null = null;
  const sysInfoListeners = new Set<(info: SysInfo) => void>();
  const nmeaListeners = new Set<(line: string) => void>();

  // Monotonic non-zero sequence / transfer IDs (1..=255).
  let nextRpcSeq = 1;
  let nextXferId = 1;
  const allocSeq = () => {
    const s = nextRpcSeq;
    nextRpcSeq = (nextRpcSeq % 255) + 1;
    return s;
  };
  const allocXferId = () => {
    const id = nextXferId;
    nextXferId = (nextXferId % 255) + 1;
    return id;
  };

  // Thin GATT write serializer: guards ONLY raw writeValueWithoutResponse (<1 ms),
  // NEVER held while awaiting device replies -> impossible to re-entrant deadlock.
  let writeChain: Promise<void> = Promise.resolve();

  const pendingRpc = new Map<number, PendingRpc>();
  let activeDownload: ActiveDownload | null = null;
  let activeUpload: ActiveUpload | null = null;

  let telemSysInfoFrags: Uint8Array[] = [];
  let nmeaLineBuffer = "";

  function rawWrite(bytes: Uint8Array): Promise<void> {
    if (!txCharacteristic || !isConnected) {
      return Promise.reject(new Error("Not connected"));
    }
    const ch = txCharacteristic;
    const buf = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
    const p = writeChain.then(async () => {
      if (!isConnected || txCharacteristic !== ch) {
        throw new Error("Disconnected during write");
      }
      if ("writeValueWithoutResponse" in ch && typeof ch.writeValueWithoutResponse === "function") {
        await ch.writeValueWithoutResponse(buf);
      } else {
        await ch.writeValue(buf);
      }
    });
    writeChain = p.catch(() => {});
    return p;
  }

  function resetAllState(reason: string) {
    isConnected = false;
    txCharacteristic = null;
    rxCharacteristic = null;
    bleDevice = null;
    mtuSize = CONSTANTS.DEFAULT_MTU_SIZE;
    maxPayload = 20;
    capabilities = 0;
    telemetryStatus = null;
    telemSysInfoFrags = [];
    nmeaLineBuffer = "";
    writeChain = Promise.resolve();

    const err = new Error(reason);
    for (const [, p] of pendingRpc) {
      clearTimeout(p.timer);
      p.reject(err);
    }
    pendingRpc.clear();

    if (activeDownload) {
      const dl = activeDownload;
      activeDownload = null;
      if (dl.watchdog) clearTimeout(dl.watchdog);
      dl.rejectOpen?.(err);
      dl.rejectDone(err);
      if (dl.abortPromise) {
        clearTimeout(dl.abortPromise.timer);
        dl.abortPromise.reject(err);
      }
    }

    if (activeUpload) {
      const up = activeUpload;
      activeUpload = null;
      up.error = err;
      for (const w of up.waiters) w();
      up.waiters = [];
      if (up.startPromise) {
        clearTimeout(up.startPromise.timer);
        up.startPromise.reject(err);
      }
      if (up.finishPromise) {
        clearTimeout(up.finishPromise.timer);
        up.finishPromise.reject(err);
      }
      if (up.abortPromise) {
        clearTimeout(up.abortPromise.timer);
        up.abortPromise.reject(err);
      }
    }
  }

  function onDisconnected() {
    logger.log("Device disconnected.");
    resetAllState("Device disconnected");
    connectionChangedCallback?.(false);
  }

  function handleNotify(event: Event) {
    const target = event.target as BluetoothRemoteGATTCharacteristic;
    const value = target.value;
    if (!value) return;

    const frame = decodeFrame(value);
    if (!frame) return;

    switch (frame.ch) {
      case CH_TELEM:
        handleTelemFrame(frame);
        break;
      case CH_RPC:
        handleRpcFrame(frame);
        break;
      case CH_BULK_DOWN:
        handleBulkDownFrame(frame);
        break;
      case CH_BULK_UP:
        handleBulkUpFrame(frame);
        break;
      default:
        break;
    }
  }

  function handleTelemFrame(frame: DecodedFrame) {
    if (frame.op === TELEM_SYS_INFO) {
      telemSysInfoFrags.push(frame.payload);
      if ((frame.flags & FLAG_MORE) !== 0) {
        if (telemSysInfoFrags.length > 16) telemSysInfoFrags = [];
        return;
      }
      const full = concatChunks(telemSysInfoFrags);
      telemSysInfoFrags = [];
      try {
        const info = parseSysInfoPayload(full);
        for (const listener of sysInfoListeners) listener(info);
      } catch (e) {
        logger.error(`Malformed TELEM_SYS_INFO: ${e}`);
      }
      return;
    }

    if (frame.op === TELEM_NMEA) {
      nmeaLineBuffer += new TextDecoder().decode(frame.payload);
      let nl = nmeaLineBuffer.indexOf("\n");
      while (nl >= 0) {
        const line = nmeaLineBuffer.slice(0, nl).replace(/\r$/, "");
        nmeaLineBuffer = nmeaLineBuffer.slice(nl + 1);
        if (line.startsWith("$")) {
          for (const listener of nmeaListeners) listener(line);
        }
        nl = nmeaLineBuffer.indexOf("\n");
      }
      if (nmeaLineBuffer.length > 512) {
        nmeaLineBuffer = "";
      }
    }
  }

  function handleRpcFrame(frame: DecodedFrame) {
    const pending = pendingRpc.get(frame.seq);
    if (!pending) return;

    if ((frame.flags & FLAG_ERR) !== 0) {
      pendingRpc.delete(frame.seq);
      clearTimeout(pending.timer);
      const code = frame.payload.byteLength > 0 ? frame.payload[0] : 0;
      const err = new Error(`RPC 0x${frame.op.toString(16)} failed: ${errorCodeName(code)}`) as Error & {
        code?: number;
      };
      err.code = code;
      pending.reject(err);
      return;
    }

    pending.fragments.push(frame.payload);
    if ((frame.flags & FLAG_MORE) !== 0) {
      return;
    }
    pendingRpc.delete(frame.seq);
    clearTimeout(pending.timer);
    pending.resolve(concatChunks(pending.fragments));
  }

  function handleBulkDownFrame(frame: DecodedFrame) {
    const dl = activeDownload;
    if (!dl || frame.seq !== dl.xferId) return;

    if (frame.op === DOWN_OPEN && (frame.flags & FLAG_RESP) !== 0) {
      dl.resetWatchdog();
      if ((frame.flags & FLAG_ERR) !== 0) {
        const code = frame.payload.byteLength > 0 ? frame.payload[0] : 0;
        const err = new Error(`DOWN_OPEN failed: ${errorCodeName(code)}`);
        activeDownload = null;
        if (dl.watchdog) clearTimeout(dl.watchdog);
        dl.rejectOpen?.(err);
        dl.rejectDone(err);
        return;
      }
      try {
        const meta = parseDownOpenResp(frame.payload);
        dl.totalSize = meta.totalSize;
        dl.opened = true;
        dl.onMeta?.(meta.totalSize, meta.actualFlags);
        dl.resolveOpen?.(meta);
        dl.resolveOpen = undefined;
        dl.rejectOpen = undefined;
      } catch (e) {
        const err = e instanceof Error ? e : new Error(String(e));
        activeDownload = null;
        if (dl.watchdog) clearTimeout(dl.watchdog);
        dl.rejectOpen?.(err);
        dl.rejectDone(err);
      }
      return;
    }

    if (frame.op === DOWN_ABORT && (frame.flags & FLAG_RESP) !== 0) {
      activeDownload = null;
      if (dl.watchdog) clearTimeout(dl.watchdog);
      if (dl.abortPromise) {
        clearTimeout(dl.abortPromise.timer);
        dl.abortPromise.resolve();
      }
      const abortErr = new Error("Download aborted") as Error & { code?: number };
      abortErr.code = ERR_ABORTED;
      dl.rejectOpen?.(abortErr);
      dl.rejectDone(abortErr);
      return;
    }

    if (frame.op === DOWN_DATA) {
      dl.resetWatchdog();
      if ((frame.flags & FLAG_ERR) !== 0) {
        const code = frame.payload.byteLength > 0 ? frame.payload[0] : 0;
        const err = new Error(`DOWN_DATA error: ${errorCodeName(code)}`);
        activeDownload = null;
        if (dl.watchdog) clearTimeout(dl.watchdog);
        dl.rejectDone(err);
        return;
      }

      const parsed = parseDownDataPayload(frame.payload);
      if (!parsed) {
        const err = new Error("Malformed DOWN_DATA frame");
        activeDownload = null;
        if (dl.watchdog) clearTimeout(dl.watchdog);
        dl.rejectDone(err);
        return;
      }

      if (parsed.offset !== dl.expectedOffset) {
        const err = new Error(
          `DOWN_DATA offset mismatch: expected ${dl.expectedOffset}, got ${parsed.offset}`
        );
        activeDownload = null;
        if (dl.watchdog) clearTimeout(dl.watchdog);
        void rawWrite(encodeFrame(CH_BULK_DOWN, 0, DOWN_ABORT, dl.xferId));
        dl.rejectDone(err);
        return;
      }

      if (parsed.data.byteLength > 0) {
        dl.chunks.push(parsed.data);
        dl.expectedOffset += parsed.data.byteLength;
        dl.bytesSinceCredit += parsed.data.byteLength;
        dl.onProgress?.(dl.expectedOffset, dl.totalSize);
      }

      const isFin = (frame.flags & FLAG_FIN) !== 0;
      if (isFin) {
        activeDownload = null;
        if (dl.watchdog) clearTimeout(dl.watchdog);
        dl.resolveDone({
          totalSize: dl.totalSize,
          data: concatChunks(dl.chunks)
        });
        return;
      }

      if (dl.bytesSinceCredit >= DOWN_CREDIT_REFILL_THRESHOLD) {
        const grant = dl.bytesSinceCredit;
        dl.bytesSinceCredit = 0;
        void rawWrite(
          encodeFrame(CH_BULK_DOWN, 0, DOWN_CREDIT, dl.xferId, encodeDownCreditPayload(grant))
        );
      }
    }
  }

  function handleBulkUpFrame(frame: DecodedFrame) {
    const up = activeUpload;
    if (!up || frame.seq !== up.xferId) return;

    const wakeAll = () => {
      const list = up.waiters;
      up.waiters = [];
      for (const w of list) w();
    };

    if (frame.op === UP_START && (frame.flags & FLAG_RESP) !== 0 && up.startPromise) {
      const sp = up.startPromise;
      up.startPromise = undefined;
      clearTimeout(sp.timer);
      if ((frame.flags & FLAG_ERR) !== 0) {
        const code = frame.payload.byteLength > 0 ? frame.payload[0] : 0;
        const err = new Error(`UP_START failed: ${errorCodeName(code)}`);
        activeUpload = null;
        sp.reject(err);
        return;
      }
      try {
        const meta = parseUpStartResp(frame.payload);
        up.credit = meta.initialCredit;
        sp.resolve(meta);
      } catch (e) {
        activeUpload = null;
        sp.reject(e instanceof Error ? e : new Error(String(e)));
      }
      return;
    }

    if (frame.op === UP_CREDIT) {
      if ((frame.flags & FLAG_ERR) !== 0) {
        const code = frame.payload.byteLength > 0 ? frame.payload[0] : 0;
        up.error = new Error(`UP_DATA error: ${errorCodeName(code)}`);
        wakeAll();
        return;
      }
      const parsed = parseUpCreditPayload(frame.payload);
      if (parsed) {
        up.ackedOffset = parsed.ackedOffset;
        up.credit += parsed.addCredit;
        wakeAll();
      }
      return;
    }

    if (frame.op === UP_FINISH && (frame.flags & FLAG_RESP) !== 0 && up.finishPromise) {
      const fp = up.finishPromise;
      up.finishPromise = undefined;
      clearTimeout(fp.timer);
      activeUpload = null;
      if ((frame.flags & FLAG_ERR) !== 0) {
        const code = frame.payload.byteLength > 0 ? frame.payload[0] : 0;
        fp.reject(new Error(`UP_FINISH failed: ${errorCodeName(code)}`));
      } else {
        fp.resolve();
      }
      return;
    }

    if (frame.op === UP_ABORT && (frame.flags & FLAG_RESP) !== 0 && up.abortPromise) {
      const ap = up.abortPromise;
      up.abortPromise = undefined;
      clearTimeout(ap.timer);
      activeUpload = null;
      up.error = new Error("Upload aborted");
      wakeAll();
      ap.resolve();
    }
  }

  async function rpc(op: number, payload: Uint8Array = new Uint8Array(0), timeoutMs = 5000): Promise<Uint8Array> {
    if (!isConnected) {
      throw new Error("Not connected");
    }
    const seq = allocSeq();
    const frames = encodeRpcFrames(op, seq, payload, maxPayload);

    return new Promise<Uint8Array>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (pendingRpc.delete(seq)) {
          reject(new Error(`RPC 0x${op.toString(16)} timed out`));
        }
      }, timeoutMs);

      pendingRpc.set(seq, { op, fragments: [], timer, resolve, reject });

      void (async () => {
        try {
          for (const frame of frames) {
            await rawWrite(frame);
          }
        } catch (err) {
          if (pendingRpc.delete(seq)) {
            clearTimeout(timer);
            reject(err instanceof Error ? err : new Error(String(err)));
          }
        }
      })();
    });
  }

  async function hello(): Promise<HelloInfo> {
    const rsp = await rpc(OP_HELLO, new Uint8Array([PROTO_VERSION]), 5000);
    const info = parseHelloPayload(rsp);
    mtuSize = info.attMtu;
    maxPayload = Math.max(20, Math.min(info.maxPayload, MAX_GATT_PAYLOAD));
    capabilities = info.capabilities;
    return info;
  }

  async function setTelemetry(cfg: TelemetryConfig): Promise<TelemetryStatus> {
    const rsp = await rpc(OP_SET_TELEMETRY, encodeTelemetryPayload(cfg), 5000);
    const status = parseTelemetryStatus(rsp);
    telemetryStatus = status;
    return status;
  }

  function passiveTelemetryConfig(): TelemetryConfig {
    const wants = telemetryDemand.appInForeground && telemetryDemand.liveTabVisible;
    return {
      sysinfoIntervalDs: wants ? 10 : 0,
      nmeaMask: wants ? CONSTANTS.NMEA_MASK.DEFAULT : 0,
      nmeaWakeS: 0
    };
  }

  /**
   * Serialize demand updates so rapid route/tab/visibility changes converge on
   * the latest desired state in request order. A failed SET_TELEMETRY only logs;
   * the next demand update retries it.
   */
  function enqueueTelemetrySync(force: boolean): Promise<void> {
    const run = telemetrySyncChain
      .catch(() => {})
      .then(async () => {
        if (!isConnected) return;
        const cfg = passiveTelemetryConfig();
        const cur = telemetryStatus;
        if (
          !force &&
          cur &&
          cur.sysinfoIntervalDs === cfg.sysinfoIntervalDs &&
          cur.nmeaMask === cfg.nmeaMask
        ) {
          return;
        }
        try {
          const prevInterval = cur?.sysinfoIntervalDs;
          const status = await setTelemetry(cfg);
          if (prevInterval === 0 && status.sysinfoIntervalDs !== 0) {
            logger.log("已恢复 1 Hz 遥测推送（SysInfo + NMEA）");
          } else if (
            prevInterval !== undefined &&
            prevInterval !== 0 &&
            status.sysinfoIntervalDs === 0
          ) {
            logger.log("已暂停 1 Hz 遥测推送（后台/非监控页省电）");
          }
        } catch (e) {
          if (isConnected) {
            logger.error(`切换遥测推送状态失败: ${e}`);
          }
        }
      });
    telemetrySyncChain = run;
    return run;
  }

  /**
   * Mirror the iOS companion app: pause 1 Hz SysInfo + passive NMEA pushes when
   * the browser tab is backgrounded or the visible route/tab does not need live
   * telemetry. The BLE link stays connected; firmware then uses its PowerSave
   * connection profile. `nmeaWakeS` is always 0, so this never wakes the GPS.
   */
  function updateTelemetryDemand(next: TelemetryDemand): Promise<void> {
    if (typeof next.appInForeground === "boolean") {
      telemetryDemand.appInForeground = next.appInForeground;
    }
    if (typeof next.liveTabVisible === "boolean") {
      telemetryDemand.liveTabVisible = next.liveTabVisible;
    }
    return enqueueTelemetrySync(false);
  }

  async function connect(): Promise<boolean> {
    if (isConnected) {
      logger.error("Already connected to a device");
      return false;
    }
    if (!navigator.bluetooth) {
      throw new Error("Web Bluetooth API is not available in this browser.");
    }

    try {
      logger.log("Requesting Bluetooth device...");
      bleDevice = await navigator.bluetooth.requestDevice({
        filters: [{ services: [CONSTANTS.BLE.UART_SERVICE_UUID] }]
      });

      logger.log(`Connecting to ${bleDevice.name || `ID: ${bleDevice.id}`}...`);
      const server = await bleDevice.gatt?.connect();
      if (!server) {
        throw new Error("Failed to connect to GATT server.");
      }

      const uartService = await server.getPrimaryService(CONSTANTS.BLE.UART_SERVICE_UUID);
      txCharacteristic = await uartService.getCharacteristic(
        CONSTANTS.BLE.UART_TX_CHARACTERISTIC_UUID
      );
      rxCharacteristic = await uartService.getCharacteristic(
        CONSTANTS.BLE.UART_RX_CHARACTERISTIC_UUID
      );

      logger.log(
        "正在启用加密通知（首次配对请先超长按追踪器按键 5 秒进入配对模式，核对屏幕 6 位码并短按机身按键）..."
      );
      await rxCharacteristic.startNotifications();
      rxCharacteristic.addEventListener("characteristicvaluechanged", handleNotify);

      isConnected = true;
      bleDevice.addEventListener("gattserverdisconnected", onDisconnected);

      const info = await hello();
      logger.log(
        `Mux v${info.protoVersion} ready · ATT_MTU=${info.attMtu} (maxPayload=${info.maxPayload}B) · caps=0x${info.capabilities.toString(16)}`
      );

      // Demand-driven telemetry: 1.0s live SysInfo push + passive NMEA forwarding
      // on visible live tabs, off on background/non-live tabs (never wakes GPS).
      try {
        await setTelemetry(passiveTelemetryConfig());
      } catch (e) {
        logger.error(`Failed to configure telemetry: ${e}`);
      }
      // Critical: re-apply the latest demand if the tab/route changed during the
      // Web Bluetooth chooser or the HELLO handshake.
      await updateTelemetryDemand({});

      connectionChangedCallback?.(true, bleDevice.name || bleDevice.id);
      return true;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      const lower = message.toLowerCase();
      if (
        lower.includes("notallowed") ||
        lower.includes("security") ||
        lower.includes("auth") ||
        lower.includes("encrypt") ||
        lower.includes("access denied") ||
        lower.includes("gatt operation failed") ||
        lower.includes("disconnected")
      ) {
        logger.error(
          `BLE 配对/加密未完成 (${message})。首次连接请先超长按追踪器按键 5 秒进入 60s 配对模式，核对屏幕 6 位码并短按按键确认；Windows 端 Chrome 若未自动弹配对框，请先在「Windows 设置 → 蓝牙 → 添加设备」完成一次配对后再回网页连接；若设备已清空 Bond，请先在系统蓝牙中移除旧设备后重试。`
        );
      } else {
        logger.error(`Error connecting: ${message}`);
      }
      if (bleDevice?.gatt?.connected) {
        bleDevice.gatt.disconnect();
      } else {
        resetAllState(message);
      }
      return false;
    }
  }

  function disconnect() {
    if (bleDevice?.gatt?.connected) {
      logger.log("Disconnecting...");
      bleDevice.gatt.disconnect();
    } else {
      onDisconnected();
    }
  }

  async function getSysInfo(): Promise<SysInfo> {
    const rsp = await rpc(OP_GET_SYS_INFO, new Uint8Array(0), 5000);
    return parseSysInfoPayload(rsp);
  }

  async function getAgnssInfo(): Promise<AgnssInfo> {
    const rsp = await rpc(OP_GET_AGNSS_INFO, new Uint8Array(0), 5000);
    return parseAgnssInfoPayload(rsp);
  }

  async function listDirectory(
    path: string,
    onEntry?: (name: string, type: number, size: number | null, entryPath: string) => void,
    onEmpty?: () => void
  ): Promise<FileEntry[]> {
    const pathBytes = path === "/" ? new Uint8Array(0) : new TextEncoder().encode(path);
    const rsp = await rpc(OP_LIST_DIR, pathBytes, 10000);
    const entries = parseDirEntries(rsp, path);
    if (entries.length === 0) {
      onEmpty?.();
    } else if (onEntry) {
      for (const e of entries) {
        onEntry(e.name, e.type, e.size, e.path);
      }
    }
    return entries;
  }

  async function deleteFile(filePath: string): Promise<void> {
    await rpc(OP_DELETE_FILE, new TextEncoder().encode(filePath), 5000);
  }

  async function triggerGpsWakeup(): Promise<void> {
    await rpc(OP_GPS_WAKEUP, new Uint8Array(0), 5000);
  }

  async function setGpsKeepAlive(durationMinutes: number): Promise<void> {
    const payload = new Uint8Array(2);
    new DataView(payload.buffer).setUint16(0, durationMinutes & 0xffff, true);
    await rpc(OP_GPS_KEEP_ALIVE, payload, 5000);
  }

  async function getTrackProfile(): Promise<TrackProfile | null> {
    if ((capabilities & CAP_TRACK_PROFILE) === 0) return null;
    const rsp = await rpc(OP_GET_PROFILE, new Uint8Array(0), 5000);
    if (rsp.length < 1 || rsp[0] > 2) return null;
    return rsp[0] as TrackProfile;
  }

  async function setTrackProfile(profile: TrackProfile): Promise<TrackProfile> {
    const rsp = await rpc(OP_SET_PROFILE, new Uint8Array([profile]), 5000);
    if (rsp.length >= 1 && rsp[0] <= 2) {
      return rsp[0] as TrackProfile;
    }
    return profile;
  }

  async function getDisplayBrightness(): Promise<DisplayBrightnessMode | null> {
    if ((capabilities & CAP_DISPLAY_BRIGHTNESS) === 0) return null;
    const rsp = await rpc(OP_GET_BRIGHTNESS, new Uint8Array(0), 5000);
    if (rsp.length < 1 || rsp[0] > 3) return null;
    return rsp[0] as DisplayBrightnessMode;
  }

  async function setDisplayBrightness(
    mode: DisplayBrightnessMode
  ): Promise<DisplayBrightnessMode> {
    const rsp = await rpc(OP_SET_BRIGHTNESS, new Uint8Array([mode]), 5000);
    if (rsp.length >= 1 && rsp[0] <= 3) {
      return rsp[0] as DisplayBrightnessMode;
    }
    return mode;
  }

  async function writeFindMyKeys(keysData: Uint8Array): Promise<{ success: boolean }> {
    try {
      await rpc(OP_WRITE_FINDMY_KEYS, new Uint8Array(keysData), 5000);
      return { success: true };
    } catch {
      return { success: false };
    }
  }

  async function readFindMyKeys(): Promise<{ success: boolean; keys?: Uint8Array }> {
    try {
      const keys = await rpc(OP_READ_FINDMY_KEYS, new Uint8Array(0), 5000);
      return { success: true, keys };
    } catch {
      return { success: false };
    }
  }

  async function getFindMyStatus(): Promise<{ enabled: boolean }> {
    const rsp = await rpc(OP_GET_FINDMY_STATUS, new Uint8Array(0), 5000);
    return { enabled: rsp.byteLength > 0 && rsp[0] !== 0 };
  }

  async function downloadFileStream(
    path: string,
    opts: BulkDownloadOptions = {}
  ): Promise<BulkDownloadResult> {
    if (!isConnected) {
      throw new Error("Not connected");
    }
    if (activeDownload) {
      throw new Error("Another download is already active");
    }

    const xferId = allocXferId();
    const startOffset = (opts.startOffset ?? 0) >>> 0;
    const initCredit = opts.initialCreditBytes ?? DEFAULT_DOWN_CREDIT_BYTES;
    const preferCompressed = opts.preferCompressed ?? false;

    let resolveOpen!: (meta: { totalSize: number; actualFlags: number }) => void;
    let rejectOpen!: (err: Error) => void;
    const openPromise = new Promise<{ totalSize: number; actualFlags: number }>((res, rej) => {
      resolveOpen = res;
      rejectOpen = rej;
    });

    let resolveDone!: (res: BulkDownloadResult) => void;
    let rejectDone!: (err: Error) => void;
    const donePromise = new Promise<BulkDownloadResult>((res, rej) => {
      resolveDone = res;
      rejectDone = rej;
    });

    const dl: ActiveDownload = {
      xferId,
      expectedOffset: startOffset,
      totalSize: 0,
      opened: false,
      bytesSinceCredit: 0,
      chunks: [],
      onMeta: opts.onMeta,
      onProgress: opts.onProgress,
      watchdog: null,
      resetWatchdog: () => {
        if (dl.watchdog) clearTimeout(dl.watchdog);
        // Allow up to 20s before OPEN completes (on-demand GPSL0 compaction), 6s between data frames.
        const timeout = dl.opened ? 6000 : 20000;
        dl.watchdog = setTimeout(() => {
          if (activeDownload === dl) {
            activeDownload = null;
            const err = new Error("Timeout waiting for download stream");
            void rawWrite(encodeFrame(CH_BULK_DOWN, 0, DOWN_ABORT, xferId));
            dl.rejectOpen?.(err);
            dl.rejectDone(err);
          }
        }, timeout);
      },
      resolveOpen,
      rejectOpen,
      resolveDone,
      rejectDone
    };
    activeDownload = dl;
    dl.resetWatchdog();

    try {
      await rawWrite(
        encodeFrame(
          CH_BULK_DOWN,
          0,
          DOWN_OPEN,
          xferId,
          encodeDownOpenPayload(path, preferCompressed, startOffset, initCredit)
        )
      );
      await openPromise;
      return await donePromise;
    } catch (err) {
      if (activeDownload === dl) {
        activeDownload = null;
        if (dl.watchdog) clearTimeout(dl.watchdog);
      }
      throw err;
    }
  }

  async function abortDownload(): Promise<void> {
    const dl = activeDownload;
    if (!dl || !isConnected) return;
    if (dl.abortPromise) return;

    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (activeDownload === dl) {
          activeDownload = null;
          if (dl.watchdog) clearTimeout(dl.watchdog);
          const err = new Error("Download aborted");
          dl.rejectOpen?.(err);
          dl.rejectDone(err);
        }
        resolve();
      }, 3000);
      dl.abortPromise = { resolve, reject, timer };
      void rawWrite(encodeFrame(CH_BULK_DOWN, 0, DOWN_ABORT, dl.xferId)).catch((e) => {
        clearTimeout(timer);
        reject(e instanceof Error ? e : new Error(String(e)));
      });
    });
  }

  async function uploadAgnssStream(opts: BulkUploadOptions): Promise<void> {
    if (!isConnected) {
      throw new Error("Not connected");
    }
    if (activeUpload) {
      throw new Error("Another upload is already active");
    }

    const xferId = allocXferId();
    const up: ActiveUpload = {
      xferId,
      credit: 0,
      ackedOffset: 0,
      error: null,
      waiters: []
    };
    activeUpload = up;

    const waitForCredit = (needBytes: number) =>
      new Promise<void>((resolve, reject) => {
        if (up.error) {
          reject(up.error);
          return;
        }
        if (up.credit >= needBytes) {
          resolve();
          return;
        }
        let settled = false;
        const removeWaiter = () => {
          const idx = up.waiters.indexOf(wake);
          if (idx >= 0) up.waiters.splice(idx, 1);
        };
        const timer = setTimeout(() => {
          if (settled) return;
          settled = true;
          removeWaiter();
          reject(new Error("Timeout waiting for UP_CREDIT from device"));
        }, 15000);
        const wake = () => {
          if (settled) return;
          if (up.error) {
            settled = true;
            clearTimeout(timer);
            reject(up.error);
            return;
          }
          if (up.credit >= needBytes) {
            settled = true;
            clearTimeout(timer);
            resolve();
            return;
          }
          up.waiters.push(wake);
        };
        up.waiters.push(wake);
      });

    try {
      const startMeta = await new Promise<{
        initialCredit: number;
        maxChunkBytes: number;
        compressed: boolean;
      }>((resolve, reject) => {
        const timer = setTimeout(() => {
          if (activeUpload === up) activeUpload = null;
          reject(new Error("Timeout waiting for UP_START response"));
        }, 10000);
        up.startPromise = { resolve, reject, timer };
        void rawWrite(
          encodeFrame(CH_BULK_UP, 0, UP_START, xferId, encodeUpStartPayload(opts))
        ).catch((e) => {
          clearTimeout(timer);
          if (activeUpload === up) activeUpload = null;
          reject(e instanceof Error ? e : new Error(String(e)));
        });
      });

      const maxChunk = Math.max(16, Math.min(startMeta.maxChunkBytes, maxPayload - 7));
      let wireOffset = 0;

      if (Array.isArray(opts.payload)) {
        const totalWire = opts.payload.reduce((acc, m) => acc + m.byteLength, 0);
        for (const msg of opts.payload) {
          if (msg.byteLength === 0) continue;
          await waitForCredit(msg.byteLength);
          if (up.error) throw up.error;
          await rawWrite(
            encodeFrame(CH_BULK_UP, 0, UP_DATA, xferId, encodeUpDataPayload(wireOffset, msg))
          );
          up.credit -= msg.byteLength;
          wireOffset += msg.byteLength;
          opts.onProgress?.(wireOffset, totalWire);
        }
      } else {
        const buf = opts.payload;
        const totalWire = buf.byteLength;
        while (wireOffset < totalWire) {
          const sliceLen = Math.min(maxChunk, totalWire - wireOffset);
          await waitForCredit(sliceLen);
          if (up.error) throw up.error;
          const slice = buf.subarray(wireOffset, wireOffset + sliceLen);
          await rawWrite(
            encodeFrame(CH_BULK_UP, 0, UP_DATA, xferId, encodeUpDataPayload(wireOffset, slice))
          );
          up.credit -= sliceLen;
          wireOffset += sliceLen;
          opts.onProgress?.(wireOffset, totalWire);
        }
      }

      if (up.error) throw up.error;

      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => {
          if (activeUpload === up) activeUpload = null;
          reject(new Error("Timeout waiting for UP_FINISH response"));
        }, 15000);
        up.finishPromise = { resolve, reject, timer };
        void rawWrite(encodeFrame(CH_BULK_UP, 0, UP_FINISH, xferId)).catch((e) => {
          clearTimeout(timer);
          if (activeUpload === up) activeUpload = null;
          reject(e instanceof Error ? e : new Error(String(e)));
        });
      });
    } catch (err) {
      if (activeUpload === up) {
        activeUpload = null;
        if (isConnected) {
          void rawWrite(encodeFrame(CH_BULK_UP, 0, UP_ABORT, xferId));
        }
      }
      throw err;
    }
  }

  return {
    connect,
    disconnect,
    isConnected: () => isConnected,
    getMtuSize: () => mtuSize,
    getCapabilities: () => capabilities,
    hasNmeaStream: () => isConnected && (capabilities & CAP_NMEA_TAP) !== 0,
    onConnectionChanged(cb: ConnectionChangedCallback) {
      connectionChangedCallback = cb;
    },
    onSysInfo(listener: (info: SysInfo) => void) {
      sysInfoListeners.add(listener);
      return () => {
        sysInfoListeners.delete(listener);
      };
    },
    onNmeaStream(listener: (line: string) => void) {
      nmeaListeners.add(listener);
      return () => {
        nmeaListeners.delete(listener);
      };
    },
    setTelemetry,
    updateTelemetryDemand,
    getSysInfo,
    getAgnssInfo,
    listDirectory,
    deleteFile,
    downloadFileStream,
    abortDownload,
    uploadAgnssStream,
    triggerGpsWakeup,
    setGpsKeepAlive,
    getTrackProfile,
    setTrackProfile,
    getDisplayBrightness,
    setDisplayBrightness,
    writeFindMyKeys,
    readFindMyKeys,
    getFindMyStatus
  };
}

export default createBleService;

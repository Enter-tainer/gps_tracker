import { CONSTANTS, ENTRY_TYPE } from "../constants";
import { bytesToHex } from "../utils/helpers";
import type {
  AgnssInfo,
  FileEntry,
  StartAgnssWriteOptions,
  StartAgnssWriteResult,
  SysInfo,
  WriteAgnssChunkResult
} from "../types/ble";
import type { Logger } from "../hooks/useLogger";
import {
  createReadWindowAssembler,
  encodeReadWindowCommand,
  parseReadWindowFrame,
  type ReadWindowAssembler,
  type ReadWindowResult
} from "./bleReadWindow";

type ConnectionChangedCallback = (isConnected: boolean, deviceName?: string) => void;

type ListDirPromise = {
  resolve: (entries: FileEntry[]) => void;
  reject: (error: Error) => void;
  path: string;
  onEntry?: (name: string, type: number, size: number | null, entryPath: string) => void;
  onEmpty?: () => void;
};

type OpenFilePromise = {
  resolve: (result: { filePath: string; fileSize: number }) => void;
  reject: (error: Error) => void;
  filePath: string;
};

type ReadChunkPromise = {
  resolve: (result: { actualBytesRead: number; data: Uint8Array }) => void;
  reject: (error: Error) => void;
};

type ReadWindowPromise = {
  assembler: ReadWindowAssembler;
  resetWatchdog: () => void;
  onPacketProgress?: (windowReceivedBytes: number) => void;
  resolve: (result: ReadWindowResult) => void;
  reject: (error: Error) => void;
};

type VoidPromise = {
  resolve: (value?: void) => void;
  reject: (error: Error) => void;
};

type FindMyKeysPromise = {
  resolve: (result: { success: boolean; keys?: Uint8Array }) => void;
  reject: (error: Error) => void;
};

type FindMyStatusPromise = {
  resolve: (result: { enabled: boolean }) => void;
  reject: (error: Error) => void;
};

export type NmeaStreamResponse = {
  accepted: boolean;
  mask: number;
};

type NmeaStreamPromise = {
  resolve: (result: NmeaStreamResponse) => void;
  reject: (error: Error) => void;
};

type PromiseMap = {
  listDir: ListDirPromise | null;
  openFile: OpenFilePromise | null;
  readChunk: ReadChunkPromise | null;
  readWindow: ReadWindowPromise | null;
  closeFile: VoidPromise | null;
  deleteFile: VoidPromise | null;
  getSysInfo: { resolve: (info: SysInfo) => void; reject: (error: Error) => void } | null;
  startAgnssWrite: { resolve: (result: StartAgnssWriteResult) => void; reject: (error: Error) => void } | null;
  writeAgnssChunk: { resolve: (result: WriteAgnssChunkResult) => void; reject: (error: Error) => void } | null;
  endAgnssWrite: VoidPromise | null;
  gpsWakeup: VoidPromise | null;
  gpsKeepAlive: VoidPromise | null;
  writeFindMyKeys: FindMyKeysPromise | null;
  readFindMyKeys: FindMyKeysPromise | null;
  getFindMyStatus: FindMyStatusPromise | null;
  getAgnssInfo: { resolve: (info: AgnssInfo) => void; reject: (error: Error) => void } | null;
  nmeaStream: NmeaStreamPromise | null;
};

export function createBleService(logger: Logger) {
  let bleDevice: BluetoothDevice | null = null;
  let uartService: BluetoothRemoteGATTService | null = null;
  let txCharacteristic: BluetoothRemoteGATTCharacteristic | null = null;
  let rxCharacteristic: BluetoothRemoteGATTCharacteristic | null = null;
  let diagCharacteristic: BluetoothRemoteGATTCharacteristic | null = null;
  let diagSupported: boolean | null = null;
  let diagError: string | null = null;
  let diagLineBuffer = "";
  const nmeaStreamListeners = new Set<(line: string) => void>();
  let isConnected = false;
  let mtuSize: number = CONSTANTS.DEFAULT_MTU_SIZE;

  let listDirEntries: FileEntry[] = [];
  let connectionChangedCallback: ConnectionChangedCallback | null = null;
  let readWindowSupported: boolean | null = null;

  const currentPromises: PromiseMap = {
    listDir: null,
    openFile: null,
    readChunk: null,
    readWindow: null,
    closeFile: null,
    deleteFile: null,
    getSysInfo: null,
    startAgnssWrite: null,
    writeAgnssChunk: null,
    endAgnssWrite: null,
    gpsWakeup: null,
    gpsKeepAlive: null,
    writeFindMyKeys: null,
    readFindMyKeys: null,
    getFindMyStatus: null,
    getAgnssInfo: null,
    nmeaStream: null
  };
  let suppressNextChunkLogs = false;

  async function connect() {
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
        // Bluefy (iOS) only hands out services listed in `filters`, so the
        // diagnostic service is listed there as a second filter. Filters are
        // OR-ed and the tracker advertises the NUS UUID.
        filters: [
          { services: [CONSTANTS.BLE.UART_SERVICE_UUID] },
          { services: [CONSTANTS.BLE.DIAG_SERVICE_UUID] }
        ],
        optionalServices: [CONSTANTS.BLE.DIAG_SERVICE_UUID]
      });

      logger.log(`Connecting to ${bleDevice.name || `ID: ${bleDevice.id}`}...`);

      const server = await bleDevice.gatt?.connect();
      if (!server) {
        throw new Error("Failed to connect to GATT server.");
      }

      uartService = await server.getPrimaryService(CONSTANTS.BLE.UART_SERVICE_UUID);
      logger.log("UART Service obtained.");

      txCharacteristic = await uartService.getCharacteristic(
        CONSTANTS.BLE.UART_TX_CHARACTERISTIC_UUID
      );
      logger.log("TX Characteristic obtained.");

      rxCharacteristic = await uartService.getCharacteristic(
        CONSTANTS.BLE.UART_RX_CHARACTERISTIC_UUID
      );
      logger.log("RX Characteristic obtained.");

      await rxCharacteristic.startNotifications();
      rxCharacteristic.addEventListener("characteristicvaluechanged", handleRxData);
      logger.log("Notifications started.");

      // Opt-in NMEA tap: a separate notify characteristic, so the command /
      // response demux above is untouched. Old firmware simply has no such
      // service and the antenna panel stays hidden.
      try {
        const diagService = await server.getPrimaryService(CONSTANTS.BLE.DIAG_SERVICE_UUID);
        diagCharacteristic = await diagService.getCharacteristic(
          CONSTANTS.BLE.DIAG_TX_CHARACTERISTIC_UUID
        );
        await diagCharacteristic.startNotifications();
        diagCharacteristic.addEventListener("characteristicvaluechanged", handleDiagData);
        diagSupported = true;
        logger.log("NMEA diagnostic stream available.");
      } catch (error) {
        diagSupported = false;
        diagCharacteristic = null;
        const message = error instanceof Error ? error.message : String(error);
        diagError = message;
        logger.log(`NMEA diagnostic stream unavailable (${message}).`);
      }

      const gatt = server as BluetoothRemoteGATTServer & { mtu?: number };
      mtuSize = gatt.mtu ?? 247;
      logger.log(`Assumed/Reported MTU: ${mtuSize} bytes.`);

      isConnected = true;
      readWindowSupported = null;

      bleDevice.addEventListener("gattserverdisconnected", onDisconnected);

      if (connectionChangedCallback) {
        connectionChangedCallback(true, bleDevice.name || bleDevice.id);
      }

      return true;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      logger.error(`Error connecting: ${message}`);
      console.error("Connection Error:", error);

      if (bleDevice && bleDevice.gatt?.connected) {
        bleDevice.gatt.disconnect();
      }

      return false;
    }
  }

  function disconnect() {
    if (bleDevice && bleDevice.gatt?.connected) {
      logger.log("Disconnecting...");
      bleDevice.gatt.disconnect();
    } else {
      onDisconnected();
    }
  }

  function onDisconnected() {
    logger.log("Device disconnected.");

    isConnected = false;
    readWindowSupported = null;
    rxCharacteristic = null;
    txCharacteristic = null;
    diagCharacteristic = null;
    diagSupported = null;
    diagLineBuffer = "";
    uartService = null;
    bleDevice = null;

    Object.keys(currentPromises).forEach((key) => {
      const promise = currentPromises[key as keyof PromiseMap];
      if (promise && "reject" in promise) {
        promise.reject(new Error("Device disconnected"));
      }
      currentPromises[key as keyof PromiseMap] = null;
    });

    if (connectionChangedCallback) {
      connectionChangedCallback(false);
    }
  }

  async function sendBleData(data: ArrayBuffer, quietLog = false) {
    if (!txCharacteristic || !isConnected) {
      logger.error("TX characteristic not available or not connected.");
      return Promise.reject(new Error("Not connected or TX characteristic not available"));
    }

    try {
      if ("writeValueWithoutResponse" in txCharacteristic && typeof txCharacteristic.writeValueWithoutResponse === "function") {
        await txCharacteristic.writeValueWithoutResponse(data);
      } else {
        await txCharacteristic.writeValue(data);
      }
      if (!quietLog) {
        logger.log(`Sent ${data.byteLength} bytes: ${bytesToHex(new Uint8Array(data))}`);
      }
      return true;
    } catch (error) {
      logger.error(`Error sending data: ${error}`);
      return Promise.reject(error);
    }
  }

  function handleRxData(event: Event) {
    const target = event.target as BluetoothRemoteGATTCharacteristic;
    const value = target.value;
    if (!value) {
      logger.error("RX data missing value.");
      return;
    }

    const quietRx =
      Boolean(currentPromises.readWindow) ||
      (suppressNextChunkLogs && Boolean(currentPromises.writeAgnssChunk));
    const dataArray = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    if (!quietRx) {
      logger.log(`Received ${dataArray.byteLength} bytes: ${bytesToHex(dataArray)}`);
    }

    if (dataArray.length < 2) {
      logger.error("RX data too short for payload length.");
      return;
    }

    const payloadLen = value.getUint16(0, true);
    // Tagged NMEA tap frame on the NUS `tx`: `[0x0001][0x7F]` + raw line.
    // No command response has the one-byte payload `0x7F` (they carry 0/1/2),
    // and the frame only arrives after the host opened the tap (`0x12`).
    if (payloadLen === 1 && dataArray.length > 3 && dataArray[2] === 0x7f) {
      const line = new TextDecoder().decode(dataArray.subarray(3)).replace(/\r?\n$/, "");
      if (line.startsWith("$")) {
        for (const listener of nmeaStreamListeners) listener(line);
      }
      return;
    }
    if (2 + payloadLen > value.byteLength) {
      logger.error(`RX payload length ${payloadLen} exceeds packet size.`);
      return;
    }
    const payload = new DataView(value.buffer, value.byteOffset + 2, payloadLen);
    if (!quietRx) {
      logger.log(`Parsed RX payload length: ${payloadLen}`);
    }

    if (currentPromises.getSysInfo && (payloadLen === CONSTANTS.SYSINFO_V1_LEN || payloadLen === CONSTANTS.SYSINFO_V2_LEN)) {
      try {
        const info = parseSysInfoPayload(payload, payloadLen);
        currentPromises.getSysInfo.resolve(info);
      } catch (error) {
        const message = error instanceof Error ? error : new Error(String(error));
        currentPromises.getSysInfo.reject(message);
      }
      currentPromises.getSysInfo = null;
      return;
    }

    if (currentPromises.nmeaStream && payloadLen === 2) {
      const promise = currentPromises.nmeaStream;
      currentPromises.nmeaStream = null;
      const accepted = payload.getUint8(0) === 1;
      const mask = payload.getUint8(1);
      if (!accepted) {
        logger.log("NMEA stream request was refused by the device.");
      }
      promise.resolve({ accepted, mask });
      return;
    }

    if (currentPromises.listDir) {
      handleListDirResponse(payload, payloadLen);
      return;
    }

    if (currentPromises.openFile) {
      const promise = currentPromises.openFile;
      currentPromises.openFile = null;

      if (payloadLen === 4 && payload.byteLength === 4) {
        const fileSize = payload.getUint32(0, true);
        logger.log(`OPEN_FILE_RSP for ${promise.filePath}: success, file size = ${fileSize} bytes.`);
        promise.resolve({ filePath: promise.filePath, fileSize });
      } else if (payloadLen === 0) {
        logger.error(`OPEN_FILE_RSP for ${promise.filePath}: failed to open file.`);
        const err = new Error(`Failed to open file: ${promise.filePath}`) as Error & {
          emptyOpenResponse?: boolean;
        };
        err.emptyOpenResponse = true;
        promise.reject(err);
      } else {
        logger.error(`OPEN_FILE_RSP for ${promise.filePath}: unexpected payload length ${payloadLen}.`);
        promise.reject(new Error(`OPEN_FILE_RSP unexpected payload for ${promise.filePath}`));
      }
      return;
    }

    if (currentPromises.readWindow) {
      const promise = currentPromises.readWindow;
      const frame = parseReadWindowFrame(payload);
      const outcome = promise.assembler.push(frame);
      if (outcome.status === "more") {
        promise.resetWatchdog();
        promise.onPacketProgress?.(outcome.receivedBytes);
        return;
      }
      currentPromises.readWindow = null;
      if (outcome.status === "unsupported") {
        readWindowSupported = false;
        promise.resolve({
          supported: false,
          bytesRead: 0,
          data: new Uint8Array(0),
          eof: false
        });
        return;
      }
      if (outcome.status === "error") {
        logger.error(outcome.message);
        promise.reject(new Error(outcome.message));
        return;
      }
      if (readWindowSupported === null) {
        readWindowSupported = true;
      }
      promise.resolve({
        supported: true,
        bytesRead: outcome.bytesRead,
        data: outcome.data,
        eof: outcome.eof
      });
      return;
    }

    if (currentPromises.readChunk) {
      const promise = currentPromises.readChunk;
      currentPromises.readChunk = null;

      if (payloadLen >= 2 && payload.byteLength >= 2) {
        const actualBytesRead = payload.getUint16(0, true);
        logger.log(`READ_CHUNK_RSP: actual bytes read = ${actualBytesRead}`);

        if (actualBytesRead > 0) {
          if (payload.byteLength >= 2 + actualBytesRead) {
            const fileData = new Uint8Array(
              payload.buffer,
              payload.byteOffset + 2,
              actualBytesRead
            ).slice();
            promise.resolve({ actualBytesRead, data: fileData });
          } else {
            logger.error("READ_CHUNK_RSP: payload too short for data.");
            promise.reject(new Error("READ_CHUNK_RSP: inconsistent payload for data"));
          }
        } else {
          promise.resolve({ actualBytesRead: 0, data: new Uint8Array(0) });
        }
      } else {
        logger.error("READ_CHUNK_RSP: payload too short for actual bytes read.");
        promise.reject(new Error("READ_CHUNK_RSP: payload too short"));
      }
      return;
    }

    if (currentPromises.closeFile) {
      const promise = currentPromises.closeFile;
      currentPromises.closeFile = null;

      if (payloadLen === 0) {
        logger.log("CLOSE_FILE_RSP: file closed successfully.");
        promise.resolve();
      } else {
        logger.error(`CLOSE_FILE_RSP: unexpected payload length ${payloadLen}. Assuming closed.`);
        promise.resolve();
      }
      return;
    }

    if (currentPromises.deleteFile) {
      const promise = currentPromises.deleteFile;
      currentPromises.deleteFile = null;

      if (payloadLen === 0) {
        logger.log("DELETE_FILE_RSP: file deleted successfully.");
        promise.resolve();
      } else {
        logger.error(`DELETE_FILE_RSP: unexpected payload length ${payloadLen}.`);
        promise.reject(new Error("Delete failed or not permitted"));
      }
      return;
    }

    if (currentPromises.startAgnssWrite) {
      const promise = currentPromises.startAgnssWrite;
      currentPromises.startAgnssWrite = null;

      if (payloadLen === 0) {
        logger.log("START_AGNSS_WRITE_RSP: device ready to receive AGNSS data (legacy ACK).");
        promise.resolve({ pipelined: false, compressed: false, maxWindowChunks: 1, maxChunkBytes: 216 });
      } else if (payloadLen >= 4 && payload.getUint8(0) === 0) {
        const maxWindowChunks = Math.max(1, payload.getUint8(1));
        const maxChunkBytes = Math.max(16, payload.getUint16(2, true));
        const compressed = payloadLen >= 5 && payload.getUint8(4) === 0x01;
        logger.log(
          `START_AGNSS_WRITE_RSP: pipelined mode negotiated (window=${maxWindowChunks} chunks, maxChunk=${maxChunkBytes} B, compressed=${compressed}).`
        );
        promise.resolve({ pipelined: true, compressed, maxWindowChunks, maxChunkBytes });
      } else if (payloadLen >= 1 && payload.getUint8(0) === 0) {
        logger.log("START_AGNSS_WRITE_RSP: device ready to receive AGNSS data.");
        promise.resolve({ pipelined: false, compressed: false, maxWindowChunks: 1, maxChunkBytes: 216 });
      } else {
        const errCode = payloadLen >= 1 ? payload.getUint8(0) : -1;
        logger.error(`START_AGNSS_WRITE_RSP: error code ${errCode} (len=${payloadLen}).`);
        promise.reject(new Error(`START_AGNSS_WRITE failed (code ${errCode})`));
      }
      return;
    }

    if (currentPromises.writeAgnssChunk) {
      const promise = currentPromises.writeAgnssChunk;
      currentPromises.writeAgnssChunk = null;
      const wasQuiet = suppressNextChunkLogs;
      suppressNextChunkLogs = false;

      if (payloadLen === 0) {
        if (!wasQuiet) {
          logger.log("WRITE_AGNSS_CHUNK_RSP: chunk written successfully.");
        }
        promise.resolve({});
      } else if (payloadLen >= 5 && payload.getUint8(0) === 0) {
        const receivedBytes = payload.getUint32(1, true);
        if (!wasQuiet) {
          logger.log(`WRITE_AGNSS_CHUNK_RSP: window ACK receivedBytes=${receivedBytes}.`);
        }
        promise.resolve({ receivedBytes });
      } else if (payloadLen >= 1 && payload.getUint8(0) === 0) {
        if (!wasQuiet) {
          logger.log("WRITE_AGNSS_CHUNK_RSP: chunk written successfully.");
        }
        promise.resolve({});
      } else {
        const errCode = payloadLen >= 1 ? payload.getUint8(0) : -1;
        logger.error(`WRITE_AGNSS_CHUNK_RSP: error code ${errCode} (len=${payloadLen}).`);
        promise.reject(new Error(`WRITE_AGNSS_CHUNK failed (code ${errCode})`));
      }
      return;
    }

    if (currentPromises.endAgnssWrite) {
      const promise = currentPromises.endAgnssWrite;
      currentPromises.endAgnssWrite = null;

      if (payloadLen === 0 || (payloadLen >= 1 && payload.getUint8(0) === 0)) {
        logger.log("END_AGNSS_WRITE_RSP: AGNSS transfer completed successfully.");
        promise.resolve();
      } else {
        const errCode = payloadLen >= 1 ? payload.getUint8(0) : -1;
        logger.error(`END_AGNSS_WRITE_RSP: error code ${errCode} (len=${payloadLen}).`);
        promise.reject(new Error(`END_AGNSS_WRITE failed (code ${errCode})`));
      }
      return;
    }

    if (currentPromises.gpsWakeup) {
      const promise = currentPromises.gpsWakeup;
      currentPromises.gpsWakeup = null;

      if (payloadLen === 0) {
        logger.log("GPS_WAKEUP_RSP: GPS wakeup executed successfully.");
        promise.resolve();
      } else {
        logger.error(`GPS_WAKEUP_RSP: unexpected payload length ${payloadLen}.`);
        promise.reject(new Error("GPS wakeup failed"));
      }
      return;
    }

    if (currentPromises.gpsKeepAlive) {
      const promise = currentPromises.gpsKeepAlive;
      currentPromises.gpsKeepAlive = null;

      if (payloadLen === 0) {
        logger.log("GPS_KEEP_ALIVE_RSP: keep-alive set successfully.");
        promise.resolve();
      } else {
        logger.error(`GPS_KEEP_ALIVE_RSP: unexpected payload length ${payloadLen}.`);
        promise.reject(new Error("GPS keep-alive failed"));
      }
      return;
    }

    if (currentPromises.writeFindMyKeys) {
      const promise = currentPromises.writeFindMyKeys;
      currentPromises.writeFindMyKeys = null;

      if (payloadLen >= 1 && payload.getUint8(0) === 0x01) {
        logger.log("WRITE_FINDMY_KEYS_RSP: success.");
        promise.resolve({ success: true });
      } else {
        logger.error("WRITE_FINDMY_KEYS_RSP: failed.");
        promise.resolve({ success: false });
      }
      return;
    }

    if (currentPromises.readFindMyKeys) {
      const promise = currentPromises.readFindMyKeys;
      currentPromises.readFindMyKeys = null;

      if (payloadLen === CONSTANTS.FINDMY_KEY_SIZE) {
        const keys = new Uint8Array(payload.buffer, payload.byteOffset, payloadLen);
        logger.log("READ_FINDMY_KEYS_RSP: got keys.");
        promise.resolve({ success: true, keys: new Uint8Array(keys) });
      } else if (payloadLen === 0) {
        logger.log("READ_FINDMY_KEYS_RSP: no keys on device.");
        promise.resolve({ success: false });
      } else {
        logger.error(`READ_FINDMY_KEYS_RSP: unexpected length ${payloadLen}.`);
        promise.reject(new Error("Unexpected READ_FINDMY_KEYS response"));
      }
      return;
    }

    if (currentPromises.getFindMyStatus) {
      const promise = currentPromises.getFindMyStatus;
      currentPromises.getFindMyStatus = null;

      if (payloadLen >= 1) {
        const enabled = payload.getUint8(0) === 0x01;
        logger.log(`GET_FINDMY_STATUS_RSP: enabled=${enabled}.`);
        promise.resolve({ enabled });
      } else {
        logger.error("GET_FINDMY_STATUS_RSP: empty payload.");
        promise.reject(new Error("Empty GET_FINDMY_STATUS response"));
      }
      return;
    }

    if (currentPromises.getAgnssInfo) {
      const promise = currentPromises.getAgnssInfo;
      currentPromises.getAgnssInfo = null;

      if (payloadLen === 0) {
        promise.resolve({
          supported: false,
          version: 0,
          protocol: CONSTANTS.AGNSS_PROTOCOL.CASIC,
          state: CONSTANTS.AGNSS_STATE.IDLE,
          lastError: 0,
          totalRecords: 0,
          sentRecords: 0,
          verifiedSets: { gps: 0, glonass: 0, galileo: 0, bds: 0 }
        });
      } else if (payloadLen >= 16) {
        promise.resolve({
          supported: true,
          version: payload.getUint8(0),
          protocol: payload.getUint8(1),
          state: payload.getUint8(2),
          lastError: payload.getUint8(3),
          totalRecords: payload.getUint16(4, true),
          sentRecords: payload.getUint16(6, true),
          verifiedSets: {
            gps: payload.getUint16(8, true),
            glonass: payload.getUint16(10, true),
            galileo: payload.getUint16(12, true),
            bds: payload.getUint16(14, true)
          }
        });
      } else {
        promise.reject(new Error(`Unexpected GET_AGNSS_INFO payload length ${payloadLen}`));
      }
      return;
    }

    logger.error("Received data but no matching command promise was found.");
  }

  function handleListDirResponse(payload: DataView, payloadLen: number) {
    const promise = currentPromises.listDir;
    if (!promise) {
      return;
    }

    if (payloadLen === 0) {
      logger.error(`LIST_DIR_RSP: empty payload or error for path ${promise.path}`);
      promise.reject(new Error("Empty LIST_DIR_RSP"));
      currentPromises.listDir = null;
      return;
    }

    if (payloadLen === 1 && payload.byteLength >= 1 && payload.getUint8(0) === 0x00) {
      logger.log(`LIST_DIR_RSP for ${promise.path}: no more entries.`);
      if (listDirEntries.length === 0 && promise.onEmpty) {
        promise.onEmpty();
      }
      promise.resolve(listDirEntries);
      currentPromises.listDir = null;
      return;
    }

    if (payload.byteLength < 3) {
      logger.error(`LIST_DIR_RSP: payload too short (${payload.byteLength}B).`);
      promise.reject(new Error("LIST_DIR_RSP too short"));
      currentPromises.listDir = null;
      return;
    }

    let offset = 0;
    const moreFlag = payload.getUint8(offset++);
    const entryType = payload.getUint8(offset++);
    const nameLength = payload.getUint8(offset++);

    if (offset + nameLength > payload.byteLength) {
      logger.error(
        `LIST_DIR_RSP: name length ${nameLength} exceeds payload bounds (${payload.byteLength - offset}).`
      );
      promise.reject(new Error("LIST_DIR_RSP name length error"));
      currentPromises.listDir = null;
      return;
    }

    const nameBytes = new Uint8Array(payload.buffer, payload.byteOffset + offset, nameLength);
    const name = new TextDecoder().decode(nameBytes);
    offset += nameLength;

    logger.log(`LIST_DIR_RSP: Path=${promise.path}, More=${moreFlag}, Type=${entryType}, Name=${name}`);

    let fileSize: number | null = null;
    if (entryType === ENTRY_TYPE.FILE) {
      if (offset + 4 <= payload.byteLength) {
        fileSize = payload.getUint32(offset, true);
        logger.log(`  File Size: ${fileSize}`);
      } else {
        logger.error(`LIST_DIR_RSP: file entry '${name}' missing file size.`);
      }
    }

    const entryFullPath = (promise.path === "/" ? "/" : `${promise.path}/`) + name;
    const sanitizedPath = entryFullPath.replace(/\/\//g, "/");

    listDirEntries.push({
      name,
      type: entryType === ENTRY_TYPE.DIRECTORY ? ENTRY_TYPE.DIRECTORY : ENTRY_TYPE.FILE,
      size: fileSize,
      path: sanitizedPath
    });

    if (promise.onEntry) {
      promise.onEntry(name, entryType, fileSize, sanitizedPath);
    }

    if (moreFlag === 0x00) {
      logger.log(`LIST_DIR_RSP for ${promise.path}: no more entries.`);
      promise.resolve(listDirEntries);
      currentPromises.listDir = null;
    } else {
      logger.log(`LIST_DIR_RSP for ${promise.path}: more entries exist, requesting next...`);
      sendListDirCommand(promise.path);
    }
  }

  async function sendListDirCommand(path: string) {
    let pathLengthForPayload = 0;
    let pathBytesForPayload = new Uint8Array(0);

    if (path !== "/") {
      pathBytesForPayload = new TextEncoder().encode(path);
      pathLengthForPayload = pathBytesForPayload.byteLength;
    }

    const cmdPayloadLength = 1 + pathLengthForPayload;
    const buffer = new ArrayBuffer(1 + 2 + cmdPayloadLength);
    const view = new DataView(buffer);

    let offset = 0;
    view.setUint8(offset++, CONSTANTS.CMD_ID.LIST_DIR);
    view.setUint16(offset, cmdPayloadLength, true);
    offset += 2;
    view.setUint8(offset++, pathLengthForPayload);

    if (pathLengthForPayload > 0) {
      new Uint8Array(buffer, offset).set(pathBytesForPayload);
    }

    return sendBleData(buffer);
  }

  function parseSysInfoPayload(payload: DataView, payloadLen: number): SysInfo {
    let offset = 0;

    const getFloat32 = () => {
      const value = payload.getFloat32(offset, true);
      offset += 4;
      return value;
    };

    const getFloat64 = () => {
      const value = payload.getFloat64(offset, true);
      offset += 8;
      return value;
    };

    const getUint32 = () => {
      const value = payload.getUint32(offset, true);
      offset += 4;
      return value;
    };

    const getUint16 = () => {
      const value = payload.getUint16(offset, true);
      offset += 2;
      return value;
    };

    const getUint8 = () => {
      const value = payload.getUint8(offset);
      offset += 1;
      return value;
    };

    // Check version: 50 = V1 (master), 63 = V2 (with version byte)
    const isV2 = payloadLen === CONSTANTS.SYSINFO_V2_LEN;
    let version: number | undefined;

    if (isV2) {
      version = getUint8();  // Read version byte (should be 2)
    }

    // Parse 50 legacy bytes (same for V1 and V2)
    const baseInfo: SysInfo = {
      latitude: getFloat64(),
      longitude: getFloat64(),
      altitude: getFloat32(),
      satellites: getUint32(),
      hdop: getFloat32(),
      speed: getFloat32(),
      course: getFloat32(),
      year: getUint16(),
      month: getUint8(),
      day: getUint8(),
      hour: getUint8(),
      minute: getUint8(),
      second: getUint8(),
      locationValid: getUint8(),
      dateTimeValid: getUint8(),
      batteryVoltage: getFloat32(),
      gpsState: getUint8()
    };

    // V2 additional fields
    if (isV2) {
      return {
        ...baseInfo,
        version,
        keepAliveRemainingS: getUint16(),
        batteryPercent: getUint8(),
        isStationary: getUint8(),
        temperatureC: getFloat32(),
        pressurePa: getFloat32()
      };
    }

    // V1 (no additional fields)
    return baseInfo;
  }

  async function getSysInfo() {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    const payloadLength = 0;
    const buffer = new ArrayBuffer(1 + 2);
    const view = new DataView(buffer);

    view.setUint8(0, CONSTANTS.CMD_ID.GET_SYS_INFO);
    view.setUint16(1, payloadLength, true);

    return new Promise<SysInfo>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.getSysInfo) {
          currentPromises.getSysInfo = null;
          reject(new Error("Timeout waiting for system info response"));
        }
      }, 5000);

      currentPromises.getSysInfo = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.getSysInfo = null;
        reject(error as Error);
      });
    });
  }

  async function listDirectory(
    path: string,
    onEntry?: (name: string, type: number, size: number | null, entryPath: string) => void,
    onEmpty?: () => void
  ) {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    listDirEntries = [];

    return new Promise<FileEntry[]>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.listDir) {
          currentPromises.listDir = null;
          reject(new Error("Timeout waiting for directory listing"));
        }
      }, 10000);

      currentPromises.listDir = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        },
        path,
        onEntry,
        onEmpty
      };

      sendListDirCommand(path).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.listDir = null;
        reject(error as Error);
      });
    });
  }

  async function sendOpenFileCommand(cmdId: number, filePath: string, timeoutMs: number) {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log(`Opening file (cmd=0x${cmdId.toString(16)}): ${filePath}...`);

    return new Promise<{ filePath: string; fileSize: number }>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.openFile) {
          currentPromises.openFile = null;
          reject(new Error("Timeout waiting for file open response"));
        }
      }, timeoutMs);

      currentPromises.openFile = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        },
        filePath
      };

      const pathBytes = new TextEncoder().encode(filePath);
      const payloadLength = 1 + pathBytes.byteLength;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      let offset = 0;
      view.setUint8(offset++, cmdId);
      view.setUint16(offset, payloadLength, true);
      offset += 2;
      view.setUint8(offset++, pathBytes.byteLength);
      new Uint8Array(buffer, offset).set(pathBytes);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.openFile = null;
        reject(error as Error);
      });
    });
  }

  async function openFile(filePath: string) {
    return sendOpenFileCommand(CONSTANTS.CMD_ID.OPEN_FILE, filePath, 5000);
  }

  async function openFileCompressed(filePath: string) {
    try {
      return await sendOpenFileCommand(CONSTANTS.CMD_ID.OPEN_FILE_COMPRESSED, filePath, 20000);
    } catch (error) {
      const err = error as Error & { emptyOpenResponse?: boolean };
      if (err.emptyOpenResponse && isConnected) {
        logger.log(
          `OPEN_FILE_COMPRESSED returned empty payload for ${filePath}; falling back to OPEN_FILE (0x02).`
        );
        return openFile(filePath);
      }
      throw error;
    }
  }

  async function readFileChunk(offsetValue: number, bytesToRead: number) {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log(`Reading chunk: offset=${offsetValue}, length=${bytesToRead}`);

    return new Promise<{ actualBytesRead: number; data: Uint8Array }>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.readChunk) {
          currentPromises.readChunk = null;
          reject(new Error("Timeout waiting for read chunk response"));
        }
      }, 10000);

      currentPromises.readChunk = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const payloadLength = 4 + 2;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      let idx = 0;
      view.setUint8(idx++, CONSTANTS.CMD_ID.READ_CHUNK);
      view.setUint16(idx, payloadLength, true);
      idx += 2;
      view.setUint32(idx, offsetValue, true);
      idx += 4;
      view.setUint16(idx, bytesToRead, true);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.readChunk = null;
        reject(error as Error);
      });
    });
  }

  async function readFileWindow(
    offset: number,
    windowLen: number,
    maxChunkBytes: number,
    onPacketProgress?: (windowReceivedBytes: number) => void
  ): Promise<ReadWindowResult> {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }
    if (readWindowSupported === false) {
      return {
        supported: false,
        bytesRead: 0,
        data: new Uint8Array(0),
        eof: false
      };
    }

    return new Promise<ReadWindowResult>((resolve, reject) => {
      const assembler = createReadWindowAssembler(offset, windowLen);
      let timeoutId: ReturnType<typeof setTimeout> | null = null;
      const armWatchdog = () => {
        if (timeoutId !== null) clearTimeout(timeoutId);
        timeoutId = setTimeout(() => {
          if (currentPromises.readWindow) {
            currentPromises.readWindow = null;
            reject(new Error("Timeout waiting for READ_WINDOW data"));
          }
        }, 5000);
      };
      armWatchdog();

      currentPromises.readWindow = {
        assembler,
        resetWatchdog: armWatchdog,
        onPacketProgress,
        resolve: (result) => {
          if (timeoutId !== null) clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          if (timeoutId !== null) clearTimeout(timeoutId);
          reject(error);
        }
      };

      const buffer = encodeReadWindowCommand(offset, windowLen, maxChunkBytes);
      sendBleData(buffer, true).catch((error) => {
        if (timeoutId !== null) clearTimeout(timeoutId);
        currentPromises.readWindow = null;
        reject(error as Error);
      });
    });
  }

  async function closeFile() {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log("Closing file...");

    return new Promise<void>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.closeFile) {
          currentPromises.closeFile = null;
          resolve();
        }
      }, 3000);

      currentPromises.closeFile = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const payloadLength = 0;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      view.setUint8(0, CONSTANTS.CMD_ID.CLOSE_FILE);
      view.setUint16(1, payloadLength, true);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.closeFile = null;
        reject(error as Error);
      });
    });
  }

  async function deleteFile(filePath: string) {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log(`Sending DELETE_FILE for: ${filePath}`);

    return new Promise<void>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.deleteFile) {
          currentPromises.deleteFile = null;
          reject(new Error("Timeout waiting for delete response"));
        }
      }, 3000);

      currentPromises.deleteFile = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const pathBytes = new TextEncoder().encode(filePath);
      const payloadLength = 1 + pathBytes.byteLength;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      let offset = 0;
      view.setUint8(offset++, CONSTANTS.CMD_ID.DELETE_FILE);
      view.setUint16(offset, payloadLength, true);
      offset += 2;
      view.setUint8(offset++, pathBytes.byteLength);
      new Uint8Array(buffer, offset).set(pathBytes);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.deleteFile = null;
        reject(error as Error);
      });
    });
  }

  function onConnectionChanged(callback: ConnectionChangedCallback) {
    connectionChangedCallback = callback;
  }

  function getConnectionStatus() {
    return isConnected;
  }

  function getMtuSize() {
    return mtuSize;
  }

  async function triggerGpsWakeup() {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log("Triggering GPS wakeup...");

    return new Promise<void>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.gpsWakeup) {
          currentPromises.gpsWakeup = null;
          reject(new Error("Timeout waiting for GPS wakeup response"));
        }
      }, 5000);

      currentPromises.gpsWakeup = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const payloadLength = 0;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      view.setUint8(0, CONSTANTS.CMD_ID.GPS_WAKEUP);
      view.setUint16(1, payloadLength, true);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.gpsWakeup = null;
        reject(error as Error);
      });
    });
  }

  async function startAgnssWrite(options?: StartAgnssWriteOptions): Promise<StartAgnssWriteResult> {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log("Starting AGNSS write...");

    return new Promise<StartAgnssWriteResult>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.startAgnssWrite) {
          currentPromises.startAgnssWrite = null;
          reject(new Error("Timeout waiting for START_AGNSS_WRITE response"));
        }
      }, 10000);

      currentPromises.startAgnssWrite = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const payloadLength = options ? 26 : 0;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      view.setUint8(0, CONSTANTS.CMD_ID.START_AGNSS_WRITE);
      view.setUint16(1, payloadLength, true);

      if (options) {
        let flags = 0;
        const hasUtc =
          typeof options.refUtcSec === "number" &&
          Number.isFinite(options.refUtcSec) &&
          options.refUtcSec > 0;
        const hasPos =
          typeof options.refLat === "number" &&
          Number.isFinite(options.refLat) &&
          typeof options.refLon === "number" &&
          Number.isFinite(options.refLon);
        if (hasUtc) flags |= 0x01;
        if (hasPos) flags |= 0x02;
        if (options.pipelined) flags |= 0x04;
        if (options.compressed) flags |= 0x08;

        view.setUint8(3, options.profileCode & 0xff);
        view.setUint8(4, flags);
        view.setUint32(5, options.totalBytes >>> 0, true);
        view.setBigUint64(9, hasUtc ? BigInt(Math.floor(options.refUtcSec!)) : 0n, true);
        view.setInt32(17, hasPos ? Math.round(options.refLat! * 1e7) : 0, true);
        view.setInt32(21, hasPos ? Math.round(options.refLon! * 1e7) : 0, true);
        view.setInt32(
          25,
          hasPos && typeof options.refAltM === "number" && Number.isFinite(options.refAltM)
            ? Math.round(options.refAltM * 10)
            : 0,
          true
        );
      }

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.startAgnssWrite = null;
        reject(error as Error);
      });
    });
  }

  async function writeAgnssChunk(chunkData: Uint8Array, quietLog = false): Promise<WriteAgnssChunkResult> {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    const chunkSize = chunkData.byteLength;
    if (!quietLog) {
      logger.log(`Writing AGNSS chunk of ${chunkSize} bytes...`);
    }

    return new Promise<WriteAgnssChunkResult>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.writeAgnssChunk) {
          currentPromises.writeAgnssChunk = null;
          suppressNextChunkLogs = false;
          reject(new Error("Timeout waiting for WRITE_AGNSS_CHUNK response"));
        }
      }, 10000);

      suppressNextChunkLogs = quietLog;
      currentPromises.writeAgnssChunk = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const payloadLength = 2 + chunkSize;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);
      let offset = 0;

      view.setUint8(offset++, CONSTANTS.CMD_ID.WRITE_AGNSS_CHUNK);
      view.setUint16(offset, payloadLength, true);
      offset += 2;
      view.setUint16(offset, chunkSize, true);
      offset += 2;
      new Uint8Array(buffer, offset).set(chunkData);

      sendBleData(buffer, quietLog).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.writeAgnssChunk = null;
        suppressNextChunkLogs = false;
        reject(error as Error);
      });
    });
  }

  async function writeAgnssChunkNoAck(chunkData: Uint8Array, quietLog = true): Promise<void> {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    const chunkSize = chunkData.byteLength;
    if (chunkSize === 0 || chunkSize > 0x7fff) {
      return Promise.reject(new Error(`Invalid pipelined AGNSS chunk size: ${chunkSize}`));
    }

    const payloadLength = 2 + chunkSize;
    const buffer = new ArrayBuffer(1 + 2 + payloadLength);
    const view = new DataView(buffer);
    let offset = 0;

    view.setUint8(offset++, CONSTANTS.CMD_ID.WRITE_AGNSS_CHUNK);
    view.setUint16(offset, payloadLength, true);
    offset += 2;
    view.setUint16(offset, (chunkSize | 0x8000) & 0xffff, true);
    offset += 2;
    new Uint8Array(buffer, offset).set(chunkData);

    await sendBleData(buffer, quietLog);
  }

  async function endAgnssWrite() {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log("Ending AGNSS write...");

    return new Promise<void>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.endAgnssWrite) {
          currentPromises.endAgnssWrite = null;
          reject(new Error("Timeout waiting for END_AGNSS_WRITE response"));
        }
      }, 15000);

      currentPromises.endAgnssWrite = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const payloadLength = 0;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      view.setUint8(0, CONSTANTS.CMD_ID.END_AGNSS_WRITE);
      view.setUint16(1, payloadLength, true);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.endAgnssWrite = null;
        reject(error as Error);
      });
    });
  }

  async function setGpsKeepAlive(durationMinutes: number) {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log(`Setting GPS keep-alive for ${durationMinutes} minutes...`);

    return new Promise<void>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.gpsKeepAlive) {
          currentPromises.gpsKeepAlive = null;
          reject(new Error("Timeout waiting for GPS keep-alive response"));
        }
      }, 5000);

      currentPromises.gpsKeepAlive = {
        resolve: () => {
          clearTimeout(timeoutId);
          resolve();
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const payloadLength = 2;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);

      view.setUint8(0, CONSTANTS.CMD_ID.GPS_KEEP_ALIVE);
      view.setUint16(1, payloadLength, true);
      view.setUint16(3, durationMinutes, true);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.gpsKeepAlive = null;
        reject(error as Error);
      });
    });
  }

  async function writeFindMyKeys(keysData: Uint8Array) {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log("Writing FindMy keys to device...");

    return new Promise<{ success: boolean }>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.writeFindMyKeys) {
          currentPromises.writeFindMyKeys = null;
          reject(new Error("Timeout waiting for WRITE_FINDMY_KEYS response"));
        }
      }, 5000);

      currentPromises.writeFindMyKeys = {
        resolve: (result) => { clearTimeout(timeoutId); resolve(result); },
        reject: (error) => { clearTimeout(timeoutId); reject(error); }
      };

      const payloadLength = keysData.byteLength;
      const buffer = new ArrayBuffer(1 + 2 + payloadLength);
      const view = new DataView(buffer);
      view.setUint8(0, CONSTANTS.CMD_ID.WRITE_FINDMY_KEYS);
      view.setUint16(1, payloadLength, true);
      new Uint8Array(buffer, 3).set(keysData);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.writeFindMyKeys = null;
        reject(error as Error);
      });
    });
  }

  async function readFindMyKeys() {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log("Reading FindMy keys from device...");

    return new Promise<{ success: boolean; keys?: Uint8Array }>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.readFindMyKeys) {
          currentPromises.readFindMyKeys = null;
          reject(new Error("Timeout waiting for READ_FINDMY_KEYS response"));
        }
      }, 5000);

      currentPromises.readFindMyKeys = {
        resolve: (result) => { clearTimeout(timeoutId); resolve(result); },
        reject: (error) => { clearTimeout(timeoutId); reject(error); }
      };

      const buffer = new ArrayBuffer(1 + 2);
      const view = new DataView(buffer);
      view.setUint8(0, CONSTANTS.CMD_ID.READ_FINDMY_KEYS);
      view.setUint16(1, 0, true);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.readFindMyKeys = null;
        reject(error as Error);
      });
    });
  }

  async function getFindMyStatus() {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    logger.log("Querying FindMy status...");

    return new Promise<{ enabled: boolean }>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.getFindMyStatus) {
          currentPromises.getFindMyStatus = null;
          reject(new Error("Timeout waiting for GET_FINDMY_STATUS response"));
        }
      }, 5000);

      currentPromises.getFindMyStatus = {
        resolve: (result) => { clearTimeout(timeoutId); resolve(result); },
        reject: (error) => { clearTimeout(timeoutId); reject(error); }
      };

      const buffer = new ArrayBuffer(1 + 2);
      const view = new DataView(buffer);
      view.setUint8(0, CONSTANTS.CMD_ID.GET_FINDMY_STATUS);
      view.setUint16(1, 0, true);

      sendBleData(buffer).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.getFindMyStatus = null;
        reject(error as Error);
      });
    });
  }

  async function getAgnssInfo() {
    if (!isConnected) {
      return Promise.reject(new Error("Not connected"));
    }

    return new Promise<AgnssInfo>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.getAgnssInfo) {
          currentPromises.getAgnssInfo = null;
          reject(new Error("Timeout waiting for GET_AGNSS_INFO response"));
        }
      }, 5000);

      currentPromises.getAgnssInfo = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };

      const buffer = new ArrayBuffer(1 + 2);
      const view = new DataView(buffer);
      view.setUint8(0, CONSTANTS.CMD_ID.GET_AGNSS_INFO);
      view.setUint16(1, 0, true);

      sendBleData(buffer, true).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.getAgnssInfo = null;
        reject(error as Error);
      });
    });
  }

  function handleDiagData(event: Event) {
    const target = event.target as BluetoothRemoteGATTCharacteristic;
    const value = target.value;
    if (!value) return;
    diagLineBuffer += new TextDecoder().decode(
      new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
    );
    let newline = diagLineBuffer.indexOf("\n");
    while (newline >= 0) {
      const line = diagLineBuffer.slice(0, newline).replace(/\r$/, "");
      diagLineBuffer = diagLineBuffer.slice(newline + 1);
      if (line.startsWith("$")) {
        for (const listener of nmeaStreamListeners) listener(line);
      }
      newline = diagLineBuffer.indexOf("\n");
    }
    // A malformed stream must not grow this buffer without bound.
    if (diagLineBuffer.length > 512) diagLineBuffer = "";
  }

  /** `true` while the device link can stream raw NMEA.
   *
   * The tap goes out on the NUS `tx` characteristic (tagged frame), so any
   * browser that can talk to the tracker can receive it.
   */
  function hasNmeaStream() {
    return isConnected;
  }

  /** Why the diagnostic service could not be used (kept for compatibility). */
  function getNmeaStreamError() {
    return diagError;
  }

  /** Subscribe to raw NMEA sentences from the opt-in tap. */
  function onNmeaStream(listener: (line: string) => void) {
    nmeaStreamListeners.add(listener);
    return () => {
      nmeaStreamListeners.delete(listener);
    };
  }

  function sendNmeaStreamCommand(payload: Uint8Array) {
    return new Promise<NmeaStreamResponse>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        if (currentPromises.nmeaStream) {
          currentPromises.nmeaStream = null;
          reject(new Error("Timeout waiting for NMEA_STREAM response"));
        }
      }, 5000);
      currentPromises.nmeaStream = {
        resolve: (result) => {
          clearTimeout(timeoutId);
          resolve(result);
        },
        reject: (error) => {
          clearTimeout(timeoutId);
          reject(error);
        }
      };
      const buffer = new ArrayBuffer(3 + payload.length);
      const view = new DataView(buffer);
      view.setUint8(0, CONSTANTS.CMD_ID.NMEA_STREAM);
      view.setUint16(1, payload.length, true);
      new Uint8Array(buffer, 3).set(payload);
      sendBleData(buffer, true).catch((error) => {
        clearTimeout(timeoutId);
        currentPromises.nmeaStream = null;
        reject(error as Error);
      });
    });
  }

  /** Open the tap for `seconds` with a sentence `mask` (GSV=1, GGA=2, RMC=4, GSA=8). */
  async function enableNmeaStream(mask: number, seconds: number) {
    if (!diagCharacteristic) {
      throw new Error("NMEA stream is not supported by this device");
    }
    const payload = new Uint8Array(4);
    payload[0] = 1;
    payload[1] = mask & 0x0f;
    payload[2] = seconds & 0xff;
    payload[3] = (seconds >> 8) & 0xff;
    return sendNmeaStreamCommand(payload);
  }

  /** Close the tap now (the window also closes on its own). */
  async function disableNmeaStream() {
    if (!diagCharacteristic) return;
    await sendNmeaStreamCommand(new Uint8Array([0]));
  }

  return {
    connect,
    disconnect,
    isConnected: getConnectionStatus,
    getMtuSize,
    onConnectionChanged,
    getSysInfo,
    getAgnssInfo,
    listDirectory,
    openFile,
    openFileCompressed,
    readFileChunk,
    readFileWindow,
    closeFile,
    deleteFile,
    startAgnssWrite,
    writeAgnssChunk,
    writeAgnssChunkNoAck,
    endAgnssWrite,
    triggerGpsWakeup,
    setGpsKeepAlive,
    writeFindMyKeys,
    readFindMyKeys,
    getFindMyStatus,
    hasNmeaStream,
    getNmeaStreamError,
    onNmeaStream,
    enableNmeaStream,
    disableNmeaStream
  };
}

export default createBleService;

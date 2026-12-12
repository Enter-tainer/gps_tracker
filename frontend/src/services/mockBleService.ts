/**
 * Browser mock of the device's BLE link, used by the antenna-panel E2E run.
 *
 * Web Bluetooth needs a real adapter and a user gesture, so an automated browser
 * cannot pair with the tracker. This mock answers the same API surface as
 * `createBleService` and emits a synthetic `$xxGSV` stream when the tap is
 * enabled: the panel's request, parsing, rolling window and rendering are the
 * production code, only the radio is replaced.
 *
 * It is only created when the page is loaded with `?mockBle=1`.
 */

import type { Logger } from "../hooks/useLogger";
import type { ReadWindowResult } from "./bleReadWindow";
import type { createBleService } from "./bleService";
import type {
  AgnssInfo,
  FileEntry,
  StartAgnssWriteOptions,
  StartAgnssWriteResult,
  SysInfo,
  WriteAgnssChunkResult
} from "../types/ble";

type BleService = ReturnType<typeof createBleService>;

type MockSat = {
  talker: string;
  prn: number;
  elevation: number;
  azimuth: number;
  cn0: number;
};

/** A realistic multi-constellation sky: 14 satellites, 5 constellations. */
const SKY: MockSat[] = [
  { talker: "GP", prn: 2, elevation: 67, azimuth: 229, cn0: 45 },
  { talker: "GP", prn: 5, elevation: 41, azimuth: 192, cn0: 41 },
  { talker: "GP", prn: 12, elevation: 23, azimuth: 318, cn0: 34 },
  { talker: "GP", prn: 25, elevation: 14, azimuth: 76, cn0: 29 },
  { talker: "GP", prn: 29, elevation: 8, azimuth: 140, cn0: 24 },
  { talker: "GL", prn: 65, elevation: 54, azimuth: 120, cn0: 39 },
  { talker: "GL", prn: 72, elevation: 31, azimuth: 300, cn0: 33 },
  { talker: "GA", prn: 11, elevation: 61, azimuth: 30, cn0: 42 },
  { talker: "GA", prn: 19, elevation: 18, azimuth: 150, cn0: 27 },
  { talker: "GB", prn: 30, elevation: 74, azimuth: 259, cn0: 46 },
  { talker: "GB", prn: 38, elevation: 26, azimuth: 100, cn0: 31 },
  { talker: "GQ", prn: 193, elevation: 48, azimuth: 180, cn0: 36 }
];

function nmea(body: string): string {
  let checksum = 0;
  for (let i = 0; i < body.length; i += 1) {
    checksum ^= body.charCodeAt(i);
  }
  return `$${body}*${checksum.toString(16).toUpperCase().padStart(2, "0")}`;
}

function gsvLines(epoch: number): string[] {
  const wobble = Math.round(Math.sin(epoch / 3) * 2);
  const lines: string[] = [];
  for (const talker of ["GP", "GL", "GA", "GB", "GQ"]) {
    const sats = SKY.filter((sat) => sat.talker === talker);
    for (let start = 0; start < sats.length; start += 4) {
      const chunk = sats.slice(start, start + 4);
      const body = [
        `${talker}GSV`,
        String(Math.ceil(sats.length / 4)),
        String(start / 4 + 1),
        String(sats.length),
        ...chunk.flatMap((sat) => [
          String(sat.prn).padStart(2, "0"),
          String(sat.elevation).padStart(2, "0"),
          String(sat.azimuth).padStart(3, "0"),
          String(Math.max(0, sat.cn0 + wobble)).padStart(2, "0")
        ])
      ].join(",");
      lines.push(nmea(body));
    }
  }
  return lines;
}

const SYS_INFO: SysInfo = {
  latitude: 30.9074,
  longitude: 101.0,
  altitude: 3600,
  satellites: 12,
  hdop: 0.8,
  speed: 0,
  course: 0,
  year: 2026,
  month: 12,
  day: 12,
  hour: 12,
  minute: 0,
  second: 0,
  locationValid: 1,
  dateTimeValid: 1,
  batteryVoltage: 3.9,
  gpsState: 3,
  keepAliveRemainingS: 0,
  version: 2,
  batteryPercent: 78,
  isStationary: 1,
  temperatureC: 24,
  pressurePa: 101325
};

const AGNSS_INFO: AgnssInfo = {
  supported: true,
  version: 1,
  protocol: 0,
  state: 0,
  lastError: 0,
  totalRecords: 0,
  sentRecords: 0,
  verifiedSets: { gps: 0, glonass: 0, galileo: 0, bds: 0 }
};

export function createMockBleService(
  logger: Logger,
  options: { nmea?: boolean } = {}
): BleService {
  const withNmea = options.nmea !== false;
  let connected = true;
  let connectionCallback: ((connected: boolean, name?: string) => void) | null = null;
  const listeners = new Set<(line: string) => void>();
  let timer: number | null = null;
  let epoch = 0;
  let streamSeconds = 0;

  const stopTimer = () => {
    if (timer !== null) {
      window.clearInterval(timer);
      timer = null;
    }
  };

  const connect = async () => {
    connected = true;
    connectionCallback?.(true, "Mock Tracker");
    logger.log("[mock] 已连接模拟设备");
    return true;
  };

  const disconnect = () => {
    stopTimer();
    connected = false;
    connectionCallback?.(false);
  };

  const hasNmeaStream = () => withNmea;
  const getNmeaStreamError = () => (withNmea ? null : "mock old firmware has no diagnostic service");

  const onNmeaStream = (listener: (line: string) => void) => {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  };

  const enableNmeaStream = async (mask: number, seconds: number) => {
    if (!withNmea) {
      throw new Error("NMEA stream is not supported by this device");
    }
    stopTimer();
    epoch = 0;
    streamSeconds = seconds;
    logger.log(`[mock] NMEA 流开启：mask=0x${mask.toString(16)} ${seconds}s`);
    await new Promise((resolve) => window.setTimeout(resolve, 150));
    timer = window.setInterval(() => {
      epoch += 1;
      if (epoch > streamSeconds) {
        stopTimer();
        return;
      }
      for (const line of gsvLines(epoch)) {
        for (const listener of listeners) listener(line);
      }
      if (mask & 0x02) {
        const gga = nmea("GPGGA,120000.00,3054.4440,N,10100.0000,E,1,12,0.8,3600.0,M,0.0,M,,");
        for (const listener of listeners) listener(gga);
      }
    }, 1000);
    return { accepted: true, mask };
  };

  const disableNmeaStream = async () => {
    stopTimer();
    logger.log("[mock] NMEA 流关闭");
  };

  const listDirectory = async (
    _path: string,
    onEntry?: (name: string, type: number, size: number | null, entryPath: string) => void
  ): Promise<FileEntry[]> => {
    const entries: FileEntry[] = [
      { name: "2026", type: 1, size: null, path: "/2026" },
      { name: "mock.gpz", type: 0, size: 4096, path: "/mock.gpz" }
    ];
    entries.forEach((entry) => onEntry?.(entry.name, entry.type, entry.size, entry.path));
    return entries;
  };

  const openFile = async (filePath: string) => ({ filePath, fileSize: 4096 });
  const openFileCompressed = async (filePath: string) => ({ filePath, fileSize: 4096 });
  const readFileChunk = async (_offset: number, bytesToRead: number) => ({
    actualBytesRead: 0,
    data: new Uint8Array(bytesToRead)
  });
  const readFileWindow = async (): Promise<ReadWindowResult> => ({
    supported: false,
    bytesRead: 0,
    data: new Uint8Array(0),
    eof: false
  });
  const closeFile = async () => undefined;
  const deleteFile = async () => undefined;
  const getSysInfo = async () => SYS_INFO;
  const getAgnssInfo = async () => AGNSS_INFO;
  const triggerGpsWakeup = async () => undefined;
  const setGpsKeepAlive = async (_minutes: number) => undefined;
  const startAgnssWrite = async (
    _options?: StartAgnssWriteOptions
  ): Promise<StartAgnssWriteResult> => ({
    pipelined: false,
    compressed: false,
    maxWindowChunks: 0,
    maxChunkBytes: 0
  });
  const writeAgnssChunk = async (_chunk: Uint8Array): Promise<WriteAgnssChunkResult> => ({});
  const writeAgnssChunkNoAck = async (_chunk: Uint8Array): Promise<void> => undefined;
  const endAgnssWrite = async () => undefined;
  const writeFindMyKeys = async (_keys: Uint8Array) => ({ success: true });
  const readFindMyKeys = async () => ({ success: false });
  const getFindMyStatus = async () => ({ enabled: false });

  return {
    connect,
    disconnect,
    isConnected: () => connected,
    getMtuSize: () => 247,
    onConnectionChanged: (callback) => {
      connectionCallback = callback;
    },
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

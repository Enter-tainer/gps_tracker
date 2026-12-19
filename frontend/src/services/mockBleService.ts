/**
 * Browser mock of the device's BLE Mux v2 link (`?mockBle=1`).
 */

import { CONSTANTS } from "../constants";
import type { Logger } from "../hooks/useLogger";
import {
  CAP_DISPLAY_BRIGHTNESS,
  CAP_GPSL0_DL,
  CAP_NMEA_TAP,
  CAP_TRACK_PROFILE
} from "./bleMux";
import type { createBleService } from "./bleService";
import type {
  AgnssInfo,
  BulkDownloadOptions,
  BulkDownloadResult,
  BulkUploadOptions,
  FileEntry,
  SysInfo,
  TelemetryDemand,
  TelemetryConfig,
  TelemetryStatus
} from "../types/ble";

type BleService = ReturnType<typeof createBleService>;

type MockSat = {
  talker: string;
  prn: number;
  elevation: number;
  azimuth: number;
  /** `null` simulates a visible satellite blocked by a building/body. */
  cn0: number | null;
  signalId: string;
  inUse: boolean;
};

const SKY: MockSat[] = [
  { talker: "GP", prn: 2, elevation: 67, azimuth: 229, cn0: 45, signalId: "1", inUse: true },
  { talker: "GP", prn: 5, elevation: 41, azimuth: 192, cn0: 41, signalId: "1", inUse: true },
  { talker: "GP", prn: 12, elevation: 23, azimuth: 318, cn0: 34, signalId: "1", inUse: true },
  { talker: "GP", prn: 25, elevation: 14, azimuth: 76, cn0: 29, signalId: "1", inUse: false },
  { talker: "GP", prn: 29, elevation: 8, azimuth: 140, cn0: null, signalId: "1", inUse: false },
  { talker: "GP", prn: 50, elevation: 52, azimuth: 168, cn0: 32, signalId: "1", inUse: false },
  { talker: "GL", prn: 65, elevation: 54, azimuth: 120, cn0: 39, signalId: "1", inUse: true },
  { talker: "GL", prn: 72, elevation: 31, azimuth: 300, cn0: 33, signalId: "1", inUse: true },
  { talker: "GL", prn: 81, elevation: 16, azimuth: 350, cn0: null, signalId: "1", inUse: false },
  { talker: "GA", prn: 11, elevation: 61, azimuth: 30, cn0: 42, signalId: "7", inUse: true },
  { talker: "GA", prn: 19, elevation: 18, azimuth: 150, cn0: 27, signalId: "7", inUse: false },
  { talker: "GB", prn: 30, elevation: 74, azimuth: 259, cn0: 46, signalId: "1", inUse: true },
  { talker: "GB", prn: 38, elevation: 26, azimuth: 100, cn0: 35, signalId: "1", inUse: true },
  { talker: "GB", prn: 44, elevation: 11, azimuth: 25, cn0: null, signalId: "1", inUse: false },
  { talker: "GQ", prn: 193, elevation: 48, azimuth: 180, cn0: 38, signalId: "1", inUse: true },
  { talker: "GQ", prn: 195, elevation: 71, azimuth: 55, cn0: 43, signalId: "1", inUse: true }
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
          sat.cn0 === null ? "" : String(Math.max(10, sat.cn0 + wobble)).padStart(2, "0")
        ]),
        chunk[0]?.signalId ?? "1"
      ].join(",");
      lines.push(nmea(body));
    }
  }
  return lines;
}

function formatNmeaLatLon(lat: number, lon: number): [string, string, string, string] {
  const latAbs = Math.abs(lat);
  const latDeg = Math.floor(latAbs);
  const latMin = (latAbs - latDeg) * 60;
  const lonAbs = Math.abs(lon);
  const lonDeg = Math.floor(lonAbs);
  const lonMin = (lonAbs - lonDeg) * 60;
  return [
    `${String(latDeg).padStart(2, "0")}${latMin.toFixed(4).padStart(7, "0")}`,
    lat >= 0 ? "N" : "S",
    `${String(lonDeg).padStart(3, "0")}${lonMin.toFixed(4).padStart(7, "0")}`,
    lon >= 0 ? "E" : "W"
  ];
}

const BASE_SYS_INFO: SysInfo = {
  latitude: 30.9074,
  longitude: 101.0,
  altitude: 3600,
  satellites: 12,
  hdop: 0.8,
  speed: 0,
  course: 0,
  year: 2026,
  month: 12,
  day: 13,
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
  version: 2,
  protocol: 0,
  state: 0,
  lastError: 0,
  totalRecords: 0,
  sentRecords: 0,
  verifiedSets: { gps: 0, glonass: 0, galileo: 0, bds: 0 },
  startUtc: 0,
  expiresUtc: 0
};

export function createMockBleService(
  logger: Logger,
  options: { nmea?: boolean; sleeping?: boolean } = {}
): BleService {
  const nmeaSupported = options.nmea ?? true;
  let connected = false;
  let gpsAwake = !(options.sleeping ?? false);
  let onConnChanged: ((c: boolean, name?: string) => void) | null = null;
  const sysInfoListeners = new Set<(info: SysInfo) => void>();
  const nmeaListeners = new Set<(line: string) => void>();

  let telemTimer: ReturnType<typeof setInterval> | null = null;
  let nmeaMask: number = CONSTANTS.NMEA_MASK.DEFAULT;
  let epoch = 0;
  let telemetryDemand = {
    appInForeground: true,
    liveTabVisible: true
  };

  function wantsPassiveTelemetry(): boolean {
    return telemetryDemand.appInForeground && telemetryDemand.liveTabVisible;
  }

  function stopTimers() {
    if (telemTimer !== null) {
      clearInterval(telemTimer);
      telemTimer = null;
    }
  }

  function startTimers(intervalMs: number) {
    stopTimers();
    if (intervalMs <= 0) return;
    telemTimer = setInterval(() => {
      if (!connected) return;
      epoch += 1;
      const snap: SysInfo = {
        ...BASE_SYS_INFO,
        second: epoch % 60,
        gpsState: gpsAwake ? 3 : 2,
        satellites: gpsAwake ? 12 : 0
      };
      for (const l of sysInfoListeners) l(snap);
      if (nmeaSupported && gpsAwake && nmeaMask !== 0) {
        // Gentle realistic static drift (~1.5m radius) + converging EPE.
        const lat = BASE_SYS_INFO.latitude + Math.sin(epoch * 0.37) * 0.000014 + Math.cos(epoch * 0.13) * 0.000007;
        const lon = BASE_SYS_INFO.longitude + Math.cos(epoch * 0.29) * 0.000018;
        const [latStr, ns, lonStr, ew] = formatNmeaLatLon(lat, lon);
        const hh = String(Math.floor((epoch / 3600) % 24)).padStart(2, "0");
        const mm = String(Math.floor((epoch / 60) % 60)).padStart(2, "0");
        const ss = String(epoch % 60).padStart(2, "0");
        const utc = `${hh}${mm}${ss}.000`;

        if ((nmeaMask & 0x01) !== 0) {
          for (const line of gsvLines(epoch)) {
            for (const l of nmeaListeners) l(line);
          }
        }
        if ((nmeaMask & 0x02) !== 0) {
          const hdop = (0.65 + Math.max(0, 1.2 - epoch * 0.08) + Math.sin(epoch * 0.2) * 0.05).toFixed(2);
          const alt = (3600.4 + Math.sin(epoch * 0.25) * 0.6).toFixed(1);
          const line = nmea(`GNGGA,${utc},${latStr},${ns},${lonStr},${ew},2,11,${hdop},${alt},M,-12.4,M,,`);
          for (const l of nmeaListeners) l(line);
        }
        if ((nmeaMask & 0x04) !== 0) {
          const spd = (0.12 + Math.abs(Math.sin(epoch * 0.4)) * 0.25).toFixed(2);
          const cog = ((epoch * 7) % 360).toFixed(1);
          const line = nmea(`GNRMC,${utc},A,${latStr},${ns},${lonStr},${ew},${spd},${cog},131226,,,D`);
          for (const l of nmeaListeners) l(line);
        }
        if ((nmeaMask & 0x08) !== 0) {
          const active = SKY.filter((s) => s.inUse && s.talker === "GP").map((s) => String(s.prn).padStart(2, "0"));
          while (active.length < 12) active.push("");
          const line = nmea(`GNGSA,A,3,${active.join(",")},1.35,0.72,1.14,1`);
          for (const l of nmeaListeners) l(line);
        }
        if ((nmeaMask & 0x10) !== 0) {
          const baseErr = Math.max(1.8, 18.0 * Math.exp(-epoch / 10)) + Math.abs(Math.sin(epoch * 0.3)) * 0.4;
          const eN = (baseErr * 0.72).toFixed(2);
          const eE = (baseErr * 0.69).toFixed(2);
          const eD = (baseErr * 1.35).toFixed(2);
          const e2d = baseErr.toFixed(2);
          const e3d = (baseErr * 1.68).toFixed(2);
          const line = nmea(`PQTMEPE,2,${eN},${eE},${eD},${e2d},${e3d}`);
          for (const l of nmeaListeners) l(line);
        }
      }
    }, intervalMs);
  }

  let mockProfile: 0 | 1 | 2 = 0;
  let mockBrightness: 0 | 1 | 2 | 3 = 0;
  const caps =
    CAP_GPSL0_DL |
    CAP_TRACK_PROFILE |
    CAP_DISPLAY_BRIGHTNESS |
    (nmeaSupported ? CAP_NMEA_TAP : 0);

  return {
    async connect() {
      connected = true;
      logger.log("Connected to mock tracker (Mux v2).");
      const wants = wantsPassiveTelemetry();
      nmeaMask = wants ? CONSTANTS.NMEA_MASK.DEFAULT : 0;
      startTimers(wants ? 1000 : 0);
      onConnChanged?.(true, "MGT GPS Tracker (mock)");
      return true;
    },
    disconnect() {
      stopTimers();
      connected = false;
      onConnChanged?.(false);
    },
    isConnected: () => connected,
    getMtuSize: () => 247,
    getCapabilities: () => caps,
    hasNmeaStream: () => connected && nmeaSupported,
    onConnectionChanged(cb) {
      onConnChanged = cb;
    },
    onSysInfo(listener) {
      sysInfoListeners.add(listener);
      return () => {
        sysInfoListeners.delete(listener);
      };
    },
    onNmeaStream(listener) {
      nmeaListeners.add(listener);
      return () => {
        nmeaListeners.delete(listener);
      };
    },
    async setTelemetry(cfg: TelemetryConfig): Promise<TelemetryStatus> {
      nmeaMask = cfg.nmeaMask;
      if (cfg.nmeaWakeS > 0 && nmeaMask !== 0) {
        gpsAwake = true;
      }
      startTimers(cfg.sysinfoIntervalDs > 0 ? cfg.sysinfoIntervalDs * 100 : 0);
      return {
        sysinfoIntervalDs: cfg.sysinfoIntervalDs,
        nmeaMask,
        wakeActive: cfg.nmeaWakeS > 0 && nmeaMask !== 0
      };
    },
    async updateTelemetryDemand(next: TelemetryDemand): Promise<void> {
      if (typeof next.appInForeground === "boolean") {
        telemetryDemand.appInForeground = next.appInForeground;
      }
      if (typeof next.liveTabVisible === "boolean") {
        telemetryDemand.liveTabVisible = next.liveTabVisible;
      }
      if (!connected) return;
      const wants = wantsPassiveTelemetry();
      nmeaMask = wants ? CONSTANTS.NMEA_MASK.DEFAULT : 0;
      startTimers(wants ? 1000 : 0);
    },
    async getSysInfo() {
      return { ...BASE_SYS_INFO, gpsState: gpsAwake ? 3 : 2 };
    },
    async getAgnssInfo() {
      return AGNSS_INFO;
    },
    async listDirectory(_path, _onEntry, onEmpty): Promise<FileEntry[]> {
      onEmpty?.();
      return [];
    },
    async deleteFile() {},
    async downloadFileStream(_path, _opts?: BulkDownloadOptions): Promise<BulkDownloadResult> {
      return { totalSize: 0, data: new Uint8Array(0) };
    },
    async abortDownload() {},
    async uploadAgnssStream(_opts: BulkUploadOptions) {},
    async triggerGpsWakeup() {
      gpsAwake = true;
    },
    async setGpsKeepAlive() {},
    async getTrackProfile() {
      return mockProfile;
    },
    async setTrackProfile(profile: 0 | 1 | 2) {
      mockProfile = profile;
      return mockProfile;
    },
    async getDisplayBrightness() {
      return mockBrightness;
    },
    async setDisplayBrightness(mode: 0 | 1 | 2 | 3) {
      mockBrightness = mode;
      return mockBrightness;
    },
    async writeFindMyKeys() {
      return { success: true };
    },
    async readFindMyKeys() {
      return { success: false };
    },
    async getFindMyStatus() {
      return { enabled: false };
    }
  };
}

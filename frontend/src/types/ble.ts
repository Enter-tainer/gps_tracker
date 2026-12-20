export type EntryType = 0 | 1;

export type FileEntry = {
  name: string;
  type: EntryType;
  size: number | null;
  path: string;
};

export type SysInfo = {
  latitude: number;
  longitude: number;
  altitude: number;
  satellites: number;
  hdop: number;
  speed: number;
  course: number;
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  second: number;
  locationValid: number;
  dateTimeValid: number;
  batteryVoltage: number;
  gpsState: number;
  keepAliveRemainingS?: number;
  version?: number;
  batteryPercent?: number;
  isStationary?: number;
  temperatureC?: number;
  pressurePa?: number;
};

export type EpoProfile = "3d" | "14d";

export type TrackProfile = 0 | 1 | 2; // 0 = Auto (Car/HSR), 1 = Walk, 2 = Flight

export type DisplayBrightnessMode = 0 | 1 | 2 | 3; // 0 = Auto, 1 = Dim, 2 = Normal, 3 = Bright

export type AgnssInfo = {
  supported: boolean;
  version: number;
  protocol: number;
  state: number;
  lastError: number;
  totalRecords: number;
  sentRecords: number;
  verifiedSets: {
    gps: number;
    glonass: number;
    galileo: number;
    bds: number;
  };
  /** Start of LC76G $PAIR470 Flash EPO validity window (Unix UTC seconds, 0 = unknown). */
  startUtc: number;
  /** End of LC76G $PAIR470 Flash EPO validity window (Unix UTC seconds, 0 = unknown). */
  expiresUtc: number;
};

export type HelloInfo = {
  protoVersion: number;
  attMtu: number;
  maxPayload: number;
  capabilities: number;
};

export type TelemetryConfig = {
  /** SysInfo push period in deciseconds (10 = 1.0s, 0 = off). */
  sysinfoIntervalDs: number;
  /** NMEA sentence mask (GSV=1, GGA=2, RMC=4, GSA=8, PQTMEPE=16; 0 = off). */
  nmeaMask: number;
  /** Active GPS wake lease in seconds (0 = passive mode, never wakes GPS). */
  nmeaWakeS: number;
};

export type TelemetryStatus = {
  sysinfoIntervalDs: number;
  nmeaMask: number;
  wakeActive: boolean;
};

export type TelemetryDemand = {
  /** Browser tab is visible (not hidden / minimized). */
  appInForeground?: boolean;
  /** Current route + tab wants live SysInfo/NMEA telemetry. */
  liveTabVisible?: boolean;
};

export type BulkDownloadOptions = {
  preferCompressed?: boolean;
  startOffset?: number;
  initialCreditBytes?: number;
  onMeta?: (totalSize: number, actualFlags: number) => void;
  onProgress?: (receivedBytes: number, totalSize: number) => void;
};

export type BulkDownloadResult = {
  totalSize: number;
  data: Uint8Array;
};

export type BulkUploadOptions = {
  profileCode: number;
  totalBytes: number;
  compressed?: boolean;
  refUtcSec?: number;
  refLat?: number;
  refLon?: number;
  refAltM?: number;
  /** Discrete chunks (e.g. CASIC messages) OR a raw contiguous buffer (LC76G EPO). */
  payload: Uint8Array | Uint8Array[];
  onProgress?: (sentBytes: number, totalBytes: number) => void;
};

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
};

export type StartAgnssWriteOptions = {
  profileCode: number;
  totalBytes: number;
  pipelined?: boolean;
  compressed?: boolean;
  refUtcSec?: number;
  refLat?: number;
  refLon?: number;
  refAltM?: number;
};

export type StartAgnssWriteResult = {
  pipelined: boolean;
  compressed: boolean;
  maxWindowChunks: number;
  maxChunkBytes: number;
};

export type WriteAgnssChunkResult = {
  receivedBytes?: number;
};



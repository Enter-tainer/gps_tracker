/**
 * Pure NMEA 0183 + Quectel `$PQTMEPE` parser & GNSS analytics helpers
 * powering the live GNSS Signal & Sky Dashboard (`AntennaPanel.tsx`).
 */

export type ConstellationId = "GP" | "GB" | "GA" | "GL" | "GQ" | "SB";

export type ConstellationMeta = {
  id: ConstellationId;
  short: string;
  label: string;
  color: string;
  shape: "circle" | "diamond" | "square" | "triangle" | "hex" | "cross";
};

export const CONSTELLATION_ORDER: readonly ConstellationId[] = [
  "GP",
  "GB",
  "GA",
  "GL",
  "GQ",
  "SB"
];

export const CONSTELLATIONS: Record<ConstellationId, ConstellationMeta> = {
  GP: { id: "GP", short: "GPS", label: "GPS", color: "#3b82f6", shape: "circle" },
  GB: { id: "GB", short: "BDS", label: "北斗", color: "#f43f5e", shape: "diamond" },
  GA: { id: "GA", short: "GAL", label: "Galileo", color: "#f59e0b", shape: "square" },
  GL: { id: "GL", short: "GLO", label: "GLONASS", color: "#10b981", shape: "triangle" },
  GQ: { id: "GQ", short: "QZS", label: "QZSS", color: "#8b5cf6", shape: "hex" },
  SB: { id: "SB", short: "SBAS", label: "SBAS", color: "#06b6d4", shape: "cross" }
};

export type SatRecord = {
  key: string;
  constellation: ConstellationId;
  prn: number;
  elevation: number | null;
  azimuth: number | null;
  /** Integer C/N0 in dB-Hz, or `null` when visible in almanac/ephemeris but untracked. */
  cn0: number | null;
  signalId: string | null;
  signalLabel: string | null;
  inUse: boolean;
  seenAt: number;
};

export type GgaFix = {
  utcTime: string;
  latitude: number | null;
  longitude: number | null;
  /** 0=No Fix, 1=SPS, 2=DGPS/SBAS, 4=RTK Fixed, 5=RTK Float, 6=DR */
  fixQuality: number;
  usedSats: number;
  hdop: number | null;
  altitudeM: number | null;
  geoidSepM: number | null;
  seenAt: number;
};

export type RmcFix = {
  utcTime: string;
  utcDate: string;
  active: boolean;
  latitude: number | null;
  longitude: number | null;
  speedKnots: number | null;
  speedKmh: number | null;
  courseDeg: number | null;
  mode: string | null;
  seenAt: number;
};

export type GsaDop = {
  constellation: ConstellationId | null;
  /** 1=No Fix, 2=2D, 3=3D */
  fixType: number;
  activePrns: number[];
  pdop: number | null;
  hdop: number | null;
  vdop: number | null;
  seenAt: number;
};

export type PqtmEpe = {
  version: number;
  northM: number;
  eastM: number;
  downM: number;
  epe2dM: number;
  epe3dM: number;
  seenAt: number;
};

export type PositionSample = {
  lat: number;
  lon: number;
  altM: number | null;
  epe2dM: number | null;
  t: number;
};

export type DriftPoint = {
  eastM: number;
  northM: number;
  ageRatio: number; // 0 = oldest, 1 = newest
  t: number;
};

export type DriftStats = {
  originLat: number;
  originLon: number;
  points: DriftPoint[];
  cep50M: number;
  cep95M: number;
  maxM: number;
  lastRadiusM: number;
  scaleM: number;
};

export type SectorSignal = {
  sectorIdx: number;
  startDeg: number;
  endDeg: number;
  avgCn0: number | null;
  trackedCount: number;
  visibleCount: number;
};

export type ParsedNmeaEvent =
  | { kind: "GSV"; talker: string; msgCount: number; msgNum: number; inView: number; sats: SatRecord[] }
  | { kind: "GGA"; data: GgaFix }
  | { kind: "RMC"; data: RmcFix }
  | { kind: "GSA"; data: GsaDop }
  | { kind: "PQTMEPE"; data: PqtmEpe };

/** Classify a talker + PRN pair into our canonical constellation ID. */
export function constellationOf(talker: string, prn: number): ConstellationId {
  const t = talker.toUpperCase();
  if (t === "BD" || t === "GB") return "GB";
  if (t === "GA") return "GA";
  if (t === "GL") return "GL";
  if (t === "GQ") return "GQ";
  if (prn >= 193 && prn <= 200) return "GQ";
  if (prn >= 65 && prn <= 96) return "GL";
  if ((t === "GP" || t === "GN") && ((prn >= 33 && prn <= 64) || (prn >= 120 && prn <= 158))) {
    return "SB";
  }
  return "GP";
}

/** Decode NMEA 4.10 signal ID to a short RF band label. */
export function decodeSignalName(constellation: ConstellationId, signalId: string | null): string | null {
  if (!signalId) return null;
  const s = signalId.trim().toUpperCase();
  if (!s || s === "0") return null;
  switch (constellation) {
    case "GP":
      if (s === "1") return "L1 C/A";
      if (s === "6") return "L2C";
      if (s === "7" || s === "8") return "L5";
      return `S${s}`;
    case "GB":
      if (s === "1") return "B1I";
      if (s === "3") return "B1C";
      if (s === "5") return "B2a";
      if (s === "B") return "B2I";
      return `S${s}`;
    case "GA":
      if (s === "7") return "E1";
      if (s === "1") return "E5a";
      if (s === "2") return "E5b";
      return `S${s}`;
    case "GL":
      if (s === "1") return "L1OF";
      if (s === "3") return "L2OF";
      return `S${s}`;
    case "GQ":
      if (s === "1") return "L1 C/A";
      if (s === "4") return "L1S";
      if (s === "7" || s === "8") return "L5";
      return `S${s}`;
    case "SB":
      return "L1";
  }
}

export function fixQualityLabel(quality: number): string {
  switch (quality) {
    case 0:
      return "无定位";
    case 1:
      return "SPS 定位";
    case 2:
      return "DGPS / SBAS";
    case 4:
      return "RTK 固定";
    case 5:
      return "RTK 浮点";
    case 6:
      return "航位推算";
    default:
      return `Fix(${quality})`;
  }
}

function parseFinite(raw: string | undefined): number | null {
  if (raw === undefined) return null;
  const t = raw.trim();
  if (!t) return null;
  const n = Number(t);
  return Number.isFinite(n) ? n : null;
}

/** Convert NMEA `ddmm.mmmm` + hemisphere (`N/S/E/W`) to signed decimal degrees. */
export function parseNmeaCoord(raw: string | undefined, hemi: string | undefined): number | null {
  const val = parseFinite(raw);
  if (val === null || !hemi) return null;
  const deg = Math.floor(val / 100);
  const min = val - deg * 100;
  let dec = deg + min / 60;
  const h = hemi.trim().toUpperCase();
  if (h === "S" || h === "W") dec = -dec;
  else if (h !== "N" && h !== "E") return null;
  return Number.isFinite(dec) ? dec : null;
}

function stripSentence(line: string): string[] | null {
  const trimmed = line.trim();
  if (!trimmed.startsWith("$")) return null;
  const body = trimmed.slice(1).split("*")[0];
  if (!body) return null;
  return body.split(",");
}

export function parseGsv(line: string, nowMs = Date.now()): Extract<ParsedNmeaEvent, { kind: "GSV" }> | null {
  const fields = stripSentence(line);
  if (!fields || fields.length < 4 || !fields[0].endsWith("GSV")) return null;
  const talker = fields[0].slice(0, 2).toUpperCase();
  const msgCount = parseFinite(fields[1]) ?? 1;
  const msgNum = parseFinite(fields[2]) ?? 1;
  const inView = parseFinite(fields[3]) ?? 0;

  // NMEA 4.10 appends a single Signal ID field after the 1..4 satellite 4-tuples.
  const satFieldCount = fields.length - 4;
  const hasSignalId = satFieldCount > 0 && satFieldCount % 4 === 1;
  const signalId = hasSignalId ? fields[fields.length - 1].trim() || null : null;
  const tupleEnd = hasSignalId ? fields.length - 1 : fields.length;

  const sats: SatRecord[] = [];
  for (let i = 4; i + 3 < tupleEnd; i += 4) {
    const prn = parseFinite(fields[i]);
    if (prn === null || prn <= 0) continue;
    const elevation = parseFinite(fields[i + 1]);
    const azimuth = parseFinite(fields[i + 2]);
    const rawCn0 = parseFinite(fields[i + 3]);
    const cn0 = rawCn0 !== null && rawCn0 > 0 ? Math.round(rawCn0) : null;
    const constellation = constellationOf(talker, prn);
    const signalLabel = decodeSignalName(constellation, signalId);
    const key = signalId ? `${constellation}${prn}#${signalId}` : `${constellation}${prn}`;
    sats.push({
      key,
      constellation,
      prn,
      elevation: elevation !== null ? Math.max(0, Math.min(90, elevation)) : null,
      azimuth: azimuth !== null ? ((azimuth % 360) + 360) % 360 : null,
      cn0,
      signalId,
      signalLabel,
      inUse: false,
      seenAt: nowMs
    });
  }
  return { kind: "GSV", talker, msgCount, msgNum, inView, sats };
}

export function parseGga(line: string, nowMs = Date.now()): GgaFix | null {
  const fields = stripSentence(line);
  if (!fields || fields.length < 13 || !fields[0].endsWith("GGA")) return null;
  return {
    utcTime: fields[1] ?? "",
    latitude: parseNmeaCoord(fields[2], fields[3]),
    longitude: parseNmeaCoord(fields[4], fields[5]),
    fixQuality: parseFinite(fields[6]) ?? 0,
    usedSats: parseFinite(fields[7]) ?? 0,
    hdop: parseFinite(fields[8]),
    altitudeM: parseFinite(fields[9]),
    geoidSepM: parseFinite(fields[11]),
    seenAt: nowMs
  };
}

export function parseRmc(line: string, nowMs = Date.now()): RmcFix | null {
  const fields = stripSentence(line);
  if (!fields || fields.length < 10 || !fields[0].endsWith("RMC")) return null;
  const speedKnots = parseFinite(fields[7]);
  return {
    utcTime: fields[1] ?? "",
    active: (fields[2] ?? "").trim().toUpperCase() === "A",
    latitude: parseNmeaCoord(fields[3], fields[4]),
    longitude: parseNmeaCoord(fields[5], fields[6]),
    speedKnots,
    speedKmh: speedKnots !== null ? speedKnots * 1.852 : null,
    courseDeg: parseFinite(fields[8]),
    utcDate: fields[9] ?? "",
    mode: fields[12] ? fields[12].trim() : null,
    seenAt: nowMs
  };
}

function systemIdToConstellation(sysId: number | null, talker: string): ConstellationId | null {
  if (sysId === 1) return "GP";
  if (sysId === 2) return "GL";
  if (sysId === 3) return "GA";
  if (sysId === 4) return "GB";
  if (sysId === 5) return "GQ";
  const t = talker.toUpperCase();
  if (t === "GP") return "GP";
  if (t === "GL") return "GL";
  if (t === "GA") return "GA";
  if (t === "GB" || t === "BD") return "GB";
  if (t === "GQ") return "GQ";
  return null;
}

export function parseGsa(line: string, nowMs = Date.now()): GsaDop | null {
  const fields = stripSentence(line);
  if (!fields || fields.length < 18 || !fields[0].endsWith("GSA")) return null;
  const talker = fields[0].slice(0, 2).toUpperCase();
  const fixType = parseFinite(fields[2]) ?? 1;
  const activePrns: number[] = [];
  for (let i = 3; i <= 14; i += 1) {
    const prn = parseFinite(fields[i]);
    if (prn !== null && prn > 0) activePrns.push(prn);
  }
  const sysId = fields.length >= 19 ? parseFinite(fields[18]) : null;
  return {
    constellation: systemIdToConstellation(sysId, talker),
    fixType,
    activePrns,
    pdop: parseFinite(fields[15]),
    hdop: parseFinite(fields[16]),
    vdop: parseFinite(fields[17]),
    seenAt: nowMs
  };
}

export function parsePqtmEpe(line: string, nowMs = Date.now()): PqtmEpe | null {
  const fields = stripSentence(line);
  if (!fields || fields.length < 7 || fields[0].toUpperCase() !== "PQTMEPE") return null;
  const version = parseFinite(fields[1]);
  const northM = parseFinite(fields[2]);
  const eastM = parseFinite(fields[3]);
  const downM = parseFinite(fields[4]);
  const epe2dM = parseFinite(fields[5]);
  const epe3dM = parseFinite(fields[6]);
  if (
    version === null ||
    northM === null ||
    eastM === null ||
    downM === null ||
    epe2dM === null ||
    epe3dM === null
  ) {
    return null;
  }
  return { version, northM, eastM, downM, epe2dM, epe3dM, seenAt: nowMs };
}

export function parseNmeaLine(line: string, nowMs = Date.now()): ParsedNmeaEvent | null {
  const trimmed = line.trim();
  if (!trimmed.startsWith("$")) return null;
  if (trimmed.startsWith("$PQTMEPE,")) {
    const data = parsePqtmEpe(trimmed, nowMs);
    return data ? { kind: "PQTMEPE", data } : null;
  }
  if (trimmed.length < 7 || trimmed[6] !== ",") return null;
  const kind = trimmed.slice(3, 6).toUpperCase();
  if (kind === "GSV") return parseGsv(trimmed, nowMs);
  if (kind === "GGA") {
    const data = parseGga(trimmed, nowMs);
    return data ? { kind: "GGA", data } : null;
  }
  if (kind === "RMC") {
    const data = parseRmc(trimmed, nowMs);
    return data ? { kind: "RMC", data } : null;
  }
  if (kind === "GSA") {
    const data = parseGsa(trimmed, nowMs);
    return data ? { kind: "GSA", data } : null;
  }
  return null;
}

const METERS_PER_DEG_LAT = 111_320;

export function computeDriftStats(
  samples: PositionSample[],
  lockedOrigin?: { lat: number; lon: number } | null,
  includeEpeInScale = false
): DriftStats | null {
  if (samples.length === 0) return null;
  const originLat =
    lockedOrigin?.lat ?? samples.reduce((sum, s) => sum + s.lat, 0) / samples.length;
  const originLon =
    lockedOrigin?.lon ?? samples.reduce((sum, s) => sum + s.lon, 0) / samples.length;
  const cosLat = Math.max(0.01, Math.cos((originLat * Math.PI) / 180));

  const n = samples.length;
  const points: DriftPoint[] = [];
  const radii: number[] = [];
  for (let i = 0; i < n; i += 1) {
    const s = samples[i];
    const northM = (s.lat - originLat) * METERS_PER_DEG_LAT;
    const eastM = (s.lon - originLon) * METERS_PER_DEG_LAT * cosLat;
    const r = Math.hypot(eastM, northM);
    radii.push(r);
    points.push({
      eastM,
      northM,
      ageRatio: n === 1 ? 1 : i / (n - 1),
      t: s.t
    });
  }

  const sorted = [...radii].sort((a, b) => a - b);
  const percentile = (p: number) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))];
  const cep50M = percentile(0.5);
  const cep95M = percentile(0.95);
  const maxM = sorted[sorted.length - 1];
  const lastRadiusM = radii[radii.length - 1];
  const lastEpe = samples[samples.length - 1].epe2dM ?? 0;

  const needed = Math.max(
    maxM * 1.25,
    includeEpeInScale ? lastEpe * 1.05 : 0,
    0.5
  );
  const scales = [0.5, 1, 2, 5, 10, 20, 50, 100, 250];
  const scaleM = scales.find((sc) => sc >= needed) ?? Math.ceil(needed / 50) * 50;

  return {
    originLat,
    originLon,
    points,
    cep50M,
    cep95M,
    maxM,
    lastRadiusM,
    scaleM
  };
}

/** Group satellites into 12 × 30° compass sectors to visualize directional occlusion/gain. */
export function computeSectorSignals(sats: SatRecord[], sectors = 12): SectorSignal[] {
  const step = 360 / sectors;
  const buckets = Array.from({ length: sectors }, (_, idx) => ({
    sectorIdx: idx,
    startDeg: idx * step,
    endDeg: (idx + 1) * step,
    cn0Sum: 0,
    trackedCount: 0,
    visibleCount: 0
  }));

  for (const sat of sats) {
    if (sat.azimuth === null) continue;
    const idx = Math.floor((((sat.azimuth % 360) + 360) % 360) / step) % sectors;
    const b = buckets[idx];
    b.visibleCount += 1;
    if (sat.cn0 !== null && sat.cn0 > 0) {
      b.cn0Sum += sat.cn0;
      b.trackedCount += 1;
    }
  }

  return buckets.map((b) => ({
    sectorIdx: b.sectorIdx,
    startDeg: b.startDeg,
    endDeg: b.endDeg,
    avgCn0: b.trackedCount > 0 ? b.cn0Sum / b.trackedCount : null,
    trackedCount: b.trackedCount,
    visibleCount: b.visibleCount
  }));
}

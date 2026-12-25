import type { GpsPoint, LonLat } from "../types/track.ts";
import { haversineMeters } from "../utils/coordTransform.ts";
import {
  rustComputeTrackSummary,
  rustDecodeGpz,
  rustEncodeGpzV2
} from "./rustEtl.ts";

export function encodeGpsPointsV2(points: GpsPoint[]): Uint8Array {
  return rustEncodeGpzV2(points);
}

export function decodeGpsPoints(
  input: ArrayBuffer | Uint8Array
): GpsPoint[] {
  return rustDecodeGpz(input);
}

export function parseGpxXmlToPoints(
  xml: string,
  fallbackDateIso?: string
): GpsPoint[] {
  const rawPoints: GpsPoint[] = [];
  const fallbackBaseMs = fallbackDateIso
    ? Date.parse(`${fallbackDateIso}T08:00:00Z`)
    : Date.parse("2025-05-03T08:00:00Z");
  const baseSec = Number.isFinite(fallbackBaseMs)
    ? Math.floor(fallbackBaseMs / 1000)
    : 1746259200;

  // Match <trkpt ...>...</trkpt>, <rtept ...>...</rtept>, or self-closing variants
  const ptRe =
    /<(trkpt|rtept)\b([^>]*?)(?:\/>|>([\s\S]*?)<\/\1>)/gi;
  const latRe = /\blat=["']([+-]?\d+(?:\.\d+)?)["']/i;
  const lonRe = /\blon=["']([+-]?\d+(?:\.\d+)?)["']/i;
  const eleRe = /<ele>\s*([+-]?\d+(?:\.\d+)?)\s*<\/ele>/i;
  const timeRe = /<time>\s*([^<\s]+)\s*<\/time>/i;

  let lastTs = baseSec;
  let match: RegExpExecArray | null;
  while ((match = ptRe.exec(xml)) !== null) {
    const attrs = match[2] ?? "";
    const body = match[3] ?? "";

    const latMatch = latRe.exec(attrs);
    const lonMatch = lonRe.exec(attrs);
    if (!latMatch || !lonMatch) continue;

    const lat = Number.parseFloat(latMatch[1]);
    const lon = Number.parseFloat(lonMatch[1]);
    if (
      !Number.isFinite(lat) ||
      !Number.isFinite(lon) ||
      lat < -90 ||
      lat > 90 ||
      lon < -180 ||
      lon > 180 ||
      (Math.abs(lat) < 1e-6 && Math.abs(lon) < 1e-6)
    ) {
      continue;
    }

    const eleMatch = eleRe.exec(body);
    const ele = eleMatch ? Number.parseFloat(eleMatch[1]) : 0;

    let ts = lastTs + (rawPoints.length === 0 ? 0 : 2);
    const timeMatch = timeRe.exec(body);
    if (timeMatch) {
      const parsedMs = Date.parse(timeMatch[1]);
      if (Number.isFinite(parsedMs) && parsedMs > 0) {
        ts = Math.floor(parsedMs / 1000);
      }
    }
    lastTs = ts;

    rawPoints.push({
      timestamp: ts >>> 0,
      latitude_scaled_1e7: Math.round(lat * 1e7),
      longitude_scaled_1e7: Math.round(lon * 1e7),
      altitude_m_scaled_1e1: Number.isFinite(ele) ? Math.round(ele * 10) : 0
    });
  }

  if (rawPoints.length <= 1) return rawPoints;

  // Ensure monotonic timestamp order
  let needsSort = false;
  for (let i = 1; i < rawPoints.length; i++) {
    if (rawPoints[i].timestamp < rawPoints[i - 1].timestamp) {
      needsSort = true;
      break;
    }
  }
  if (needsSort) {
    rawPoints.sort((a, b) => a.timestamp - b.timestamp);
  }

  // Deduplicate exact repeated (timestamp, lat, lon)
  const deduped: GpsPoint[] = [rawPoints[0]];
  for (let i = 1; i < rawPoints.length; i++) {
    const p = rawPoints[i];
    const prev = deduped[deduped.length - 1];
    if (
      p.timestamp === prev.timestamp &&
      p.latitude_scaled_1e7 === prev.latitude_scaled_1e7 &&
      p.longitude_scaled_1e7 === prev.longitude_scaled_1e7
    ) {
      continue;
    }
    deduped.push(p);
  }

  return deduped;
}

function escapeXml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

export function pointsToGpxXml(points: GpsPoint[], name: string): string {
  const title = escapeXml(name.replace(/\.[^/.]+$/, ""));
  const startIso =
    points.length > 0
      ? new Date(points[0].timestamp * 1000).toISOString()
      : new Date().toISOString();

  const lines: string[] = [
    `<?xml version="1.0" encoding="UTF-8" standalone="no" ?>`,
    `<gpx xmlns="http://www.topografix.com/GPX/1/1" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"`,
    `  xsi:schemaLocation="http://www.topografix.com/GPX/1/1 http://www.topografix.com/GPX/1/1/gpx.xsd"`,
    `  version="1.1" creator="MGT GPS">`,
    `  <metadata>`,
    `    <name>${title}</name>`,
    `    <time>${startIso}</time>`,
    `  </metadata>`,
    `  <trk>`,
    `    <name>${title}</name>`,
    `    <trkseg>`
  ];

  for (const pt of points) {
    const lat = pt.latitude_scaled_1e7 / 1e7;
    const lon = pt.longitude_scaled_1e7 / 1e7;
    const ele = pt.altitude_m_scaled_1e1 / 10;
    if (lat < -90 || lat > 90 || lon < -180 || lon > 180) continue;
    lines.push(
      `      <trkpt lat="${lat.toFixed(7)}" lon="${lon.toFixed(7)}">`,
      `        <ele>${ele.toFixed(1)}</ele>`,
      `        <time>${new Date(pt.timestamp * 1000).toISOString()}</time>`,
      `      </trkpt>`
    );
  }

  lines.push(`    </trkseg>`, `  </trk>`, `</gpx>`);
  return lines.join("\n");
}

export type ComputedTrackSummary = {
  pointCount: number;
  distanceM: number;
  durationS: number;
  elevGainM: number;
  minEle: number;
  maxEle: number;
  startTime: number;
  endTime: number;
  minLat: number;
  maxLat: number;
  minLon: number;
  maxLon: number;
  overviewCoords: LonLat[][];
};

export function computeTrackStatsAndOverview(
  points: GpsPoint[]
): ComputedTrackSummary {
  return rustComputeTrackSummary(points);
}

export type TrackProfileSeries = {
  distancesKm: Float64Array;
  speedsKmh: Float32Array;
  elevationsM: Float32Array;
  timestamps: Uint32Array;
};

export function computePointSeries(points: GpsPoint[]): TrackProfileSeries {
  const n = points.length;
  const distancesKm = new Float64Array(n);
  const rawSpeeds = new Float32Array(n);
  const speedsKmh = new Float32Array(n);
  const elevationsM = new Float32Array(n);
  const timestamps = new Uint32Array(n);

  if (n === 0) {
    return { distancesKm, speedsKmh, elevationsM, timestamps };
  }

  let cumDistM = 0;
  for (let i = 0; i < n; i++) {
    const p = points[i];
    elevationsM[i] = p.altitude_m_scaled_1e1 / 10;
    timestamps[i] = p.timestamp >>> 0;

    if (i > 0) {
      const prev = points[i - 1];
      const segM = haversineMeters(
        prev.latitude_scaled_1e7 / 1e7,
        prev.longitude_scaled_1e7 / 1e7,
        p.latitude_scaled_1e7 / 1e7,
        p.longitude_scaled_1e7 / 1e7
      );
      if (segM <= 5000) {
        cumDistM += segM;
      }
      const dt = Math.max(1, p.timestamp - prev.timestamp);
      const kmh = segM <= 5000 ? (segM / dt) * 3.6 : 0;
      rawSpeeds[i] = kmh > 350 ? 0 : kmh;
    }
    distancesKm[i] = cumDistM / 1000;
  }

  // 3-point moving average for clean UI speed plotting
  for (let i = 0; i < n; i++) {
    const a = rawSpeeds[Math.max(0, i - 1)];
    const b = rawSpeeds[i];
    const c = rawSpeeds[Math.min(n - 1, i + 1)];
    speedsKmh[i] = (a + b + c) / 3;
  }

  return { distancesKm, speedsKmh, elevationsM, timestamps };
}

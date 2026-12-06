import type { LonLat, TrackLodTier, TrackMetadata } from "../types/track.ts";
import { applyDisplayLonLat, haversineMeters } from "../utils/coordTransform.ts";
import { rdpSimplify } from "./gpsCodec.ts";
import type { TrackPointArrays } from "./trackCache.ts";

export const TRACK_LOD_MEDIUM_ZOOM = 10.5;
export const TRACK_LOD_HIGH_ZOOM = 13.5;
export const TRACK_LOD_RAW_ZOOM = 16.0;

export const TRACK_LOD_EPSILON = {
  medium: 0.00012,
  high: 0.000018,
  raw: 0
} as const;

export const MAX_TRACK_LOD_FETCH_PER_VIEWPORT = 60;

export type WgsBbox = {
  west: number;
  south: number;
  east: number;
  north: number;
};

export function computeTrackLodTier(zoom: number): TrackLodTier {
  if (zoom >= TRACK_LOD_RAW_ZOOM) return "raw";
  if (zoom >= TRACK_LOD_HIGH_ZOOM) return "high";
  if (zoom >= TRACK_LOD_MEDIUM_ZOOM) return "medium";
  return "overview";
}

export function expandWgsBbox(
  bbox: WgsBbox,
  padRatio: number,
  minPadDeg: number
): WgsBbox {
  const spanLon = Math.max(0, bbox.east - bbox.west);
  const spanLat = Math.max(0, bbox.north - bbox.south);
  const padLon = Math.max(spanLon * padRatio, minPadDeg);
  const padLat = Math.max(spanLat * padRatio, minPadDeg);
  return {
    west: Math.max(-180, bbox.west - padLon),
    south: Math.max(-85.05, bbox.south - padLat),
    east: Math.min(180, bbox.east + padLon),
    north: Math.min(85.05, bbox.north + padLat)
  };
}

function pointInBbox(x: number, y: number, bbox: WgsBbox): boolean {
  return x >= bbox.west && x <= bbox.east && y >= bbox.south && y <= bbox.north;
}

export function segmentIntersectsBbox(
  x0: number,
  y0: number,
  x1: number,
  y1: number,
  bbox: WgsBbox
): boolean {
  // Fast AABB reject
  if (
    Math.max(x0, x1) < bbox.west ||
    Math.min(x0, x1) > bbox.east ||
    Math.max(y0, y1) < bbox.south ||
    Math.min(y0, y1) > bbox.north
  ) {
    return false;
  }

  // Fast endpoint-inside accept
  if (pointInBbox(x0, y0, bbox) || pointInBbox(x1, y1, bbox)) {
    return true;
  }

  // Liang-Barsky parametric clipping for segments crossing the bbox with both endpoints outside
  const dx = x1 - x0;
  const dy = y1 - y0;
  let t0 = 0;
  let t1 = 1;

  const clipEdge = (p: number, q: number): boolean => {
    if (p === 0) {
      return q >= 0;
    }
    const r = q / p;
    if (p < 0) {
      if (r > t1) return false;
      if (r > t0) t0 = r;
    } else {
      if (r < t0) return false;
      if (r < t1) t1 = r;
    }
    return true;
  };

  return (
    clipEdge(-dx, x0 - bbox.west) &&
    clipEdge(dx, bbox.east - x0) &&
    clipEdge(-dy, y0 - bbox.south) &&
    clipEdge(dy, bbox.north - y0) &&
    t0 <= t1
  );
}

function trackIntersectsQueryBbox(
  track: TrackMetadata,
  queryBbox: WgsBbox
): boolean {
  if (
    !Number.isFinite(track.min_lon) ||
    !Number.isFinite(track.max_lon) ||
    !Number.isFinite(track.min_lat) ||
    !Number.isFinite(track.max_lat)
  ) {
    return false;
  }

  if (
    track.max_lon < queryBbox.west ||
    track.min_lon > queryBbox.east ||
    track.max_lat < queryBbox.south ||
    track.min_lat > queryBbox.north
  ) {
    return false;
  }

  const segs = track.overview_coords;
  if (!Array.isArray(segs) || segs.length === 0) {
    return true;
  }

  let hasAnyVertex = false;
  for (const seg of segs) {
    if (!Array.isArray(seg) || seg.length === 0) continue;
    hasAnyVertex = true;
    if (seg.length === 1) {
      if (pointInBbox(seg[0][0], seg[0][1], queryBbox)) {
        return true;
      }
      continue;
    }
    for (let i = 1; i < seg.length; i++) {
      const [x0, y0] = seg[i - 1];
      const [x1, y1] = seg[i];
      const segLen = Math.hypot(x1 - x0, y1 - y0);
      if (segLen > 0.05) {
        const margin = Math.min(0.15, segLen * 0.25);
        const padded: WgsBbox = {
          west: queryBbox.west - margin,
          south: queryBbox.south - margin,
          east: queryBbox.east + margin,
          north: queryBbox.north + margin
        };
        if (segmentIntersectsBbox(x0, y0, x1, y1, padded)) {
          return true;
        }
      } else if (segmentIntersectsBbox(x0, y0, x1, y1, queryBbox)) {
        return true;
      }
    }
  }

  return !hasAnyVertex;
}

export function findViewportTracks(
  tracks: TrackMetadata[],
  viewportWgs: WgsBbox,
  cachedIds?: ReadonlySet<string>
): TrackMetadata[] {
  const queryBbox = expandWgsBbox(viewportWgs, 0.3, 0.025);
  const centerLon = (viewportWgs.west + viewportWgs.east) / 2;
  const centerLat = (viewportWgs.south + viewportWgs.north) / 2;

  const matched = tracks.filter((t) => trackIntersectsQueryBbox(t, queryBbox));

  const scoreTrack = (t: TrackMetadata): number => {
    const tCenterLon = (t.min_lon + t.max_lon) / 2;
    const tCenterLat = (t.min_lat + t.max_lat) / 2;
    const distFromCenter = Math.hypot(
      tCenterLon - centerLon,
      tCenterLat - centerLat
    );
    const bboxSpan = Math.hypot(
      Math.max(0, t.max_lon - t.min_lon),
      Math.max(0, t.max_lat - t.min_lat)
    );
    // Prioritize local / centered tracks ahead of huge cross-country tracks
    return distFromCenter + bboxSpan * 0.5;
  };

  matched.sort((a, b) => {
    const aCached = cachedIds?.has(a.id) ? 1 : 0;
    const bCached = cachedIds?.has(b.id) ? 1 : 0;
    if (aCached !== bCached) return bCached - aCached;

    const scoreDiff = scoreTrack(a) - scoreTrack(b);
    if (Math.abs(scoreDiff) > 1e-6) return scoreDiff;

    return b.date.localeCompare(a.date) || b.start_time - a.start_time;
  });

  return matched;
}

export function buildTrackLodSegments(
  arrays: TrackPointArrays,
  clipBbox: WgsBbox,
  tier: Exclude<TrackLodTier, "overview">,
  useGcj02: boolean
): LonLat[][] {
  const n = arrays.lat.length;
  if (n < 2) return [];

  const latArr = arrays.lat;
  const lonArr = arrays.lon;
  const epsilon = TRACK_LOD_EPSILON[tier];

  const rawRuns: LonLat[][] = [];
  let activeRun: LonLat[] = [];

  const flushRun = () => {
    if (activeRun.length >= 2) {
      rawRuns.push(activeRun);
    }
    activeRun = [];
  };

  let prevLatInt = latArr[0];
  let prevLonInt = lonArr[0];
  let prevLat = prevLatInt / 1e7;
  let prevLon = prevLonInt / 1e7;

  for (let i = 1; i < n; i++) {
    const latInt = latArr[i];
    const lonInt = lonArr[i];
    if (latInt === prevLatInt && lonInt === prevLonInt) {
      continue;
    }

    const lat = latInt / 1e7;
    const lon = lonInt / 1e7;

    // Break run on GPS teleport gaps (> 2000m)
    if (
      (Math.abs(lat - prevLat) > 0.012 || Math.abs(lon - prevLon) > 0.012) &&
      haversineMeters(prevLat, prevLon, lat, lon) > 2000
    ) {
      flushRun();
      prevLatInt = latInt;
      prevLonInt = lonInt;
      prevLat = lat;
      prevLon = lon;
      continue;
    }

    if (segmentIntersectsBbox(prevLon, prevLat, lon, lat, clipBbox)) {
      if (activeRun.length === 0) {
        activeRun.push([prevLon, prevLat]);
      }
      activeRun.push([lon, lat]);
    } else if (activeRun.length > 0) {
      flushRun();
    }

    prevLatInt = latInt;
    prevLonInt = lonInt;
    prevLat = lat;
    prevLon = lon;
  }

  flushRun();

  if (rawRuns.length === 0) return [];

  const out: LonLat[][] = [];
  for (const run of rawRuns) {
    const simplified = epsilon > 0 ? rdpSimplify(run, epsilon) : run;
    if (simplified.length < 2) continue;
    if (useGcj02) {
      out.push(
        simplified.map(([lon, lat]) => applyDisplayLonLat(lon, lat, true))
      );
    } else {
      out.push(simplified);
    }
  }

  return out;
}

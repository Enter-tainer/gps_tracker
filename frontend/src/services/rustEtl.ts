// Shared Rust ETL WASM bindings (`traceveil-etl` inside `gpsl0_wasm.wasm`).
// Single source of truth shared between Web (WASM) and iOS (Gpsl0FFI.xcframework).

import type {
  CompactTrackRegionTuple,
  GpsPoint,
  VisitedRegion
} from "../types/track.ts";
import type { ComputedTrackSummary } from "./gpsCodec.ts";
import type { RasterizedTrackTile } from "./fogEngine.ts";
import type { CompactRegionsMetaFile } from "./regionEngine.ts";
import { getGpsl0WasmSync, initGpsl0Wasm, type Gpsl0WasmExports } from "./gpsl0/wasmLoader.ts";

export { initGpsl0Wasm };

const textDecoder = new TextDecoder();
const textEncoder = new TextEncoder();

function allocBytes(ex: Gpsl0WasmExports, bytes: Uint8Array): number {
  if (bytes.byteLength === 0) return 0;
  const ptr = ex.gpsl0_alloc(bytes.byteLength);
  new Uint8Array(ex.memory.buffer, ptr, bytes.byteLength).set(bytes);
  return ptr;
}

function allocI32(ex: Gpsl0WasmExports, arr: Int32Array): number {
  if (arr.byteLength === 0) return 0;
  const ptr = ex.gpsl0_alloc(arr.byteLength);
  new Uint8Array(ex.memory.buffer, ptr, arr.byteLength).set(
    new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength)
  );
  return ptr;
}

function allocU32(ex: Gpsl0WasmExports, arr: Uint32Array): number {
  if (arr.byteLength === 0) return 0;
  const ptr = ex.gpsl0_alloc(arr.byteLength);
  new Uint8Array(ex.memory.buffer, ptr, arr.byteLength).set(
    new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength)
  );
  return ptr;
}

function readBytesResult(ex: Gpsl0WasmExports, resPtr: number): Uint8Array {
  try {
    const view = new DataView(ex.memory.buffer);
    const status = view.getUint32(resPtr + 4, true);
    const len = view.getUint32(resPtr + 8, true);
    const payload = new Uint8Array(ex.memory.buffer, resPtr + 12, len).slice();
    if (status !== 0) {
      throw new Error(textDecoder.decode(payload) || "traceveil-etl WASM error");
    }
    return payload;
  } finally {
    ex.gpsl0_free_result(resPtr);
  }
}

function pointsToSoa(points: GpsPoint[]): {
  t: Int32Array;
  lat: Int32Array;
  lon: Int32Array;
  alt: Int32Array;
} {
  const n = points.length;
  const t = new Int32Array(n);
  const lat = new Int32Array(n);
  const lon = new Int32Array(n);
  const alt = new Int32Array(n);
  for (let i = 0; i < n; i++) {
    const p = points[i];
    t[i] = p.timestamp | 0;
    lat[i] = Math.round(p.latitude_scaled_1e7) | 0;
    lon[i] = Math.round(p.longitude_scaled_1e7) | 0;
    alt[i] = Math.round(p.altitude_m_scaled_1e1) | 0;
  }
  return { t, lat, lon, alt };
}

function withSoa<T>(
  ex: Gpsl0WasmExports,
  points: GpsPoint[],
  fn: (tPtr: number, latPtr: number, lonPtr: number, altPtr: number, n: number) => T
): T {
  const { t, lat, lon, alt } = pointsToSoa(points);
  const n = points.length;
  const tPtr = allocI32(ex, t);
  const latPtr = allocI32(ex, lat);
  const lonPtr = allocI32(ex, lon);
  const altPtr = allocI32(ex, alt);
  try {
    return fn(tPtr, latPtr, lonPtr, altPtr, n);
  } finally {
    if (tPtr) ex.gpsl0_dealloc(tPtr, t.byteLength);
    if (latPtr) ex.gpsl0_dealloc(latPtr, lat.byteLength);
    if (lonPtr) ex.gpsl0_dealloc(lonPtr, lon.byteLength);
    if (altPtr) ex.gpsl0_dealloc(altPtr, alt.byteLength);
  }
}

export function rustDecodeGpz(input: ArrayBuffer | Uint8Array): GpsPoint[] {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  if (bytes.byteLength === 0) return [];
  const ex = getGpsl0WasmSync();
  const inPtr = allocBytes(ex, bytes);
  let resPtr = 0;
  try {
    resPtr = ex.tv_decode_gpz(inPtr, bytes.byteLength);
  } finally {
    if (inPtr) ex.gpsl0_dealloc(inPtr, bytes.byteLength);
  }
  try {
    const view = new DataView(ex.memory.buffer);
    const status = view.getUint32(resPtr + 4, true);
    if (status !== 0) {
      const errLen = view.getUint32(resPtr + 8, true);
      const errBytes = new Uint8Array(ex.memory.buffer, resPtr + 12, errLen);
      throw new Error(textDecoder.decode(errBytes));
    }
    const n = view.getUint32(resPtr + 8, true);
    const base = resPtr + 12;
    const points: GpsPoint[] = new Array(n);
    for (let i = 0; i < n; i++) {
      points[i] = {
        timestamp: view.getUint32(base + i * 4, true),
        latitude_scaled_1e7: view.getInt32(base + (n + i) * 4, true),
        longitude_scaled_1e7: view.getInt32(base + (2 * n + i) * 4, true),
        altitude_m_scaled_1e1: view.getInt32(base + (3 * n + i) * 4, true)
      };
    }
    return points;
  } finally {
    ex.gpsl0_free_result(resPtr);
  }
}

export function rustEncodeGpzV2(points: GpsPoint[]): Uint8Array {
  if (points.length === 0) return new Uint8Array(0);
  const ex = getGpsl0WasmSync();
  return withSoa(ex, points, (tPtr, latPtr, lonPtr, altPtr, n) => {
    const resPtr = ex.tv_encode_gpz_v2(tPtr, latPtr, lonPtr, altPtr, n);
    return readBytesResult(ex, resPtr);
  });
}

export function rustComputeTrackSummary(points: GpsPoint[]): ComputedTrackSummary {
  const ex = getGpsl0WasmSync();
  const jsonBytes = withSoa(ex, points, (tPtr, latPtr, lonPtr, altPtr, n) => {
    const resPtr = ex.tv_compute_summary_json(tPtr, latPtr, lonPtr, altPtr, n);
    return readBytesResult(ex, resPtr);
  });
  return JSON.parse(textDecoder.decode(jsonBytes)) as ComputedTrackSummary;
}

const TRACK_TILE_BIN_STRIDE = 16 + 512;

export function decodeTrackTilesBin(bin: Uint8Array): Map<number, RasterizedTrackTile> {
  const map = new Map<number, RasterizedTrackTile>();
  if (bin.byteLength < 4) return map;
  const view = new DataView(bin.buffer, bin.byteOffset, bin.byteLength);
  const count = view.getUint32(0, true);
  let off = 4;
  for (let i = 0; i < count; i++) {
    const tileKey = view.getUint32(off, true);
    const pointCount = view.getUint32(off + 4, true);
    const firstTs = view.getUint32(off + 8, true);
    const lastTs = view.getUint32(off + 12, true);
    const bitmask = bin.slice(off + 16, off + TRACK_TILE_BIN_STRIDE);
    off += TRACK_TILE_BIN_STRIDE;
    map.set(tileKey, {
      tx: (tileKey >>> 16) & 0xffff,
      ty: tileKey & 0xffff,
      tileKey,
      bitmask,
      pointCount,
      firstTs,
      lastTs
    });
  }
  return map;
}

export function encodeTrackTilesBin(tiles: Map<number, RasterizedTrackTile>): Uint8Array {
  const keys = Array.from(tiles.keys()).sort((a, b) => a - b);
  const out = new Uint8Array(4 + keys.length * TRACK_TILE_BIN_STRIDE);
  const view = new DataView(out.buffer);
  view.setUint32(0, keys.length, true);
  let off = 4;
  for (const key of keys) {
    const t = tiles.get(key)!;
    view.setUint32(off, t.tileKey >>> 0, true);
    view.setUint32(off + 4, t.pointCount >>> 0, true);
    view.setUint32(off + 8, t.firstTs >>> 0, true);
    view.setUint32(off + 12, t.lastTs >>> 0, true);
    out.set(t.bitmask, off + 16);
    off += TRACK_TILE_BIN_STRIDE;
  }
  return out;
}

export function rustRasterizeTrackFog(points: GpsPoint[]): Map<number, RasterizedTrackTile> {
  if (points.length === 0) return new Map();
  const ex = getGpsl0WasmSync();
  const bin = withSoa(ex, points, (tPtr, latPtr, lonPtr, altPtr, n) => {
    const resPtr = ex.tv_rasterize_track_fog(tPtr, latPtr, lonPtr, altPtr, n);
    return readBytesResult(ex, resPtr);
  });
  return decodeTrackTilesBin(bin);
}

export function rustMergeFogPack(
  baseFogBytes: Uint8Array,
  trackTiles: Map<number, RasterizedTrackTile>,
  incrementVisitCount = true
): Uint8Array {
  const ex = getGpsl0WasmSync();
  const tilesBin = encodeTrackTilesBin(trackTiles);
  const basePtr = allocBytes(ex, baseFogBytes);
  const tilesPtr = allocBytes(ex, tilesBin);
  try {
    const resPtr = ex.tv_merge_fog_pack(
      basePtr,
      baseFogBytes.byteLength,
      tilesPtr,
      tilesBin.byteLength,
      incrementVisitCount ? 1 : 0
    );
    return readBytesResult(ex, resPtr);
  } finally {
    if (basePtr) ex.gpsl0_dealloc(basePtr, baseFogBytes.byteLength);
    if (tilesPtr) ex.gpsl0_dealloc(tilesPtr, tilesBin.byteLength);
  }
}

export function rustClassifyMvtTile(
  mvtBytes: Uint8Array,
  z15Keys: number[]
): Array<[number, number]> {
  if (mvtBytes.byteLength === 0 || z15Keys.length === 0) return [];
  const ex = getGpsl0WasmSync();
  const keysArr = Uint32Array.from(z15Keys);
  const mvtPtr = allocBytes(ex, mvtBytes);
  const keysPtr = allocU32(ex, keysArr);
  let bin: Uint8Array;
  try {
    const resPtr = ex.tv_classify_mvt_tile(mvtPtr, mvtBytes.byteLength, keysPtr, keysArr.length);
    bin = readBytesResult(ex, resPtr);
  } finally {
    if (mvtPtr) ex.gpsl0_dealloc(mvtPtr, mvtBytes.byteLength);
    if (keysPtr) ex.gpsl0_dealloc(keysPtr, keysArr.byteLength);
  }
  if (bin.byteLength < 4) return [];
  const view = new DataView(bin.buffer, bin.byteOffset, bin.byteLength);
  const count = view.getUint32(0, true);
  const out: Array<[number, number]> = new Array(count);
  for (let i = 0; i < count; i++) {
    out[i] = [view.getUint32(4 + i * 8, true), view.getUint32(8 + i * 8, true)];
  }
  return out;
}

export function rustClassifyTrackRegions(params: {
  trackStartTime: number;
  trackEndTime: number;
  trackTiles: Map<number, RasterizedTrackTile>;
  tileKeyToRid: Map<number, number>;
  metaFile: CompactRegionsMetaFile;
  existingVisited: VisitedRegion[];
}): { trackRegions: CompactTrackRegionTuple[]; visitedRegions: VisitedRegion[] } {
  const ex = getGpsl0WasmSync();
  const reqBytes = textEncoder.encode(
    JSON.stringify({
      trackStartTime: params.trackStartTime,
      trackEndTime: params.trackEndTime,
      tileKeyToRid: Array.from(params.tileKeyToRid.entries()),
      metaFile: params.metaFile,
      existingVisited: params.existingVisited
    })
  );
  const tilesBin = encodeTrackTilesBin(params.trackTiles);
  const reqPtr = allocBytes(ex, reqBytes);
  const tilesPtr = allocBytes(ex, tilesBin);
  try {
    const resPtr = ex.tv_classify_track_regions_json(
      reqPtr,
      reqBytes.byteLength,
      tilesPtr,
      tilesBin.byteLength
    );
    const jsonBytes = readBytesResult(ex, resPtr);
    return JSON.parse(textDecoder.decode(jsonBytes)) as {
      trackRegions: CompactTrackRegionTuple[];
      visitedRegions: VisitedRegion[];
    };
  } finally {
    if (reqPtr) ex.gpsl0_dealloc(reqPtr, reqBytes.byteLength);
    if (tilesPtr) ex.gpsl0_dealloc(tilesPtr, tilesBin.byteLength);
  }
}

export function rustRebuildVisitedRegions(params: {
  fogBytes: Uint8Array;
  tracks: Array<{
    trackId: string;
    date: string;
    tiles: Array<{ tileKey: number; pointCount: number; firstTs: number; lastTs: number }>;
  }>;
  tileKeyToRid: Map<number, number>;
  metaFile: CompactRegionsMetaFile;
}): {
  visitedRegions: VisitedRegion[];
  trackRegions: Array<[number, string, number, number, number]>;
} {
  const ex = getGpsl0WasmSync();
  const reqBytes = textEncoder.encode(
    JSON.stringify({
      tracks: params.tracks,
      tileKeyToRid: Array.from(params.tileKeyToRid.entries()),
      metaFile: params.metaFile
    })
  );
  const reqPtr = allocBytes(ex, reqBytes);
  const fogPtr = allocBytes(ex, params.fogBytes);
  try {
    const resPtr = ex.tv_rebuild_visited_regions_json(
      reqPtr,
      reqBytes.byteLength,
      fogPtr,
      params.fogBytes.byteLength
    );
    const jsonBytes = readBytesResult(ex, resPtr);
    return JSON.parse(textDecoder.decode(jsonBytes)) as {
      visitedRegions: VisitedRegion[];
      trackRegions: Array<[number, string, number, number, number]>;
    };
  } finally {
    if (reqPtr) ex.gpsl0_dealloc(reqPtr, reqBytes.byteLength);
    if (fogPtr) ex.gpsl0_dealloc(fogPtr, params.fogBytes.byteLength);
  }
}

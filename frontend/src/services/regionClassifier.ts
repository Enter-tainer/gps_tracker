// Region classifier backed by shared Rust ETL WASM (`traceveil-etl`).
// Network fetching stays in TS; MVT polygon decoding, Point-in-Polygon, heat, and
// hierarchical rollup execute in Rust (identical to iOS XCFramework).

import type {
  CompactTrackRegionTuple,
  FogPackData,
  RegionMetaRecord,
  TrackMetadata,
  VisitedRegion
} from "../types/track.ts";
import { decodeTileKey } from "../utils/coordTransform.ts";
import { encodeFogPack, type RasterizedTrackTile } from "./fogEngine.ts";
import {
  decodeCompactRegionsMeta,
  type CompactRegionsMetaFile
} from "./regionEngine.ts";
import {
  initGpsl0Wasm,
  rustClassifyMvtTile,
  rustClassifyTrackRegions,
  rustRebuildVisitedRegions
} from "./rustEtl.ts";

let versionPromise: Promise<string | null> | null = null;
let cachedTileVersion: string | null | undefined;

export async function fetchRegionsTileVersion(): Promise<string | null> {
  if (cachedTileVersion !== undefined) return cachedTileVersion;
  if (!versionPromise) {
    versionPromise = (async () => {
      try {
        const resp = await fetch("/api/regions/tiles/version");
        if (!resp.ok) {
          versionPromise = null;
          return null;
        }
        const json = (await resp.json()) as { version?: unknown };
        const v =
          typeof json.version === "string" && json.version
            ? json.version
            : null;
        cachedTileVersion = v;
        return v;
      } catch {
        versionPromise = null;
        return null;
      }
    })();
  }
  return versionPromise;
}

export function getRegionsTileTemplateUrl(version?: string | null): string {
  const suffix = version ? `?v=${encodeURIComponent(version)}` : "";
  const base =
    typeof window === "undefined"
      ? "/api/regions/tiles/{z}/{x}/{y}.mvt"
      : `${window.location.origin}/api/regions/tiles/{z}/{x}/{y}.mvt`;
  return `${base}${suffix}`;
}

let metaFilePromise: Promise<CompactRegionsMetaFile | null> | null = null;
let cachedMetaFile: CompactRegionsMetaFile | null = null;
let cachedMetaMap: Map<number, RegionMetaRecord> | null = null;

async function fetchRegionsMetaFile(): Promise<CompactRegionsMetaFile | null> {
  if (cachedMetaFile) return cachedMetaFile;
  if (!metaFilePromise) {
    metaFilePromise = (async () => {
      try {
        const resp = await fetch("/api/regions/meta");
        if (!resp.ok) {
          metaFilePromise = null;
          return null;
        }
        const raw = (await resp.json()) as CompactRegionsMetaFile;
        cachedMetaFile = raw;
        cachedMetaMap = decodeCompactRegionsMeta(raw);
        return raw;
      } catch {
        metaFilePromise = null;
        return null;
      }
    })();
  }
  return metaFilePromise;
}

export async function fetchRegionsMeta(): Promise<Map<
  number,
  RegionMetaRecord
> | null> {
  if (cachedMetaMap) return cachedMetaMap;
  const raw = await fetchRegionsMetaFile();
  if (!raw) return null;
  if (!cachedMetaMap) {
    cachedMetaMap = decodeCompactRegionsMeta(raw);
  }
  return cachedMetaMap;
}

async function runWithConcurrency<T>(
  items: T[],
  limit: number,
  worker: (item: T) => Promise<void>
): Promise<void> {
  let cursor = 0;
  const runners = Array.from(
    { length: Math.min(limit, items.length) },
    async () => {
      while (cursor < items.length) {
        const idx = cursor++;
        await worker(items[idx]);
      }
    }
  );
  await Promise.all(runners);
}

/**
 * Classifies a list of Z15 tile keys into their global leaf region ID (`rid`)
 * by fetching covering Z10 vector tiles and running Rust MVT Point-in-Polygon.
 */
export async function classifyZ15TilesViaPmtiles(
  tileKeys: number[]
): Promise<Map<number, number>> {
  const result = new Map<number, number>();
  if (tileKeys.length === 0) return result;

  await initGpsl0Wasm();
  const tileVer = await fetchRegionsTileVersion();
  const qs = tileVer ? `?v=${encodeURIComponent(tileVer)}` : "";

  const byZ10 = new Map<string, { z10x: number; z10y: number; keys: number[] }>();
  for (const key of tileKeys) {
    const [tx15, ty15] = decodeTileKey(key);
    const z10x = tx15 >> 5;
    const z10y = ty15 >> 5;
    const zKey = `${z10x}:${z10y}`;
    let group = byZ10.get(zKey);
    if (!group) {
      group = { z10x, z10y, keys: [] };
      byZ10.set(zKey, group);
    }
    group.keys.push(key);
  }

  const groups = Array.from(byZ10.values());
  await runWithConcurrency(groups, 6, async (group) => {
    try {
      const resp = await fetch(
        `/api/regions/tiles/10/${group.z10x}/${group.z10y}.mvt${qs}`
      );
      if (resp.status === 204 || resp.status === 404 || !resp.ok) return;

      const buf = new Uint8Array(await resp.arrayBuffer());
      const pairs = rustClassifyMvtTile(buf, group.keys);
      for (const [k, rid] of pairs) {
        result.set(k, rid);
      }
    } catch {
      // Skip unreadable tile
    }
  });

  return result;
}

export type RebuiltRegionsPayload = {
  visitedRegions: VisitedRegion[];
  trackRegions: Array<[number, string, number, number, number]>;
};

export async function rebuildVisitedRegionsInBrowser(
  fogPack: FogPackData,
  trackTilesList: Array<{
    trackId: string;
    date: string;
    tiles: Map<number, RasterizedTrackTile>;
  }>,
  onProgress?: (stage: string) => void
): Promise<RebuiltRegionsPayload | null> {
  await initGpsl0Wasm();
  const metaFile = await fetchRegionsMetaFile();
  if (!metaFile || metaFile.rows.length === 0) {
    return null;
  }

  onProgress?.("正在读取全球区县 PMTiles 空间索引...");
  const tileKeys = Array.from(fogPack.tiles.keys());
  const tileKeyToRid = await classifyZ15TilesViaPmtiles(tileKeys);
  if (tileKeyToRid.size === 0) {
    return null;
  }

  onProgress?.("正在聚合省/市/区县层级热力...");
  const fogBytes = encodeFogPack(fogPack);
  const { visitedRegions, trackRegions } = rustRebuildVisitedRegions({
    fogBytes,
    tracks: trackTilesList.map((item) => ({
      trackId: item.trackId,
      date: item.date,
      tiles: Array.from(item.tiles.values()).map((t) => ({
        tileKey: t.tileKey,
        pointCount: t.pointCount,
        firstTs: t.firstTs,
        lastTs: t.lastTs
      }))
    })),
    tileKeyToRid,
    metaFile
  });

  const resp = await fetch("/api/regions/visited", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ visitedRegions, trackRegions })
  });
  if (!resp.ok) {
    throw new Error(`PUT /api/regions/visited failed: HTTP ${resp.status}`);
  }

  return { visitedRegions, trackRegions };
}

export async function classifyUploadedTrackRegions(params: {
  track: TrackMetadata;
  trackTiles: Map<number, RasterizedTrackTile>;
  existingVisitedRegions: VisitedRegion[];
}): Promise<{
  trackRegions: CompactTrackRegionTuple[];
  visitedRegions: VisitedRegion[];
} | null> {
  const { track, trackTiles, existingVisitedRegions } = params;
  await initGpsl0Wasm();
  const metaFile = await fetchRegionsMetaFile();
  if (!metaFile || metaFile.rows.length === 0 || trackTiles.size === 0) {
    return null;
  }

  const tileKeyToRid = await classifyZ15TilesViaPmtiles(
    Array.from(trackTiles.keys())
  );
  if (tileKeyToRid.size === 0) {
    return null;
  }

  return rustClassifyTrackRegions({
    trackStartTime: track.start_time,
    trackEndTime: track.end_time,
    trackTiles,
    tileKeyToRid,
    metaFile,
    existingVisited: existingVisitedRegions
  });
}

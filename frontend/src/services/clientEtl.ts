import type {
  CompactTrackRegionTuple,
  CompactTrackTileTuple,
  FogPackData,
  FogTileEntry,
  GpsPoint,
  TrackMetadata,
  UploadBatchMetaPayload,
  UploadTrackMetaPayload,
  VisitedRegion
} from "../types/track.ts";
import {
  createEmptyFogPack,
  encodeFogPack,
  mergeTrackTilesIntoFogPack,
  rasterizeTrackToFogTiles,
  type RasterizedTrackTile
} from "./fogEngine.ts";
import {
  computeTrackStatsAndOverview,
  decodeGpsPoints,
  parseGpxXmlToPoints
} from "./gpsCodec.ts";
import {
  decodeGpsl0ToPoints,
  encodeGpsl0Points,
  initGpsl0Wasm,
  isGpsl0Buffer,
} from "./gpsl0/index.ts";
import {
  classifyUploadedTrackRegions,
  rebuildVisitedRegionsInBrowser
} from "./regionClassifier.ts";
import {
  fetchAndDecodeFogWithEtag,
  getKnownFogEtag,
  setKnownFogEtag,
  setTrackPointsInCache
} from "./trackCache.ts";

export class FogConflictError extends Error {
  readonly currentEtag: string | null;

  constructor(currentEtag: string | null, message = "Fog state changed concurrently (409 Conflict)") {
    super(message);
    this.name = "FogConflictError";
    this.currentEtag = currentEtag;
  }
}

export type BrowserEtlInputFile =
  | File
  | {
      name: string;
      buffer: ArrayBuffer;
    };

export type BrowserTrackEtlOptions = {
  file: BrowserEtlInputFile;
  baseFogPack: FogPackData | null;
  existingVisitedRegions?: VisitedRegion[];
  customId?: string;
  customTitle?: string;
  customDate?: string;
  encodeFogBinary?: boolean;
  onStage?: (stage: string) => void;
};

export type BrowserTrackEtlResult = {
  track: TrackMetadata;
  points: GpsPoint[];
  gpsl0Bytes: Uint8Array;
  tiles: CompactTrackTileTuple[];
  trackTiles: Map<number, RasterizedTrackTile>;
  fogPack: FogPackData;
  fogBytes?: Uint8Array;
  trackRegions?: CompactTrackRegionTuple[];
  visitedRegions?: VisitedRegion[];
};

export type PreparedBrowserTrackUpload = {
  track: TrackMetadata;
  points: GpsPoint[];
  gpsl0Bytes: Uint8Array;
  tiles: CompactTrackTileTuple[];
  trackTiles: Map<number, RasterizedTrackTile>;
  trackRegions?: CompactTrackRegionTuple[];
};

export type BrowserTracksBatchEtlResult = {
  tracks: PreparedBrowserTrackUpload[];
  visitedRegions?: VisitedRegion[];
  fogPack: FogPackData;
  fogBytes?: Uint8Array;
};

export function sanitizeTrackId(raw: string): string {
  const cleaned = raw
    .replace(/\.(gpx|gpz|gpsl0|gl0)$/i, "")
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || `track-${Date.now()}`;
}

function inferTrackIdentity(
  fileName: string,
  points: GpsPoint[],
  customTitle?: string,
  customDate?: string
): { id: string; date: string; title: string } {
  const base = fileName.replace(/\.(gpx|gpz|gpsl0|gl0)$/i, "");
  const ymd = fileName.match(/(\d{4})[-_]?(\d{2})[-_]?(\d{2})/);

  let date = customDate?.trim() || "";
  if (!date && ymd) {
    date = `${ymd[1]}-${ymd[2]}-${ymd[3]}`;
  }
  if (!date && points.length > 0 && points[0].timestamp > 0) {
    date = new Date((points[0].timestamp + 8 * 3600) * 1000)
      .toISOString()
      .slice(0, 10);
  }
  if (!date) {
    date = new Date().toISOString().slice(0, 10);
  }

  const title = customTitle?.trim() || (ymd ? date : base);
  const id = sanitizeTrackId(base);
  return { id, date, title };
}

export function cloneFogPack(source: FogPackData | null): FogPackData {
  if (!source) {
    return createEmptyFogPack();
  }
  const clonedTiles = new Map<number, FogTileEntry>();
  for (const [key, entry] of source.tiles.entries()) {
    clonedTiles.set(key, {
      tx: entry.tx,
      ty: entry.ty,
      tileKey: entry.tileKey,
      visitCount: entry.visitCount,
      cellCount: entry.cellCount,
      bitmask: new Uint8Array(entry.bitmask)
    });
  }
  return {
    version: source.version,
    tileCount: source.tileCount,
    totalCells: source.totalCells,
    exploredAreaKm2: source.exploredAreaKm2,
    tiles: clonedTiles
  };
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy.buffer;
}

export async function runBrowserTrackEtl(
  options: BrowserTrackEtlOptions
): Promise<BrowserTrackEtlResult> {
  const {
    file,
    baseFogPack,
    existingVisitedRegions,
    customId,
    customTitle,
    customDate,
    encodeFogBinary = true,
    onStage
  } = options;
  const fileName = file.name || `track-${Date.now()}.gpz`;
  const lowerName = fileName.toLowerCase();

  onStage?.("解析轨迹...");
  await initGpsl0Wasm();
  let points: GpsPoint[];
  let preencodedGpsl0: Uint8Array | undefined;
  if (lowerName.endsWith(".gpsl0") || lowerName.endsWith(".gl0") || lowerName.endsWith(".gpz")) {
    const buf = file instanceof File ? await file.arrayBuffer() : file.buffer;
    const rawBytes = buf instanceof Uint8Array ? buf : new Uint8Array(buf);
    if (
      lowerName.endsWith(".gpsl0") ||
      lowerName.endsWith(".gl0") ||
      isGpsl0Buffer(rawBytes)
    ) {
      points = decodeGpsl0ToPoints(rawBytes);
      preencodedGpsl0 = rawBytes;
    } else {
      points = decodeGpsPoints(buf);
    }
  } else if (lowerName.endsWith(".gpx")) {
    const xml =
      file instanceof File
        ? await file.text()
        : new TextDecoder().decode(file.buffer);
    points = parseGpxXmlToPoints(xml, customDate);
  } else {
    throw new Error("仅支持 .gpx、.gpz、.gpsl0 或 .gl0 文件");
  }

  if (points.length === 0) {
    throw new Error("文件中未解析出有效 GPS 轨迹点");
  }

  onStage?.("压缩 GPSL0 & 计算统计...");
  const inferred = inferTrackIdentity(fileName, points, customTitle, customDate);
  const trackId =
    customId && customId.trim() ? sanitizeTrackId(customId) : inferred.id;

  const summary = computeTrackStatsAndOverview(points);
  const gpsl0Bytes = preencodedGpsl0 ?? encodeGpsl0Points(points);
  const r2Key = `d1://track_blobs/${trackId}`;

  onStage?.("浏览器光栅化 Z15/Z21 迷雾位图...");
  const trackTiles = rasterizeTrackToFogTiles(points);
  const fogPack = cloneFogPack(baseFogPack);
  mergeTrackTilesIntoFogPack(fogPack, trackTiles, true);

  const tiles: CompactTrackTileTuple[] = [];
  for (const [tileKey, t] of trackTiles.entries()) {
    tiles.push([tileKey, t.pointCount, t.firstTs, t.lastTs]);
  }
  tiles.sort((a, b) => a[0] - b[0]);

  const fogBytes = encodeFogBinary ? encodeFogPack(fogPack) : undefined;

  const track: TrackMetadata = {
    id: trackId,
    date: inferred.date,
    title: inferred.title,
    source_file: fileName,
    point_count: summary.pointCount,
    distance_m: summary.distanceM,
    duration_s: summary.durationS,
    elev_gain_m: summary.elevGainM,
    min_ele: summary.minEle,
    max_ele: summary.maxEle,
    start_time: summary.startTime,
    end_time: summary.endTime,
    min_lat: summary.minLat,
    max_lat: summary.maxLat,
    min_lon: summary.minLon,
    max_lon: summary.maxLon,
    r2_key: r2Key,
    overview_coords: summary.overviewCoords,
    created_at: Math.floor(Date.now() / 1000)
  };

  let trackRegions: CompactTrackRegionTuple[] | undefined;
  let visitedRegions: VisitedRegion[] | undefined;
  if (existingVisitedRegions) {
    try {
      onStage?.("匹配全球省/市/区县行政区划...");
      const regRes = await classifyUploadedTrackRegions({
        track,
        trackTiles,
        existingVisitedRegions
      });
      if (regRes) {
        trackRegions = regRes.trackRegions;
        visitedRegions = regRes.visitedRegions;
      }
    } catch (err) {
      console.warn("Incremental region classification skipped:", err);
    }
  }

  return {
    track,
    points,
    gpsl0Bytes,
    tiles,
    trackTiles,
    fogPack,
    fogBytes,
    trackRegions,
    visitedRegions
  };
}

export async function uploadPreparedTrackToServer(params: {
  track: TrackMetadata;
  gpsl0Bytes: Uint8Array;
  tiles: CompactTrackTileTuple[];
  fogBytes?: Uint8Array;
  fogEtag?: string | null;
  trackRegions?: CompactTrackRegionTuple[];
  visitedRegions?: VisitedRegion[];
}): Promise<{ track: TrackMetadata; fogEtag: string | null }> {
  const { track, gpsl0Bytes, tiles, fogBytes, trackRegions, visitedRegions } =
    params;
  const expectedFogEtag =
    fogBytes !== undefined
      ? params.fogEtag !== undefined
        ? params.fogEtag
        : getKnownFogEtag()
      : null;

  const meta: UploadTrackMetaPayload = {
    track,
    tiles,
    ...(trackRegions ? { trackRegions } : {}),
    ...(visitedRegions ? { visitedRegions } : {}),
    ...(expectedFogEtag ? { fogEtag: expectedFogEtag } : {})
  };

  const form = new FormData();
  form.append(
    "gpsl0",
    new Blob([toArrayBuffer(gpsl0Bytes)], { type: "application/octet-stream" }),
    `${track.id}.gpsl0`
  );
  form.append("meta", JSON.stringify(meta));
  if (fogBytes) {
    form.append(
      "fog",
      new Blob([toArrayBuffer(fogBytes)], { type: "application/octet-stream" }),
      "global-fog.bin"
    );
    if (expectedFogEtag) {
      form.append("fogEtag", expectedFogEtag);
    }
  }

  const headers: Record<string, string> = {};
  if (fogBytes && expectedFogEtag) {
    headers["If-Match"] = expectedFogEtag;
  }

  const resp = await fetch("/api/tracks/upload", {
    method: "POST",
    headers,
    body: form
  });
  const json = (await resp.json()) as {
    ok?: boolean;
    track?: TrackMetadata;
    fogEtag?: string | null;
    currentEtag?: string | null;
    error?: string;
  };
  if (resp.status === 409 && json.error === "fog_conflict") {
    throw new FogConflictError(json.currentEtag ?? null);
  }
  if (!resp.ok || !json.track) {
    throw new Error(json.error || `HTTP ${resp.status}`);
  }
  if (json.fogEtag) {
    setKnownFogEtag(json.fogEtag);
  }
  return { track: json.track, fogEtag: json.fogEtag ?? null };
}

/**
 * Prepare several tracks locally without writing to D1. The final region
 * rollup is computed once for the whole batch, and only one fog binary is
 * encoded for the single batch-upload request.
 */
export async function runBrowserTracksBatchEtl(options: {
  files: BrowserEtlInputFile[];
  baseFogPack: FogPackData;
  existingVisitedRegions?: VisitedRegion[];
  encodeFogBinary?: boolean;
  onItemStage?: (index: number, stage: string) => void;
}): Promise<BrowserTracksBatchEtlResult> {
  if (options.files.length === 0) {
    throw new Error("Batch upload needs at least one file");
  }

  let workingPack = cloneFogPack(options.baseFogPack);
  let workingRegions = options.existingVisitedRegions;
  const prepared: PreparedBrowserTrackUpload[] = [];
  const seenIds = new Set<string>();

  for (let i = 0; i < options.files.length; i++) {
    const file = options.files[i];
    const etl = await runBrowserTrackEtl({
      file,
      baseFogPack: workingPack,
      existingVisitedRegions: workingRegions,
      encodeFogBinary: false,
      onStage: (stage) => options.onItemStage?.(i, stage)
    });
    if (seenIds.has(etl.track.id)) {
      throw new Error(`Duplicate track id in batch: ${etl.track.id}`);
    }
    seenIds.add(etl.track.id);
    prepared.push({
      track: etl.track,
      points: etl.points,
      gpsl0Bytes: etl.gpsl0Bytes,
      tiles: etl.tiles,
      trackTiles: etl.trackTiles,
      trackRegions: etl.trackRegions
    });
    workingPack = etl.fogPack;
    if (etl.visitedRegions) workingRegions = etl.visitedRegions;
  }

  return {
    tracks: prepared,
    visitedRegions: workingRegions,
    fogPack: workingPack,
    ...(options.encodeFogBinary === false
      ? {}
      : { fogBytes: encodeFogPack(workingPack) })
  };
}

/** Submit a complete prepared batch through the dedicated one-request API. */
export async function uploadPreparedTracksBatchToServer(params: {
  tracks: PreparedBrowserTrackUpload[];
  visitedRegions?: VisitedRegion[];
  fogBytes?: Uint8Array;
  fogEtag?: string | null;
}): Promise<{ tracks: TrackMetadata[]; fogEtag: string | null }> {
  const expectedFogEtag =
    params.fogBytes !== undefined
      ? params.fogEtag !== undefined
        ? params.fogEtag
        : getKnownFogEtag()
      : null;

  const meta: UploadBatchMetaPayload = {
    tracks: params.tracks.map((item) => ({
      track: item.track,
      tiles: item.tiles,
      ...(item.trackRegions ? { trackRegions: item.trackRegions } : {})
    })),
    ...(params.visitedRegions
      ? { visitedRegions: params.visitedRegions }
      : {}),
    ...(expectedFogEtag ? { fogEtag: expectedFogEtag } : {})
  };

  const form = new FormData();
  for (const item of params.tracks) {
    form.append(
      "gpsl0",
      new Blob([toArrayBuffer(item.gpsl0Bytes)], {
        type: "application/octet-stream"
      }),
      `${item.track.id}.gpsl0`
    );
  }
  form.append("meta", JSON.stringify(meta));
  if (params.fogBytes) {
    form.append(
      "fog",
      new Blob([toArrayBuffer(params.fogBytes)], {
        type: "application/octet-stream"
      }),
      "global-fog.bin"
    );
    if (expectedFogEtag) form.append("fogEtag", expectedFogEtag);
  }

  const headers: Record<string, string> = {};
  if (params.fogBytes && expectedFogEtag) {
    headers["If-Match"] = expectedFogEtag;
  }

  const resp = await fetch("/api/tracks/batch-upload", {
    method: "POST",
    headers,
    body: form
  });
  const json = (await resp.json()) as {
    ok?: boolean;
    count?: number;
    tracks?: TrackMetadata[];
    fogEtag?: string | null;
    currentEtag?: string | null;
    error?: string;
  };
  if (resp.status === 409 && json.error === "fog_conflict") {
    throw new FogConflictError(json.currentEtag ?? null);
  }
  if (!resp.ok || !Array.isArray(json.tracks)) {
    throw new Error(json.error || `HTTP ${resp.status}`);
  }
  if (json.fogEtag) setKnownFogEtag(json.fogEtag);
  return { tracks: json.tracks, fogEtag: json.fogEtag ?? null };
}

export async function uploadPreparedTracksBatchWithFogRetry(params: {
  tracks: PreparedBrowserTrackUpload[];
  visitedRegions?: VisitedRegion[];
  fogPack: FogPackData;
  fogBytes?: Uint8Array;
  maxRetries?: number;
}): Promise<{
  tracks: TrackMetadata[];
  fogPack: FogPackData;
  fogEtag: string | null;
}> {
  const maxRetries = params.maxRetries ?? 3;
  let workingPack = params.fogPack;
  let fogBytes = params.fogBytes;
  let fogEtag = getKnownFogEtag();

  for (let attempt = 0; attempt <= maxRetries; attempt++) {
    try {
      const res = await uploadPreparedTracksBatchToServer({
        tracks: params.tracks,
        visitedRegions: params.visitedRegions,
        fogBytes,
        fogEtag
      });
      return {
        tracks: res.tracks,
        fogPack: workingPack,
        fogEtag: res.fogEtag
      };
    } catch (err) {
      if (
        !(err instanceof FogConflictError) ||
        !fogBytes ||
        attempt >= maxRetries
      ) {
        throw err;
      }
      const latest = await fetchAndDecodeFogWithEtag();
      const merged = cloneFogPack(latest.pack);
      for (const item of params.tracks) {
        mergeTrackTilesIntoFogPack(merged, item.trackTiles, true);
      }
      workingPack = merged;
      fogBytes = encodeFogPack(merged);
      fogEtag = latest.etag;
    }
  }
  throw new Error("Exhausted fog conflict retries");
}

export async function uploadPreparedTrackWithFogRetry(params: {
  track: TrackMetadata;
  gpsl0Bytes: Uint8Array;
  tiles: CompactTrackTileTuple[];
  fogPack: FogPackData;
  fogBytes?: Uint8Array;
  pendingTrackTiles: Array<Map<number, RasterizedTrackTile>>;
  trackRegions?: CompactTrackRegionTuple[];
  visitedRegions?: VisitedRegion[];
  maxRetries?: number;
}): Promise<{ track: TrackMetadata; fogPack: FogPackData; fogEtag: string | null }> {
  const maxRetries = params.maxRetries ?? 3;
  let workingPack = params.fogPack;
  let fogBytes = params.fogBytes;
  let fogEtag = getKnownFogEtag();

  for (let attempt = 0; attempt <= maxRetries; attempt++) {
    try {
      const res = await uploadPreparedTrackToServer({
        track: params.track,
        gpsl0Bytes: params.gpsl0Bytes,
        tiles: params.tiles,
        fogBytes,
        fogEtag,
        trackRegions: params.trackRegions,
        visitedRegions: params.visitedRegions
      });
      return { track: res.track, fogPack: workingPack, fogEtag: res.fogEtag };
    } catch (err) {
      if (!(err instanceof FogConflictError) || !fogBytes || attempt >= maxRetries) {
        throw err;
      }
      const latest = await fetchAndDecodeFogWithEtag();
      const merged = cloneFogPack(latest.pack);
      for (const trackTiles of params.pendingTrackTiles) {
        mergeTrackTilesIntoFogPack(merged, trackTiles, true);
      }
      workingPack = merged;
      fogBytes = encodeFogPack(merged);
      fogEtag = latest.etag;
    }
  }
  throw new Error("Exhausted fog conflict retries");
}

export async function putFogPackWithRetry(
  pendingTrackTiles: Array<Map<number, RasterizedTrackTile>>,
  initialPack: FogPackData,
  maxRetries = 3
): Promise<FogPackData> {
  let workingPack = initialPack;
  let fogEtag = getKnownFogEtag();

  for (let attempt = 0; attempt <= maxRetries; attempt++) {
    const fogBytes = encodeFogPack(workingPack);
    const headers: Record<string, string> = {
      "Content-Type": "application/octet-stream"
    };
    if (fogEtag) {
      headers["If-Match"] = fogEtag;
    }
    const resp = await fetch("/api/fog", {
      method: "PUT",
      headers,
      body: toArrayBuffer(fogBytes)
    });
    const json = (await resp.json().catch(() => ({}))) as {
      ok?: boolean;
      fogEtag?: string | null;
      currentEtag?: string | null;
      error?: string;
    };
    if (resp.status === 409 && json.error === "fog_conflict") {
      if (attempt >= maxRetries) {
        throw new FogConflictError(json.currentEtag ?? null);
      }
      const latest = await fetchAndDecodeFogWithEtag();
      const merged = cloneFogPack(latest.pack);
      for (const trackTiles of pendingTrackTiles) {
        mergeTrackTilesIntoFogPack(merged, trackTiles, true);
      }
      workingPack = merged;
      fogEtag = latest.etag;
      continue;
    }
    if (!resp.ok) {
      throw new Error(json.error || `PUT /api/fog failed: HTTP ${resp.status}`);
    }
    if (json.fogEtag) {
      setKnownFogEtag(json.fogEtag);
    }
    return workingPack;
  }
  throw new Error("Exhausted fog conflict retries");
}

/**
 * Browser-side full fog rebuild:
 * Fetches all GPSL0 track blobs from D1 in a single ~1.1 MB binary bundle,
 * decodes + rasterizes every track into a fresh Z15/Z21 fog pack,
 * and PUTs the rebuilt `global-fog.bin` back to R2.
 */
export async function rebuildGlobalFogInBrowser(
  onProgress?: (stage: string) => void,
  onRegionsRebuilt?: (regions: VisitedRegion[]) => void,
  trackDatesById?: Map<string, string>
): Promise<FogPackData> {
  onProgress?.("拉取全量 GPSL0 轨迹真源...");
  const [, resp] = await Promise.all([
    initGpsl0Wasm(),
    fetch("/api/tracks/all-gpsl0"),
  ]);
  if (!resp.ok) {
    throw new Error(`HTTP ${resp.status}`);
  }
  const buf = await resp.arrayBuffer();
  const bytes = new Uint8Array(buf);
  if (bytes.byteLength < 4) {
    throw new Error("Invalid all-gpsl0 bundle");
  }

  const view = new DataView(buf);
  const decoder = new TextDecoder();
  const count = view.getUint32(0, true);
  let offset = 4;

  const pack = createEmptyFogPack();
  const trackTilesList: Array<{
    trackId: string;
    date: string;
    tiles: Map<number, RasterizedTrackTile>;
  }> = [];

  for (let i = 0; i < count; i++) {
    const idLen = view.getUint16(offset, true);
    offset += 2;
    const trackId = decoder.decode(bytes.subarray(offset, offset + idLen));
    offset += idLen;
    const dataLen = view.getUint32(offset, true);
    offset += 4;
    const gpsl0Bytes = bytes.subarray(offset, offset + dataLen);
    offset += dataLen;

    const points = decodeGpsl0ToPoints(gpsl0Bytes);
    setTrackPointsInCache(trackId, points);
    const trackTiles = rasterizeTrackToFogTiles(points);
    mergeTrackTilesIntoFogPack(pack, trackTiles, true);

    const inferredDate =
      trackDatesById?.get(trackId) ||
      (points.length > 0 && points[0].timestamp > 0
        ? new Date((points[0].timestamp + 8 * 3600) * 1000)
            .toISOString()
            .slice(0, 10)
        : "");
    trackTilesList.push({ trackId, date: inferredDate, tiles: trackTiles });

    if ((i + 1) % 15 === 0 || i + 1 === count) {
      onProgress?.(`正在重算迷雾 (${i + 1}/${count})...`);
      await new Promise((r) => setTimeout(r, 0));
    }
  }

  onProgress?.("编码并写回 global-fog.bin...");
  const fogBytes = encodeFogPack(pack);
  const putResp = await fetch("/api/fog", {
    method: "PUT",
    headers: { "Content-Type": "application/octet-stream" },
    body: toArrayBuffer(fogBytes)
  });
  if (!putResp.ok) {
    throw new Error(`PUT /api/fog failed: HTTP ${putResp.status}`);
  }
  const putJson = (await putResp.json().catch(() => ({}))) as {
    fogEtag?: string | null;
  };
  if (putJson.fogEtag) {
    setKnownFogEtag(putJson.fogEtag);
  }

  try {
    const rebuiltRegions = await rebuildVisitedRegionsInBrowser(
      pack,
      trackTilesList,
      onProgress
    );
    if (rebuiltRegions) {
      onRegionsRebuilt?.(rebuiltRegions.visitedRegions);
    }
  } catch (err) {
    console.warn("Visited regions rebuild skipped:", err);
  }

  return pack;
}

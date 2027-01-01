import type {
  D1Database,
  D1PreparedStatement,
  ExecutionContext,
  Fetcher,
  R2Bucket
} from "@cloudflare/workers-types";

import type {
  BootstrapResponse,
  CompactTrackRegionTuple,
  CompactTrackTileTuple,
  LonLat,
  RegionLevel,
  SpatialQueryMatch,
  TrackMetadata,
  UploadBatchMetaPayload,
  UploadTrackMetaPayload,
  VisitedRegion
} from "../types/track.ts";
import { handleAgentRequest } from "./agentApi.ts";
import {
  AccessAuthError,
  authenticateAgentRequest,
  type AccessAuthEnv
} from "./accessAuth.ts";
import {
  computeBlobHttpEtag,
  etagsMatch,
  formatHttpEtag,
  normalizeEtag
} from "./etag.ts";
import { handleRegionTileRequest } from "./regionTiles.ts";

export interface Env extends AccessAuthEnv {
  ASSETS: Fetcher;
  TRACKS_BUCKET: R2Bucket;
  TRACKS_DB: D1Database;
}

const FOG_KEY = "fog/global-fog.bin";
const REGIONS_META_KEY = "regions/regions-meta.json.gz";
const MAX_QUERY_TILES = 1600;
// Static 16-byte empty FGP1 header ("FGP1", version=1, tileCount=0, totalCells=0)
const EMPTY_FOG_HEADER = new Uint8Array([
  0x46, 0x47, 0x50, 0x31,
  1, 0, 0, 0,
  0, 0, 0, 0,
  0, 0, 0, 0
]);

function jsonResponse(
  data: unknown,
  status = 200,
  extraHeaders?: Record<string, string>
): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
      ...extraHeaders
    }
  });
}

function sanitizeTrackId(raw: string): string {
  const cleaned = raw
    .replace(/\.(gpx|gpz|gpsl0|gl0)$/i, "")
    .toLowerCase()
    .replace(/[^a-z0-9_.-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || `track-${Date.now()}`;
}

type DbTrackRow = {
  id: string;
  date: string;
  title: string;
  source_file: string;
  point_count: number;
  distance_m: number;
  duration_s: number;
  elev_gain_m: number;
  min_ele: number;
  max_ele: number;
  start_time: number;
  end_time: number;
  min_lat: number;
  max_lat: number;
  min_lon: number;
  max_lon: number;
  r2_key: string;
  overview_coords: string;
  created_at: number;
};

type DbVisitedRegionRow = {
  region_id: number;
  level: number;
  parent_id: number | null;
  country: string;
  name_zh: string;
  name_en: string;
  direct_child_count: number;
  leaf_child_count: number;
  lit_direct_children: number;
  lit_leaf_children: number;
  area_km2: number;
  explored_cells: number;
  explored_area_km2: number;
  visit_days: number;
  track_count: number;
  heat: number;
  first_ts: number;
  last_ts: number;
  bbox_json: string;
};

function mapDbRowToTrack(row: DbTrackRow): TrackMetadata {
  let overview: LonLat[][] = [];
  try {
    const parsed = JSON.parse(row.overview_coords);
    if (Array.isArray(parsed)) {
      overview = parsed;
    }
  } catch {
    overview = [];
  }
  return {
    ...row,
    overview_coords: overview
  };
}

function mapDbRowToVisitedRegion(row: DbVisitedRegionRow): VisitedRegion {
  let bbox: [number, number, number, number] = [0, 0, 0, 0];
  try {
    const parsed = JSON.parse(row.bbox_json);
    if (Array.isArray(parsed) && parsed.length === 4) {
      bbox = [
        Number(parsed[0]) || 0,
        Number(parsed[1]) || 0,
        Number(parsed[2]) || 0,
        Number(parsed[3]) || 0
      ];
    }
  } catch {
    bbox = [0, 0, 0, 0];
  }

  return {
    rid: row.region_id,
    level: Math.max(0, Math.min(3, row.level)) as RegionLevel,
    parentRid: row.parent_id ?? null,
    country: row.country,
    nameZh: row.name_zh,
    nameEn: row.name_en,
    directChildCount: row.direct_child_count,
    leafChildCount: row.leaf_child_count,
    litDirectChildren: row.lit_direct_children,
    litLeafChildren: row.lit_leaf_children,
    areaKm2: row.area_km2,
    exploredCells: row.explored_cells,
    exploredAreaKm2: row.explored_area_km2,
    visitDays: row.visit_days,
    trackCount: row.track_count,
    heat: row.heat,
    firstTs: row.first_ts,
    lastTs: row.last_ts,
    bbox
  };
}

function appendVisitedRegionUpserts(
  stmts: D1PreparedStatement[],
  db: D1Database,
  regions: VisitedRegion[],
  replaceAll: boolean
): void {
  if (replaceAll) {
    stmts.push(db.prepare(`DELETE FROM visited_regions`));
  }
  // INSERT OR REPLACE deletes and re-inserts the whole row even when nothing
  // changed. A guarded UPSERT keeps D1 row writes proportional to real state
  // changes (including the three secondary indexes on this table).
  const updateAssignments = `
    level = excluded.level,
    parent_id = excluded.parent_id,
    country = excluded.country,
    name_zh = excluded.name_zh,
    name_en = excluded.name_en,
    direct_child_count = excluded.direct_child_count,
    leaf_child_count = excluded.leaf_child_count,
    lit_direct_children = excluded.lit_direct_children,
    lit_leaf_children = excluded.lit_leaf_children,
    area_km2 = excluded.area_km2,
    explored_cells = excluded.explored_cells,
    explored_area_km2 = excluded.explored_area_km2,
    visit_days = excluded.visit_days,
    track_count = excluded.track_count,
    heat = excluded.heat,
    first_ts = excluded.first_ts,
    last_ts = excluded.last_ts,
    bbox_json = excluded.bbox_json`;
  const changedPredicate = `
    visited_regions.level IS NOT excluded.level OR
    visited_regions.parent_id IS NOT excluded.parent_id OR
    visited_regions.country IS NOT excluded.country OR
    visited_regions.name_zh IS NOT excluded.name_zh OR
    visited_regions.name_en IS NOT excluded.name_en OR
    visited_regions.direct_child_count IS NOT excluded.direct_child_count OR
    visited_regions.leaf_child_count IS NOT excluded.leaf_child_count OR
    visited_regions.lit_direct_children IS NOT excluded.lit_direct_children OR
    visited_regions.lit_leaf_children IS NOT excluded.lit_leaf_children OR
    visited_regions.area_km2 IS NOT excluded.area_km2 OR
    visited_regions.explored_cells IS NOT excluded.explored_cells OR
    visited_regions.explored_area_km2 IS NOT excluded.explored_area_km2 OR
    visited_regions.visit_days IS NOT excluded.visit_days OR
    visited_regions.track_count IS NOT excluded.track_count OR
    visited_regions.heat IS NOT excluded.heat OR
    visited_regions.first_ts IS NOT excluded.first_ts OR
    visited_regions.last_ts IS NOT excluded.last_ts OR
    visited_regions.bbox_json IS NOT excluded.bbox_json`;
  // 5 rows * 19 params = 95 < 100 D1 param limit
  const BATCH = 5;
  for (let i = 0; i < regions.length; i += BATCH) {
    const chunk = regions.slice(i, i + BATCH);
    const placeholders = chunk
      .map(() => "(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
      .join(", ");
    const params: Array<string | number | null> = [];
    for (const r of chunk) {
      params.push(
        r.rid,
        r.level,
        r.parentRid ?? null,
        r.country ?? "",
        r.nameZh ?? "",
        r.nameEn ?? "",
        r.directChildCount ?? 0,
        r.leafChildCount ?? 0,
        r.litDirectChildren ?? 0,
        r.litLeafChildren ?? 0,
        r.areaKm2 ?? 0,
        r.exploredCells ?? 0,
        r.exploredAreaKm2 ?? 0,
        r.visitDays ?? 0,
        r.trackCount ?? 0,
        r.heat ?? 0,
        r.firstTs ?? 0,
        r.lastTs ?? 0,
        JSON.stringify(r.bbox ?? [0, 0, 0, 0])
      );
    }
    stmts.push(
      db
        .prepare(
          `INSERT INTO visited_regions (
            region_id, level, parent_id, country, name_zh, name_en,
            direct_child_count, leaf_child_count, lit_direct_children, lit_leaf_children,
            area_km2, explored_cells, explored_area_km2, visit_days, track_count,
            heat, first_ts, last_ts, bbox_json
          ) VALUES ${placeholders}
          ON CONFLICT(region_id) DO UPDATE SET ${updateAssignments}
          WHERE ${changedPredicate}`
        )
        .bind(...params)
    );
  }
}

async function handleBootstrap(env: Env): Promise<Response> {
  const { results } = await env.TRACKS_DB.prepare(
    `SELECT id, date, title, source_file, point_count, distance_m, duration_s,
            elev_gain_m, min_ele, max_ele, start_time, end_time,
            min_lat, max_lat, min_lon, max_lon, r2_key, overview_coords, created_at
     FROM tracks
     ORDER BY date DESC, start_time DESC`
  ).all<DbTrackRow>();

  const tracks = (results ?? []).map(mapDbRowToTrack);

  let regions: VisitedRegion[] = [];
  try {
    const regionQuery = await env.TRACKS_DB.prepare(
      `SELECT region_id, level, parent_id, country, name_zh, name_en,
              direct_child_count, leaf_child_count, lit_direct_children, lit_leaf_children,
              area_km2, explored_cells, explored_area_km2, visit_days, track_count,
              heat, first_ts, last_ts, bbox_json
       FROM visited_regions
       ORDER BY level ASC, heat DESC, explored_area_km2 DESC`
    ).all<DbVisitedRegionRow>();
    regions = (regionQuery.results ?? []).map(mapDbRowToVisitedRegion);
  } catch {
    regions = [];
  }

  let visitedTilesZ15 = 0;
  let exploredCellsZ21 = 0;
  const fogHeaderObj = await env.TRACKS_BUCKET.get(FOG_KEY, {
    range: { offset: 0, length: 16 }
  });
  if (fogHeaderObj && "arrayBuffer" in fogHeaderObj) {
    const buf = await fogHeaderObj.arrayBuffer();
    if (buf.byteLength >= 16) {
      const view = new DataView(buf);
      visitedTilesZ15 = view.getUint32(8, true);
      exploredCellsZ21 = view.getUint32(12, true);
    }
  }

  const dates = tracks.map((t) => t.date).sort();
  const payload: BootstrapResponse = {
    stats: {
      trackCount: tracks.length,
      totalPoints: tracks.reduce((s, t) => s + t.point_count, 0),
      totalDistanceM: Math.round(tracks.reduce((s, t) => s + t.distance_m, 0)),
      totalDurationS: tracks.reduce((s, t) => s + t.duration_s, 0),
      totalElevGainM: Math.round(tracks.reduce((s, t) => s + t.elev_gain_m, 0)),
      firstDate: dates[0] ?? null,
      lastDate: dates[dates.length - 1] ?? null,
      visitedTilesZ15,
      exploredCellsZ21,
      exploredAreaKm2: Math.round(exploredCellsZ21 * 0.00026 * 1000) / 1000
    },
    tracks,
    regions
  };

  return jsonResponse(payload);
}

async function handleGetFog(request: Request, env: Env): Promise<Response> {
  const obj = await env.TRACKS_BUCKET.get(FOG_KEY);
  if (!obj) {
    return new Response(EMPTY_FOG_HEADER, {
      headers: {
        "Content-Type": "application/octet-stream",
        "Cache-Control": "private, no-cache"
      }
    });
  }

  const etag = formatHttpEtag(obj.httpEtag || obj.etag);
  const ifNoneMatch = request.headers.get("If-None-Match");
  if (etag && etagsMatch(ifNoneMatch, etag)) {
    return new Response(null, {
      status: 304,
      headers: {
        ETag: etag,
        "Cache-Control": "private, no-cache"
      }
    });
  }

  const headers: Record<string, string> = {
    "Content-Type": "application/octet-stream",
    "Cache-Control": "private, no-cache"
  };
  if (etag) {
    headers["ETag"] = etag;
  }

  const acceptEncoding = request.headers.get("Accept-Encoding") || "";
  if (acceptEncoding.includes("gzip") && typeof CompressionStream !== "undefined") {
    const compressed = obj.body.pipeThrough(
      new CompressionStream("gzip") as unknown as Parameters<
        typeof obj.body.pipeThrough
      >[0]
    );
    headers["Content-Encoding"] = "gzip";
    return new Response(compressed as unknown as BodyInit, {
      headers,
      encodeBody: "manual"
    } as ResponseInit);
  }

  return new Response(obj.body as unknown as BodyInit, { headers });
}

async function handleGetRegionsMeta(
  request: Request,
  env: Env
): Promise<Response> {
  const obj = await env.TRACKS_BUCKET.get(REGIONS_META_KEY);
  if (!obj) {
    return jsonResponse({ error: "regions-meta.json.gz not found" }, 404);
  }

  const ifNoneMatch = request.headers.get("If-None-Match");
  if (ifNoneMatch && obj.httpEtag && ifNoneMatch === obj.httpEtag) {
    return new Response(null, { status: 304 });
  }

  const headers: Record<string, string> = {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "public, max-age=86400"
  };
  if (obj.httpEtag) headers["ETag"] = obj.httpEtag;

  const acceptEncoding = request.headers.get("Accept-Encoding") || "";
  if (acceptEncoding.includes("gzip")) {
    headers["Content-Encoding"] = "gzip";
    return new Response(obj.body as unknown as BodyInit, {
      headers,
      encodeBody: "manual"
    } as ResponseInit);
  }

  if (typeof DecompressionStream !== "undefined") {
    const decompressed = obj.body.pipeThrough(
      new DecompressionStream("gzip") as unknown as Parameters<
        typeof obj.body.pipeThrough
      >[0]
    );
    return new Response(decompressed as unknown as BodyInit, { headers });
  }

  headers["Content-Encoding"] = "gzip";
  return new Response(obj.body as unknown as BodyInit, {
    headers,
    encodeBody: "manual"
  } as ResponseInit);
}

async function handlePutVisitedRegions(
  request: Request,
  env: Env
): Promise<Response> {
  let body: {
    visitedRegions?: VisitedRegion[];
    trackRegions?: Array<[number, string, number, number, number]>;
  };
  try {
    body = (await request.json()) as typeof body;
  } catch {
    return jsonResponse({ error: "Invalid JSON body" }, 400);
  }

  const visitedRegions = Array.isArray(body.visitedRegions)
    ? body.visitedRegions
    : [];
  const stmts: D1PreparedStatement[] = [];
  appendVisitedRegionUpserts(stmts, env.TRACKS_DB, visitedRegions, true);

  if (Array.isArray(body.trackRegions)) {
    stmts.push(env.TRACKS_DB.prepare(`DELETE FROM track_regions`));
    const TR_BATCH = 15; // 15 * 5 = 75 < 100 params
    for (let i = 0; i < body.trackRegions.length; i += TR_BATCH) {
      const chunk = body.trackRegions.slice(i, i + TR_BATCH);
      const placeholders = chunk.map(() => "(?, ?, ?, ?, ?)").join(", ");
      const params: Array<string | number> = [];
      for (const [rid, trackId, cellCount, firstTs, lastTs] of chunk) {
        params.push(rid, trackId, cellCount, firstTs, lastTs);
      }
      stmts.push(
        env.TRACKS_DB.prepare(
          `INSERT INTO track_regions (region_id, track_id, cell_count, first_ts, last_ts)
           VALUES ${placeholders}
           ON CONFLICT(region_id, track_id) DO UPDATE SET
             cell_count = excluded.cell_count,
             first_ts = excluded.first_ts,
             last_ts = excluded.last_ts
           WHERE track_regions.cell_count IS NOT excluded.cell_count
              OR track_regions.first_ts IS NOT excluded.first_ts
              OR track_regions.last_ts IS NOT excluded.last_ts`
        ).bind(...params)
      );
    }
  }

  // Execute in D1 batch slices so large payloads never exceed D1 statement-per-batch caps
  const STMT_SLICE = 80;
  for (let i = 0; i < stmts.length; i += STMT_SLICE) {
    await env.TRACKS_DB.batch(stmts.slice(i, i + STMT_SLICE));
  }

  return jsonResponse({ ok: true, count: visitedRegions.length });
}

async function handleGetRegionTracks(env: Env, url: URL): Promise<Response> {
  const rawRids = url.searchParams.get("rids") || "";
  const rids = Array.from(
    new Set(
      rawRids
        .split(",")
        .map((s) => Number(s.trim()))
        .filter((n) => Number.isInteger(n) && n > 0)
    )
  ).slice(0, 80);

  if (rids.length === 0) {
    return jsonResponse({ trackIds: [] });
  }

  const placeholders = rids.map(() => "?").join(", ");
  const { results } = await env.TRACKS_DB.prepare(
    `SELECT DISTINCT track_id
     FROM track_regions
     WHERE region_id IN (${placeholders})
     ORDER BY last_ts DESC`
  )
    .bind(...rids)
    .all<{ track_id: string }>();

  return jsonResponse({
    trackIds: (results ?? []).map((r) => r.track_id)
  });
}

function toBlobBytes(raw: unknown): Uint8Array | null {
  if (!raw) return null;
  if (raw instanceof ArrayBuffer) return new Uint8Array(raw);
  if (ArrayBuffer.isView(raw)) {
    return new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength);
  }
  if (Array.isArray(raw)) return new Uint8Array(raw);
  return null;
}

async function handleGetTrackGpsl0(
  request: Request,
  env: Env,
  id: string
): Promise<Response> {
  const safeId = decodeURIComponent(id).replace(/[^a-zA-Z0-9_.-]/g, "");
  const row = await env.TRACKS_DB.prepare(
    `SELECT data FROM track_blobs WHERE track_id = ?`
  )
    .bind(safeId)
    .first<{ data: unknown }>();

  const bytes = toBlobBytes(row?.data);
  if (!bytes) {
    return jsonResponse({ error: "Track archive not found" }, 404);
  }

  const etag = await computeBlobHttpEtag(bytes);
  if (etagsMatch(request.headers.get("If-None-Match"), etag)) {
    return new Response(null, {
      status: 304,
      headers: {
        ETag: etag,
        "Cache-Control": "private, no-cache"
      }
    });
  }

  return new Response(bytes as unknown as BodyInit, {
    headers: {
      "Content-Type": "application/octet-stream",
      "Cache-Control": "private, no-cache",
      ETag: etag
    }
  });
}

async function handleGetAllTracksGpsl0(
  env: Env,
  url: URL
): Promise<Response> {
  const offsetRaw = url.searchParams.get("offset");
  const limitRaw = url.searchParams.get("limit");
  const isPaginated = offsetRaw !== null || limitRaw !== null;

  let results: Array<{ track_id: string; data: unknown }> | undefined;
  let totalCount: number | null = null;

  if (isPaginated) {
    const offset = Math.max(0, Number.parseInt(offsetRaw ?? "0", 10) || 0);
    const limit = Math.max(
      1,
      Math.min(500, Number.parseInt(limitRaw ?? "200", 10) || 200)
    );
    const [countRow, pageRes] = await Promise.all([
      env.TRACKS_DB.prepare(`SELECT COUNT(*) AS cnt FROM track_blobs`).first<{
        cnt: number;
      }>(),
      env.TRACKS_DB.prepare(
        `SELECT track_id, data FROM track_blobs ORDER BY track_id ASC LIMIT ? OFFSET ?`
      )
        .bind(limit, offset)
        .all<{ track_id: string; data: unknown }>()
    ]);
    totalCount = countRow?.cnt ?? 0;
    results = pageRes.results;
  } else {
    const allRes = await env.TRACKS_DB.prepare(
      `SELECT track_id, data FROM track_blobs ORDER BY track_id ASC`
    ).all<{ track_id: string; data: unknown }>();
    results = allRes.results;
  }

  const encoder = new TextEncoder();
  const entries: Array<{ idBytes: Uint8Array; dataBytes: Uint8Array }> = [];
  let totalBytes = 4;

  for (const row of results ?? []) {
    const dataBytes = toBlobBytes(row.data);
    if (!dataBytes) continue;
    const idBytes = encoder.encode(row.track_id);
    entries.push({ idBytes, dataBytes });
    totalBytes += 2 + idBytes.byteLength + 4 + dataBytes.byteLength;
  }

  const out = new Uint8Array(totalBytes);
  const view = new DataView(out.buffer);
  view.setUint32(0, entries.length, true);
  let offset = 4;
  for (const { idBytes, dataBytes } of entries) {
    view.setUint16(offset, idBytes.byteLength, true);
    offset += 2;
    out.set(idBytes, offset);
    offset += idBytes.byteLength;
    view.setUint32(offset, dataBytes.byteLength, true);
    offset += 4;
    out.set(dataBytes, offset);
    offset += dataBytes.byteLength;
  }

  const headers: Record<string, string> = {
    "Content-Type": "application/octet-stream",
    "Cache-Control": "no-store"
  };
  if (totalCount !== null) {
    headers["X-Total-Count"] = String(totalCount);
  }

  return new Response(out as unknown as BodyInit, { headers });
}

async function getCurrentFogHttpEtag(env: Env): Promise<string | null> {
  if (typeof env.TRACKS_BUCKET.head === "function") {
    const head = await env.TRACKS_BUCKET.head(FOG_KEY);
    if (head) return formatHttpEtag(head.httpEtag || head.etag);
    return null;
  }
  const obj = await env.TRACKS_BUCKET.get(FOG_KEY, {
    range: { offset: 0, length: 1 }
  });
  return obj ? formatHttpEtag(obj.httpEtag || obj.etag) : null;
}

async function handlePutFog(
  request: Request,
  env: Env,
  url: URL
): Promise<Response> {
  const buf = await request.arrayBuffer();
  if (buf.byteLength < 16) {
    return jsonResponse({ error: "Invalid fog binary payload" }, 400);
  }
  const view = new DataView(buf);
  if (
    view.getUint8(0) !== 0x46 ||
    view.getUint8(1) !== 0x47 ||
    view.getUint8(2) !== 0x50 ||
    view.getUint8(3) !== 0x31
  ) {
    return jsonResponse({ error: "Invalid FGP1 magic header" }, 400);
  }

  const rawExpected =
    request.headers.get("If-Match")?.trim() ||
    url.searchParams.get("fogEtag")?.trim() ||
    "";
  const expectedNorm =
    rawExpected && rawExpected !== "*" ? normalizeEtag(rawExpected) : "";

  const putResult = await env.TRACKS_BUCKET.put(FOG_KEY, buf, {
    httpMetadata: { contentType: "application/octet-stream" },
    ...(expectedNorm ? { onlyIf: { etagMatches: expectedNorm } } : {})
  });

  if (!putResult) {
    const currentEtag = await getCurrentFogHttpEtag(env);
    return jsonResponse({ error: "fog_conflict", currentEtag }, 409);
  }

  const fogEtag = formatHttpEtag(putResult.httpEtag || putResult.etag);
  return jsonResponse({
    ok: true,
    visitedTilesZ15: view.getUint32(8, true),
    exploredCellsZ21: view.getUint32(12, true),
    ...(fogEtag ? { fogEtag } : {})
  });
}

async function handleSpatialQuery(request: Request, env: Env): Promise<Response> {
  let body: { tileKeys?: unknown };
  try {
    body = (await request.json()) as { tileKeys?: unknown };
  } catch {
    return jsonResponse({ error: "Invalid JSON body" }, 400);
  }

  const rawKeys = Array.isArray(body.tileKeys) ? body.tileKeys : [];
  const uniqueKeys = Array.from(
    new Set(
      rawKeys
        .map((k) => Number(k))
        .filter((k) => Number.isInteger(k) && k >= 0)
    )
  ).slice(0, MAX_QUERY_TILES);

  if (uniqueKeys.length === 0) {
    return jsonResponse({ matches: [] });
  }

  const agg = new Map<string, SpatialQueryMatch>();
  // D1 caps bound SQL parameters around 100 per statement
  const CHUNK_SIZE = 80;

  for (let i = 0; i < uniqueKeys.length; i += CHUNK_SIZE) {
    const chunk = uniqueKeys.slice(i, i + CHUNK_SIZE);
    const placeholders = chunk.map(() => "?").join(", ");
    const stmt = env.TRACKS_DB.prepare(
      `SELECT track_id, SUM(point_count) AS matched_points,
              MIN(first_ts) AS first_ts, MAX(last_ts) AS last_ts
       FROM track_tiles
       WHERE tile_key IN (${placeholders})
       GROUP BY track_id`
    ).bind(...chunk);

    const { results } = await stmt.all<{
      track_id: string;
      matched_points: number;
      first_ts: number;
      last_ts: number;
    }>();

    for (const row of results ?? []) {
      const prev = agg.get(row.track_id);
      if (!prev) {
        agg.set(row.track_id, {
          trackId: row.track_id,
          matchedPoints: row.matched_points,
          firstTs: row.first_ts,
          lastTs: row.last_ts
        });
      } else {
        prev.matchedPoints += row.matched_points;
        prev.firstTs = Math.min(prev.firstTs, row.first_ts);
        prev.lastTs = Math.max(prev.lastTs, row.last_ts);
      }
    }
  }

  const matches = Array.from(agg.values()).sort(
    (a, b) => b.firstTs - a.firstTs
  );
  return jsonResponse({ matches });
}

const TRACK_UPSERT_SQL = `
  INSERT INTO tracks (
    id, date, title, source_file, point_count, distance_m, duration_s,
    elev_gain_m, min_ele, max_ele, start_time, end_time,
    min_lat, max_lat, min_lon, max_lon, r2_key, overview_coords, created_at
  ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
  ON CONFLICT(id) DO UPDATE SET
    date = excluded.date,
    title = excluded.title,
    source_file = excluded.source_file,
    point_count = excluded.point_count,
    distance_m = excluded.distance_m,
    duration_s = excluded.duration_s,
    elev_gain_m = excluded.elev_gain_m,
    min_ele = excluded.min_ele,
    max_ele = excluded.max_ele,
    start_time = excluded.start_time,
    end_time = excluded.end_time,
    min_lat = excluded.min_lat,
    max_lat = excluded.max_lat,
    min_lon = excluded.min_lon,
    max_lon = excluded.max_lon,
    r2_key = excluded.r2_key,
    overview_coords = excluded.overview_coords
  WHERE
    tracks.date IS NOT excluded.date OR
    tracks.title IS NOT excluded.title OR
    tracks.source_file IS NOT excluded.source_file OR
    tracks.point_count IS NOT excluded.point_count OR
    tracks.distance_m IS NOT excluded.distance_m OR
    tracks.duration_s IS NOT excluded.duration_s OR
    tracks.elev_gain_m IS NOT excluded.elev_gain_m OR
    tracks.min_ele IS NOT excluded.min_ele OR
    tracks.max_ele IS NOT excluded.max_ele OR
    tracks.start_time IS NOT excluded.start_time OR
    tracks.end_time IS NOT excluded.end_time OR
    tracks.min_lat IS NOT excluded.min_lat OR
    tracks.max_lat IS NOT excluded.max_lat OR
    tracks.min_lon IS NOT excluded.min_lon OR
    tracks.max_lon IS NOT excluded.max_lon OR
    tracks.r2_key IS NOT excluded.r2_key OR
    tracks.overview_coords IS NOT excluded.overview_coords`;

const TRACK_BLOB_UPSERT_SQL = `
  INSERT INTO track_blobs (track_id, data) VALUES (?, ?)
  ON CONFLICT(track_id) DO UPDATE SET data = excluded.data
  WHERE track_blobs.data IS NOT excluded.data`;

function compactTiles(raw: unknown): CompactTrackTileTuple[] {
  return Array.isArray(raw)
    ? raw.filter(
        (t): t is CompactTrackTileTuple =>
          Array.isArray(t) &&
          t.length === 4 &&
          Number.isInteger(t[0]) &&
          Number.isInteger(t[1]) &&
          Number.isInteger(t[2]) &&
          Number.isInteger(t[3])
      )
    : [];
}

function compactTrackRegions(raw: unknown): CompactTrackRegionTuple[] {
  return Array.isArray(raw)
    ? raw.filter(
        (t): t is CompactTrackRegionTuple =>
          Array.isArray(t) &&
          t.length === 4 &&
          Number.isInteger(t[0]) &&
          Number.isInteger(t[1]) &&
          Number.isInteger(t[2]) &&
          Number.isInteger(t[3])
      )
    : [];
}

function normalizeUploadedTrack(
  rawTrack: TrackMetadata,
  nowSec: number
): TrackMetadata {
  const trackId = sanitizeTrackId(rawTrack.id);
  return {
    ...rawTrack,
    id: trackId,
    r2_key: `d1://track_blobs/${trackId}`,
    created_at: rawTrack.created_at || nowSec
  };
}

function expectedFogEtagFromRequest(
  request: Request,
  form: FormData,
  parsedMeta: { fogEtag?: string | null }
): string {
  const fogEtagFormEntry = form.get("fogEtag");
  const rawExpectedFogEtag =
    request.headers.get("If-Match")?.trim() ||
    (typeof fogEtagFormEntry === "string" ? fogEtagFormEntry.trim() : "") ||
    (typeof parsedMeta.fogEtag === "string" ? parsedMeta.fogEtag.trim() : "");
  return rawExpectedFogEtag && rawExpectedFogEtag !== "*"
    ? normalizeEtag(rawExpectedFogEtag)
    : "";
}

async function putUploadedFog(
  env: Env,
  request: Request,
  form: FormData,
  parsedMeta: { fogEtag?: string | null }
): Promise<{ newFogEtag: string | null } | { conflict: Response }> {
  const fogEntry = form.get("fog");
  const fogBuf =
    fogEntry && typeof fogEntry !== "string"
      ? await fogEntry.arrayBuffer()
      : null;
  if (!fogBuf || fogBuf.byteLength < 16) {
    return { newFogEtag: null };
  }
  const expectedFogEtagNorm = expectedFogEtagFromRequest(
    request,
    form,
    parsedMeta
  );
  const putResult = await env.TRACKS_BUCKET.put(FOG_KEY, fogBuf, {
    httpMetadata: { contentType: "application/octet-stream" },
    ...(expectedFogEtagNorm
      ? { onlyIf: { etagMatches: expectedFogEtagNorm } }
      : {})
  });
  if (!putResult) {
    const currentEtag = await getCurrentFogHttpEtag(env);
    return {
      conflict: jsonResponse({ error: "fog_conflict", currentEtag }, 409)
    };
  }
  return { newFogEtag: formatHttpEtag(putResult.httpEtag || putResult.etag) };
}

function appendTrackUploadStatements(
  stmts: D1PreparedStatement[],
  db: D1Database,
  track: TrackMetadata,
  gpsl0Buf: Uint8Array,
  validTiles: CompactTrackTileTuple[],
  validTrackRegions: CompactTrackRegionTuple[]
): void {
  stmts.push(
    db
      .prepare(TRACK_UPSERT_SQL)
      .bind(
        track.id,
        track.date,
        track.title,
        track.source_file,
        track.point_count,
        track.distance_m,
        track.duration_s,
        track.elev_gain_m,
        track.min_ele,
        track.max_ele,
        track.start_time,
        track.end_time,
        track.min_lat,
        track.max_lat,
        track.min_lon,
        track.max_lon,
        track.r2_key,
        JSON.stringify(track.overview_coords ?? []),
        track.created_at
      ),
    db.prepare(TRACK_BLOB_UPSERT_SQL).bind(track.id, gpsl0Buf),
    db.prepare(`DELETE FROM track_tiles WHERE track_id = ?`).bind(track.id),
    db.prepare(`DELETE FROM track_regions WHERE track_id = ?`).bind(track.id)
  );

  const TILE_BATCH = 15; // 15 rows * 5 bindings = 75 < 100 D1 param limit
  for (let i = 0; i < validTiles.length; i += TILE_BATCH) {
    const chunk = validTiles.slice(i, i + TILE_BATCH);
    const placeholders = chunk.map(() => "(?, ?, ?, ?, ?)").join(", ");
    const params: Array<string | number> = [];
    for (const [tileKey, pointCount, firstTs, lastTs] of chunk) {
      params.push(tileKey, track.id, pointCount, firstTs, lastTs);
    }
    stmts.push(
      db
        .prepare(
          `INSERT INTO track_tiles (tile_key, track_id, point_count, first_ts, last_ts)
           VALUES ${placeholders}
           ON CONFLICT(tile_key, track_id) DO UPDATE SET
             point_count = excluded.point_count,
             first_ts = excluded.first_ts,
             last_ts = excluded.last_ts
           WHERE track_tiles.point_count IS NOT excluded.point_count
              OR track_tiles.first_ts IS NOT excluded.first_ts
              OR track_tiles.last_ts IS NOT excluded.last_ts`
        )
        .bind(...params)
    );
  }

  for (let i = 0; i < validTrackRegions.length; i += TILE_BATCH) {
    const chunk = validTrackRegions.slice(i, i + TILE_BATCH);
    const placeholders = chunk.map(() => "(?, ?, ?, ?, ?)").join(", ");
    const params: Array<string | number> = [];
    for (const [rid, cellCount, firstTs, lastTs] of chunk) {
      params.push(rid, track.id, cellCount, firstTs, lastTs);
    }
    stmts.push(
      db
        .prepare(
          `INSERT INTO track_regions (region_id, track_id, cell_count, first_ts, last_ts)
           VALUES ${placeholders}
           ON CONFLICT(region_id, track_id) DO UPDATE SET
             cell_count = excluded.cell_count,
             first_ts = excluded.first_ts,
             last_ts = excluded.last_ts
           WHERE track_regions.cell_count IS NOT excluded.cell_count
              OR track_regions.first_ts IS NOT excluded.first_ts
              OR track_regions.last_ts IS NOT excluded.last_ts`
        )
        .bind(...params)
    );
  }
}

async function executeD1Statements(
  env: Env,
  stmts: D1PreparedStatement[]
): Promise<void> {
  // Execute in D1 batch slices so large payloads never exceed D1 statement-per-batch caps
  const STMT_SLICE = 80;
  for (let i = 0; i < stmts.length; i += STMT_SLICE) {
    await env.TRACKS_DB.batch(stmts.slice(i, i + STMT_SLICE));
  }
}

/**
 * Pure I/O ingest endpoint: all GPX/GPZ decoding, RDP simplification,
 * GPSL0 encoding, and Z15/Z21 fog bitmap merging are pre-computed in the browser
 * so the Cloudflare Worker stays well under free-tier CPU limits.
 * Track binaries (GPSL0) are stored atomically in D1 `track_blobs`.
 */
async function handleUploadTrack(request: Request, env: Env): Promise<Response> {
  const form = await request.formData();
  const gpsl0Entry = form.get("gpsl0");
  const metaEntry = form.get("meta");

  if (!gpsl0Entry || typeof gpsl0Entry === "string") {
    return jsonResponse({ error: "Missing pre-encoded 'gpsl0' binary field" }, 400);
  }
  if (typeof metaEntry !== "string") {
    return jsonResponse({ error: "Missing 'meta' JSON payload field" }, 400);
  }

  let parsedMeta: UploadTrackMetaPayload;
  try {
    parsedMeta = JSON.parse(metaEntry) as UploadTrackMetaPayload;
  } catch {
    return jsonResponse({ error: "Invalid 'meta' JSON payload" }, 400);
  }

  const rawTrack = parsedMeta?.track;
  if (!rawTrack || typeof rawTrack.id !== "string") {
    return jsonResponse({ error: "Invalid track metadata in 'meta'" }, 400);
  }

  const nowSec = Math.floor(Date.now() / 1000);
  const track = normalizeUploadedTrack(rawTrack, nowSec);
  const validTiles = compactTiles(parsedMeta.tiles);
  const validTrackRegions = compactTrackRegions(parsedMeta.trackRegions);

  const gpsl0Buf = new Uint8Array(await (gpsl0Entry as File).arrayBuffer());
  const fogResult = await putUploadedFog(env, request, form, parsedMeta);
  if ("conflict" in fogResult) return fogResult.conflict;

  const stmts: D1PreparedStatement[] = [];
  appendTrackUploadStatements(
    stmts,
    env.TRACKS_DB,
    track,
    gpsl0Buf,
    validTiles,
    validTrackRegions
  );

  if (Array.isArray(parsedMeta.visitedRegions)) {
    appendVisitedRegionUpserts(
      stmts,
      env.TRACKS_DB,
      parsedMeta.visitedRegions,
      false
    );
  }

  await executeD1Statements(env, stmts);

  return jsonResponse({
    ok: true,
    track,
    ...(fogResult.newFogEtag ? { fogEtag: fogResult.newFogEtag } : {})
  });
}

const MAX_BATCH_TRACKS = 100;

/**
 * Independent bulk-ingest endpoint. One multipart request carries every
 * track's metadata and GPSL0 blob in the same order, plus at most one final
 * fog payload and one final visited_regions rollup for the whole batch.
 */
async function handleBatchUploadTracks(
  request: Request,
  env: Env
): Promise<Response> {
  const form = await request.formData();
  const metaEntry = form.get("meta");
  if (typeof metaEntry !== "string") {
    return jsonResponse({ error: "Missing 'meta' JSON payload field" }, 400);
  }

  let parsedMeta: UploadBatchMetaPayload;
  try {
    parsedMeta = JSON.parse(metaEntry) as UploadBatchMetaPayload;
  } catch {
    return jsonResponse({ error: "Invalid 'meta' JSON payload" }, 400);
  }

  const rawEntries = parsedMeta?.tracks;
  if (!Array.isArray(rawEntries) || rawEntries.length === 0) {
    return jsonResponse({ error: "Batch must contain at least one track" }, 400);
  }
  if (rawEntries.length > MAX_BATCH_TRACKS) {
    return jsonResponse(
      { error: `Batch is limited to ${MAX_BATCH_TRACKS} tracks per request` },
      400
    );
  }

  const gpsl0Entries = form.getAll("gpsl0");
  if (gpsl0Entries.length !== rawEntries.length) {
    return jsonResponse(
      {
        error: "Each batch track needs one 'gpsl0' binary field in the same order"
      },
      400
    );
  }

  const nowSec = Math.floor(Date.now() / 1000);
  const seenIds = new Set<string>();
  const prepared: Array<{
    track: TrackMetadata;
    gpsl0Buf: Uint8Array;
    tiles: CompactTrackTileTuple[];
    trackRegions: CompactTrackRegionTuple[];
  }> = [];

  for (let i = 0; i < rawEntries.length; i++) {
    const rawEntry = rawEntries[i];
    const rawTrack = rawEntry?.track;
    if (!rawTrack || typeof rawTrack.id !== "string") {
      return jsonResponse(
        { error: `Invalid track metadata in 'meta.tracks[${i}]'` },
        400
      );
    }
    const track = normalizeUploadedTrack(rawTrack, nowSec);
    if (seenIds.has(track.id)) {
      return jsonResponse(
        { error: `Duplicate track id in batch: ${track.id}` },
        400
      );
    }
    seenIds.add(track.id);

    const gpsl0Entry = gpsl0Entries[i];
    if (!gpsl0Entry || typeof gpsl0Entry === "string") {
      return jsonResponse(
        { error: `Missing 'gpsl0' binary field for batch track ${i}` },
        400
      );
    }
    prepared.push({
      track,
      gpsl0Buf: new Uint8Array(await gpsl0Entry.arrayBuffer()),
      tiles: compactTiles(rawEntry.tiles),
      trackRegions: compactTrackRegions(rawEntry.trackRegions)
    });
  }

  const fogResult = await putUploadedFog(env, request, form, parsedMeta);
  if ("conflict" in fogResult) return fogResult.conflict;

  const stmts: D1PreparedStatement[] = [];
  for (const item of prepared) {
    appendTrackUploadStatements(
      stmts,
      env.TRACKS_DB,
      item.track,
      item.gpsl0Buf,
      item.tiles,
      item.trackRegions
    );
  }
  // Unlike the single-track path, the client sends only the post-batch
  // rollup. Each region is visited once, regardless of how many tracks are in
  // this request.
  if (Array.isArray(parsedMeta.visitedRegions)) {
    appendVisitedRegionUpserts(
      stmts,
      env.TRACKS_DB,
      parsedMeta.visitedRegions,
      false
    );
  }

  await executeD1Statements(env, stmts);

  return jsonResponse({
    ok: true,
    count: prepared.length,
    tracks: prepared.map((item) => item.track),
    ...(fogResult.newFogEtag ? { fogEtag: fogResult.newFogEtag } : {})
  });
}

async function handleDeleteTrack(env: Env, id: string): Promise<Response> {
  const safeId = decodeURIComponent(id).replace(/[^a-zA-Z0-9_.-]/g, "");
  await env.TRACKS_DB.batch([
    env.TRACKS_DB.prepare(`DELETE FROM track_tiles WHERE track_id = ?`).bind(
      safeId
    ),
    env.TRACKS_DB.prepare(`DELETE FROM track_regions WHERE track_id = ?`).bind(
      safeId
    ),
    env.TRACKS_DB.prepare(`DELETE FROM track_blobs WHERE track_id = ?`).bind(
      safeId
    ),
    env.TRACKS_DB.prepare(`DELETE FROM tracks WHERE id = ?`).bind(safeId)
  ]);
  return jsonResponse({ ok: true, deletedId: safeId });
}

export default {
  async fetch(
    request: Request,
    env: Env,
    ctx: ExecutionContext
  ): Promise<Response> {
    const url = new URL(request.url);
    const pathname = url.pathname;

    if (pathname.startsWith("/api/agent")) {
      const agentResp = await handleAgentRequest(request, env, url);
      if (agentResp) return agentResp;
    }

    if (pathname.startsWith("/api/") && env.CF_ACCESS_TEAM_DOMAIN?.trim()) {
      try {
        await authenticateAgentRequest(request, env);
      } catch (err) {
        if (err instanceof AccessAuthError) {
          const headers: Record<string, string> = {};
          if (err.status === 401) {
            headers["WWW-Authenticate"] = `Bearer error="${err.code}"`;
          }
          return jsonResponse(
            { error: err.code, message: err.message },
            err.status,
            headers
          );
        }
        return jsonResponse(
          { error: "unauthorized", message: "Authentication failed" },
          401
        );
      }
    }

    if (pathname === "/api/bootstrap" && request.method === "GET") {
      return handleBootstrap(env);
    }
    if (pathname === "/api/fog" && request.method === "GET") {
      return handleGetFog(request, env);
    }
    if (pathname === "/api/fog" && request.method === "PUT") {
      return handlePutFog(request, env, url);
    }
    if (pathname.startsWith("/api/regions/tiles")) {
      const tileResp = await handleRegionTileRequest(
        request,
        env.TRACKS_BUCKET,
        ctx
      );
      if (tileResp) return tileResp;
    }
    if (pathname === "/api/regions/meta" && request.method === "GET") {
      return handleGetRegionsMeta(request, env);
    }
    if (pathname === "/api/regions/visited" && request.method === "PUT") {
      return handlePutVisitedRegions(request, env);
    }
    if (pathname === "/api/regions/tracks" && request.method === "GET") {
      return handleGetRegionTracks(env, url);
    }
    if (pathname === "/api/query-spatial" && request.method === "POST") {
      return handleSpatialQuery(request, env);
    }
    if (pathname === "/api/tracks/all-gpsl0" && request.method === "GET") {
      return handleGetAllTracksGpsl0(env, url);
    }
    if (
      pathname === "/api/tracks/batch-upload" &&
      request.method === "POST"
    ) {
      return handleBatchUploadTracks(request, env);
    }
    if (pathname === "/api/tracks/upload" && request.method === "POST") {
      return handleUploadTrack(request, env);
    }

    const gpsl0Match = pathname.match(/^\/api\/tracks\/([^/]+)\/gpsl0$/);
    if (gpsl0Match && request.method === "GET") {
      return handleGetTrackGpsl0(request, env, gpsl0Match[1]);
    }

    const deleteMatch = pathname.match(/^\/api\/tracks\/([^/]+)$/);
    if (deleteMatch && request.method === "DELETE") {
      return handleDeleteTrack(env, deleteMatch[1]);
    }

    if (pathname.startsWith("/api/")) {
      return jsonResponse({ error: "API route not found" }, 404);
    }

    return env.ASSETS.fetch(
      request as unknown as Parameters<Fetcher["fetch"]>[0]
    ) as unknown as Promise<Response>;
  }
};

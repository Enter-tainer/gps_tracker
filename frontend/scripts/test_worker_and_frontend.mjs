import test from "node:test";
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

import workerHandler from "../src/worker/index.ts";
import { authenticateAgentRequest, AccessAuthError } from "../src/worker/accessAuth.ts";
import { handleRegionTileRequest, tileCacheControl } from "../src/worker/regionTiles.ts";
import { pointsToGpxXml } from "../src/services/gpsCodec.ts";
import { createGpxConverter } from "../src/services/gpxConverter.ts";

const FRONTEND_ROOT = path.resolve(import.meta.dirname, "..");

class MockD1Prepared {
  constructor(db, sql, params = []) {
    this.db = db;
    this.sql = sql;
    this.params = params;
  }
  bind(...values) {
    return new MockD1Prepared(this.db, this.sql, values);
  }
  async first(colName) {
    const row = this.db.sqlite.prepare(this.sql).get(...this.params);
    if (!row) return null;
    return colName ? (row[colName] ?? null) : row;
  }
  async all() {
    const results = this.db.sqlite.prepare(this.sql).all(...this.params);
    return { results, success: true, meta: {} };
  }
  async run() {
    const res = this.db.sqlite.prepare(this.sql).run(...this.params);
    const changes = Number(res.changes);
    this.db.changedRows += changes;
    this.db.statementRuns += 1;
    return {
      success: true,
      meta: { changes, last_row_id: Number(res.lastInsertRowid) }
    };
  }
}

class MockD1Database {
  constructor() {
    this.sqlite = new DatabaseSync(":memory:");
    this.changedRows = 0;
    this.statementRuns = 0;
    this.preparedSql = [];
    for (const mig of ["0001_init.sql", "0002_regions.sql"]) {
      this.sqlite.exec(fs.readFileSync(path.join(FRONTEND_ROOT, "migrations", mig), "utf8"));
    }
  }
  prepare(sql) {
    this.preparedSql.push(sql);
    return new MockD1Prepared(this, sql);
  }
  async batch(stmts) {
    const out = [];
    for (const s of stmts) out.push(await s.run());
    return out;
  }
}

function makeFogBytes(tiles, cells) {
  const buf = new Uint8Array(16);
  buf[0] = 0x46; buf[1] = 0x47; buf[2] = 0x50; buf[3] = 0x31;
  const v = new DataView(buf.buffer);
  v.setUint32(4, 1, true);
  v.setUint32(8, tiles, true);
  v.setUint32(12, cells, true);
  return buf;
}

function createMockR2() {
  const objects = new Map();
  let seq = 0;

  const makeEtag = (data) => {
    seq += 1;
    const h = crypto.createHash("sha256").update(data).digest("hex").slice(0, 12);
    return `etag-${seq}-${h}`;
  };

  const toUint8 = async (val) => {
    if (val instanceof Uint8Array) return new Uint8Array(val);
    if (val instanceof ArrayBuffer) return new Uint8Array(val.slice(0));
    if (ArrayBuffer.isView(val)) {
      return new Uint8Array(val.buffer.slice(val.byteOffset, val.byteOffset + val.byteLength));
    }
    return new Uint8Array(await new Response(val).arrayBuffer());
  };

  const normalizeEtag = (tag) => String(tag).replace(/^W\//i, "").replace(/^"|"$/g, "");

  return {
    objects,
    async head(key) {
      const entry = objects.get(key);
      if (!entry) return null;
      return {
        key,
        etag: entry.etag,
        httpEtag: `"${entry.etag}"`,
        size: entry.data.byteLength,
        uploaded: new Date()
      };
    },
    async get(key, opts) {
      const entry = objects.get(key);
      if (!entry) return null;
      if (opts?.onlyIf?.etagMatches) {
        if (normalizeEtag(opts.onlyIf.etagMatches) !== normalizeEtag(entry.etag)) {
          return { key, etag: entry.etag, httpEtag: `"${entry.etag}"` };
        }
      }
      const slice = opts?.range
        ? entry.data.slice(opts.range.offset, opts.range.offset + opts.range.length)
        : entry.data;
      return {
        key,
        etag: entry.etag,
        httpEtag: `"${entry.etag}"`,
        body: new ReadableStream({
          start(c) {
            c.enqueue(slice);
            c.close();
          }
        }),
        async arrayBuffer() {
          return slice.buffer.slice(slice.byteOffset, slice.byteOffset + slice.byteLength);
        }
      };
    },
    async put(key, value, opts) {
      const existing = objects.get(key);
      if (opts?.onlyIf?.etagMatches) {
        if (!existing || normalizeEtag(opts.onlyIf.etagMatches) !== normalizeEtag(existing.etag)) {
          return null;
        }
      }
      const data = await toUint8(value);
      const etag = makeEtag(data);
      objects.set(key, { data, etag });
      return {
        key,
        etag,
        httpEtag: `"${etag}"`,
        size: data.byteLength,
        uploaded: new Date()
      };
    }
  };
}

function makeEnv(r2, db, extra = {}) {
  return {
    ASSETS: { fetch: async () => new Response("SPA", { status: 200 }) },
    TRACKS_BUCKET: r2,
    TRACKS_DB: db,
    ...extra
  };
}

const dummyCtx = { waitUntil() {}, passThroughOnException() {} };

function makeTrackRecord(id, overrides = {}) {
  return {
    id,
    date: "2026-01-01",
    title: id,
    source_file: `${id}.gl0`,
    point_count: 10,
    distance_m: 100,
    duration_s: 60,
    elev_gain_m: 5,
    min_ele: 1,
    max_ele: 10,
    start_time: 1767225600,
    end_time: 1767225660,
    min_lat: 31.17,
    max_lat: 31.18,
    min_lon: 121.48,
    max_lon: 121.49,
    r2_key: "",
    overview_coords: [[[121.48, 31.17], [121.49, 31.18]]],
    created_at: 1000,
    ...overrides
  };
}

function makeVisitedRegion(rid, overrides = {}) {
  return {
    rid,
    level: 3,
    parentRid: 1,
    country: "CN",
    nameZh: `测试区${rid}`,
    nameEn: `Test ${rid}`,
    directChildCount: 0,
    leafChildCount: 0,
    litDirectChildren: 0,
    litLeafChildren: 0,
    areaKm2: 10,
    exploredCells: 5,
    exploredAreaKm2: 1,
    visitDays: 1,
    trackCount: 1,
    heat: 0.5,
    firstTs: 1000,
    lastTs: 2000,
    bbox: [121.4, 31.1, 121.6, 31.2],
    ...overrides
  };
}

function appendUploadEntry(form, entry, fog = null) {
  form.append(
    "gpsl0",
    new Blob([new Uint8Array([0x47, 0x50, 0x53, 0x4c, 0x30, ...Array(12).fill(0)])]),
    `${entry.track.id}.gpsl0`
  );
  if (fog) form.append("fog", new Blob([fog]), "global-fog.bin");
  return entry;
}

function makeSingleUploadForm(entry, options = {}) {
  const form = new FormData();
  appendUploadEntry(form, entry, options.fog ?? null);
  form.append(
    "meta",
    JSON.stringify({
      track: entry.track,
      tiles: entry.tiles ?? [],
      ...(entry.trackRegions ? { trackRegions: entry.trackRegions } : {}),
      ...(entry.visitedRegions ? { visitedRegions: entry.visitedRegions } : {}),
      ...(options.fogEtag ? { fogEtag: options.fogEtag } : {})
    })
  );
  return form;
}

function makeBatchUploadForm(entries, options = {}) {
  const form = new FormData();
  for (const entry of entries) appendUploadEntry(form, entry);
  if (options.fog) form.append("fog", new Blob([options.fog]), "global-fog.bin");
  form.append(
    "meta",
    JSON.stringify({
      tracks: entries.map((entry) => ({
        track: entry.track,
        tiles: entry.tiles ?? [],
        ...(entry.trackRegions ? { trackRegions: entry.trackRegions } : {})
      })),
      ...(options.visitedRegions
        ? { visitedRegions: options.visitedRegions }
        : {}),
      ...(options.fogEtag ? { fogEtag: options.fogEtag } : {})
    })
  );
  return form;
}

test("R2 fog: GET /api/fog returns ETag, 304 on If-None-Match, and private, no-cache", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const initial = await r2.put("fog/global-fog.bin", makeFogBytes(1, 10));
  const env = makeEnv(r2, db);

  const resp = await workerHandler.fetch(new Request("https://example.test/api/fog"), env, dummyCtx);
  assert.equal(resp.status, 200);
  assert.equal(resp.headers.get("ETag"), initial.httpEtag);
  assert.equal(resp.headers.get("Cache-Control"), "private, no-cache");

  const notMod = await workerHandler.fetch(
    new Request("https://example.test/api/fog", {
      headers: { "If-None-Match": initial.httpEtag }
    }),
    env,
    dummyCtx
  );
  assert.equal(notMod.status, 304);
});

test("R2 fog lost-update race: PUT /api/fog with stale If-Match returns 409 Conflict", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const initial = await r2.put("fog/global-fog.bin", makeFogBytes(1, 10));
  const env = makeEnv(r2, db);

  // Writer A updates fog with matching ETag -> succeeds and advances ETag
  const okResp = await workerHandler.fetch(
    new Request("https://example.test/api/fog", {
      method: "PUT",
      headers: { "If-Match": initial.httpEtag },
      body: makeFogBytes(2, 20)
    }),
    env,
    dummyCtx
  );
  assert.equal(okResp.status, 200);
  const okJson = await okResp.json();
  assert.ok(okJson.fogEtag && okJson.fogEtag !== initial.httpEtag, "PUT /api/fog should return new fogEtag");

  // Writer B uses stale initial ETag -> must get 409 Conflict instead of overwriting Writer A!
  const conflictResp = await workerHandler.fetch(
    new Request("https://example.test/api/fog", {
      method: "PUT",
      headers: { "If-Match": initial.httpEtag },
      body: makeFogBytes(1, 15)
    }),
    env,
    dummyCtx
  );
  assert.equal(conflictResp.status, 409);
  const conflictJson = await conflictResp.json();
  assert.equal(conflictJson.error, "fog_conflict");
  assert.equal(conflictJson.currentEtag, okJson.fogEtag);
});

test("R2 fog lost-update race: POST /api/tracks/upload with stale fogEtag returns 409 Conflict", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const initial = await r2.put("fog/global-fog.bin", makeFogBytes(1, 10));
  const updated = await r2.put("fog/global-fog.bin", makeFogBytes(2, 20));
  const env = makeEnv(r2, db);

  const form = new FormData();
  form.append("gpsl0", new Blob([new Uint8Array([1, 2, 3, 4])]), "t1.gpsl0");
  form.append(
    "meta",
    JSON.stringify({
      track: {
        id: "t1",
        date: "2026-01-01",
        title: "t1",
        source_file: "t1.gpz",
        point_count: 1,
        distance_m: 10,
        duration_s: 10,
        elev_gain_m: 0,
        min_ele: 0,
        max_ele: 0,
        start_time: 1000,
        end_time: 1010,
        min_lat: 30,
        max_lat: 30,
        min_lon: 114,
        max_lon: 114,
        r2_key: "",
        overview_coords: [],
        created_at: 1000
      },
      tiles: [],
      fogEtag: initial.httpEtag
    })
  );
  form.append("fog", new Blob([makeFogBytes(3, 30)]), "global-fog.bin");

  const resp = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/upload", {
      method: "POST",
      body: form
    }),
    env,
    dummyCtx
  );
  assert.equal(resp.status, 409);
  const json = await resp.json();
  assert.equal(json.error, "fog_conflict");
  assert.equal(json.currentEtag, updated.httpEtag);
});

test("GET /api/tracks/:id/gpsl0 and /api/agent/tracks/:id/gpsl0 return ETag, 304, and private, no-cache", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  db.sqlite
    .prepare(`INSERT INTO track_blobs (track_id, data) VALUES (?, ?)`)
    .run("track-a", new Uint8Array([0x47, 0x50, 0x53, 0x4c, 0x30, 1, 2, 3]));
  const env = makeEnv(r2, db);

  const r1 = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/track-a/gpsl0"),
    env,
    dummyCtx
  );
  assert.equal(r1.status, 200);
  const etag = r1.headers.get("ETag");
  assert.ok(etag, "GET /api/tracks/:id/gpsl0 must include ETag");
  assert.equal(r1.headers.get("Cache-Control"), "private, no-cache");

  const r1NotMod = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/track-a/gpsl0", {
      headers: { "If-None-Match": etag }
    }),
    env,
    dummyCtx
  );
  assert.equal(r1NotMod.status, 304);

  const rAgent = await workerHandler.fetch(
    new Request("https://example.test/api/agent/tracks/track-a/gpsl0", {
      headers: { "Cf-Access-Authenticated-User-Email": "u@example.com" }
    }),
    env,
    dummyCtx
  );
  assert.equal(rAgent.status, 200);
  assert.equal(rAgent.headers.get("ETag"), etag);
  assert.equal(rAgent.headers.get("Cache-Control"), "private, no-cache");

  const rAgent304 = await workerHandler.fetch(
    new Request("https://example.test/api/agent/tracks/track-a/gpsl0", {
      headers: {
        "Cf-Access-Authenticated-User-Email": "u@example.com",
        "If-None-Match": etag
      }
    }),
    env,
    dummyCtx
  );
  assert.equal(rAgent304.status, 304);
});

test("regionTiles: tileCacheControl does not mark ?v= immutable when current ETag is undefined", () => {
  const cc = tileCacheControl(new URL("https://example.test/api/regions/tiles/4/1/2.mvt?v=abc123"), undefined);
  assert.ok(!cc.includes("immutable"), `Expected non-immutable Cache-Control when current is undefined, got: ${cc}`);
  const ccMatch = tileCacheControl(new URL("https://example.test/api/regions/tiles/4/1/2.mvt?v=abc123"), "abc123");
  assert.equal(ccMatch, "public, max-age=31536000, immutable");
});

test("regionTiles: empty 404/204 tiles are cached in edgeCache on GET", async () => {
  const cachedEntries = new Map();
  const prevCaches = globalThis.caches;
  globalThis.caches = {
    default: {
      async match(key) {
        return cachedEntries.get(key)?.clone();
      },
      async put(key, resp) {
        cachedEntries.set(key, resp);
      }
    }
  };

  // Minimal valid PMTiles v3 127-byte header: magic "PMTiles", version 3, minZoom=2, maxZoom=4, empty root dir
  const pmtilesBuf = new Uint8Array(256);
  pmtilesBuf.set([0x50, 0x4d, 0x54, 0x69, 0x6c, 0x65, 0x73, 0x03], 0);
  const v = new DataView(pmtilesBuf.buffer);
  v.setBigUint64(8, 127n, true); // rootDirOffset
  v.setBigUint64(16, 1n, true); // rootDirLength
  pmtilesBuf[97] = 1; // internalCompression = None
  pmtilesBuf[98] = 1; // tileCompression = None
  pmtilesBuf[99] = 1; // tileType = Mvt
  pmtilesBuf[100] = 2; // minZoom = 2
  pmtilesBuf[101] = 4; // maxZoom = 4
  pmtilesBuf[127] = 0; // root dir with 0 entries

  const r2 = createMockR2();
  const putObj = await r2.put("regions/global-regions.pmtiles", pmtilesBuf);
  const waitPromises = [];
  const ctx = {
    waitUntil(p) {
      waitPromises.push(p);
    },
    passThroughOnException() {}
  };

  try {
    // Out-of-range zoom (z=9 > maxZoom=4) -> 404 cached
    const url404 = "https://example.test/api/regions/tiles/9/0/0.mvt";
    const resp404 = await handleRegionTileRequest(new Request(url404), r2, ctx);
    assert.equal(resp404.status, 404);
    await Promise.all(waitPromises);
    assert.ok(cachedEntries.has(url404), "Expected empty 404 tile to be stored in edgeCache");

    // In-range empty tile (z=3, empty root dir) -> 204 cached
    const url204 = `https://example.test/api/regions/tiles/3/0/0.mvt?v=${putObj.etag.replace(/[^0-9a-zA-Z]/g, "").slice(0, 12)}`;
    const resp204 = await handleRegionTileRequest(new Request(url204), r2, ctx);
    assert.equal(resp204.status, 204);
    await Promise.all(waitPromises);
    assert.ok(cachedEntries.has(url204), "Expected empty 204 tile to be stored in edgeCache");
  } finally {
    if (prevCaches === undefined) delete globalThis.caches;
    else globalThis.caches = prevCaches;
  }
});

test("0005_indexes.sql applies cleanly and creates expected D1 indexes", () => {
  const db = new MockD1Database();
  const sql = fs.readFileSync(path.join(FRONTEND_ROOT, "migrations", "0005_indexes.sql"), "utf8");
  db.sqlite.exec(sql);
  const idxNames = db.sqlite
    .prepare(`SELECT name FROM sqlite_master WHERE type='index'`)
    .all()
    .map((r) => r.name);
  assert.ok(idxNames.includes("idx_visited_regions_parent_id"));
  assert.ok(idxNames.includes("idx_visited_regions_country"));
  assert.ok(idxNames.includes("idx_tracks_time_range"));
});

test("Worker auth: when CF_ACCESS_TEAM_DOMAIN is configured, non-agent /api/* routes reject unauthenticated requests", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const env = makeEnv(r2, db, {
    CF_ACCESS_TEAM_DOMAIN: "https://team.cloudflareaccess.com"
  });

  for (const [method, url] of [
    ["GET", "https://example.test/api/bootstrap"],
    ["GET", "https://example.test/api/fog"],
    ["GET", "https://example.test/api/tracks/all-gpsl0"],
    ["DELETE", "https://example.test/api/tracks/t1"]
  ]) {
    const resp = await workerHandler.fetch(new Request(url, { method }), env, dummyCtx);
    assert.equal(resp.status, 401, `${method} ${url} should return 401 when CF_ACCESS_TEAM_DOMAIN is set`);
  }
});

test("accessAuth: when CF_ACCESS_TEAM_DOMAIN is unset, arbitrary Bearer tokens without Cf-Access-* headers are rejected", async () => {
  await assert.rejects(
    () =>
      authenticateAgentRequest(
        new Request("https://example.test/api/agent/me", {
          headers: { Authorization: "Bearer totally-fake-junk" }
        }),
        {}
      ),
    (err) => err instanceof AccessAuthError && err.status === 401
  );

  // Even a forged 3-part JWT in Authorization header without Cf-Access-* headers must be rejected
  const fakeJwt = `${Buffer.from('{"alg":"RS256"}').toString("base64url")}.${Buffer.from('{"sub":"attacker"}').toString("base64url")}.sig`;
  await assert.rejects(
    () =>
      authenticateAgentRequest(
        new Request("https://example.test/api/agent/me", {
          headers: { Authorization: `Bearer ${fakeJwt}` }
        }),
        {}
      ),
    (err) => err instanceof AccessAuthError && err.status === 401
  );

  // Cloudflare Access edge-injected identity header is accepted in zero-config mode
  const principal = await authenticateAgentRequest(
    new Request("https://example.test/api/agent/me", {
      headers: { "Cf-Access-Authenticated-User-Email": "owner@example.com" }
    }),
    {}
  );
  assert.equal(principal.email, "owner@example.com");
});

test("GET /api/tracks/all-gpsl0 supports optional ?offset=&limit= pagination", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  db.sqlite.prepare(`INSERT INTO track_blobs (track_id, data) VALUES (?, ?)`).run("t1", new Uint8Array([1, 2]));
  db.sqlite.prepare(`INSERT INTO track_blobs (track_id, data) VALUES (?, ?)`).run("t2", new Uint8Array([3, 4, 5]));
  db.sqlite.prepare(`INSERT INTO track_blobs (track_id, data) VALUES (?, ?)`).run("t3", new Uint8Array([6]));
  const env = makeEnv(r2, db);

  const resp = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/all-gpsl0?offset=1&limit=1"),
    env,
    dummyCtx
  );
  assert.equal(resp.status, 200);
  const buf = await resp.arrayBuffer();
  const view = new DataView(buf);
  const count = view.getUint32(0, true);
  assert.equal(count, 1);
  const idLen = view.getUint16(4, true);
  const id = new TextDecoder().decode(new Uint8Array(buf, 6, idLen));
  assert.equal(id, "t2");
});

test("single upload: guarded UPSERT skips unchanged visited rows and never uses INSERT OR REPLACE", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const env = makeEnv(r2, db);
  const visited = makeVisitedRegion(10);

  const first = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/upload", {
      method: "POST",
      body: makeSingleUploadForm({
        track: makeTrackRecord("t1"),
        tiles: [[101, 2, 10, 20]],
        trackRegions: [[10, 1, 10, 20]],
        visitedRegions: [visited]
      })
    }),
    env,
    dummyCtx
  );
  assert.equal(first.status, 200);
  // track + blob + tile + track_region + visited_region
  assert.equal(db.changedRows, 5);

  db.changedRows = 0;
  const second = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/upload", {
      method: "POST",
      body: makeSingleUploadForm({
        track: makeTrackRecord("t2"),
        tiles: [[102, 2, 30, 40]],
        trackRegions: [[10, 1, 30, 40]],
        visitedRegions: [visited]
      })
    }),
    env,
    dummyCtx
  );
  assert.equal(second.status, 200);
  // The identical visited row must not be written again.
  assert.equal(db.changedRows, 4);
  assert.equal(
    db.sqlite.prepare("SELECT COUNT(*) AS n FROM visited_regions").get().n,
    1
  );

  db.changedRows = 0;
  const changed = { ...visited, exploredCells: 6 };
  const third = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/upload", {
      method: "POST",
      body: makeSingleUploadForm({
        track: makeTrackRecord("t3"),
        tiles: [[103, 2, 50, 60]],
        trackRegions: [[10, 1, 50, 60]],
        visitedRegions: [changed]
      })
    }),
    env,
    dummyCtx
  );
  assert.equal(third.status, 200);
  // Only the genuinely changed visited row is updated.
  assert.equal(db.changedRows, 5);
  assert.equal(
    db.sqlite.prepare("SELECT explored_cells FROM visited_regions WHERE region_id = 10").get().explored_cells,
    6
  );
  assert.ok(!db.preparedSql.some((sql) => /INSERT\s+OR\s+REPLACE/i.test(sql)));
});

test("POST /api/tracks/batch-upload writes all tracks in one request and visited_regions once", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const env = makeEnv(r2, db);
  const visitedRegions = [makeVisitedRegion(10), makeVisitedRegion(11)];
  const entries = [
    {
      track: makeTrackRecord("batch-a"),
      tiles: [[101, 2, 10, 20]],
      trackRegions: [[10, 1, 10, 20]]
    },
    {
      track: makeTrackRecord("batch-b"),
      tiles: [[102, 3, 30, 50]],
      trackRegions: [[11, 2, 30, 50]]
    }
  ];
  const form = makeBatchUploadForm(entries, {
    visitedRegions,
    fog: makeFogBytes(2, 20)
  });

  const resp = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/batch-upload", {
      method: "POST",
      body: form
    }),
    env,
    dummyCtx
  );
  assert.equal(resp.status, 200);
  const json = await resp.json();
  assert.equal(json.ok, true);
  assert.equal(json.count, 2);
  assert.deepEqual(json.tracks.map((t) => t.id), ["batch-a", "batch-b"]);
  assert.ok(json.fogEtag);
  // 2 × (track + blob + tile + track_region) + 2 visited rows = 10.
  assert.equal(db.changedRows, 10);
  assert.equal(db.sqlite.prepare("SELECT COUNT(*) AS n FROM tracks").get().n, 2);
  assert.equal(db.sqlite.prepare("SELECT COUNT(*) AS n FROM track_blobs").get().n, 2);
  assert.equal(db.sqlite.prepare("SELECT COUNT(*) AS n FROM track_tiles").get().n, 2);
  assert.equal(db.sqlite.prepare("SELECT COUNT(*) AS n FROM track_regions").get().n, 2);
  assert.equal(db.sqlite.prepare("SELECT COUNT(*) AS n FROM visited_regions").get().n, 2);
  const visitedSql = db.preparedSql.filter((sql) => /INSERT INTO visited_regions/i.test(sql));
  assert.equal(visitedSql.length, 1);
  assert.ok(!db.preparedSql.some((sql) => /INSERT\s+OR\s+REPLACE/i.test(sql)));
  assert.ok(await r2.get("fog/global-fog.bin"));
});

test("batch upload rejects duplicate ids before touching R2 or D1", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const env = makeEnv(r2, db);
  const form = makeBatchUploadForm(
    [
      { track: makeTrackRecord("dup"), tiles: [[1, 1, 1, 2]] },
      { track: makeTrackRecord("dup"), tiles: [[2, 1, 1, 2]] }
    ],
    { fog: makeFogBytes(1, 10) }
  );

  const resp = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/batch-upload", {
      method: "POST",
      body: form
    }),
    env,
    dummyCtx
  );
  assert.equal(resp.status, 400);
  assert.match((await resp.json()).error, /Duplicate track id/);
  assert.equal(db.changedRows, 0);
  assert.equal(r2.objects.size, 0);
});

test("batch upload with stale fogEtag returns 409 before any D1 writes", async () => {
  const r2 = createMockR2();
  const db = new MockD1Database();
  const initial = await r2.put("fog/global-fog.bin", makeFogBytes(1, 10));
  const updated = await r2.put("fog/global-fog.bin", makeFogBytes(2, 20));
  const env = makeEnv(r2, db);
  const form = makeBatchUploadForm(
    [{ track: makeTrackRecord("batch-fog"), tiles: [[1, 1, 1, 2]] }],
    { fogEtag: initial.httpEtag, fog: makeFogBytes(3, 30) }
  );

  const resp = await workerHandler.fetch(
    new Request("https://example.test/api/tracks/batch-upload", {
      method: "POST",
      body: form
    }),
    env,
    dummyCtx
  );
  assert.equal(resp.status, 409);
  assert.equal((await resp.json()).error, "fog_conflict");
  assert.equal(db.changedRows, 0);
  assert.equal(r2.objects.get("fog/global-fog.bin").etag, updated.etag);
});

test("GPX export XML-escapes <name> in both gpsCodec.ts and gpxConverter.ts", () => {
  const pts = [
    {
      timestamp: 1_760_000_000,
      latitude_scaled_1e7: 399000000,
      longitude_scaled_1e7: 1164000000,
      altitude_m_scaled_1e1: 500
    }
  ];
  const dangerousTitle = `Walk & Hike <West> "Peak" '1'`;
  const xml1 = pointsToGpxXml(pts, dangerousTitle);
  assert.ok(
    xml1.includes(`<name>Walk &amp; Hike &lt;West&gt; &quot;Peak&quot; &apos;1&apos;</name>`),
    `gpsCodec XML not escaped:\n${xml1}`
  );

  const logger = { log() {}, error() {}, success() {} };
  const conv = createGpxConverter(logger);
  const xml2 = conv.pointsToGpxString(pts, `${dangerousTitle}.gpz`);
  assert.ok(
    xml2 && xml2.includes(`<name>Walk &amp; Hike &lt;West&gt; &quot;Peak&quot; &apos;1&apos;</name>`),
    `gpxConverter XML not escaped:\n${xml2}`
  );
});

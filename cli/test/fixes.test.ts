import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { encodeGpsl0Points } from "../../frontend/src/services/gpsl0/index.ts";
import { clearBlobCache, TraceveilClient, type AgentRegionItem, type AgentTrackItem, type SpatialMatchItem } from "../src/api.ts";
import { runRegionsCommand } from "../src/commands/regions.ts";
import { runBboxCommand, runNearbyCommand } from "../src/commands/spatial.ts";
import { httpRequest } from "../src/http.ts";
import { loginWithManagedOAuth } from "../src/oidc.ts";

function makeTrackMeta(id: string, date: string, startTs: number): AgentTrackItem {
  return {
    id,
    date,
    title: id,
    source_file: `${id}.gpz`,
    point_count: 3,
    distance_m: 1000,
    distance_km: 1,
    duration_s: 120,
    elev_gain_m: 10,
    min_ele: 10,
    max_ele: 20,
    start_time: startTs,
    end_time: startTs + 120,
    start_iso: new Date(startTs * 1000).toISOString(),
    end_iso: new Date((startTs + 120) * 1000).toISOString(),
    min_lat: 39.9,
    max_lat: 39.91,
    min_lon: 116.4,
    max_lon: 116.41,
    r2_key: `d1://track_blobs/${id}`,
    created_at: startTs
  };
}

function makeRegion(
  rid: number,
  level: number,
  country: string,
  nameZh: string,
  nameEn: string
): AgentRegionItem {
  return {
    rid,
    level,
    parentRid: null,
    country,
    nameZh,
    nameEn,
    directChildCount: 0,
    leafChildCount: 0,
    litDirectChildren: 0,
    litLeafChildren: 0,
    areaKm2: 100,
    exploredCells: 10,
    exploredAreaKm2: 1,
    visitDays: 2,
    trackCount: 3,
    heat: 0.5,
    firstTs: 1_760_000_000,
    lastTs: 1_760_001_000,
    bbox: [116, 39, 117, 40],
    coverage_ratio: 0.01,
    first_iso: "2025-10-09T00:00:00.000Z",
    last_iso: "2025-10-09T00:16:40.000Z"
  };
}

async function captureStdout(fn: () => Promise<number>): Promise<{ code: number; stdout: string }> {
  let out = "";
  const origWrite = process.stdout.write.bind(process.stdout);
  process.stdout.write = ((chunk: unknown) => {
    out += typeof chunk === "string" ? chunk : Buffer.from(chunk as Uint8Array).toString("utf8");
    return true;
  }) as typeof process.stdout.write;
  try {
    const code = await fn();
    return { code, stdout: out };
  } finally {
    process.stdout.write = origWrite;
  }
}

test("nearby --exact sorts matches by min_distance_m ascending (not firstTs descending)", async () => {
  // Track A is newer (higher firstTs) but ~250m away; Track B is older (lower firstTs) but ~10m away
  const baseTs = 1_760_000_000;
  const blobFarNew = encodeGpsl0Points([
    { timestamp: baseTs + 10_000, latitude_scaled_1e7: 399023000, longitude_scaled_1e7: 1164000000, altitude_m_scaled_1e1: 500 },
    { timestamp: baseTs + 10_060, latitude_scaled_1e7: 399024000, longitude_scaled_1e7: 1164000000, altitude_m_scaled_1e1: 500 }
  ]);
  const blobCloseOld = encodeGpsl0Points([
    { timestamp: baseTs, latitude_scaled_1e7: 399000500, longitude_scaled_1e7: 1164000000, altitude_m_scaled_1e1: 500 },
    { timestamp: baseTs + 60, latitude_scaled_1e7: 399000600, longitude_scaled_1e7: 1164000000, altitude_m_scaled_1e1: 500 }
  ]);

  const matches: SpatialMatchItem[] = [
    {
      trackId: "far-newer",
      matchedPoints: 2,
      firstTs: baseTs + 10_000,
      lastTs: baseTs + 10_060,
      first_iso: null,
      last_iso: null,
      track: makeTrackMeta("far-newer", "2025-10-10", baseTs + 10_000)
    },
    {
      trackId: "close-older",
      matchedPoints: 2,
      firstTs: baseTs,
      lastTs: baseTs + 60,
      first_iso: null,
      last_iso: null,
      track: makeTrackMeta("close-older", "2025-10-09", baseTs)
    }
  ];

  const mockClient = {
    async postJson() {
      return {
        query: {},
        mode: "z15_tiles",
        tileCount: 1,
        total: 2,
        truncated: false,
        matches
      };
    },
    async getTrackGpsl0(id: string) {
      return id === "close-older" ? blobCloseOld : blobFarNew;
    }
  } as unknown as TraceveilClient;

  const { code, stdout } = await captureStdout(() =>
    runNearbyCommand(mockClient, {
      lat: 39.9,
      lon: 116.4,
      radius: 500,
      exact: true,
      jsonMode: true
    })
  );
  assert.equal(code, 0);
  const parsed = JSON.parse(stdout) as {
    matches: Array<{ trackId: string; exact: { min_distance_m: number } }>;
  };
  assert.equal(parsed.matches.length, 2);
  assert.equal(
    parsed.matches[0].trackId,
    "close-older",
    `Expected closest track first, got order: ${parsed.matches.map((m) => `${m.trackId}(${m.exact.min_distance_m}m)`).join(", ")}`
  );
  assert.ok(parsed.matches[0].exact.min_distance_m < parsed.matches[1].exact.min_distance_m);
});

test("bbox --exact filters out coarse tile false positives", async () => {
  const baseTs = 1_760_000_000;
  // Inside box [39.90..39.91, 116.40..116.41]
  const blobInside = encodeGpsl0Points([
    { timestamp: baseTs, latitude_scaled_1e7: 399050000, longitude_scaled_1e7: 1164050000, altitude_m_scaled_1e1: 500 },
    { timestamp: baseTs + 30, latitude_scaled_1e7: 399060000, longitude_scaled_1e7: 1164060000, altitude_m_scaled_1e1: 500 }
  ]);
  // Coarse false positive: points outside [39.90..39.91, 116.40..116.41]
  const blobOutside = encodeGpsl0Points([
    { timestamp: baseTs + 100, latitude_scaled_1e7: 399200000, longitude_scaled_1e7: 1164200000, altitude_m_scaled_1e1: 500 },
    { timestamp: baseTs + 130, latitude_scaled_1e7: 399210000, longitude_scaled_1e7: 1164210000, altitude_m_scaled_1e1: 500 }
  ]);

  const matches: SpatialMatchItem[] = [
    {
      trackId: "inside-track",
      matchedPoints: 2,
      firstTs: baseTs,
      lastTs: baseTs + 30,
      first_iso: null,
      last_iso: null,
      track: makeTrackMeta("inside-track", "2025-10-09", baseTs)
    },
    {
      trackId: "false-positive",
      matchedPoints: 2,
      firstTs: baseTs + 100,
      lastTs: baseTs + 130,
      first_iso: null,
      last_iso: null,
      track: makeTrackMeta("false-positive", "2025-10-09", baseTs + 100)
    }
  ];

  const mockClient = {
    async postJson() {
      return {
        query: {},
        mode: "z15_tiles",
        tileCount: 4,
        total: 2,
        truncated: false,
        matches
      };
    },
    async getTrackGpsl0(id: string) {
      return id === "inside-track" ? blobInside : blobOutside;
    }
  } as unknown as TraceveilClient;

  const { code, stdout } = await captureStdout(() =>
    runBboxCommand(mockClient, {
      minLat: 39.9,
      minLon: 116.4,
      maxLat: 39.91,
      maxLon: 116.41,
      exact: true,
      jsonMode: true
    } as Parameters<typeof runBboxCommand>[1])
  );
  assert.equal(code, 0);
  const parsed = JSON.parse(stdout) as { mode: string; total: number; matches: Array<{ trackId: string }> };
  assert.equal(parsed.mode, "exact");
  assert.equal(parsed.total, 1);
  assert.deepEqual(
    parsed.matches.map((m) => m.trackId),
    ["inside-track"]
  );
});

test("regions show <name> reports ambiguity when multiple candidates match", async () => {
  const c1 = makeRegion(2001, 2, "CN", "朝阳区", "Chaoyang");
  const c2 = makeRegion(2002, 2, "CN", "朝阳市", "Chaoyang");

  const mockClient = {
    async getJson(apiPath: string) {
      if (apiPath.startsWith("/api/agent/regions?")) {
        return { total: 2, limit: 10, offset: 0, truncated: false, regions: [c1, c2] };
      }
      if (apiPath.startsWith("/api/agent/regions/2001")) {
        return {
          region: c1,
          ancestors: [],
          children: [],
          tracksTotal: 0,
          tracksTruncated: false,
          tracks: []
        };
      }
      throw new Error(`Unexpected path ${apiPath}`);
    }
  } as unknown as TraceveilClient;

  const { code, stdout } = await captureStdout(() =>
    runRegionsCommand(mockClient, "show", ["Chaoyang"], { jsonMode: true })
  );
  assert.equal(code, 0);
  const parsed = JSON.parse(stdout) as {
    region: AgentRegionItem;
    ambiguous_candidates?: Array<{ rid: number }>;
  };
  assert.equal(parsed.region.rid, 2001);
  assert.ok(
    Array.isArray(parsed.ambiguous_candidates) && parsed.ambiguous_candidates.length === 1 && parsed.ambiguous_candidates[0].rid === 2002,
    `Expected ambiguous_candidates containing rid 2002, got: ${JSON.stringify(parsed.ambiguous_candidates)}`
  );
});

test("OAuth loopback callback rejects missing state parameter (CSRF protection)", async () => {
  let asBase = "";
  let resourceBase = "";
  let callbackUrlFromAuth = "";

  const asServer = http.createServer((req, res) => {
    const u = new URL(req.url || "/", asBase);
    if (u.pathname === "/.well-known/oauth-authorization-server") {
      res.setHeader("Content-Type", "application/json");
      res.end(
        JSON.stringify({
          issuer: asBase,
          authorization_endpoint: `${asBase}/auth`,
          token_endpoint: `${asBase}/token`,
          registration_endpoint: `${asBase}/register`
        })
      );
      return;
    }
    if (u.pathname === "/register") {
      res.statusCode = 201;
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({ client_id: "test-client" }));
      return;
    }
    res.statusCode = 404;
    res.end();
  });

  const resourceServer = http.createServer((req, res) => {
    const u = new URL(req.url || "/", resourceBase);
    if (u.pathname === "/api/agent/me") {
      res.statusCode = 401;
      res.setHeader(
        "Www-Authenticate",
        `Bearer resource_metadata="${resourceBase}/.well-known/cloudflare-access-protected-resource/"`
      );
      res.end();
      return;
    }
    if (u.pathname.startsWith("/.well-known/cloudflare-access-protected-resource")) {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({ resource: resourceBase, authorization_servers: [asBase] }));
      return;
    }
    res.statusCode = 404;
    res.end();
  });

  await new Promise<void>((r) => asServer.listen(0, "127.0.0.1", r));
  await new Promise<void>((r) => resourceServer.listen(0, "127.0.0.1", r));
  asBase = `http://127.0.0.1:${(asServer.address() as { port: number }).port}`;
  resourceBase = `http://127.0.0.1:${(resourceServer.address() as { port: number }).port}`;

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "traceveil-csrf-"));
  const origCfg = process.env.TRACEVEIL_CONFIG_DIR;
  process.env.TRACEVEIL_CONFIG_DIR = tmpDir;

  // Intercept stderr to grab the loopback redirect_uri and send a callback WITHOUT state
  const origErrWrite = process.stderr.write.bind(process.stderr);
  let sentCallback = false;
  process.stderr.write = ((chunk: unknown) => {
    const str = typeof chunk === "string" ? chunk : Buffer.from(chunk as Uint8Array).toString("utf8");
    const m = str.match(/Waiting for browser callback on (http:\/\/[^\s]+)\.\.\./);
    if (m && !sentCallback) {
      sentCallback = true;
      callbackUrlFromAuth = m[1];
      // Simulate CSRF attacker hitting callback with code but NO state parameter
      void fetch(`${callbackUrlFromAuth}?code=injected-code`).catch(() => {});
    }
    return true;
  }) as typeof process.stderr.write;

  try {
    await assert.rejects(
      () =>
        loginWithManagedOAuth({
          url: resourceBase,
          port: 0,
          noBrowser: true,
          timeoutSec: 5
        }),
      /state mismatch/i
    );
  } finally {
    process.stderr.write = origErrWrite;
    if (origCfg === undefined) delete process.env.TRACEVEIL_CONFIG_DIR;
    else process.env.TRACEVEIL_CONFIG_DIR = origCfg;
    fs.rmSync(tmpDir, { recursive: true, force: true });
    await new Promise<void>((r) => asServer.close(() => r()));
    await new Promise<void>((r) => resourceServer.close(() => r()));
  }
});

test("httpRequest strips sensitive headers on cross-origin redirects", async () => {
  let targetUrl = "";
  let receivedHeaders: http.IncomingHttpHeaders = {};

  const targetServer = http.createServer((req, res) => {
    receivedHeaders = req.headers;
    res.statusCode = 200;
    res.end("ok");
  });
  await new Promise<void>((r) => targetServer.listen(0, "127.0.0.1", r));
  targetUrl = `http://127.0.0.1:${(targetServer.address() as { port: number }).port}/dest`;

  const originServer = http.createServer((_req, res) => {
    res.statusCode = 302;
    res.setHeader("Location", targetUrl);
    res.end();
  });
  await new Promise<void>((r) => originServer.listen(0, "127.0.0.1", r));
  const originUrl = `http://127.0.0.1:${(originServer.address() as { port: number }).port}/start`;

  try {
    const resp = await httpRequest(originUrl, {
      headers: {
        Authorization: "Bearer secret-token",
        Cookie: "CF_Authorization=secret-cookie",
        "CF-Access-Client-Secret": "top-secret",
        Accept: "text/plain"
      }
    });
    assert.equal(resp.status, 200);
    assert.equal(receivedHeaders["authorization"], undefined, "Authorization header leaked across origin!");
    assert.equal(receivedHeaders["cookie"], undefined, "Cookie header leaked across origin!");
    assert.equal(receivedHeaders["cf-access-client-secret"], undefined, "CF-Access header leaked across origin!");
    assert.equal(receivedHeaders["accept"], "text/plain");
  } finally {
    await new Promise<void>((r) => originServer.close(() => r()));
    await new Promise<void>((r) => targetServer.close(() => r()));
  }
});

test("TraceveilClient.getTrackGpsl0 revalidates via ETag (304 cache hit + 200 refresh) and clearBlobCache clears files", async () => {
  let blobBytes = new Uint8Array([1, 2, 3, 4]);
  let etag = '"etag-v1"';
  let requests = 0;
  let sawIfNoneMatch: string | undefined;

  const server = http.createServer((req, res) => {
    requests++;
    if (req.url === "/api/agent/tracks/t-cache/gpsl0") {
      const inm = req.headers["if-none-match"];
      sawIfNoneMatch = typeof inm === "string" ? inm : undefined;
      if (sawIfNoneMatch === etag) {
        res.statusCode = 304;
        res.setHeader("ETag", etag);
        res.end();
        return;
      }
      res.statusCode = 200;
      res.setHeader("Content-Type", "application/octet-stream");
      res.setHeader("ETag", etag);
      res.end(Buffer.from(blobBytes));
      return;
    }
    res.statusCode = 404;
    res.end();
  });

  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  const baseUrl = `http://127.0.0.1:${(server.address() as { port: number }).port}`;
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "traceveil-cache-test-"));
  const origCache = process.env.TRACEVEIL_CACHE_DIR;
  process.env.TRACEVEIL_CACHE_DIR = tmpDir;

  try {
    const client = new TraceveilClient({ url: baseUrl, token: "test-token" });

    // 1st fetch: 200 + stores blob & etag
    const first = await client.getTrackGpsl0("t-cache");
    assert.deepEqual(Array.from(first), [1, 2, 3, 4]);
    assert.equal(requests, 1);

    // 2nd fetch: sends If-None-Match -> 304 -> serves cached bytes
    const second = await client.getTrackGpsl0("t-cache");
    assert.deepEqual(Array.from(second), [1, 2, 3, 4]);
    assert.equal(sawIfNoneMatch, '"etag-v1"');
    assert.equal(requests, 2);

    // Track re-uploaded on server with new bytes & ETag -> 200 refreshes cache
    blobBytes = new Uint8Array([9, 8, 7, 6, 5]);
    etag = '"etag-v2"';
    const third = await client.getTrackGpsl0("t-cache");
    assert.deepEqual(Array.from(third), [9, 8, 7, 6, 5]);
    assert.equal(sawIfNoneMatch, '"etag-v1"');

    // clearBlobCache removes both .gpsl0 and .gpsl0.etag
    const cleared = clearBlobCache();
    assert.equal(cleared.removed_files, 2);
    assert.equal(clearBlobCache().removed_files, 0);
  } finally {
    if (origCache === undefined) delete process.env.TRACEVEIL_CACHE_DIR;
    else process.env.TRACEVEIL_CACHE_DIR = origCache;
    fs.rmSync(tmpDir, { recursive: true, force: true });
    await new Promise<void>((r) => server.close(() => r()));
  }
});

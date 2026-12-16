// End-to-end verification of the shared Rust ETL WASM module (traceveil-etl).
// Exercises GPZ V2 codec, track stats & RDP overview, Z15/Z21 fog rasterization,
// FGP1 pack merging, MVT v2 polygon + hole PiP classification, and region rollup.

import assert from "node:assert/strict";
import {
  decodeGpsPoints,
  encodeGpsPointsV2,
  computeTrackStatsAndOverview,
} from "../src/services/gpsCodec.ts";
import {
  rasterizeTrackToFogTiles,
  decodeFogPack,
} from "../src/services/fogEngine.ts";
import {
  rustMergeFogPack,
  rustClassifyMvtTile,
  rustClassifyTrackRegions,
  rustRebuildVisitedRegions,
} from "../src/services/rustEtl.ts";
import {
  encodeTileKey,
  latLonToTileFractional,
} from "../src/utils/coordTransform.ts";

// --- Protobuf & MVT v2 encoder helpers (for synthetic polygon + hole test) ---
function encodeVarint(v) {
  const out = [];
  let n = BigInt(v);
  while (n >= 0x80n) {
    out.push(Number((n & 0x7fn) | 0x80n));
    n >>= 7n;
  }
  out.push(Number(n));
  return out;
}

function zigzag(v) {
  return v >= 0 ? v * 2 : -v * 2 - 1;
}

function pbFieldVarint(fieldNum, val) {
  return [...encodeVarint((fieldNum << 3) | 0), ...encodeVarint(val)];
}

function pbFieldBytes(fieldNum, bytes) {
  return [...encodeVarint((fieldNum << 3) | 2), ...encodeVarint(bytes.length), ...bytes];
}

function pbPackedVarints(fieldNum, vals) {
  const payload = vals.flatMap((v) => encodeVarint(v));
  return pbFieldBytes(fieldNum, payload);
}

function encodeMvtRings(rings) {
  const cmds = [];
  let cx = 0;
  let cy = 0;
  for (const pts of rings) {
    // MoveTo(1)
    cmds.push((1 & 7) | (1 << 3));
    cmds.push(zigzag(pts[0][0] - cx), zigzag(pts[0][1] - cy));
    cx = pts[0][0];
    cy = pts[0][1];
    // LineTo(pts.length - 1)
    const lineCount = pts.length - 1;
    cmds.push((2 & 7) | (lineCount << 3));
    for (let i = 1; i < pts.length; i++) {
      cmds.push(zigzag(pts[i][0] - cx), zigzag(pts[i][1] - cy));
      cx = pts[i][0];
      cy = pts[i][1];
    }
    // ClosePath(1)
    cmds.push((7 & 7) | (1 << 3));
  }
  return cmds;
}

function buildSyntheticMvtTile(rid, rings) {
  const geom = encodeMvtRings(rings);
  // MVT Feature: field 1 = id, field 2 = tags [keyIdx=0, valIdx=0], field 3 = type (3=POLYGON), field 4 = geometry
  const feature = [
    ...pbFieldVarint(1, rid),
    ...pbPackedVarints(2, [0, 0]),
    ...pbFieldVarint(3, 3),
    ...pbPackedVarints(4, geom),
  ];
  // MVT Value: field 5 = uint_value
  const valMsg = pbFieldVarint(5, rid);
  // MVT Layer: field 1 = name ("l3"), field 2 = features, field 3 = keys ("rid"), field 4 = values, field 5 = extent (4096), field 15 = version (2)
  const nameBytes = Array.from(new TextEncoder().encode("l3"));
  const keyBytes = Array.from(new TextEncoder().encode("rid"));
  const layer = [
    ...pbFieldVarint(15, 2),
    ...pbFieldBytes(1, nameBytes),
    ...pbFieldBytes(2, feature),
    ...pbFieldBytes(3, keyBytes),
    ...pbFieldBytes(4, valMsg),
    ...pbFieldVarint(5, 4096),
  ];
  // MVT Tile: field 3 = layers
  return new Uint8Array(pbFieldBytes(3, layer));
}

// 1. GPZ V2 roundtrip + summary (hysteresis elevGain, 2km segment split, RDP <= 260)
{
  const pts = [];
  const t0 = 1710000000;
  // Segment 1: 300 points moving east in Beijing with small oscillation + steady climb
  for (let i = 0; i < 300; i++) {
    const lat = 39.9042 + Math.sin(i * 0.05) * 0.0005;
    const lon = 116.4074 + i * 0.00005;
    // Climb 1m every 5 points + ±0.5m noise (noise below 3m hysteresis must be ignored)
    const alt = 50 + Math.floor(i / 5) + (i % 2 === 0 ? 0.4 : -0.4);
    pts.push({
      timestamp: t0 + i,
      latitude_scaled_1e7: Math.round(lat * 1e7),
      longitude_scaled_1e7: Math.round(lon * 1e7),
      altitude_m_scaled_1e1: Math.round(alt * 10),
    });
  }
  // Segment 2: >2km jump north
  for (let i = 0; i < 50; i++) {
    pts.push({
      timestamp: t0 + 400 + i,
      latitude_scaled_1e7: Math.round((39.9400 + i * 0.00005) * 1e7),
      longitude_scaled_1e7: Math.round(116.4074 * 1e7),
      altitude_m_scaled_1e1: 1200,
    });
  }

  const encoded = encodeGpsPointsV2(pts);
  assert.ok(encoded.byteLength > 20, "encoded GPZ V2 should be non-empty");
  const decoded = decodeGpsPoints(encoded);
  assert.equal(decoded.length, pts.length, "GPZ V2 point count mismatch");
  for (let i = 0; i < pts.length; i++) {
    assert.equal(decoded[i].timestamp, pts[i].timestamp);
    assert.equal(decoded[i].latitude_scaled_1e7, pts[i].latitude_scaled_1e7);
    assert.equal(decoded[i].longitude_scaled_1e7, pts[i].longitude_scaled_1e7);
    assert.equal(decoded[i].altitude_m_scaled_1e1, pts[i].altitude_m_scaled_1e1);
  }

  const summary = computeTrackStatsAndOverview(decoded);
  assert.equal(summary.pointCount, pts.length);
  assert.equal(summary.startTime, t0);
  assert.equal(summary.endTime, t0 + 449);
  assert.ok(summary.distanceM > 5000 && summary.distanceM < 6500, `unexpected dist ${summary.distanceM}`);
  assert.ok(summary.elevGainM >= 68 && summary.elevGainM <= 71, `unexpected elevGain ${summary.elevGainM}`);
  assert.equal(summary.overviewCoords.length, 2, "expected 2 segments separated by >2km jump");
  const totalOverviewVerts = summary.overviewCoords.reduce((acc, s) => acc + s.length, 0);
  assert.ok(totalOverviewVerts <= 260, `overview vertices ${totalOverviewVerts} exceeded 260`);
  console.log(`✓ GPZ V2 & Summary: ${pts.length} pts -> ${totalOverviewVerts} overview verts across ${summary.overviewCoords.length} segs, dist=${summary.distanceM.toFixed(1)}m, elevGain=${summary.elevGainM.toFixed(1)}m`);
}

// 2. Fog rasterization + FGP1 merge + visitCount semantics
{
  const pts = [];
  for (let i = 0; i < 40; i++) {
    pts.push({
      timestamp: 1710000000 + i * 2,
      latitude_scaled_1e7: Math.round((31.2304 + i * 0.0001) * 1e7),
      longitude_scaled_1e7: Math.round((121.4737 + i * 0.0001) * 1e7),
      altitude_m_scaled_1e1: 100,
    });
  }
  const tiles = rasterizeTrackToFogTiles(pts);
  assert.ok(tiles.size >= 1, "expected at least 1 Z15 fog tile");

  const pack1 = rustMergeFogPack(new Uint8Array(0), tiles, true);
  const parsed1 = decodeFogPack(pack1);
  assert.equal(parsed1.tileCount, tiles.size);
  for (const [, tile] of parsed1.tiles) {
    assert.equal(tile.visitCount, 1);
  }

  const pack2 = rustMergeFogPack(pack1, tiles, true);
  const parsed2 = decodeFogPack(pack2);
  assert.equal(parsed2.tileCount, tiles.size);
  for (const [, tile] of parsed2.tiles) {
    assert.equal(tile.visitCount, 2, "second merge with incVisit=true should set visitCount=2");
  }

  const pack3 = rustMergeFogPack(pack2, tiles, false);
  const parsed3 = decodeFogPack(pack3);
  for (const [, tile] of parsed3.tiles) {
    assert.equal(tile.visitCount, 2, "merge with incVisit=false must keep visitCount=2");
  }
  console.log(`✓ Fog Rasterizer & FGP1 Merge: ${tiles.size} tiles, ${pack1.byteLength} bytes, visitCount=1->2->2`);
}

// 3. MVT v2 polygon + interior hole + coastal fallback
{
  // Outer CW ring in MVT coords: [500,500] -> [3500,500] -> [3500,3500] -> [500,3500]
  // Inner CCW hole: [1500,1500] -> [1500,2500] -> [2500,2500] -> [2500,1500]
  const mvt = buildSyntheticMvtTile(42, [
    [[500, 500], [3500, 500], [3500, 3500], [500, 3500]],
    [[1500, 1500], [1500, 2500], [2500, 2500], [2500, 1500]],
  ]);

  // Inside Z10 tile (tx10=0, ty10=0), each Z15 tile (tx15, ty15) has center at ((tx15%32)+0.5)/32 * 4096
  // tx15=6, ty15=6 -> px=832 (inside outer ring, outside hole) -> expect 42
  // tx15=16, ty15=16 -> px=2112 (inside interior hole, >48px from hole edge!) -> expect NO match
  // tx15=3, ty15=16 -> px=448 (52px outside outer ring -> >48px) -> expect NO match
  // tx15=3, ty15=3 -> px=448, py=448 (dist=73.5px) -> NO match
  // Let's test a point 16px outside outer ring? Z15 step is 128px, so px=448 is 52px outside x=500.
  // Make another ring edge at x=480 so px=448 is 32px outside (within 48px coastal fallback)!
  const mvtCoastal = buildSyntheticMvtTile(77, [
    [[480, 480], [3500, 480], [3500, 3500], [480, 3500]],
    [[1500, 1500], [1500, 2500], [2500, 2500], [2500, 1500]],
  ]);

  const kInside = encodeTileKey(6, 6);     // (832, 832) inside outer, outside hole
  const kHole = encodeTileKey(16, 16);     // (2112, 2112) deep inside hole
  const kCoastal = encodeTileKey(3, 16);   // (448, 2112) 32px west of x=480 -> coastal hit!
  const kFarOut = encodeTileKey(0, 0);     // (64, 64) far outside

  const res = new Map(rustClassifyMvtTile(mvtCoastal, [kInside, kHole, kCoastal, kFarOut]));
  assert.equal(res.get(kInside), 77, "point inside outer ring must match feature 77");
  assert.equal(res.get(kHole), undefined, "point inside hole must NOT match feature 77");
  assert.equal(res.get(kCoastal), 77, "point 32px outside coast must match via 48px fallback");
  assert.equal(res.get(kFarOut), undefined, "far outside point must NOT match");

  // Also check original mvt (hole exclusion)
  const res2 = new Map(rustClassifyMvtTile(mvt, [kInside, kHole]));
  assert.equal(res2.get(kInside), 42);
  assert.equal(res2.get(kHole), undefined);
  console.log("✓ MVT v2 Protobuf PiP + Hole Exclusion + 48px Coastal Fallback");
}

// 4. Region classification & hierarchical parent rollup
{
  // Synthetic 2-level hierarchy: Country (rid=1, level=0) -> District (rid=2, level=3, isLeaf=1)
  const metaFile = {
    version: 2,
    generatedAt: "2026-01-01T00:00:00Z",
    rows: [
      [1, 0, null, 1, 1, 9600000, 0, "CN", "中国", "China", 73, 18, 135, 53],
      [2, 3, 1, 0, 1, 20.5, 1, "CN", "黄浦区", "Huangpu", 121.4, 31.2, 121.5, 31.3],
    ],
  };

  const pts = [];
  const t0 = 1710000000;
  for (let i = 0; i < 30; i++) {
    pts.push({
      timestamp: t0 + i * 5,
      latitude_scaled_1e7: Math.round((31.2304 + i * 0.0005) * 1e7),
      longitude_scaled_1e7: Math.round((121.4737 + i * 0.0005) * 1e7),
      altitude_m_scaled_1e1: 100,
    });
  }
  const trackTiles = rasterizeTrackToFogTiles(pts);
  const tileKeyToRid = new Map();
  for (const k of trackTiles.keys()) {
    tileKeyToRid.set(k, 2);
  }

  const classified = rustClassifyTrackRegions({
    trackStartTime: t0,
    trackEndTime: t0 + 29 * 5,
    trackTiles,
    tileKeyToRid,
    metaFile,
    existingVisited: [],
  });
  assert.equal(classified.trackRegions.length, 2, "expected leaf + parent trackRegion tuple");
  assert.equal(classified.visitedRegions.length, 2, "expected leaf + parent visitedRegion");
  const vLeaf = classified.visitedRegions.find((v) => v.rid === 2);
  const vParent = classified.visitedRegions.find((v) => v.rid === 1);
  assert.ok(vLeaf && vLeaf.exploredCells >= 1 && vLeaf.heat > 0);
  assert.ok(vParent && vParent.litLeafChildren === 1 && vParent.exploredCells === vLeaf.exploredCells);

  const fogBytes = rustMergeFogPack(new Uint8Array(0), trackTiles, true);
  const rebuilt = rustRebuildVisitedRegions({
    fogBytes,
    tracks: [
      {
        trackId: "20240309",
        date: "2024-03-09",
        tiles: Array.from(trackTiles.values()).map((t) => ({
          tileKey: t.tileKey,
          pointCount: t.pointCount,
          firstTs: t.firstTs,
          lastTs: t.lastTs,
        })),
      },
    ],
    tileKeyToRid,
    metaFile,
  });
  assert.equal(rebuilt.visitedRegions.length, 2);
  const rLeaf = rebuilt.visitedRegions.find((v) => v.rid === 2);
  const rParent = rebuilt.visitedRegions.find((v) => v.rid === 1);
  assert.ok(rLeaf && rLeaf.exploredCells === vLeaf.exploredCells);
  assert.ok(rParent && rParent.litLeafChildren === 1 && rParent.heat > 0);
  console.log(`✓ Region Classification & Rollup: leaf cells=${rLeaf.exploredCells}, heat=${(rLeaf.heat * 100).toFixed(1)}%, parent heat=${(rParent.heat * 100).toFixed(1)}%`);
}

console.log("\nALL RUST ETL WASM PARITY CHECKS PASSED!");

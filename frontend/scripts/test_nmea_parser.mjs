import test from "node:test";
import assert from "node:assert/strict";

import {
  computeDriftStats,
  computeSectorSignals,
  constellationOf,
  parseNmeaLine
} from "../src/services/nmeaParser.ts";

test("parseGsv keeps visible-but-untracked sats and NMEA 4.10 signal ID", () => {
  const line = "$GPGSV,3,1,12,21,68,280,16,50,53,169,,195,72,056,28,199,53,169,,1*5D";
  const ev = parseNmeaLine(line, 1000);
  assert.ok(ev && ev.kind === "GSV");
  assert.equal(ev.sats.length, 4);

  assert.equal(ev.sats[0].constellation, "GP");
  assert.equal(ev.sats[0].prn, 21);
  assert.equal(ev.sats[0].cn0, 16);
  assert.equal(ev.sats[0].signalLabel, "L1 C/A");

  // SBAS PRN 50 visible but untracked
  assert.equal(ev.sats[1].constellation, "SB");
  assert.equal(ev.sats[1].cn0, null);

  // QZSS PRN 195 tracked, 199 untracked
  assert.equal(ev.sats[2].constellation, "GQ");
  assert.equal(ev.sats[2].cn0, 28);
  assert.equal(ev.sats[3].constellation, "GQ");
  assert.equal(ev.sats[3].cn0, null);
});

test("parseGga, parseRmc, parseGsa, parsePqtmEpe parse real LC76G sentences", () => {
  const gga = parseNmeaLine(
    "$GNGGA,150455.000,3110.413983,N,12129.086229,E,1,20,0.65,28.071,M,8.154,M,,*7E"
  );
  assert.ok(gga && gga.kind === "GGA");
  assert.equal(gga.data.fixQuality, 1);
  assert.equal(gga.data.usedSats, 20);
  assert.ok(Math.abs(gga.data.latitude - (31 + 10.413983 / 60)) < 1e-6);
  assert.ok(Math.abs(gga.data.longitude - (121 + 29.086229 / 60)) < 1e-6);
  assert.equal(gga.data.altitudeM, 28.071);
  assert.equal(gga.data.geoidSepM, 8.154);

  const rmc = parseNmeaLine(
    "$GNRMC,150455.000,A,3110.413983,N,12129.086229,E,10.0,123.4,131226,,,A*00"
  );
  assert.ok(rmc && rmc.kind === "RMC");
  assert.equal(rmc.data.active, true);
  assert.ok(Math.abs(rmc.data.speedKmh - 18.52) < 1e-3);
  assert.equal(rmc.data.courseDeg, 123.4);

  const gsa = parseNmeaLine("$GNGSA,A,3,02,05,12,,,,,,,,,,1.35,0.72,1.14,1*00");
  assert.ok(gsa && gsa.kind === "GSA");
  assert.equal(gsa.data.constellation, "GP");
  assert.equal(gsa.data.fixType, 3);
  assert.deepEqual(gsa.data.activePrns, [2, 5, 12]);
  assert.equal(gsa.data.vdop, 1.14);

  const epe = parseNmeaLine("$PQTMEPE,2,3.10,2.80,4.20,4.18,5.93*00");
  assert.ok(epe && epe.kind === "PQTMEPE");
  assert.equal(epe.data.epe2dM, 4.18);
  assert.equal(epe.data.epe3dM, 5.93);
});

test("constellationOf normalizes BD and GB to GB", () => {
  assert.equal(constellationOf("BD", 10), "GB");
  assert.equal(constellationOf("GB", 30), "GB");
  assert.equal(constellationOf("GA", 11), "GA");
});

test("computeDriftStats and computeSectorSignals return sane geometry", () => {
  const baseLat = 31.1735;
  const baseLon = 121.4847;
  const samples = [
    { lat: baseLat, lon: baseLon, altM: 28, epe2dM: 3.0, t: 1000 },
    { lat: baseLat + 0.00001, lon: baseLon, altM: 28, epe2dM: 2.8, t: 2000 },
    { lat: baseLat - 0.00001, lon: baseLon, altM: 28, epe2dM: 2.5, t: 3000 }
  ];
  const drift = computeDriftStats(samples);
  assert.ok(drift);
  assert.equal(drift.points.length, 3);
  assert.ok(drift.maxM > 1.0 && drift.maxM < 1.3);
  assert.ok(drift.scaleM >= 2);

  const sectors = computeSectorSignals([
    { key: "GP1", constellation: "GP", prn: 1, elevation: 60, azimuth: 15, cn0: 42, signalId: "1", signalLabel: "L1 C/A", inUse: true, seenAt: 0 },
    { key: "GP2", constellation: "GP", prn: 2, elevation: 30, azimuth: 20, cn0: null, signalId: "1", signalLabel: "L1 C/A", inUse: false, seenAt: 0 }
  ]);
  assert.equal(sectors[0].visibleCount, 2);
  assert.equal(sectors[0].trackedCount, 1);
  assert.equal(sectors[0].avgCn0, 42);
});

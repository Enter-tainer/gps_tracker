import AGNSSDataFetcher, { type EpoManifest } from "./AgnssDataFetcher";
import { getBrowserLocation, type GeoData } from "./CasicAgnssProcessor";
import type { EpoProfile } from "../../types/ble";

export const EPO_RECORD_BYTES = 72;

export type EpoConstellationCode = "G" | "R" | "E" | "C";

export type PreparedEpoUpload = {
  profile: EpoProfile;
  profileCode: number;
  payload: Uint8Array;
  recordCount: number;
  setsBySystem: Record<EpoConstellationCode, number>;
  manifest: EpoManifest;
  refUtcSec: number;
  geo: GeoData;
};

export function constellationOf(svid: number): EpoConstellationCode | null {
  if (svid === 0 || svid === 254 || svid === 255) return null;
  if (svid >= 1 && svid <= 32) return "G";
  if (svid >= 65 && svid <= 88) return "R";
  if (svid >= 101 && svid <= 136) return "E";
  if (svid >= 190 && svid <= 253) return "C";
  throw new Error(`Unknown EPO SVID: ${svid}`);
}

export function validateEpoRecord(
  view: DataView,
  offset: number
): { svid: number; hour: number; constellation: EpoConstellationCode | null } {
  let xor = 0;
  for (let w = 0; w < 17; w++) {
    xor = (xor ^ view.getUint32(offset + w * 4, true)) >>> 0;
  }
  const stored = view.getUint32(offset + 68, true);
  if (xor !== stored) {
    throw new Error(
      `EPO record checksum mismatch at offset ${offset}: computed 0x${xor.toString(16)}, stored 0x${stored.toString(16)}`
    );
  }
  const w0 = view.getUint32(offset, true);
  const svid = w0 >>> 24;
  const hour = w0 & 0xffffff;
  return { svid, hour, constellation: constellationOf(svid) };
}

function collectValidSlices(
  rawData: Uint8Array,
  startOffset: number,
  byteLength: number,
  maxHoursPerSystem?: Map<EpoConstellationCode, Set<number>>,
  hourLimit = Infinity
): Uint8Array[] {
  const end = Math.min(rawData.byteLength, startOffset + byteLength);
  const view = new DataView(rawData.buffer, rawData.byteOffset, rawData.byteLength);
  const slices: Uint8Array[] = [];

  for (let off = startOffset; off + EPO_RECORD_BYTES <= end; off += EPO_RECORD_BYTES) {
    const rec = validateEpoRecord(view, off);
    if (!rec.constellation) {
      continue;
    }
    if (maxHoursPerSystem && Number.isFinite(hourLimit)) {
      let seen = maxHoursPerSystem.get(rec.constellation);
      if (!seen) {
        seen = new Set<number>();
        maxHoursPerSystem.set(rec.constellation, seen);
      }
      if (!seen.has(rec.hour)) {
        if (seen.size >= hourLimit) {
          continue;
        }
        seen.add(rec.hour);
      }
    }
    slices.push(rawData.subarray(off, off + EPO_RECORD_BYTES));
  }
  return slices;
}

export function selectEpoProfile(
  rawData: Uint8Array,
  manifest: EpoManifest,
  profile: EpoProfile
): {
  payload: Uint8Array;
  recordCount: number;
  setsBySystem: Record<EpoConstellationCode, number>;
} {
  if (rawData.byteLength === 0 || rawData.byteLength % EPO_RECORD_BYTES !== 0) {
    throw new Error(`Invalid EPO data length: ${rawData.byteLength}`);
  }

  let selectedSlices: Uint8Array[] = [];
  const setsLimit3d = 12; // 12 * 6h = 3 days

  if (profile === "14d") {
    selectedSlices = collectValidSlices(rawData, 0, rawData.byteLength);
  } else {
    const sources = Array.isArray(manifest.sources) ? manifest.sources : [];
    const gr31 = sources.find((s) => s.name === "EPO_GR_3_1.DAT");
    const gal7 = sources.find((s) => s.name === "EPO_GAL_7.DAT");
    const bds3 = sources.find((s) => s.name === "EPO_BDS_3.DAT");

    if (gr31 && gal7 && bds3) {
      const galHours = new Map<EpoConstellationCode, Set<number>>();
      selectedSlices.push(
        ...collectValidSlices(rawData, gr31.offset, gr31.bytes),
        ...collectValidSlices(rawData, gal7.offset, gal7.bytes, galHours, setsLimit3d),
        ...collectValidSlices(rawData, bds3.offset, bds3.bytes)
      );
    } else {
      const seenHours = new Map<EpoConstellationCode, Set<number>>();
      selectedSlices = collectValidSlices(rawData, 0, rawData.byteLength, seenHours, setsLimit3d);
    }
  }

  const payload = new Uint8Array(selectedSlices.length * EPO_RECORD_BYTES);
  const hourSets: Record<EpoConstellationCode, Set<number>> = {
    G: new Set<number>(),
    R: new Set<number>(),
    E: new Set<number>(),
    C: new Set<number>()
  };

  for (let i = 0; i < selectedSlices.length; i++) {
    const slice = selectedSlices[i];
    payload.set(slice, i * EPO_RECORD_BYTES);
    const view = new DataView(slice.buffer, slice.byteOffset, slice.byteLength);
    const w0 = view.getUint32(0, true);
    const sys = constellationOf(w0 >>> 24);
    if (sys) {
      hourSets[sys].add(w0 & 0xffffff);
    }
  }

  return {
    payload,
    recordCount: selectedSlices.length,
    setsBySystem: {
      G: hourSets.G.size,
      R: hourSets.R.size,
      E: hourSets.E.size,
      C: hourSets.C.size
    }
  };
}

export async function prepareLc76gEpoUpload(profile: EpoProfile): Promise<PreparedEpoUpload> {
  const fetcher = new AGNSSDataFetcher();
  const [geo, bundle] = await Promise.all([
    getBrowserLocation().catch(() => ({ hasPosition: false, latitude: 0, longitude: 0 })),
    fetcher.fetchEpoBundle()
  ]);

  const { payload, recordCount, setsBySystem } = selectEpoProfile(
    bundle.data,
    bundle.manifest,
    profile
  );

  if (recordCount === 0) {
    throw new Error("No valid EPO records selected from /api/epo");
  }

  return {
    profile,
    profileCode: profile === "3d" ? 1 : 0,
    payload,
    recordCount,
    setsBySystem,
    manifest: bundle.manifest,
    refUtcSec: Math.floor(Date.now() / 1000),
    geo
  };
}

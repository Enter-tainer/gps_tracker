import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  BookmarkCheck,
  BookmarkPlus,
  ChevronDown,
  ChevronUp,
  Compass,
  Copy,
  Crosshair,
  Download,
  Gauge,
  Pause,
  Play,
  RadioTower,
  RotateCcw,
  Satellite,
  Terminal,
  Timer
} from "lucide-react";

import { CONSTANTS } from "../constants.ts";
import type { Logger } from "../hooks/useLogger.ts";
import type { createBleService } from "../services/bleService.ts";
import {
  CONSTELLATIONS,
  CONSTELLATION_ORDER,
  computeDriftStats,
  computeSectorSignals,
  fixQualityLabel,
  parseNmeaLine,
  type ConstellationId,
  type GgaFix,
  type GsaDop,
  type PositionSample,
  type PqtmEpe,
  type RmcFix,
  type SatRecord
} from "../services/nmeaParser.ts";
import type { SysInfo } from "../types/ble.ts";
import { Card } from "./ui/card.tsx";

type BleService = ReturnType<typeof createBleService>;

type TrendSample = {
  t: number;
  highCn0: number | null;
  meanCn0: number | null;
  tracked: number;
  epe2dM: number | null;
  hdop: number | null;
};

type BaselineSnapshot = {
  label: string;
  savedAt: number;
  highCn0: number;
  meanCn0: number;
  tracked: number;
  epe2dM: number | null;
};

type SortMode = "cn0" | "constellation" | "elevation";

const SAT_STALE_MS = 6500;
const TREND_WINDOW = 90;
const DRIFT_WINDOW = 120;
const RAW_LOG_LIMIT = 120;
const DEFAULT_MASK = CONSTANTS.NMEA_MASK.DEFAULT;

function cn0Color(cn0: number | null): string {
  if (cn0 === null || cn0 <= 0) return "#94a3b8";
  if (cn0 >= 40) return "#10b981";
  if (cn0 >= 30) return "#f59e0b";
  return "#ef4444";
}

function formatUtc(raw: string | undefined): string {
  if (!raw || raw.length < 6) return "—";
  return `${raw.slice(0, 2)}:${raw.slice(2, 4)}:${raw.slice(4, 6)} UTC`;
}

function formatDelta(delta: number, unit: string, invertGood = false): { text: string; cls: string } {
  const sign = delta > 0 ? "+" : "";
  const good = invertGood ? delta <= 0 : delta >= 0;
  return {
    text: `${sign}${delta.toFixed(1)}${unit}`,
    cls: Math.abs(delta) < 0.2
      ? "text-muted-foreground"
      : good
        ? "text-emerald-600 dark:text-emerald-400"
        : "text-rose-600 dark:text-rose-400"
  };
}

/** Draw a constellation-specific SVG marker centered at (x, y). */
function SatShape({
  shape,
  x,
  y,
  r,
  fill,
  stroke,
  dashed,
  selected
}: {
  shape: "circle" | "diamond" | "square" | "triangle" | "hex" | "cross";
  x: number;
  y: number;
  r: number;
  fill: string;
  stroke: string;
  dashed: boolean;
  selected: boolean;
}) {
  const sw = selected ? 2.2 : dashed ? 1.3 : 1.1;
  const dash = dashed ? "2 1.6" : undefined;
  const opacity = dashed ? 0.65 : 0.92;
  switch (shape) {
    case "circle":
      return (
        <circle
          cx={x}
          cy={y}
          r={r}
          fill={fill}
          fillOpacity={opacity}
          stroke={stroke}
          strokeWidth={sw}
          strokeDasharray={dash}
        />
      );
    case "diamond": {
      const d = r * 1.25;
      const pts = `${x},${y - d} ${x + d},${y} ${x},${y + d} ${x - d},${y}`;
      return (
        <polygon
          points={pts}
          fill={fill}
          fillOpacity={opacity}
          stroke={stroke}
          strokeWidth={sw}
          strokeDasharray={dash}
        />
      );
    }
    case "square": {
      const s = r * 1.75;
      return (
        <rect
          x={x - s / 2}
          y={y - s / 2}
          width={s}
          height={s}
          rx={1.2}
          fill={fill}
          fillOpacity={opacity}
          stroke={stroke}
          strokeWidth={sw}
          strokeDasharray={dash}
        />
      );
    }
    case "triangle": {
      const h = r * 1.25;
      const w = r * 1.15;
      const pts = `${x},${y - h} ${x + w},${y + h * 0.85} ${x - w},${y + h * 0.85}`;
      return (
        <polygon
          points={pts}
          fill={fill}
          fillOpacity={opacity}
          stroke={stroke}
          strokeWidth={sw}
          strokeDasharray={dash}
        />
      );
    }
    case "hex": {
      const pts = Array.from({ length: 6 }, (_, i) => {
        const a = ((i * 60 - 30) * Math.PI) / 180;
        return `${x + r * 1.15 * Math.cos(a)},${y + r * 1.15 * Math.sin(a)}`;
      }).join(" ");
      return (
        <polygon
          points={pts}
          fill={fill}
          fillOpacity={opacity}
          stroke={stroke}
          strokeWidth={sw}
          strokeDasharray={dash}
        />
      );
    }
    case "cross": {
      const d = r * 1.1;
      return (
        <g opacity={opacity}>
          <circle cx={x} cy={y} r={r * 0.9} fill={fill} stroke={stroke} strokeWidth={sw} strokeDasharray={dash} />
          <line x1={x - d} y1={y} x2={x + d} y2={y} stroke={stroke} strokeWidth={1.1} />
          <line x1={x} y1={y - d} x2={x} y2={y + d} stroke={stroke} strokeWidth={1.1} />
        </g>
      );
    }
  }
}

/** Polar wedge path for azimuth-sector backdrop (0° = North, clockwise). */
function polarWedgePath(cx: number, cy: number, r: number, startDeg: number, endDeg: number): string {
  const a0 = ((startDeg - 90) * Math.PI) / 180;
  const a1 = ((endDeg - 90) * Math.PI) / 180;
  const x0 = cx + r * Math.cos(a0);
  const y0 = cy + r * Math.sin(a0);
  const x1 = cx + r * Math.cos(a1);
  const y1 = cy + r * Math.sin(a1);
  return `M ${cx} ${cy} L ${x0.toFixed(1)} ${y0.toFixed(1)} A ${r} ${r} 0 0 1 ${x1.toFixed(1)} ${y1.toFixed(1)} Z`;
}

/** Compact responsive SVG line chart for 90s real-time signal / accuracy trends. */
function MiniSparkline({
  series,
  minY,
  maxY,
  refY,
  unit,
  emptyLabel
}: {
  series: Array<{
    label: string;
    color: string;
    values: Array<number | null>;
  }>;
  minY: number;
  maxY: number;
  refY?: number | null;
  unit: string;
  emptyLabel: string;
}) {
  const W = 320;
  const H = 88;
  const padL = 28;
  const padR = 8;
  const padT = 8;
  const padB = 14;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;

  const hasAny = series.some((s) => s.values.some((v) => v !== null));
  if (!hasAny) {
    return (
      <div className="flex h-[88px] items-center justify-center rounded-md border border-dashed border-border/70 text-[11px] text-muted-foreground">
        {emptyLabel}
      </div>
    );
  }

  const clampY = (v: number) => {
    const ratio = (v - minY) / Math.max(0.001, maxY - minY);
    return padT + plotH * (1 - Math.max(0, Math.min(1, ratio)));
  };

  const buildPath = (vals: Array<number | null>) => {
    const n = Math.max(2, vals.length);
    let d = "";
    let penDown = false;
    for (let i = 0; i < vals.length; i += 1) {
      const v = vals[i];
      if (v === null) {
        penDown = false;
        continue;
      }
      const x = padL + (i / (n - 1)) * plotW;
      const y = clampY(v);
      d += `${penDown ? "L" : "M"} ${x.toFixed(1)} ${y.toFixed(1)} `;
      penDown = true;
    }
    return d.trim();
  };

  const midY = (minY + maxY) / 2;

  return (
    <svg viewBox={`0 0 ${W} ${H}`} className="h-[92px] w-full select-none">
      {[minY, midY, maxY].map((tick) => {
        const y = clampY(tick);
        return (
          <g key={tick}>
            <line
              x1={padL}
              y1={y}
              x2={W - padR}
              y2={y}
              stroke="currentColor"
              className="text-border/50"
              strokeDasharray="2 2"
            />
            <text x={padL - 4} y={y + 3} textAnchor="end" className="fill-muted-foreground text-[8px]">
              {tick >= 10 ? Math.round(tick) : tick.toFixed(1)}
            </text>
          </g>
        );
      })}
      {refY !== undefined && refY !== null && refY >= minY && refY <= maxY && (
        <line
          x1={padL}
          y1={clampY(refY)}
          x2={W - padR}
          y2={clampY(refY)}
          stroke="#6366f1"
          strokeWidth={1.1}
          strokeDasharray="4 3"
        />
      )}
      {series.map((s) => {
        const d = buildPath(s.values);
        if (!d) return null;
        return (
          <path
            key={s.label}
            d={d}
            fill="none"
            stroke={s.color}
            strokeWidth={1.7}
            strokeLinejoin="round"
            strokeLinecap="round"
          />
        );
      })}
      <text x={W - padR} y={H - 2} textAnchor="end" className="fill-muted-foreground text-[8px]">
        单位: {unit} · 最近 {TREND_WINDOW}s
      </text>
    </svg>
  );
}

type AntennaPanelProps = {
  bleService: BleService | null;
  isConnected: boolean;
  sysInfo: SysInfo | null;
  logger: Logger;
};

export function AntennaPanel({ bleService, isConnected, sysInfo, logger }: AntennaPanelProps) {
  const [wakeActive, setWakeActive] = useState(false);
  const [wakeRemainingS, setWakeRemainingS] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [seconds, setSeconds] = useState(120);

  // Live parsed GNSS state
  const [sats, setSats] = useState<Record<string, SatRecord>>({});
  const [gga, setGga] = useState<GgaFix | null>(null);
  const [rmc, setRmc] = useState<RmcFix | null>(null);
  const [gsaByConst, setGsaByConst] = useState<Record<string, GsaDop>>({});
  const [epe, setEpe] = useState<PqtmEpe | null>(null);
  const [frames, setFrames] = useState(0);
  const [lastLineAt, setLastLineAt] = useState<number | null>(null);

  // History, drift, baseline, TTFF
  const [trends, setTrends] = useState<TrendSample[]>([]);
  const [posSamples, setPosSamples] = useState<PositionSample[]>([]);
  const [lockedOrigin, setLockedOrigin] = useState<{ lat: number; lon: number } | null>(null);
  const [baseline, setBaseline] = useState<BaselineSnapshot | null>(null);
  const [ttffStartMs, setTtffStartMs] = useState<number | null>(null);
  const [ttffDoneS, setTtffDoneS] = useState<number | null>(null);

  // UI view controls
  const [filterConst, setFilterConst] = useState<ConstellationId | "ALL">("ALL");
  const [selectedSatKey, setSelectedSatKey] = useState<string | null>(null);
  const [showSectorRadar, setShowSectorRadar] = useState(true);
  const [showEpeRing, setShowEpeRing] = useState(false);
  const [showUntracked, setShowUntracked] = useState(true);
  const [sortMode, setSortMode] = useState<SortMode>("cn0");
  const [rawOpen, setRawOpen] = useState(false);
  const [rawPaused, setRawPaused] = useState(false);
  const [rawFilter, setRawFilter] = useState<"ALL" | "GSV" | "GGA" | "RMC" | "EPE">("ALL");
  const [rawLines, setRawLines] = useState<string[]>([]);
  const [, setTick] = useState(0);

  const wakeActiveRef = useRef(false);
  const rawPausedRef = useRef(false);
  const recordedLinesRef = useRef<string[]>([]);
  const latestSatsRef = useRef<Record<string, SatRecord>>({});
  const latestGgaRef = useRef<GgaFix | null>(null);
  const latestEpeRef = useRef<PqtmEpe | null>(null);
  const ttffStartRef = useRef<number | null>(null);
  const ttffDoneRef = useRef<number | null>(null);

  const supported = bleService?.hasNmeaStream() ?? false;
  const gpsSleeping = sysInfo?.gpsState === 2;

  useEffect(() => {
    wakeActiveRef.current = wakeActive;
  }, [wakeActive]);
  useEffect(() => {
    rawPausedRef.current = rawPaused;
  }, [rawPaused]);
  useEffect(() => {
    latestSatsRef.current = sats;
  }, [sats]);
  useEffect(() => {
    latestGgaRef.current = gga;
  }, [gga]);
  useEffect(() => {
    latestEpeRef.current = epe;
  }, [epe]);
  useEffect(() => {
    ttffStartRef.current = ttffStartMs;
  }, [ttffStartMs]);
  useEffect(() => {
    ttffDoneRef.current = ttffDoneS;
  }, [ttffDoneS]);

  // 1 Hz housekeeping: prune stale sats, sample trend timeline, tick wake countdown.
  useEffect(() => {
    const timer = window.setInterval(() => {
      const now = Date.now();
      setSats((prev) => {
        const next: Record<string, SatRecord> = {};
        let changed = false;
        for (const [key, sat] of Object.entries(prev)) {
          if (now - sat.seenAt <= SAT_STALE_MS) {
            next[key] = sat;
          } else {
            changed = true;
          }
        }
        return changed ? next : prev;
      });

      const curSats = Object.values(latestSatsRef.current).filter(
        (s) => now - s.seenAt <= SAT_STALE_MS
      );
      const tracked = curSats.filter((s) => s.cn0 !== null && s.cn0 > 0);
      const high = tracked.filter((s) => (s.elevation ?? 0) >= 45);
      const curGga = latestGgaRef.current;
      const curEpe = latestEpeRef.current;
      const ggaFresh = curGga && now - curGga.seenAt <= SAT_STALE_MS ? curGga : null;
      const epeFresh = curEpe && now - curEpe.seenAt <= SAT_STALE_MS ? curEpe : null;

      if (curSats.length > 0 || ggaFresh || epeFresh) {
        const sample: TrendSample = {
          t: now,
          highCn0: high.length ? high.reduce((a, s) => a + (s.cn0 ?? 0), 0) / high.length : null,
          meanCn0: tracked.length ? tracked.reduce((a, s) => a + (s.cn0 ?? 0), 0) / tracked.length : null,
          tracked: tracked.length,
          epe2dM: epeFresh?.epe2dM ?? null,
          hdop: ggaFresh?.hdop ?? null
        };
        setTrends((prev) => [...prev.slice(-(TREND_WINDOW - 1)), sample]);
      }

      setWakeRemainingS((rem) => (rem > 1 ? rem - 1 : 0));
      setTick((n) => n + 1);
    }, 1000);
    return () => window.clearInterval(timer);
  }, []);

  // Subscribe to passive/active NMEA stream immediately when connected.
  useEffect(() => {
    if (!bleService || !isConnected) return undefined;
    const unsubscribe = bleService.onNmeaStream((line) => {
      const now = Date.now();
      setLastLineAt(now);
      setFrames((n) => n + 1);

      // Keep rolling export buffer (up to 4000 lines, ~250 KB max).
      if (recordedLinesRef.current.length >= 4000) {
        recordedLinesRef.current.shift();
      }
      recordedLinesRef.current.push(line);

      if (!rawPausedRef.current) {
        setRawLines((prev) => [...prev.slice(-(RAW_LOG_LIMIT - 1)), line]);
      }

      const ev = parseNmeaLine(line, now);
      if (!ev) return;

      if (ev.kind === "GSV") {
        setSats((prev) => {
          const next = { ...prev };
          for (const sat of ev.sats) {
            const existing = prev[sat.key];
            next[sat.key] = {
              ...sat,
              inUse: existing?.inUse ?? false
            };
          }
          return next;
        });
      } else if (ev.kind === "GGA") {
        setGga(ev.data);
        if (ev.data.fixQuality > 0 && ev.data.latitude !== null && ev.data.longitude !== null) {
          if (ttffStartRef.current !== null && ttffDoneRef.current === null) {
            setTtffDoneS((now - ttffStartRef.current) / 1000);
          }
          const epeNow = latestEpeRef.current;
          const epe2dM = epeNow && now - epeNow.seenAt <= SAT_STALE_MS ? epeNow.epe2dM : null;
          setPosSamples((prev) => [
            ...prev.slice(-(DRIFT_WINDOW - 1)),
            {
              lat: ev.data.latitude!,
              lon: ev.data.longitude!,
              altM: ev.data.altitudeM,
              epe2dM,
              t: now
            }
          ]);
        }
      } else if (ev.kind === "RMC") {
        setRmc(ev.data);
      } else if (ev.kind === "GSA") {
        const key = ev.data.constellation ?? "GN";
        setGsaByConst((prev) => ({ ...prev, [key]: ev.data }));
        if (ev.data.activePrns.length > 0) {
          const activeSet = new Set(ev.data.activePrns);
          setSats((prev) => {
            const next = { ...prev };
            for (const [k, sat] of Object.entries(prev)) {
              if (!ev.data.constellation || sat.constellation === ev.data.constellation) {
                next[k] = { ...sat, inUse: activeSet.has(sat.prn) };
              }
            }
            return next;
          });
        }
      } else if (ev.kind === "PQTMEPE") {
        setEpe(ev.data);
      }
    });
    return unsubscribe;
  }, [bleService, isConnected]);

  // Reset dashboard state on disconnect.
  useEffect(() => {
    if (!isConnected) {
      setWakeActive(false);
      setWakeRemainingS(0);
      setSats({});
      setGga(null);
      setRmc(null);
      setGsaByConst({});
      setEpe(null);
      setFrames(0);
      setLastLineAt(null);
      setTrends([]);
      setPosSamples([]);
      setLockedOrigin(null);
      setTtffStartMs(null);
      setTtffDoneS(null);
      setRawLines([]);
      recordedLinesRef.current = [];
    }
  }, [isConnected]);

  const stopWake = useCallback(async () => {
    setWakeActive(false);
    setWakeRemainingS(0);
    if (!bleService || !bleService.isConnected()) return;
    try {
      await bleService.setTelemetry({
        sysinfoIntervalDs: 10,
        nmeaMask: DEFAULT_MASK,
        nmeaWakeS: 0
      });
      logger.log("已取消强制唤醒，恢复被动转发模式。");
    } catch {
      // Ignore late stop error.
    }
  }, [bleService, logger]);

  // Leaving the tab releases any forced wake lease while keeping passive mode armed.
  useEffect(
    () => () => {
      if (wakeActiveRef.current && bleService?.isConnected()) {
        void bleService.setTelemetry({
          sysinfoIntervalDs: 10,
          nmeaMask: DEFAULT_MASK,
          nmeaWakeS: 0
        });
      }
    },
    [bleService]
  );

  const startWake = useCallback(async () => {
    if (!bleService || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await bleService.setTelemetry({
        sysinfoIntervalDs: 10,
        nmeaMask: DEFAULT_MASK,
        nmeaWakeS: seconds
      });
      setWakeActive(res.wakeActive);
      setWakeRemainingS(res.wakeActive ? seconds : 0);
      // Start TTFF stopwatch if GPS doesn't currently have a fix.
      if (!latestGgaRef.current || latestGgaRef.current.fixQuality === 0) {
        setTtffStartMs(Date.now());
        setTtffDoneS(null);
      }
      logger.success(`已强制唤醒 GPS：${seconds}s 窗口，掩码 0x${res.nmeaMask.toString(16)}`);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }, [bleService, busy, logger, seconds]);

  useEffect(() => {
    if (!wakeActive) return undefined;
    const timer = window.setTimeout(() => {
      setWakeActive(false);
      setWakeRemainingS(0);
      logger.log("强制唤醒窗口已结束，恢复被动转发模式。");
    }, seconds * 1000 + 1000);
    return () => window.clearTimeout(timer);
  }, [wakeActive, seconds, logger]);

  // Derived satellite collections & stats
  const allSats = useMemo(() => Object.values(sats), [sats]);

  const filteredSats = useMemo(() => {
    const base =
      filterConst === "ALL" ? allSats : allSats.filter((s) => s.constellation === filterConst);
    return [...base].sort((a, b) => {
      if (sortMode === "constellation") {
        const ci = CONSTELLATION_ORDER.indexOf(a.constellation) - CONSTELLATION_ORDER.indexOf(b.constellation);
        if (ci !== 0) return ci;
        return (b.cn0 ?? -1) - (a.cn0 ?? -1) || a.prn - b.prn;
      }
      if (sortMode === "elevation") {
        return (b.elevation ?? -1) - (a.elevation ?? -1) || (b.cn0 ?? -1) - (a.cn0 ?? -1);
      }
      return (b.cn0 ?? -1) - (a.cn0 ?? -1) || (b.elevation ?? -1) - (a.elevation ?? -1) || a.prn - b.prn;
    });
  }, [allSats, filterConst, sortMode]);

  const barSats = useMemo(
    () => (showUntracked ? filteredSats : filteredSats.filter((s) => s.cn0 !== null && s.cn0 > 0)),
    [filteredSats, showUntracked]
  );

  const stats = useMemo(() => {
    const tracked = allSats.filter((s) => s.cn0 !== null && s.cn0 > 0);
    const high = tracked.filter((s) => (s.elevation ?? 0) >= 45);
    const mean = tracked.length ? tracked.reduce((s, x) => s + (x.cn0 ?? 0), 0) / tracked.length : 0;
    const highMean = high.length ? high.reduce((s, x) => s + (x.cn0 ?? 0), 0) / high.length : 0;
    const maxCn0 = tracked.reduce((m, x) => Math.max(m, x.cn0 ?? 0), 0);
    const perConst = CONSTELLATION_ORDER.map((id) => {
      const group = allSats.filter((s) => s.constellation === id);
      const t = group.filter((s) => s.cn0 !== null && s.cn0 > 0);
      return {
        id,
        visible: group.length,
        tracked: t.length,
        mean: t.length ? t.reduce((s, x) => s + (x.cn0 ?? 0), 0) / t.length : 0
      };
    }).filter((entry) => entry.visible > 0);
    return {
      visibleCount: allSats.length,
      trackedCount: tracked.length,
      highCount: high.length,
      mean,
      highMean,
      maxCn0,
      perConst
    };
  }, [allSats]);

  const sectors = useMemo(() => computeSectorSignals(filteredSats, 12), [filteredSats]);
  const drift = useMemo(
    () => computeDriftStats(posSamples, lockedOrigin, showEpeRing),
    [posSamples, lockedOrigin, showEpeRing]
  );

  const selectedSat = useMemo(
    () => (selectedSatKey ? sats[selectedSatKey] ?? null : null),
    [sats, selectedSatKey]
  );

  // Merge latest GSA DOP if present
  const dop = useMemo(() => {
    const entries = Object.values(gsaByConst);
    if (entries.length === 0) return null;
    entries.sort((a, b) => b.seenAt - a.seenAt);
    return entries[0];
  }, [gsaByConst]);

  const nowMs = Date.now();
  const isReceiving = lastLineAt !== null && nowMs - lastLineAt <= SAT_STALE_MS;
  const freshGga = gga && nowMs - gga.seenAt <= SAT_STALE_MS ? gga : null;
  const freshRmc = rmc && nowMs - rmc.seenAt <= SAT_STALE_MS ? rmc : null;
  const freshEpe = epe && nowMs - epe.seenAt <= SAT_STALE_MS ? epe : null;

  const usedCount = freshGga?.usedSats ?? (sysInfo?.satellites ?? 0);
  const fixQuality = freshGga?.fixQuality ?? (sysInfo?.locationValid ? 1 : 0);
  const liveLat = freshGga?.latitude ?? freshRmc?.latitude ?? (sysInfo?.locationValid ? sysInfo.latitude : null);
  const liveLon = freshGga?.longitude ?? freshRmc?.longitude ?? (sysInfo?.locationValid ? sysInfo.longitude : null);
  const liveAltM = freshGga?.altitudeM ?? (sysInfo?.locationValid ? sysInfo.altitude : null);
  const liveSpeedKmh = freshRmc?.speedKmh ?? (sysInfo?.locationValid ? sysInfo.speed * 3.6 : null);
  const liveCourse = freshRmc?.courseDeg ?? (sysInfo?.locationValid ? sysInfo.course : null);
  const liveHdop = freshGga?.hdop ?? dop?.hdop ?? (sysInfo?.hdop && sysInfo.hdop > 0 ? sysInfo.hdop : null);

  const ttffLiveS =
    ttffDoneS !== null
      ? ttffDoneS
      : ttffStartMs !== null && wakeActive
        ? (nowMs - ttffStartMs) / 1000
        : null;

  const handleToggleBaseline = useCallback(() => {
    if (baseline) {
      setBaseline(null);
      return;
    }
    if (stats.trackedCount === 0) return;
    setBaseline({
      label: `基线 ${new Date().toLocaleTimeString()}`,
      savedAt: Date.now(),
      highCn0: stats.highCount > 0 ? stats.highMean : stats.mean,
      meanCn0: stats.mean,
      tracked: stats.trackedCount,
      epe2dM: freshEpe?.epe2dM ?? null
    });
    logger.success(
      `已保存信号基线：高仰角 ${(stats.highCount > 0 ? stats.highMean : stats.mean).toFixed(1)} dB-Hz，${stats.trackedCount} 颗星`
    );
  }, [baseline, freshEpe, logger, stats]);

  const handleExportNmea = useCallback(() => {
    const lines = recordedLinesRef.current;
    if (lines.length === 0) return;
    const blob = new Blob([lines.join("\r\n") + "\r\n"], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
    a.href = url;
    a.download = `traceveil-nmea-${stamp}.nmea`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    logger.success(`已导出 ${lines.length} 条 NMEA 语句。`);
  }, [logger]);

  const handleCopyCoords = useCallback(() => {
    if (liveLat === null || liveLon === null) return;
    const text = `${liveLat.toFixed(6)}, ${liveLon.toFixed(6)}`;
    void navigator.clipboard?.writeText(text);
    logger.log(`已复制坐标：${text}`);
  }, [liveLat, liveLon, logger]);

  const filteredRawLines = useMemo(() => {
    if (rawFilter === "ALL") return rawLines;
    return rawLines.filter((ln) => {
      if (rawFilter === "EPE") return ln.startsWith("$PQTMEPE,");
      return ln.slice(3, 6) === rawFilter;
    });
  }, [rawFilter, rawLines]);

  const statusText = wakeActive
    ? isReceiving
      ? `强制唤醒 · ${wakeRemainingS}s`
      : `强制唤醒 · 等待星历 (${wakeRemainingS}s)`
    : isReceiving
      ? "被动监听 · 实时"
      : gpsSleeping
        ? "GPS 休眠中"
        : "被动监听 · 等待语句";

  const accuracySeries = useMemo(() => {
    const hasEpe = trends.some((s) => s.epe2dM !== null);
    if (hasEpe) {
      const vals = trends.map((s) => s.epe2dM);
      const maxVal = Math.max(5, ...vals.filter((v): v is number => v !== null));
      return {
        title: "2D 估计误差（EPE）",
        unit: "m",
        minY: 0,
        maxY: Math.ceil(maxVal / 5) * 5,
        series: [{ label: "2D EPE", color: "#0ea5e9", values: vals }]
      };
    }
    const vals = trends.map((s) => s.hdop);
    const maxVal = Math.max(3, ...vals.filter((v): v is number => v !== null));
    return {
      title: "水平精度因子（HDOP）",
      unit: "HDOP",
      minY: 0,
      maxY: Math.min(10, Math.ceil(maxVal)),
      series: [{ label: "HDOP", color: "#0ea5e9", values: vals }]
    };
  }, [trends]);

  if (!isConnected) {
    return (
      <Card className="p-4 text-sm text-muted-foreground">
        连接设备后默认开启被动 NMEA 监听：GPS 醒着时自动呈现天空图、C/N0 柱状图、精度收敛与静止漂移靶心；GPS 休眠时不唤醒、不额外耗电。
      </Card>
    );
  }

  if (!supported) {
    return (
      <Card className="p-4 text-sm text-muted-foreground">
        当前固件不支持 NMEA 透传，请更新到 Mux v2 固件后使用。
      </Card>
    );
  }

  const highDelta =
    baseline && stats.highCount > 0 ? formatDelta(stats.highMean - baseline.highCn0, " dB") : null;
  const meanDelta =
    baseline && stats.trackedCount > 0 ? formatDelta(stats.mean - baseline.meanCn0, " dB") : null;

  return (
    <div className="space-y-3 sm:space-y-4">
      {/* Top Status & Control Strip */}
      <Card className="p-3 sm:p-4">
        <div className="flex flex-col gap-2.5 sm:flex-row sm:flex-wrap sm:items-center">
          <div className="flex flex-wrap items-center gap-2">
            <div className="flex items-center gap-1.5 text-sm font-semibold">
              <Satellite className="h-4 w-4 text-blue-500" />
              <span>GNSS 实时仪表盘</span>
            </div>
            <span
              className={`inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11px] font-medium ${
                isReceiving
                  ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                  : gpsSleeping
                    ? "bg-muted text-muted-foreground"
                    : "bg-amber-500/15 text-amber-700 dark:text-amber-300"
              }`}
            >
              <span
                className={`h-1.5 w-1.5 rounded-full ${
                  isReceiving
                    ? "animate-pulse bg-emerald-500"
                    : gpsSleeping
                      ? "bg-muted-foreground/50"
                      : "bg-amber-500"
                }`}
              />
              {statusText}
            </span>
            <span
              className={`rounded-full px-2 py-0.5 text-[11px] font-medium ${
                fixQuality >= 2
                  ? "bg-cyan-500/15 text-cyan-700 dark:text-cyan-300"
                  : fixQuality === 1
                    ? "bg-blue-500/15 text-blue-700 dark:text-blue-300"
                    : "bg-muted text-muted-foreground"
              }`}
            >
              {dop?.fixType === 3
                ? `3D · ${fixQualityLabel(fixQuality)}`
                : dop?.fixType === 2
                  ? `2D · ${fixQualityLabel(fixQuality)}`
                  : fixQualityLabel(fixQuality)}
            </span>
            {ttffLiveS !== null && (
              <span className="inline-flex items-center gap-1 rounded-full bg-indigo-500/15 px-2 py-0.5 font-mono text-[11px] text-indigo-700 dark:text-indigo-300">
                <Timer className="h-3 w-3" />
                TTFF {ttffLiveS.toFixed(1)}s{ttffDoneS !== null ? " ✓" : "…"}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5 sm:ml-auto">
            <select
              aria-label="唤醒时长"
              value={seconds}
              onChange={(e) => setSeconds(Number(e.target.value))}
              disabled={wakeActive}
              className="h-8 rounded-md border border-border bg-background px-2 text-xs"
            >
              {[60, 120, 300].map((v) => (
                <option key={v} value={v}>
                  {v}s
                </option>
              ))}
            </select>
            <button
              type="button"
              onClick={() => (wakeActive ? void stopWake() : void startWake())}
              disabled={busy}
              className={`h-8 rounded-md px-3 text-xs font-medium transition-colors ${
                wakeActive
                  ? "bg-muted text-foreground hover:bg-muted/70"
                  : "bg-foreground text-background hover:opacity-85"
              } disabled:opacity-50`}
            >
              {busy ? "…" : wakeActive ? "停止唤醒" : "强制唤醒"}
            </button>
            <button
              type="button"
              onClick={handleToggleBaseline}
              disabled={!baseline && stats.trackedCount === 0}
              title={baseline ? "清除对比基线" : "记录当前信号作为 A/B 对比基线"}
              className={`inline-flex h-8 items-center gap-1 rounded-md border px-2.5 text-xs font-medium transition-colors ${
                baseline
                  ? "border-indigo-500/50 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300"
                  : "border-border bg-background text-muted-foreground hover:text-foreground"
              } disabled:opacity-40`}
            >
              {baseline ? <BookmarkCheck className="h-3.5 w-3.5" /> : <BookmarkPlus className="h-3.5 w-3.5" />}
              <span className="hidden sm:inline">{baseline ? "清除基线" : "记基线"}</span>
            </button>
            <button
              type="button"
              onClick={handleExportNmea}
              disabled={frames === 0}
              title="导出录制的 NMEA 原始文件"
              className="inline-flex h-8 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground disabled:opacity-40"
            >
              <Download className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">.nmea</span>
            </button>
          </div>
        </div>

        {gpsSleeping && !wakeActive && (
          <div className="mt-2.5 rounded-md border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
            GPS 当前处于休眠状态（零额外耗电）。晃动设备唤醒后将自动开始接收，或点「强制唤醒」立即开测。
          </div>
        )}

        {error && <div className="mt-2 text-xs text-red-500">{error}</div>}

        {/* Primary Telemetry KPI Strip */}
        <div className="mt-3 grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-5">
          {/* KPI 1: High-Elev C/N0 */}
          <div className="rounded-lg border border-border/60 bg-muted/30 p-2.5">
            <div className="flex items-center justify-between text-[11px] text-muted-foreground">
              <span>高仰角 C/N0 ≥45°</span>
              {highDelta && <span className={`font-mono font-medium ${highDelta.cls}`}>{highDelta.text}</span>}
            </div>
            <div className="mt-0.5 font-mono text-lg font-bold tabular-nums" data-testid="cn0-high">
              {stats.highCount > 0 ? `${stats.highMean.toFixed(1)}` : "—"}
              <span className="ml-1 text-[11px] font-normal text-muted-foreground">dB-Hz</span>
            </div>
            <div className="mt-0.5 flex items-center gap-1.5 font-mono text-[10px] text-muted-foreground tabular-nums">
              <span data-testid="cn0-mean">
                均值 {stats.trackedCount > 0 ? stats.mean.toFixed(1) : "—"}
              </span>
              {meanDelta && <span className={meanDelta.cls}>({meanDelta.text})</span>}
              <span>· 峰值 {stats.maxCn0 > 0 ? stats.maxCn0 : "—"}</span>
            </div>
          </div>

          {/* KPI 2: Satellites 3-stage count */}
          <div className="rounded-lg border border-border/60 bg-muted/30 p-2.5">
            <div className="text-[11px] text-muted-foreground">卫星（解算 / 有信号 / 可见）</div>
            <div className="mt-0.5 font-mono text-lg font-bold tabular-nums" data-testid="cn0-count">
              <span className="text-emerald-600 dark:text-emerald-400">{usedCount}</span>
              <span className="mx-1 text-xs font-normal text-muted-foreground">/</span>
              <span>{stats.trackedCount}</span>
              <span className="mx-1 text-xs font-normal text-muted-foreground">/</span>
              <span className="text-muted-foreground">{stats.visibleCount}</span>
            </div>
            <div className="mt-0.5 text-[10px] text-muted-foreground">
              {stats.perConst.length > 0
                ? `${stats.perConst.length} 星座 · ${stats.highCount} 颗高仰角`
                : "等待 GSV 语句"}
            </div>
          </div>

          {/* KPI 3: Accuracy (EPE / HDOP) */}
          <div className="rounded-lg border border-border/60 bg-muted/30 p-2.5">
            <div className="text-[11px] text-muted-foreground">
              {freshEpe ? "实时精度（EPE 2D）" : "水平精度（HDOP）"}
            </div>
            <div className="mt-0.5 font-mono text-lg font-bold tabular-nums">
              {freshEpe ? (
                <>
                  ±{freshEpe.epe2dM.toFixed(1)}
                  <span className="ml-0.5 text-[11px] font-normal text-muted-foreground">m</span>
                </>
              ) : liveHdop !== null ? (
                liveHdop.toFixed(2)
              ) : (
                "—"
              )}
            </div>
            <div className="mt-0.5 font-mono text-[10px] text-muted-foreground tabular-nums">
              {freshEpe
                ? `3D ±${freshEpe.epe3dM.toFixed(1)}m · HDOP ${liveHdop?.toFixed(2) ?? "—"}`
                : dop
                  ? `P ${dop.pdop?.toFixed(1) ?? "—"} · V ${dop.vdop?.toFixed(1) ?? "—"}`
                  : "v2 自动推送 PQTMEPE"}
            </div>
          </div>

          {/* KPI 4: Position & Altitude */}
          <div className="rounded-lg border border-border/60 bg-muted/30 p-2.5">
            <div className="flex items-center justify-between text-[11px] text-muted-foreground">
              <span>坐标 / 海拔</span>
              {liveLat !== null && liveLon !== null && (
                <button
                  type="button"
                  onClick={handleCopyCoords}
                  className="inline-flex items-center gap-0.5 text-[10px] hover:text-foreground"
                  title="复制经纬度"
                >
                  <Copy className="h-2.5 w-2.5" />
                  复制
                </button>
              )}
            </div>
            <div className="mt-0.5 font-mono text-xs font-semibold leading-tight tabular-nums">
              {liveLat !== null && liveLon !== null ? (
                <>
                  <div>{liveLat.toFixed(6)}°</div>
                  <div>{liveLon.toFixed(6)}°</div>
                </>
              ) : (
                <span className="text-base font-bold text-muted-foreground">—</span>
              )}
            </div>
            <div className="mt-0.5 font-mono text-[10px] text-muted-foreground tabular-nums">
              {liveAltM !== null
                ? `MSL ${liveAltM.toFixed(1)}m${
                    freshGga?.geoidSepM !== null && freshGga?.geoidSepM !== undefined
                      ? ` (G ${freshGga.geoidSepM >= 0 ? "+" : ""}${freshGga.geoidSepM.toFixed(1)})`
                      : ""
                  }`
                : "等待定位"}
            </div>
          </div>

          {/* KPI 5: Speed / Heading / Time */}
          <div className="col-span-2 rounded-lg border border-border/60 bg-muted/30 p-2.5 sm:col-span-1">
            <div className="flex items-center justify-between text-[11px] text-muted-foreground">
              <span>地速 / 航向</span>
              <Compass className="h-3 w-3" />
            </div>
            <div className="mt-0.5 flex items-baseline gap-2 font-mono text-lg font-bold tabular-nums">
              <span>
                {liveSpeedKmh !== null ? liveSpeedKmh.toFixed(1) : "—"}
                <span className="ml-0.5 text-[11px] font-normal text-muted-foreground">km/h</span>
              </span>
              {liveCourse !== null && (
                <span className="text-xs font-medium text-muted-foreground">
                  {Math.round(liveCourse)}°
                </span>
              )}
            </div>
            <div className="mt-0.5 font-mono text-[10px] text-muted-foreground tabular-nums">
              {formatUtc(freshGga?.utcTime || freshRmc?.utcTime)}
            </div>
          </div>
        </div>
      </Card>

      {/* Main Grid: Sky Plot (left) + Live Trends & Drift Bullseye (right) */}
      <div className="grid gap-3 lg:grid-cols-12 sm:gap-4">
        {/* Sky Plot Card */}
        <Card className="p-3 sm:p-4 lg:col-span-6">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 text-sm font-semibold">
              <RadioTower className="h-4 w-4 text-emerald-500" />
              <span>天空图（仰角 / 方位角）</span>
            </div>
            <label className="flex cursor-pointer items-center gap-1.5 text-[11px] text-muted-foreground">
              <input
                type="checkbox"
                checked={showSectorRadar}
                onChange={(e) => setShowSectorRadar(e.target.checked)}
                className="h-3.5 w-3.5 accent-emerald-500"
              />
              方位热力
            </label>
          </div>

          {/* Constellation Filter Pills */}
          <div className="mt-2.5 flex flex-wrap gap-1.5">
            <button
              type="button"
              onClick={() => setFilterConst("ALL")}
              className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium transition-colors ${
                filterConst === "ALL"
                  ? "bg-foreground text-background"
                  : "bg-muted text-muted-foreground hover:text-foreground"
              }`}
            >
              全部 ({stats.trackedCount}/{stats.visibleCount})
            </button>
            {stats.perConst.map((c) => {
              const meta = CONSTELLATIONS[c.id];
              const active = filterConst === c.id;
              return (
                <button
                  key={c.id}
                  type="button"
                  onClick={() => setFilterConst(active ? "ALL" : c.id)}
                  className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium transition-colors ${
                    active
                      ? "bg-foreground text-background"
                      : "bg-muted/70 text-muted-foreground hover:text-foreground"
                  }`}
                >
                  <span className="h-2 w-2 rounded-full" style={{ backgroundColor: meta.color }} />
                  {meta.label} {c.tracked}/{c.visible}
                </button>
              );
            })}
          </div>

          {/* Polar Sky Plot SVG */}
          <div className="mt-2 flex flex-col items-center">
            <svg
              viewBox="0 0 280 280"
              className="w-full max-w-[310px] select-none"
              data-testid="sky-plot"
            >
              {/* Optional 12-sector azimuth signal backdrop */}
              {showSectorRadar &&
                sectors.map((sec) => {
                  if (sec.visibleCount === 0) return null;
                  const fill =
                    sec.avgCn0 === null
                      ? "#94a3b8"
                      : sec.avgCn0 >= 38
                        ? "#10b981"
                        : sec.avgCn0 >= 28
                          ? "#f59e0b"
                          : "#ef4444";
                  const radius = sec.avgCn0 === null ? 36 : Math.min(115, 28 + (sec.avgCn0 / 50) * 87);
                  return (
                    <path
                      key={sec.sectorIdx}
                      d={polarWedgePath(140, 140, radius, sec.startDeg, sec.endDeg)}
                      fill={fill}
                      fillOpacity={sec.avgCn0 === null ? 0.06 : 0.11}
                    />
                  );
                })}

              {/* Elevation grid circles: 0°, 30°, 60° */}
              <circle cx="140" cy="140" r="115" fill="none" stroke="currentColor" className="text-border" />
              <circle
                cx="140"
                cy="140"
                r="76.7"
                fill="none"
                stroke="currentColor"
                strokeDasharray="3 3"
                className="text-border/75"
              />
              <circle
                cx="140"
                cy="140"
                r="38.3"
                fill="none"
                stroke="currentColor"
                strokeDasharray="3 3"
                className="text-border/60"
              />
              {/* Crosshairs & diagonals */}
              <line x1="25" y1="140" x2="255" y2="140" stroke="currentColor" className="text-border/50" />
              <line x1="140" y1="25" x2="140" y2="255" stroke="currentColor" className="text-border/50" />
              <line
                x1="58.7"
                y1="58.7"
                x2="221.3"
                y2="221.3"
                stroke="currentColor"
                className="text-border/25"
              />
              <line
                x1="221.3"
                y1="58.7"
                x2="58.7"
                y2="221.3"
                stroke="currentColor"
                className="text-border/25"
              />

              {/* Elevation & Compass Labels */}
              <text x="140" y="16" textAnchor="middle" className="fill-foreground text-[10px] font-semibold">
                N
              </text>
              <text x="140" y="272" textAnchor="middle" className="fill-muted-foreground text-[10px]">
                S
              </text>
              <text x="14" y="144" textAnchor="middle" className="fill-muted-foreground text-[10px]">
                W
              </text>
              <text x="266" y="144" textAnchor="middle" className="fill-muted-foreground text-[10px]">
                E
              </text>
              <text x="143" y="100" className="fill-muted-foreground/70 text-[8px]">
                60°
              </text>
              <text x="143" y="61" className="fill-muted-foreground/70 text-[8px]">
                30°
              </text>

              {/* Satellite Markers */}
              {filteredSats.map((sat) => {
                if (sat.elevation === null || sat.azimuth === null) return null;
                const r = ((90 - Math.max(0, Math.min(90, sat.elevation))) / 90) * 115;
                const angle = ((sat.azimuth - 90) * Math.PI) / 180;
                const x = 140 + r * Math.cos(angle);
                const y = 140 + r * Math.sin(angle);
                const meta = CONSTELLATIONS[sat.constellation];
                const tracked = sat.cn0 !== null && sat.cn0 > 0;
                const radius = tracked ? 4.2 + Math.min(3.2, (sat.cn0 ?? 0) / 16) : 4.6;
                const isSelected = selectedSatKey === sat.key;

                return (
                  <g
                    key={sat.key}
                    onClick={() => setSelectedSatKey(isSelected ? null : sat.key)}
                    className="cursor-pointer"
                  >
                    {sat.inUse && tracked && (
                      <circle
                        cx={x}
                        cy={y}
                        r={radius + 3.2}
                        fill="none"
                        stroke={meta.color}
                        strokeWidth={1.2}
                        strokeOpacity={0.75}
                      />
                    )}
                    <SatShape
                      shape={meta.shape}
                      x={x}
                      y={y}
                      r={radius}
                      fill={tracked ? cn0Color(sat.cn0) : "transparent"}
                      stroke={isSelected ? "#0f172a" : tracked ? meta.color : meta.color}
                      dashed={!tracked}
                      selected={isSelected}
                    />
                    <text
                      x={x}
                      y={y - radius - 3}
                      textAnchor="middle"
                      className={`text-[8px] font-medium ${
                        tracked ? "fill-foreground" : "fill-muted-foreground/75"
                      }`}
                    >
                      {sat.prn}
                    </text>
                  </g>
                );
              })}
            </svg>

            {/* Selected Satellite Inspector or Legend */}
            {selectedSat ? (
              <div className="mt-2 flex w-full flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/40 px-2.5 py-1.5 text-[11px]">
                <span className="font-semibold">
                  {CONSTELLATIONS[selectedSat.constellation].label} PRN {selectedSat.prn}
                  {selectedSat.signalLabel ? ` · ${selectedSat.signalLabel}` : ""}
                </span>
                <span className="font-mono text-muted-foreground">
                  仰角 {selectedSat.elevation ?? "—"}° · 方位 {selectedSat.azimuth ?? "—"}° ·{" "}
                  <strong className="text-foreground">
                    {selectedSat.cn0 !== null ? `${selectedSat.cn0} dB-Hz` : "未锁定"}
                  </strong>
                  {selectedSat.inUse ? " · 参与解算" : ""}
                </span>
              </div>
            ) : (
              <div className="mt-2 flex flex-wrap items-center justify-center gap-x-3 gap-y-1 text-[10px] text-muted-foreground">
                <span className="inline-flex items-center gap-1">
                  <span className="h-2 w-2 rounded-full bg-emerald-500" /> ≥40 强
                </span>
                <span className="inline-flex items-center gap-1">
                  <span className="h-2 w-2 rounded-full bg-amber-500" /> 30–39 良
                </span>
                <span className="inline-flex items-center gap-1">
                  <span className="h-2 w-2 rounded-full bg-red-500" /> &lt;30 弱
                </span>
                <span className="inline-flex items-center gap-1">
                  <span className="h-2.5 w-2.5 rounded-full border border-dashed border-muted-foreground" />
                  可见未锁定（被遮挡）
                </span>
              </div>
            )}
          </div>
        </Card>

        {/* Right Column: Live Trends + Static Drift Bullseye */}
        <div className="flex flex-col gap-3 sm:gap-4 lg:col-span-6">
          {/* Live Trends Card */}
          <Card className="p-3 sm:p-4">
            <div className="mb-2 flex items-center justify-between">
              <div className="flex items-center gap-1.5 text-sm font-semibold">
                <Gauge className="h-4 w-4 text-blue-500" />
                <span>实时信号与精度曲线</span>
              </div>
              <span className="font-mono text-[10px] text-muted-foreground">
                {trends.length}s 采样
              </span>
            </div>

            <div className="space-y-3">
              <div>
                <div className="mb-1 flex flex-wrap items-center gap-3 text-[11px] text-muted-foreground">
                  <span className="inline-flex items-center gap-1">
                    <span className="h-1.5 w-3 rounded-full bg-emerald-500" /> 高仰角 C/N0
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span className="h-1.5 w-3 rounded-full bg-amber-500" /> 全星均值
                  </span>
                  {baseline && (
                    <span className="inline-flex items-center gap-1 text-indigo-600 dark:text-indigo-400">
                      <span className="h-0.5 w-3 border-t border-dashed border-indigo-500" /> 基线{" "}
                      {baseline.highCn0.toFixed(1)}
                    </span>
                  )}
                </div>
                <MiniSparkline
                  series={[
                    { label: "高仰角", color: "#10b981", values: trends.map((s) => s.highCn0) },
                    { label: "均值", color: "#f59e0b", values: trends.map((s) => s.meanCn0) }
                  ]}
                  minY={10}
                  maxY={55}
                  refY={baseline?.highCn0 ?? null}
                  unit="dB-Hz"
                  emptyLabel="等待信号数据绘制曲线…"
                />
              </div>

              <div>
                <div className="mb-1 flex items-center justify-between text-[11px] text-muted-foreground">
                  <span className="inline-flex items-center gap-1">
                    <span className="h-1.5 w-3 rounded-full bg-sky-500" /> {accuracySeries.title}
                  </span>
                  {freshEpe && (
                    <span className="font-mono text-[10px]">
                      N {freshEpe.northM.toFixed(1)}m · E {freshEpe.eastM.toFixed(1)}m · D{" "}
                      {freshEpe.downM.toFixed(1)}m
                    </span>
                  )}
                </div>
                <MiniSparkline
                  series={accuracySeries.series}
                  minY={accuracySeries.minY}
                  maxY={accuracySeries.maxY}
                  unit={accuracySeries.unit}
                  emptyLabel="等待定位后绘制精度收敛曲线…"
                />
              </div>
            </div>
          </Card>

          {/* Static Drift Bullseye Target Card */}
          <Card className="p-3 sm:p-4">
            <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-sm font-semibold">
                <Crosshair className="h-4 w-4 text-cyan-500" />
                <span>相对均值漂移（短期抖动）</span>
              </div>
              <div className="flex items-center gap-2">
                {freshEpe && (
                  <label className="flex cursor-pointer items-center gap-1 text-[11px] text-muted-foreground">
                    <input
                      type="checkbox"
                      checked={showEpeRing}
                      onChange={(e) => setShowEpeRing(e.target.checked)}
                      className="h-3.5 w-3.5 accent-sky-500"
                    />
                    叠加 EPE 圈
                  </label>
                )}
                <button
                  type="button"
                  onClick={() => {
                    setPosSamples([]);
                    setLockedOrigin(null);
                  }}
                  disabled={posSamples.length === 0}
                  className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
                >
                  <RotateCcw className="h-3 w-3" />
                  清零
                </button>
              </div>
            </div>

            {drift ? (
              <div className="space-y-2">
                <div className="flex flex-col items-center gap-3 sm:flex-row">
                  <svg viewBox="0 0 180 180" className="w-40 shrink-0 select-none sm:w-44">
                    {/* Outer scale circle & inner half circle */}
                    <circle cx="90" cy="90" r="74" fill="none" stroke="currentColor" className="text-border" />
                    <circle
                      cx="90"
                      cy="90"
                      r="37"
                      fill="none"
                      stroke="currentColor"
                      strokeDasharray="2 2"
                      className="text-border/70"
                    />
                    <line x1="16" y1="90" x2="164" y2="90" stroke="currentColor" className="text-border/45" />
                    <line x1="90" y1="16" x2="90" y2="164" stroke="currentColor" className="text-border/45" />
                    <text x="90" y="12" textAnchor="middle" className="fill-muted-foreground text-[8px]">
                      +{drift.scaleM < 1 ? drift.scaleM.toFixed(1) : drift.scaleM}m N
                    </text>
                    <text x="93" y="57" className="fill-muted-foreground/75 text-[7px]">
                      {(drift.scaleM / 2).toFixed(drift.scaleM < 2 ? 2 : drift.scaleM < 5 ? 1 : 0)}m
                    </text>

                    {/* Optional live EPE 2D absolute accuracy ring */}
                    {showEpeRing && freshEpe && (
                      <circle
                        cx="90"
                        cy="90"
                        r={Math.min(74, (freshEpe.epe2dM / drift.scaleM) * 74)}
                        fill="#0ea5e9"
                        fillOpacity={0.07}
                        stroke="#0ea5e9"
                        strokeOpacity={0.55}
                        strokeWidth={1}
                        strokeDasharray="3 2"
                      />
                    )}

                    {/* 50% & 95% relative jitter rings */}
                    {drift.points.length >= 5 && (
                      <>
                        <circle
                          cx="90"
                          cy="90"
                          r={Math.min(74, (drift.cep95M / drift.scaleM) * 74)}
                          fill="none"
                          stroke="#f59e0b"
                          strokeWidth={1}
                          strokeDasharray="2 2"
                        />
                        <circle
                          cx="90"
                          cy="90"
                          r={Math.min(74, (drift.cep50M / drift.scaleM) * 74)}
                          fill="none"
                          stroke="#10b981"
                          strokeWidth={1.1}
                        />
                      </>
                    )}

                    {/* Scatter trail */}
                    {drift.points.map((pt, idx) => {
                      const x = 90 + Math.max(-74, Math.min(74, (pt.eastM / drift.scaleM) * 74));
                      const y = 90 - Math.max(-74, Math.min(74, (pt.northM / drift.scaleM) * 74));
                      const isLatest = idx === drift.points.length - 1;
                      return (
                        <circle
                          key={`${pt.t}-${idx}`}
                          cx={x}
                          cy={y}
                          r={isLatest ? 3.8 : 2.1}
                          fill={isLatest ? "#10b981" : "#3b82f6"}
                          fillOpacity={isLatest ? 1 : 0.25 + pt.ageRatio * 0.55}
                          stroke={isLatest ? "#ffffff" : "none"}
                          strokeWidth={isLatest ? 1.2 : 0}
                        />
                      );
                    })}
                  </svg>

                  <div className="grid w-full flex-1 grid-cols-2 gap-2 text-xs">
                    <div className="rounded-md bg-muted/40 p-2">
                      <div className="text-[10px] text-muted-foreground">50% 相对漂移</div>
                      <div className="font-mono text-sm font-semibold text-emerald-600 dark:text-emerald-400">
                        {drift.cep50M.toFixed(2)} m
                      </div>
                    </div>
                    <div className="rounded-md bg-muted/40 p-2">
                      <div className="text-[10px] text-muted-foreground">95% 相对漂移</div>
                      <div className="font-mono text-sm font-semibold text-amber-600 dark:text-amber-400">
                        {drift.cep95M.toFixed(2)} m
                      </div>
                    </div>
                    <div className="rounded-md bg-muted/40 p-2">
                      <div className="text-[10px] text-muted-foreground">最大偏移 / 当前</div>
                      <div className="font-mono text-xs font-medium">
                        {drift.maxM.toFixed(2)}m / {drift.lastRadiusM.toFixed(2)}m
                      </div>
                    </div>
                    <div className="rounded-md bg-muted/40 p-2">
                      <div className="text-[10px] text-muted-foreground">有效样本</div>
                      <div className="font-mono text-xs font-medium">
                        {drift.points.length} 点 · ±{drift.scaleM < 1 ? drift.scaleM.toFixed(1) : drift.scaleM}m
                      </div>
                    </div>
                  </div>
                </div>
                <div className="text-[10px] text-muted-foreground">
                  以当前样本均值为圆心衡量短期精密度（不含室内多径等系统偏差；绝对准确度见上方 EPE）。
                </div>
              </div>
            ) : (
              <div className="flex h-24 items-center justify-center rounded-md border border-dashed border-border/70 text-xs text-muted-foreground">
                获得有效定位（GGA Fix ≥ 1）后自动绘制静止漂移靶心图
              </div>
            )}
          </Card>
        </div>
      </div>

      {/* Per-Satellite Signal Bar Table */}
      <Card className="p-3 sm:p-4">
        <div className="mb-3 flex flex-wrap items-center gap-2">
          <div className="text-sm font-semibold">逐星 C/N0 信号列表</div>
          <span className="rounded-full bg-muted px-2 py-0.5 font-mono text-[11px] text-muted-foreground">
            {barSats.length} 颗
          </span>
          <div className="ml-auto flex flex-wrap items-center gap-2 text-xs">
            <label className="flex cursor-pointer items-center gap-1 text-[11px] text-muted-foreground">
              <input
                type="checkbox"
                checked={showUntracked}
                onChange={(e) => setShowUntracked(e.target.checked)}
                className="h-3.5 w-3.5"
              />
              含未锁定
            </label>
            <div className="inline-flex rounded-md bg-muted p-0.5 text-[11px]">
              {(
                [
                  ["cn0", "按信号"],
                  ["constellation", "按星座"],
                  ["elevation", "按仰角"]
                ] as const
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => setSortMode(mode)}
                  className={`rounded px-2 py-0.5 font-medium transition-colors ${
                    sortMode === mode
                      ? "bg-background text-foreground shadow-sm"
                      : "text-muted-foreground hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
        </div>

        {barSats.length === 0 ? (
          <div className="py-6 text-center text-xs text-muted-foreground">
            {gpsSleeping && !wakeActive
              ? "GPS 休眠中，可点击上方「强制唤醒」立即测量"
              : "等待 GSV 卫星语句…"}
          </div>
        ) : (
          <div className="grid gap-1.5 sm:grid-cols-2">
            {barSats.map((sat) => {
              const meta = CONSTELLATIONS[sat.constellation];
              const tracked = sat.cn0 !== null && sat.cn0 > 0;
              const isSelected = selectedSatKey === sat.key;
              return (
                <button
                  key={sat.key}
                  type="button"
                  onClick={() => setSelectedSatKey(isSelected ? null : sat.key)}
                  className={`flex w-full items-center gap-2 rounded-md px-2 py-1 text-left text-xs transition-colors ${
                    isSelected ? "bg-muted ring-1 ring-border" : "hover:bg-muted/50"
                  }`}
                >
                  <span
                    className="inline-flex w-11 shrink-0 items-center justify-center rounded px-1 py-0.5 font-mono text-[10px] font-semibold text-white"
                    style={{ backgroundColor: meta.color }}
                  >
                    {meta.short}
                  </span>
                  <span className="w-8 shrink-0 font-mono font-semibold tabular-nums">
                    {String(sat.prn).padStart(2, "0")}
                  </span>
                  <span className="hidden w-11 shrink-0 truncate font-mono text-[10px] text-muted-foreground sm:inline">
                    {sat.signalLabel ?? "—"}
                  </span>
                  <span className="w-14 shrink-0 font-mono text-[10px] text-muted-foreground tabular-nums">
                    {sat.elevation ?? "—"}°/{sat.azimuth ?? "—"}°
                  </span>
                  <div className="h-2.5 flex-1 overflow-hidden rounded-full bg-muted">
                    {tracked ? (
                      <div
                        className="h-full rounded-full transition-all duration-300"
                        style={{
                          width: `${Math.min(100, ((sat.cn0 ?? 0) / 55) * 100)}%`,
                          backgroundColor: cn0Color(sat.cn0)
                        }}
                      />
                    ) : (
                      <div className="h-full w-full border border-dashed border-border/80" />
                    )}
                  </div>
                  <span
                    className={`w-10 shrink-0 text-right font-mono font-semibold tabular-nums ${
                      tracked ? "text-foreground" : "text-muted-foreground/70"
                    }`}
                  >
                    {tracked ? sat.cn0 : "—"}
                  </span>
                </button>
              );
            })}
          </div>
        )}

        {/* Per-constellation mean summary footer */}
        {stats.perConst.length > 0 && (
          <div className="mt-3 flex flex-wrap gap-2 border-t border-border pt-2.5 text-[11px] text-muted-foreground">
            {stats.perConst.map((entry) => {
              const meta = CONSTELLATIONS[entry.id];
              return (
                <span key={entry.id} className="inline-flex items-center gap-1.5 rounded bg-muted/50 px-2 py-0.5">
                  <span className="h-2 w-2 rounded-full" style={{ backgroundColor: meta.color }} />
                  <span className="font-medium text-foreground">{meta.label}</span>
                  <span className="font-mono">
                    {entry.tracked > 0 ? `${entry.mean.toFixed(1)} dB` : "无信号"} ({entry.tracked}/{entry.visible})
                  </span>
                </span>
              );
            })}
          </div>
        )}
      </Card>

      {/* Collapsible Raw NMEA Monitor */}
      <Card className="overflow-hidden">
        <button
          type="button"
          onClick={() => setRawOpen((v) => !v)}
          className="flex w-full items-center justify-between px-3 py-2.5 text-left text-xs font-medium hover:bg-muted/40 sm:px-4"
        >
          <span className="inline-flex items-center gap-2">
            <Terminal className="h-3.5 w-3.5 text-muted-foreground" />
            <span>原始 NMEA 语句流</span>
            <span className="inline-flex items-center gap-1 rounded-full bg-muted px-2 py-0.5 font-mono text-[10px] text-muted-foreground">
              <Activity className="h-2.5 w-2.5" /> {frames} 条
            </span>
          </span>
          {rawOpen ? <ChevronUp className="h-4 w-4 text-muted-foreground" /> : <ChevronDown className="h-4 w-4 text-muted-foreground" />}
        </button>

        {rawOpen && (
          <div className="border-t border-border p-3 sm:p-4">
            <div className="mb-2 flex flex-wrap items-center gap-1.5">
              {(["ALL", "GSV", "GGA", "RMC", "EPE"] as const).map((f) => (
                <button
                  key={f}
                  type="button"
                  onClick={() => setRawFilter(f)}
                  className={`rounded px-2 py-0.5 font-mono text-[11px] ${
                    rawFilter === f
                      ? "bg-foreground text-background"
                      : "bg-muted text-muted-foreground hover:text-foreground"
                  }`}
                >
                  {f}
                </button>
              ))}
              <button
                type="button"
                onClick={() => setRawPaused((p) => !p)}
                className="ml-auto inline-flex items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-muted-foreground hover:text-foreground"
              >
                {rawPaused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
                {rawPaused ? "继续" : "暂停"}
              </button>
            </div>
            <pre className="max-h-48 overflow-auto rounded-md bg-zinc-950 p-2.5 font-mono text-[10px] leading-relaxed text-emerald-300 sm:text-[11px]">
              {filteredRawLines.length > 0
                ? filteredRawLines.slice(-60).reverse().join("\n")
                : "等待接收 NMEA 语句…"}
            </pre>
          </div>
        )}
      </Card>
    </div>
  );
}

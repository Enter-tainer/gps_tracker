import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Activity, RadioTower, Satellite } from "lucide-react";

import type { Logger } from "../hooks/useLogger.ts";
import type { createBleService } from "../services/bleService.ts";
import { Card } from "./ui/card.tsx";

type BleService = ReturnType<typeof createBleService>;

/** One satellite as reported by `$xxGSV` (C/N0 is integer dB-Hz). */
type Sat = {
  talker: string;
  prn: number;
  elevation: number;
  azimuth: number;
  cn0: number;
  seenAt: number;
};

const SAT_STALE_MS = 6000;
const TALKERS = ["GP", "GL", "GA", "GB", "GQ", "GN"] as const;
const TALKER_COLORS: Record<string, string> = {
  GP: "#3b82f6",
  GL: "#10b981",
  GA: "#f59e0b",
  GB: "#f43f5e",
  GQ: "#8b5cf6",
  GN: "#64748b"
};

const MASK_GSV = 0x01;
const MASK_GGA = 0x02;

function cn0Color(cn0: number): string {
  if (cn0 >= 40) return "#10b981";
  if (cn0 >= 30) return "#f59e0b";
  return "#ef4444";
}

/** Constellation of a satellite, including the NMEA PRN ranges the receivers
 * report under the GPS talker: QZSS is PRN 193-200 and GLONASS 65-96 there. */
function constellationOf(talker: string, prn: number): string {
  if (prn >= 193 && prn <= 200) return "GQ";
  if (prn >= 65 && prn <= 96) return "GL";
  return talker;
}

/** `$xxGSV,<total>,<num>,<inview>,<prn>,<elev>,<az>,<cn0>,...` */
function parseGsv(line: string): { talker: string; sats: Sat[] } | null {
  const body = line.replace(/^\$/, "").split("*")[0];
  const fields = body.split(",");
  if (fields.length < 4 || !fields[0].endsWith("GSV")) return null;
  const talker = fields[0].slice(0, 2);
  const sats: Sat[] = [];
  const now = Date.now();
  for (let i = 4; i + 3 < fields.length; i += 4) {
    const prn = Number(fields[i]);
    const elevation = Number(fields[i + 1]);
    const azimuth = Number(fields[i + 2]);
    const cn0 = Number(fields[i + 3]);
    if (!Number.isFinite(prn) || prn <= 0) continue;
    if (!Number.isFinite(cn0) || cn0 <= 0) continue;
    sats.push({
      talker: constellationOf(talker, prn),
      prn,
      elevation: Number.isFinite(elevation) ? elevation : 0,
      azimuth: Number.isFinite(azimuth) ? azimuth : 0,
      cn0,
      seenAt: now
    });
  }
  return { talker, sats };
}

type AntennaPanelProps = {
  bleService: BleService | null;
  isConnected: boolean;
  logger: Logger;
};

export function AntennaPanel({ bleService, isConnected, logger }: AntennaPanelProps) {
  const [running, setRunning] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [seconds, setSeconds] = useState(120);
  const [withGga, setWithGga] = useState(true);
  const [sats, setSats] = useState<Record<string, Sat>>({});
  const [frames, setFrames] = useState(0);
  const [lastLineAt, setLastLineAt] = useState<number | null>(null);
  const [, setTick] = useState(0);
  const runningRef = useRef(false);

  const supported = bleService?.hasNmeaStream() ?? false;

  useEffect(() => {
    runningRef.current = running;
  }, [running]);

  // Drop satellites that stopped reporting, so the sky plot shows the live sky.
  useEffect(() => {
    const timer = window.setInterval(() => {
      setSats((prev) => {
        const now = Date.now();
        const next: Record<string, Sat> = {};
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
      setTick((n) => n + 1);
    }, 1000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    if (!bleService || !isConnected) return undefined;
    const unsubscribe = bleService.onNmeaStream((line) => {
      if (!runningRef.current) return;
      setLastLineAt(Date.now());
      setFrames((n) => n + 1);
      const parsed = parseGsv(line);
      if (!parsed) return;
      setSats((prev) => {
        const next = { ...prev };
        for (const sat of parsed.sats) {
          next[`${sat.talker}${sat.prn}`] = sat;
        }
        return next;
      });
    });
    return unsubscribe;
  }, [bleService, isConnected]);

  // A tap window belongs to the connection: leaving the tab or disconnecting stops it.
  useEffect(() => {
    if (running && !isConnected) setRunning(false);
  }, [isConnected, running]);

  const stop = useCallback(async () => {
    setRunning(false);
    if (!bleService) return;
    try {
      await bleService.disableNmeaStream();
    } catch {
      // The window also closes on its own; a late stop is harmless.
    }
  }, [bleService]);

  useEffect(
    () => () => {
      if (runningRef.current && bleService) {
        void bleService.disableNmeaStream();
      }
    },
    [bleService]
  );

  const start = useCallback(async () => {
    if (!bleService || busy) return;
    setBusy(true);
    setError(null);
    setSats({});
    setFrames(0);
    setLastLineAt(null);
    try {
      const mask = MASK_GSV | (withGga ? MASK_GGA : 0);
      const result = await bleService.enableNmeaStream(mask, seconds);
      if (!result.accepted) {
        setError("设备拒绝开启（接收机任务繁忙），请重试。");
        return;
      }
      setRunning(true);
      logger.success(`天线诊断已开启：${seconds}s 窗口，掩码 0x${result.mask.toString(16)}`);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }, [bleService, busy, logger, seconds, withGga]);

  // Auto-stop locally when the device window is expected to close.
  useEffect(() => {
    if (!running) return undefined;
    const timer = window.setTimeout(() => {
      setRunning(false);
      logger.log("天线诊断窗口已结束。");
    }, seconds * 1000 + 1000);
    return () => window.clearTimeout(timer);
  }, [running, seconds, logger]);

  const list = useMemo(
    () =>
      Object.values(sats).sort(
        (a, b) => b.cn0 - a.cn0 || a.talker.localeCompare(b.talker)
      ),
    [sats]
  );

  const stats = useMemo(() => {
    if (list.length === 0) {
      return { count: 0, mean: 0, high: 0, highCount: 0, max: 0, perTalker: [] as Array<{ talker: string; mean: number; count: number }> };
    }
    const mean = list.reduce((s, sat) => s + sat.cn0, 0) / list.length;
    const highSats = list.filter((sat) => sat.elevation >= 45);
    const high = highSats.length
      ? highSats.reduce((s, sat) => s + sat.cn0, 0) / highSats.length
      : 0;
    const perTalker = TALKERS.map((talker) => {
      const group = list.filter((sat) => sat.talker === talker);
      return {
        talker,
        count: group.length,
        mean: group.length ? group.reduce((s, sat) => s + sat.cn0, 0) / group.length : 0
      };
    }).filter((entry) => entry.count > 0);
    return { count: list.length, mean, high, highCount: highSats.length, max: list[0].cn0, perTalker };
  }, [list]);

  const windowText = running ? (lastLineAt ? "接收中" : "等待卫星…") : "未开启";

  if (!isConnected) {
    return (
      <Card className="p-4 text-sm text-muted-foreground">
        连接设备后可查看 GNSS 信号质量。诊断流是手动开启的：不开启时设备不发送任何数据，也不额外耗电。
      </Card>
    );
  }

  if (!supported) {
    const reason = bleService?.getNmeaStreamError();
    return (
      <Card className="p-4 text-sm text-muted-foreground">
        <div>当前固件不支持 NMEA 透传（没有诊断服务），需要更新固件后才能测天线。</div>
        {reason ? (
          <div className="mt-1 text-xs text-red-500">原因：{reason}</div>
        ) : null}
      </Card>
    );
  }

  return (
    <div className="space-y-4">
      <Card className="p-4">
        <div className="flex flex-wrap items-center gap-3">
          <div className="flex items-center gap-2 text-sm font-medium">
            <Satellite className="h-4 w-4" />
            <span>GNSS 信号质量（C/N0）</span>
          </div>
          <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
            {windowText}
          </span>
          <div className="ml-auto flex items-center gap-2">
            <label className="text-xs text-muted-foreground">
              窗口
              <select
                value={seconds}
                onChange={(e) => setSeconds(Number(e.target.value))}
                disabled={running}
                className="ml-1 rounded border border-border bg-background px-1.5 py-0.5 text-xs"
              >
                {[60, 120, 300].map((value) => (
                  <option key={value} value={value}>
                    {value}s
                  </option>
                ))}
              </select>
            </label>
            <label className="flex items-center gap-1 text-xs text-muted-foreground">
              <input
                type="checkbox"
                checked={withGga}
                onChange={(e) => setWithGga(e.target.checked)}
                disabled={running}
              />
              含 GGA
            </label>
            <button
              type="button"
              onClick={() => (running ? void stop() : void start())}
              disabled={busy}
              className={`rounded-md px-3 py-1 text-xs font-medium ${
                running
                  ? "bg-muted text-foreground hover:bg-muted/70"
                  : "bg-foreground text-background hover:opacity-80"
              } disabled:opacity-50`}
            >
              {busy ? "…" : running ? "停止" : "开始测量"}
            </button>
          </div>
        </div>

        {error && <div className="mt-3 text-xs text-red-500">{error}</div>}

        <div className="mt-4 grid grid-cols-2 gap-3 sm:grid-cols-4">
          <div className="rounded-md bg-muted/40 p-2">
            <div className="text-[11px] text-muted-foreground">高仰角平均（≥45°）</div>
            <div className="text-lg font-semibold" data-testid="cn0-high">
              {stats.highCount ? `${stats.high.toFixed(1)} dB-Hz` : "—"}
            </div>
          </div>
          <div className="rounded-md bg-muted/40 p-2">
            <div className="text-[11px] text-muted-foreground">全星座平均</div>
            <div className="text-sm font-semibold" data-testid="cn0-mean">
              {stats.count ? `${stats.mean.toFixed(1)} dB-Hz` : "—"}
            </div>
          </div>
          <div className="rounded-md bg-muted/40 p-2">
            <div className="text-[11px] text-muted-foreground">最高</div>
            <div className="text-sm font-semibold">
              {stats.count ? `${stats.max} dB-Hz` : "—"}
            </div>
          </div>
          <div className="rounded-md bg-muted/40 p-2">
            <div className="text-[11px] text-muted-foreground">卫星数</div>
            <div className="text-sm font-semibold" data-testid="cn0-count">{stats.count}</div>
          </div>
        </div>

        <div className="mt-3 flex flex-wrap gap-3 text-[11px] text-muted-foreground">
          <span className="inline-flex items-center gap-1">
            <span className="h-2 w-2 rounded-full bg-emerald-500" /> ≥40 好
          </span>
          <span className="inline-flex items-center gap-1">
            <span className="h-2 w-2 rounded-full bg-amber-500" /> 30–40 一般
          </span>
          <span className="inline-flex items-center gap-1">
            <span className="h-2 w-2 rounded-full bg-red-500" /> &lt;30 弱
          </span>
          <span className="ml-auto inline-flex items-center gap-1">
            <Activity className="h-3 w-3" /> {frames} 条语句
          </span>
        </div>
      </Card>

      <div className="grid gap-4 lg:grid-cols-2">
        <Card className="p-4">
          <div className="mb-2 flex items-center gap-2 text-sm font-medium">
            <RadioTower className="h-4 w-4" />
            <span>天空图</span>
          </div>
          <svg viewBox="0 0 240 240" className="mx-auto w-full max-w-[280px]" data-testid="sky-plot">
            <circle cx="120" cy="120" r="100" fill="none" stroke="currentColor" className="text-border" />
            <circle cx="120" cy="120" r="66.7" fill="none" stroke="currentColor" className="text-border/70" />
            <circle cx="120" cy="120" r="33.3" fill="none" stroke="currentColor" className="text-border/50" />
            <line x1="20" y1="120" x2="220" y2="120" stroke="currentColor" className="text-border/40" />
            <line x1="120" y1="20" x2="120" y2="220" stroke="currentColor" className="text-border/40" />
            <text x="120" y="14" textAnchor="middle" className="fill-muted-foreground text-[9px]">N</text>
            <text x="120" y="234" textAnchor="middle" className="fill-muted-foreground text-[9px]">S</text>
            <text x="10" y="124" textAnchor="middle" className="fill-muted-foreground text-[9px]">W</text>
            <text x="230" y="124" textAnchor="middle" className="fill-muted-foreground text-[9px]">E</text>
            {list.map((sat) => {
              const r = ((90 - Math.max(0, Math.min(90, sat.elevation))) / 90) * 100;
              const angle = ((sat.azimuth - 90) * Math.PI) / 180;
              const x = 120 + r * Math.cos(angle);
              const y = 120 + r * Math.sin(angle);
              return (
                <g key={`${sat.talker}${sat.prn}`}>
                  <circle cx={x} cy={y} r={2 + Math.min(4, sat.cn0 / 12)} fill={cn0Color(sat.cn0)} fillOpacity={0.85} />
                  <text x={x} y={y - 6} textAnchor="middle" className="fill-muted-foreground text-[7px]">
                    {sat.prn}
                  </text>
                </g>
              );
            })}
          </svg>
        </Card>

        <Card className="p-4">
          <div className="mb-2 text-sm font-medium">逐星 C/N0</div>
          <div className="space-y-1">
            {list.length === 0 && (
              <div className="py-6 text-center text-xs text-muted-foreground">
                {running ? "等待 GSV 语句…" : "点击“开始测量”"}
              </div>
            )}
            {list.map((sat) => (
              <div key={`${sat.talker}${sat.prn}`} className="flex items-center gap-2 text-xs">
                <span className="w-14 shrink-0 text-muted-foreground">
                  {sat.talker}
                  {sat.prn}
                </span>
                <span className="w-10 shrink-0 text-right text-[11px] text-muted-foreground">
                  {sat.elevation}°
                </span>
                <div className="h-2 flex-1 overflow-hidden rounded-full bg-muted">
                  <div
                    className="h-full rounded-full"
                    style={{ width: `${Math.min(100, (sat.cn0 / 55) * 100)}%`, backgroundColor: cn0Color(sat.cn0) }}
                  />
                </div>
                <span className="w-9 shrink-0 text-right font-medium">{sat.cn0}</span>
              </div>
            ))}
          </div>
          {stats.perTalker.length > 0 && (
            <div className="mt-3 flex flex-wrap gap-2 border-t border-border pt-2 text-[11px] text-muted-foreground">
              {stats.perTalker.map((entry) => (
                <span key={entry.talker} className="inline-flex items-center gap-1">
                  <span className="h-2 w-2 rounded-full" style={{ backgroundColor: TALKER_COLORS[entry.talker] }} />
                  {entry.talker} {entry.mean.toFixed(0)} dB-Hz
                </span>
              ))}
            </div>
          )}
        </Card>
      </div>
    </div>
  );
}

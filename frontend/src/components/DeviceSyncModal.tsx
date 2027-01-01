import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Bluetooth,
  CloudUpload,
  Download,
  Eye,
  FileDown,
  Folder,
  FolderOpen,
  Key,
  Map as MapIcon,
  Power,
  RefreshCw,
  Satellite,
  Terminal,
  Timer,
  Trash2,
  Upload,
  X
} from "lucide-react";

import { CONSTANTS, ENTRY_TYPE } from "../constants.ts";
import { useLogger } from "../hooks/useLogger.ts";
import { processAGNSSData } from "../modules/agnss/CasicAgnssProcessor.ts";
import { compressEpoToEpocV1 } from "../modules/agnss/EpoCodec.ts";
import { prepareLc76gEpoUpload } from "../modules/agnss/Lc76gEpoProcessor.ts";
import {
  CAP_BOARD_V2,
  CAP_DISPLAY_BRIGHTNESS,
  CAP_EPOC_V1,
  CAP_LC76G_EPO,
  CAP_TRACK_PROFILE
} from "../services/bleMux.ts";
import { createBleService } from "../services/bleService.ts";
import { AntennaPanel } from "./AntennaPanel.tsx";
import {
  cloneFogPack,
  rebuildGlobalFogInBrowser,
  runBrowserTrackEtl,
  uploadPreparedTracksBatchWithFogRetry,
  uploadPreparedTrackWithFogRetry
} from "../services/clientEtl.ts";
import type { PreparedBrowserTrackUpload } from "../services/clientEtl.ts";
import { encodeFogPack } from "../services/fogEngine.ts";
import { createFileService } from "../services/fileService.ts";
import {
  exportKeysAsJson,
  generateFindMyKeys,
  unpackKeys
} from "../services/findmyKeyGen.ts";
import type { FindMyKeyBundle } from "../services/findmyKeyGen.ts";
import { createGpsDecoder } from "../services/gpsDecoder.ts";
import { decodeGpsl0ToPoints, initGpsl0Wasm, isGpsl0Buffer } from "../services/gpsl0/index.ts";
import { createGpxConverter } from "../services/gpxConverter.ts";
import type {
  AgnssInfo,
  DisplayBrightnessMode,
  EpoProfile,
  FileEntry,
  SysInfo,
  TrackProfile
} from "../types/ble.ts";
import type {
  FogPackData,
  GpsPoint,
  TrackMetadata,
  VisitedRegion
} from "../types/track.ts";
import { formatFileSize } from "../utils/helpers.ts";

type DeviceSyncModalProps = {
  variant?: "modal" | "page";
  staticMode?: boolean;
  isOpen?: boolean;
  /** Route hosting this page is the visible one (`/` vs hidden `/map`). */
  isRouteVisible?: boolean;
  onClose?: () => void;
  onOpenMap?: () => void;
  fogPack: FogPackData | null;
  existingVisitedRegions?: VisitedRegion[];
  ensureFogPack: () => Promise<FogPackData>;
  ensureVisitedRegions?: () => Promise<VisitedRegion[] | null>;
  onTrackUploaded: (
    track: TrackMetadata,
    points: GpsPoint[],
    updatedFogPack: FogPackData,
    updatedVisitedRegions?: VisitedRegion[]
  ) => void;
  onPreviewLocalTrack: (name: string, points: GpsPoint[]) => void;
  onFogRebuilt?: (pack: FogPackData, regions?: VisitedRegion[]) => void;
};

type ModalTab = "upload" | "ble" | "antenna" | "findmy" | "logs";
type DisplayEntry = FileEntry & { isParent?: boolean };

/** Tabs that display live device/GNSS data (mirrors iOS Dashboard + Signal). */
const LIVE_TELEMETRY_TABS: ReadonlySet<ModalTab> = new Set(["ble", "antenna"]);

const gpsStateLabels = [
  "Initializing",
  "Searching",
  "Off",
  "Fixed",
  "Static",
  "Transferring AGNSS"
];

const getParentPath = (p: string) => {
  if (p === "/") return "/";
  const normalized = p.endsWith("/") ? p.slice(0, -1) : p;
  const idx = normalized.lastIndexOf("/");
  if (idx <= 0) return "/";
  return normalized.slice(0, idx);
};

const formatSysInfo = (info: SysInfo | null) => {
  if (!info) {
    return {
      latitude: "-",
      longitude: "-",
      altitude: "-",
      satellites: "-",
      hdop: "-",
      speed: "-",
      course: "-",
      date: "-",
      time: "-",
      locationValid: "-",
      dateTimeValid: "-",
      battery: "-",
      gpsState: "-",
      temperature: "-",
      pressure: "-",
      motion: "-"
    };
  }
  const yesNo = (value: number) => (value ? "Yes" : "No");
  const date = `${info.year}-${String(info.month).padStart(2, "0")}-${String(info.day).padStart(2, "0")}`;
  const time = `${String(info.hour).padStart(2, "0")}:${String(info.minute).padStart(2, "0")}:${String(
    info.second
  ).padStart(2, "0")}`;
  const battery =
    info.batteryPercent !== undefined
      ? `${info.batteryPercent}% (${info.batteryVoltage.toFixed(2)}V)`
      : `${info.batteryVoltage.toFixed(2)} V`;
  const temperature =
    info.temperatureC !== undefined && !Number.isNaN(info.temperatureC)
      ? `${info.temperatureC.toFixed(1)} °C`
      : "-";
  const pressure =
    info.pressurePa !== undefined && !Number.isNaN(info.pressurePa)
      ? `${(info.pressurePa / 100).toFixed(2)} hPa`
      : "-";
  const motion =
    info.isStationary !== undefined
      ? info.isStationary
        ? "Stationary"
        : "Moving"
      : "-";

  return {
    latitude: `${info.latitude.toFixed(7)}°`,
    longitude: `${info.longitude.toFixed(7)}°`,
    altitude: `${info.altitude.toFixed(1)} m`,
    satellites: `${info.satellites}`,
    hdop: info.hdop.toFixed(2),
    speed: `${info.speed.toFixed(2)} km/h`,
    course: `${info.course.toFixed(2)}°`,
    date,
    time,
    locationValid: yesNo(info.locationValid),
    dateTimeValid: yesNo(info.dateTimeValid),
    battery,
    gpsState: gpsStateLabels[info.gpsState] ?? `${info.gpsState}`,
    temperature,
    pressure,
    motion
  };
}

const AGNSS_AUTO_RENEW_STORAGE_KEY = "traceveil.agnss.autoRenew";

function formatRemainingDuration(seconds: number): string {
  const totalMinutes = Math.max(0, Math.floor(seconds / 60));
  const days = Math.floor(totalMinutes / (24 * 60));
  const hours = Math.floor((totalMinutes % (24 * 60)) / 60);
  const minutes = totalMinutes % 60;
  if (days > 0) return hours > 0 ? `${days} 天 ${hours} 小时` : `${days} 天`;
  if (hours > 0) return minutes > 0 ? `${hours} 小时 ${minutes} 分` : `${hours} 小时`;
  if (minutes > 0) return `${minutes} 分钟`;
  return "< 1 分钟";
}

function formatExpiryLocal(unixSec: number): string {
  const d = new Date(unixSec * 1000);
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const min = String(d.getMinutes()).padStart(2, "0");
  return `${mm}/${dd} ${hh}:${min}`;
}

function formatCompactRemaining(seconds: number): string {
  if (seconds <= 0) return "已过期";
  if (seconds >= 24 * 3600) {
    return `剩 ${(seconds / 86400).toFixed(1)} 天`;
  }
  const hours = Math.floor(seconds / 3600);
  if (hours > 0) return `剩 ${hours} 小时`;
  return `剩 ${Math.max(1, Math.floor(seconds / 60))} 分`;
}

type ConstellationValidityView = {
  label: "GPS" | "BDS" | "GAL" | "GLO";
  sets: number;
  remainingSec: number | null;
  text: string;
  expired: boolean;
  soon: boolean;
};

type AgnssValidityView = {
  tone: "emerald" | "amber" | "rose" | "sky" | "muted";
  pill: string;
  headline: string;
  subline: string | null;
  hasSets: boolean;
  needsAutoRenew: boolean;
  constellations: ConstellationValidityView[];
};

function describeAgnssValidity(info: AgnssInfo, nowSec = Date.now() / 1000): AgnssValidityView {
  const v = info.verifiedSets;
  const rawItems: Array<{ label: ConstellationValidityView["label"]; sets: number }> = [
    { label: "GPS", sets: v.gps },
    { label: "BDS", sets: v.bds },
    { label: "GAL", sets: v.galileo },
    { label: "GLO", sets: v.glonass }
  ];
  const constellations: ConstellationValidityView[] = rawItems.map(({ label, sets }) => {
    if (sets <= 0) {
      return { label, sets: 0, remainingSec: null, text: "无", expired: false, soon: false };
    }
    let expUtc = 0;
    if ((label === "GPS" || sets === v.gps) && info.expiresUtc > 0) {
      expUtc = info.expiresUtc;
    } else if (info.startUtc > 0) {
      expUtc = info.startUtc + sets * 21_600;
    }
    if (expUtc > 0) {
      const rem = expUtc - nowSec;
      return {
        label,
        sets,
        remainingSec: rem,
        text: formatCompactRemaining(rem),
        expired: rem <= 0,
        soon: rem > 0 && rem < 24 * 3600
      };
    }
    const spanDays = sets % 4 === 0 ? `${sets / 4} 天` : `${(sets / 4).toFixed(1)} 天`;
    return { label, sets, remainingSec: null, text: spanDays, expired: false, soon: false };
  });

  const hasSets = constellations.some((c) => c.sets > 0);
  const activeWithRem = constellations.filter(
    (c): c is ConstellationValidityView & { remainingSec: number } => c.remainingSec !== null
  );

  if (
    info.state === CONSTANTS.AGNSS_STATE.UPLOADING ||
    info.state === CONSTANTS.AGNSS_STATE.INJECTING
  ) {
    return {
      tone: "sky",
      pill: "写入中",
      headline:
        info.totalRecords > 0
          ? `正在写入模块 (${info.sentRecords}/${info.totalRecords})`
          : "正在写入星历…",
      subline: info.expiresUtc > 0 ? `有效期至 ${formatExpiryLocal(info.expiresUtc)}` : null,
      hasSets,
      needsAutoRenew: false,
      constellations
    };
  }
  if (info.state === CONSTANTS.AGNSS_STATE.FAILED && !hasSets) {
    return {
      tone: "rose",
      pill: "写入失败",
      headline: `星历写入失败 (错误码 ${info.lastError})`,
      subline: null,
      hasSets: false,
      needsAutoRenew: false,
      constellations
    };
  }
  if (!hasSets) {
    return {
      tone: "muted",
      pill: "未注入",
      headline: "未注入星历",
      subline: "推送 EPO 星历后，冷启动定位可从 30+ 秒缩短至数秒",
      hasSets: false,
      needsAutoRenew: true,
      constellations
    };
  }
  if (activeWithRem.length > 0) {
    const shortest = activeWithRem.reduce((a, b) => (a.remainingSec <= b.remainingSec ? a : b));
    const longest = activeWithRem.reduce((a, b) => (a.remainingSec >= b.remainingSec ? a : b));
    const minRem = shortest.remainingSec;
    const maxRem = longest.remainingSec;
    const expStr = info.expiresUtc > 0 ? formatExpiryLocal(info.expiresUtc) : null;

    if (maxRem <= 0) {
      return {
        tone: "rose",
        pill: "已过期",
        headline: "星历已全部过期",
        subline: expStr ? `已于 ${expStr} 到期 · 请重新推送` : null,
        hasSets: true,
        needsAutoRenew: true,
        constellations
      };
    }
    if (minRem <= 0) {
      return {
        tone: "amber",
        pill: "需续期",
        headline: `部分星座已过期 · 最长剩 ${formatRemainingDuration(maxRem)}`,
        subline: expStr ? `GPS/GLO 最长有效至 ${expStr} · 建议及时续期` : null,
        hasSets: true,
        needsAutoRenew: true,
        constellations
      };
    }
    if (minRem < 24 * 3600) {
      return {
        tone: "amber",
        pill: "即将过期",
        headline:
          maxRem < 24 * 3600
            ? `即将过期 · 剩余 ${formatRemainingDuration(maxRem)}`
            : `部分星座即将过期 · 最短剩 ${formatRemainingDuration(minRem)}`,
        subline: expStr ? `GPS/GLO 最长有效至 ${expStr} · 建议及时续期` : null,
        hasSets: true,
        needsAutoRenew: true,
        constellations
      };
    }
    if (maxRem - minRem > 12 * 3600) {
      return {
        tone: "emerald",
        pill: "有效",
        headline: `全星座有效 · 最长剩 ${formatRemainingDuration(maxRem)}`,
        subline: expStr
          ? `最短(${shortest.label})剩 ${formatRemainingDuration(minRem)} · 最长至 ${expStr}`
          : null,
        hasSets: true,
        needsAutoRenew: false,
        constellations
      };
    }
    return {
      tone: "emerald",
      pill: "有效",
      headline: `全星座有效 · 剩余 ${formatRemainingDuration(maxRem)}`,
      subline: expStr ? `有效期至 ${expStr} · 芯片 Flash 已校验` : null,
      hasSets: true,
      needsAutoRenew: false,
      constellations
    };
  }
  return {
    tone: "emerald",
    pill: "已生效",
    headline: "星历已生效（旧版固件无到期时间）",
    subline: null,
    hasSets: true,
    needsAutoRenew: false,
    constellations
  };
};

export const DeviceSyncModal: React.FC<DeviceSyncModalProps> = ({
  variant = "modal",
  staticMode = false,
  isOpen = true,
  isRouteVisible = true,
  onClose,
  onOpenMap,
  fogPack,
  existingVisitedRegions = [],
  ensureFogPack,
  ensureVisitedRegions,
  onTrackUploaded,
  onPreviewLocalTrack,
  onFogRebuilt
}) => {
  const [activeTab, setActiveTab] = useState<ModalTab>("ble");
  const [isDocumentVisible, setIsDocumentVisible] = useState<boolean>(() =>
    typeof document === "undefined" ? true : document.visibilityState !== "hidden"
  );
  const [rebuildStage, setRebuildStage] = useState<string | null>(null);
  const [isOnline, setIsOnline] = useState<boolean>(() =>
    typeof navigator !== "undefined" ? navigator.onLine : true
  );

  useEffect(() => {
    const onOnline = () => setIsOnline(true);
    const onOffline = () => setIsOnline(false);
    window.addEventListener("online", onOnline);
    window.addEventListener("offline", onOffline);
    return () => {
      window.removeEventListener("online", onOnline);
      window.removeEventListener("offline", onOffline);
    };
  }, []);

  useEffect(() => {
    const onVisibilityChange = () => {
      setIsDocumentVisible(document.visibilityState !== "hidden");
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, []);
  const { entries: logEntries, logger, clear: clearLogs } = useLogger(120);
  const bleServiceRef = useRef<ReturnType<typeof createBleService> | null>(null);
  const fileServiceRef = useRef<ReturnType<typeof createFileService> | null>(null);

  // Upload state
  const [isDragOver, setIsDragOver] = useState(false);
  const [uploadQueue, setUploadQueue] = useState<
    Array<{ name: string; status: string; ok?: boolean }>
  >([]);
  const [isUploading, setIsUploading] = useState(false);

  // BLE state
  const [isBluetoothSupported, setIsBluetoothSupported] = useState(true);
  const [isConnected, setIsConnected] = useState(false);
  const [deviceName, setDeviceName] = useState<string | null>(null);
  const [mtuSize, setMtuSize] = useState<number | null>(null);
  const [statusMessage, setStatusMessage] = useState("Disconnected");
  const [isConnecting, setIsConnecting] = useState(false);
  const [agnssStatus, setAgnssStatus] = useState<string | null>(null);
  const [agnssProgress, setAgnssProgress] = useState<{
    stage: string;
    percent: number | null;
    detail: string;
  } | null>(null);
  const [isAgnssBusy, setIsAgnssBusy] = useState(false);
  const [agnssInfo, setAgnssInfo] = useState<AgnssInfo | null>(null);
  const [epoProfile, setEpoProfile] = useState<EpoProfile>("3d");
  const [autoRenewAgnss, setAutoRenewAgnss] = useState<boolean>(() => {
    try {
      const saved = window.localStorage.getItem(AGNSS_AUTO_RENEW_STORAGE_KEY);
      return saved === null ? true : saved === "true";
    } catch {
      return true;
    }
  });
  const didAutoRenewSessionRef = useRef(false);
  const sysInfoRef = useRef<SysInfo | null>(null);
  const [sysInfo, setSysInfo] = useState<SysInfo | null>(null);
  const [sysInfoError, setSysInfoError] = useState<string | null>(null);
  const [currentPath, setCurrentPath] = useState("/");
  const [fileEntries, setFileEntries] = useState<FileEntry[]>([]);
  const [isListing, setIsListing] = useState(false);
  const [activeFileAction, setActiveFileAction] = useState<string | null>(null);
  const [confirmDeletePath, setConfirmDeletePath] = useState<string | null>(null);
  const [keepAliveMinutes, setKeepAliveMinutes] = useState(30);
  const [trackProfile, setTrackProfile] = useState<TrackProfile | null>(null);
  const [isProfileBusy, setIsProfileBusy] = useState(false);
  const [displayBrightness, setDisplayBrightness] = useState<DisplayBrightnessMode | null>(null);
  const [isBrightnessBusy, setIsBrightnessBusy] = useState(false);

  // FindMy state
  const [findMyKeys, setFindMyKeys] = useState<FindMyKeyBundle | null>(null);
  const [findMyEnabled, setFindMyEnabled] = useState<boolean | null>(null);
  const [findMyBusy, setFindMyBusy] = useState(false);

  const getReadyStatus = useCallback(() => {
    const connected = bleServiceRef.current?.isConnected() ?? false;
    if (!connected) return "Disconnected";
    return `Connected to ${deviceName ?? "device"}`;
  }, [deviceName]);

  const resetStatus = useCallback(
    (delay = 0) => {
      if (delay <= 0) {
        setStatusMessage(getReadyStatus());
        return;
      }
      window.setTimeout(() => {
        setStatusMessage(getReadyStatus());
      }, delay);
    },
    [getReadyStatus]
  );

  useEffect(() => {
    const useMock =
      typeof window !== "undefined" &&
      new URLSearchParams(window.location.search).get("mockBle") === "1";
    const mockOld =
      typeof window !== "undefined" &&
      new URLSearchParams(window.location.search).get("mockBle") === "old";
    const supported =
      useMock ||
      mockOld ||
      (typeof navigator !== "undefined" &&
        "bluetooth" in navigator &&
        !!(navigator as Navigator & { bluetooth?: unknown }).bluetooth);
    setIsBluetoothSupported(supported);
    if (!supported) {
      setStatusMessage("Web Bluetooth is not supported in this browser.");
    }

    let cancelled = false;
    let activeBleService: ReturnType<typeof createBleService> | null = null;
    let unsubscribeSysInfo: (() => void) | null = null;

    const attachBleService = (bleService: ReturnType<typeof createBleService>) => {
      if (cancelled) return;
      activeBleService = bleService;
      bleService.onConnectionChanged((connected, name) => {
        setIsConnected(connected);
        setDeviceName(name ?? null);
        setMtuSize(connected ? bleService.getMtuSize() : null);
        setStatusMessage(connected ? `Connected to ${name ?? "device"}` : "Disconnected");
        if (!connected) {
          didAutoRenewSessionRef.current = false;
          sysInfoRef.current = null;
          setSysInfo(null);
          setAgnssInfo(null);
          setAgnssStatus(null);
          setTrackProfile(null);
          setDisplayBrightness(null);
          setFileEntries([]);
          setCurrentPath("/");
        }
      });
      unsubscribeSysInfo = bleService.onSysInfo((info) => {
        sysInfoRef.current = info;
        setSysInfo(info);
        setSysInfoError(null);
      });
      bleServiceRef.current = bleService;

      fileServiceRef.current = createFileService(bleService, logger, {
        onStatus: setStatusMessage
      });
    };

    if (useMock || mockOld) {
      void import("../services/mockBleService.ts").then(({ createMockBleService }) => {
        attachBleService(createMockBleService(logger, { nmea: useMock }));
      });
    } else {
      attachBleService(createBleService(logger));
    }

    return () => {
      cancelled = true;
      unsubscribeSysInfo?.();
      if (activeBleService?.isConnected()) {
        activeBleService.disconnect();
      }
    };
  }, [logger]);

  // Mirror the iOS companion app: keep 1 Hz SysInfo + passive NMEA only while
  // the page is visible and a live telemetry tab is showing. Upload / Find My /
  // Logs tabs and the `/map` route pause it; BLE stays connected in firmware's
  // PowerSave connection profile, and GPS is never woken by this call.
  useEffect(() => {
    const bleService = bleServiceRef.current;
    if (!bleService) return;
    void bleService.updateTelemetryDemand({
      appInForeground: isDocumentVisible,
      liveTabVisible: isRouteVisible && LIVE_TELEMETRY_TABS.has(activeTab)
    });
  }, [activeTab, isRouteVisible, isDocumentVisible, logger]);

  const handleUploadFiles = useCallback(
    async (files: FileList | File[]) => {
      const list = Array.from(files).filter((f) =>
        /\.(gpx|gpz|gpsl0|gl0)$/i.test(f.name)
      );
      if (list.length === 0) {
        logger.error("请选择 .gpx、.gpz、.gpsl0 或 .gl0 文件");
        return;
      }

      setIsUploading(true);
      setUploadQueue(
        list.map((f) => ({ name: f.name, status: "等待浏览器 ETL..." }))
      );

      let [workingPack, workingRegions] = await Promise.all([
        fogPack ? Promise.resolve(cloneFogPack(fogPack)) : ensureFogPack(),
        ensureVisitedRegions
          ? ensureVisitedRegions()
          : Promise.resolve<VisitedRegion[] | null>(existingVisitedRegions)
      ]);

      const setItemStatus = (idx: number, status: string, ok?: boolean) => {
        setUploadQueue((prev) =>
          prev.map((item, i) => (i === idx ? { ...item, status, ok } : item))
        );
      };

      const prepared: Array<
        PreparedBrowserTrackUpload & { queueIndex: number }
      > = [];

      for (let i = 0; i < list.length; i++) {
        const f = list[i];
        try {
          const etl = await runBrowserTrackEtl({
            file: f,
            baseFogPack: workingPack,
            existingVisitedRegions: workingRegions ?? undefined,
            encodeFogBinary: false,
            onStage: (stage) => setItemStatus(i, stage)
          });
          prepared.push({
            queueIndex: i,
            track: etl.track,
            points: etl.points,
            gpsl0Bytes: etl.gpsl0Bytes,
            tiles: etl.tiles,
            trackTiles: etl.trackTiles,
            trackRegions: etl.trackRegions
          });
          workingPack = etl.fogPack;
          if (etl.visitedRegions) workingRegions = etl.visitedRegions;
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          logger.error(`入库失败 ${f.name}: ${msg}`);
          setItemStatus(i, `失败: ${msg}`, false);
        }
      }

      if (prepared.length === 1) {
        const item = prepared[0];
        try {
          setItemStatus(
            item.queueIndex,
            `上传预计算 GPSL0 (${(item.gpsl0Bytes.byteLength / 1024).toFixed(1)} KB) + 迷雾...`
          );
          const res = await uploadPreparedTrackWithFogRetry({
            track: item.track,
            gpsl0Bytes: item.gpsl0Bytes,
            tiles: item.tiles,
            fogPack: workingPack,
            fogBytes: encodeFogPack(workingPack),
            pendingTrackTiles: [item.trackTiles],
            trackRegions: item.trackRegions,
            visitedRegions: workingRegions ?? undefined
          });
          onTrackUploaded(
            res.track,
            item.points,
            res.fogPack,
            workingRegions ?? undefined
          );
          logger.success(
            `浏览器 ETL 入库成功: ${item.track.source_file} (${res.track.point_count} 点 · ${(item.gpsl0Bytes.byteLength / 1024).toFixed(1)} KB GPSL0 · ${item.tiles.length} 瓦片)`
          );
          setItemStatus(
            item.queueIndex,
            `成功 · ${(res.track.distance_m / 1000).toFixed(1)} km (${res.track.point_count} 点 · ${(item.gpsl0Bytes.byteLength / 1024).toFixed(1)} KB GPSL0)`,
            true
          );
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          logger.error(`入库失败 ${item.track.source_file}: ${msg}`);
          setItemStatus(item.queueIndex, `失败: ${msg}`, false);
        }
      } else if (prepared.length > 1) {
        for (const item of prepared) {
          setItemStatus(
            item.queueIndex,
            `已准备 ${(item.gpsl0Bytes.byteLength / 1024).toFixed(1)} KB / ${item.tiles.length} 瓦片，等待整批上传...`
          );
        }
        try {
          const res = await uploadPreparedTracksBatchWithFogRetry({
            tracks: prepared,
            visitedRegions: workingRegions ?? undefined,
            fogPack: workingPack,
            fogBytes: encodeFogPack(workingPack)
          });
          if (res.tracks.length !== prepared.length) {
            throw new Error(
              `批量上传返回 ${res.tracks.length}/${prepared.length} 条轨迹`
            );
          }
          for (let i = 0; i < prepared.length; i++) {
            const item = prepared[i];
            const savedTrack = res.tracks[i];
            onTrackUploaded(
              savedTrack,
              item.points,
              res.fogPack,
              workingRegions ?? undefined
            );
            logger.success(
              `批量入库成功: ${savedTrack.source_file} (${savedTrack.point_count} 点 · ${(item.gpsl0Bytes.byteLength / 1024).toFixed(1)} KB GPSL0 · ${item.tiles.length} 瓦片)`
            );
            setItemStatus(
              item.queueIndex,
              `成功 · ${(savedTrack.distance_m / 1000).toFixed(1)} km (${savedTrack.point_count} 点 · ${(item.gpsl0Bytes.byteLength / 1024).toFixed(1)} KB GPSL0)`,
              true
            );
          }
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          logger.error(`批量入库失败（${prepared.length} 条）: ${msg}`);
          for (const item of prepared) {
            setItemStatus(item.queueIndex, `失败: ${msg}`, false);
          }
        }
      }
      setIsUploading(false);
    },
    [
      ensureFogPack,
      ensureVisitedRegions,
      existingVisitedRegions,
      fogPack,
      logger,
      onTrackUploaded
    ]
  );

  const listDirectory = useCallback(
    async (targetPath: string) => {
      const fileService = fileServiceRef.current;
      if (!fileService) return;

      setIsListing(true);
      setStatusMessage(`Listing directory: ${targetPath}`);
      setFileEntries([]);
      setCurrentPath(targetPath);

      try {
        await fileService.listDirectory(
          targetPath,
          (name, type, size, entryPath) => {
            setFileEntries((prev) => [
              ...prev,
              {
                name,
                type:
                  type === ENTRY_TYPE.DIRECTORY
                    ? ENTRY_TYPE.DIRECTORY
                    : ENTRY_TYPE.FILE,
                size,
                path: entryPath
              }
            ]);
          },
          () => setFileEntries([])
        );
        logger.success(`Directory listed: ${targetPath}`);
      } catch (error) {
        logger.error(`Error listing directory: ${error}`);
      } finally {
        setIsListing(false);
        resetStatus(1200);
      }
    },
    [logger, resetStatus]
  );

  useEffect(() => {
    if (isConnected) {
      let cancelled = false;
      const timer = setTimeout(() => {
        void (async () => {
          await listDirectory("/");
          if (cancelled || !bleServiceRef.current?.isConnected()) return;
          try {
            const info = await bleServiceRef.current.getAgnssInfo();
            if (!cancelled) {
              setAgnssInfo(info);
            }
          } catch {
            // Older firmware without 0x10 support falls back to CASIC on AGNSS sync
          }
          if (cancelled || !bleServiceRef.current?.isConnected()) return;
          try {
            const profile = await bleServiceRef.current.getTrackProfile();
            if (!cancelled && profile !== null) {
              setTrackProfile(profile);
            }
          } catch {
            // Older firmware without OP_GET_PROFILE support
          }
          if (cancelled || !bleServiceRef.current?.isConnected()) return;
          try {
            const mode = await bleServiceRef.current.getDisplayBrightness();
            if (!cancelled && mode !== null) {
              setDisplayBrightness(mode);
            }
          } catch {
            // Older firmware without OP_GET_BRIGHTNESS support
          }
        })();
      }, 300);
      return () => {
        cancelled = true;
        clearTimeout(timer);
      };
    }
    return undefined;
  }, [isConnected, listDirectory]);

  const displayEntries = useMemo<DisplayEntry[]>(() => {
    if (currentPath === "/") return fileEntries;
    return [
      {
        name: "..",
        type: ENTRY_TYPE.DIRECTORY,
        size: null,
        path: getParentPath(currentPath),
        isParent: true
      },
      ...fileEntries
    ];
  }, [currentPath, fileEntries]);

  const handleConnect = useCallback(async () => {
    if (!isBluetoothSupported) return;
    const bleService = bleServiceRef.current;
    if (!bleService) return;
    setIsConnecting(true);
    setSysInfoError(null);
    try {
      if (bleService.isConnected()) {
        bleService.disconnect();
        return;
      }
      setStatusMessage("Connecting...");
      const success = await bleService.connect();
      if (!success) setStatusMessage("Connection failed.");
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      setStatusMessage("Connection failed.");
      logger.error(`Connection failed: ${msg}`);
    } finally {
      setIsConnecting(false);
    }
  }, [isBluetoothSupported, logger]);

  const handleQueryStatus = useCallback(async () => {
    const bleService = bleServiceRef.current;
    if (!bleService) return;
    setSysInfoError(null);
    setStatusMessage("Querying status...");
    try {
      const info = await bleService.getSysInfo();
      setSysInfo(info);
      try {
        const aInfo = await bleService.getAgnssInfo();
        setAgnssInfo(aInfo);
      } catch {
        // Ignore if firmware predates 0x10
      }
      logger.success("System info updated.");
      resetStatus(1200);
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      setSysInfo(null);
      setSysInfoError(msg);
      logger.error(`System info query failed: ${msg}`);
      resetStatus(1600);
    }
  }, [logger, resetStatus]);

  const handleGpsWakeup = useCallback(async () => {
    const bleService = bleServiceRef.current;
    if (!bleService) return;
    setStatusMessage("Triggering GPS wakeup...");
    try {
      await bleService.triggerGpsWakeup();
      logger.success("GPS wakeup command sent.");
      resetStatus(1200);
    } catch (error) {
      logger.error(`GPS wakeup failed: ${error}`);
      resetStatus(1600);
    }
  }, [logger, resetStatus]);

  const keepAliveRemainingS = sysInfo?.keepAliveRemainingS ?? 0;
  const isKeepAliveActive = keepAliveRemainingS > 0;
  const keepAliveRemainingText = useMemo(() => {
    if (!isKeepAliveActive) return null;
    const h = Math.floor(keepAliveRemainingS / 3600);
    const m = Math.floor((keepAliveRemainingS % 3600) / 60);
    const s = keepAliveRemainingS % 60;
    const mm = m.toString().padStart(2, "0");
    const ss = s.toString().padStart(2, "0");
    return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
  }, [isKeepAliveActive, keepAliveRemainingS]);

  const deviceCaps = isConnected ? (bleServiceRef.current?.getCapabilities() ?? 0) : 0;
  const isBoardV2 = (deviceCaps & CAP_BOARD_V2) !== 0;
  const isLc76gEpo =
    agnssInfo?.protocol === CONSTANTS.AGNSS_PROTOCOL.LC76G_FLASH_EPO ||
    (isConnected && (deviceCaps & CAP_LC76G_EPO) !== 0);
  const isCasicV1 = isConnected && !isLc76gEpo;
  const hardwareBadge = isConnected
    ? isBoardV2
      ? isLc76gEpo
        ? "V2 · LC76G"
        : "V2"
      : "V1 · L76K"
    : null;

  const applyKeepAliveMinutes = useCallback(
    async (minutes: number) => {
      const bleService = bleServiceRef.current;
      if (!bleService || !bleService.isConnected()) return;
      try {
        await bleService.setGpsKeepAlive(minutes);
        if (minutes > 0) {
          setKeepAliveMinutes(minutes);
        }
        try {
          const fresh = await bleService.getSysInfo();
          setSysInfo(fresh);
          if (minutes > 0 && (fresh.keepAliveRemainingS ?? 0) === 0) {
            await new Promise((r) => setTimeout(r, 350));
            if (bleService.isConnected()) {
              const retry = await bleService.getSysInfo();
              setSysInfo(retry);
            }
          }
        } catch {
          // Periodic telemetry will update soon
        }
        logger.success(
          minutes > 0
            ? `GPS keep-alive set for ${minutes} min.`
            : "GPS keep-alive cancelled."
        );
        resetStatus(1600);
      } catch (error) {
        logger.error(`GPS keep-alive failed: ${error}`);
        resetStatus(1600);
      }
    },
    [logger, resetStatus]
  );

  const handleKeepAlive = useCallback(async () => {
    const minutes = isKeepAliveActive ? 0 : keepAliveMinutes;
    await applyKeepAliveMinutes(minutes);
  }, [applyKeepAliveMinutes, isKeepAliveActive, keepAliveMinutes]);

  const handleSetTrackProfile = useCallback(
    async (profile: TrackProfile) => {
      const bleService = bleServiceRef.current;
      if (!bleService || !bleService.isConnected()) return;
      setIsProfileBusy(true);
      try {
        const applied = await bleService.setTrackProfile(profile);
        setTrackProfile(applied);
        const names: Record<TrackProfile, string> = {
          0: "驾车/高铁 (Auto)",
          1: "步行 (Walk)",
          2: "飞行 (Flight)"
        };
        logger.success(`导航模式已切换为: ${names[applied]}`);
      } catch (error) {
        logger.error(`切换导航模式失败: ${error}`);
      } finally {
        setIsProfileBusy(false);
      }
    },
    [logger]
  );

  const handleSetDisplayBrightness = useCallback(
    async (mode: DisplayBrightnessMode) => {
      const bleService = bleServiceRef.current;
      if (!bleService || !bleService.isConnected()) return;
      setIsBrightnessBusy(true);
      try {
        const applied = await bleService.setDisplayBrightness(mode);
        setDisplayBrightness(applied);
        const names: Record<DisplayBrightnessMode, string> = {
          0: "自动 (Auto)",
          1: "低亮 (Dim)",
          2: "标准 (Normal)",
          3: "高亮 (Bright)"
        };
        logger.success(`OLED 亮度模式已切换为: ${names[applied]}`);
      } catch (error) {
        logger.error(`切换 OLED 亮度模式失败: ${error}`);
      } finally {
        setIsBrightnessBusy(false);
      }
    },
    [logger]
  );

  const runAgnssSync = useCallback(
    async (overrideInfo?: AgnssInfo | null) => {
      const bleService = bleServiceRef.current;
      if (!bleService || !bleService.isConnected()) return;
      setIsAgnssBusy(true);
      setAgnssStatus("探测设备 AGNSS 协议...");
      try {
        let currentAgnssInfo = overrideInfo ?? agnssInfo;
        if (!currentAgnssInfo) {
          try {
            currentAgnssInfo = await bleService.getAgnssInfo();
            setAgnssInfo(currentAgnssInfo);
          } catch {
            currentAgnssInfo = null;
          }
        }

        if (currentAgnssInfo?.protocol === CONSTANTS.AGNSS_PROTOCOL.LC76G_FLASH_EPO) {
          const profLabel = epoProfile === "3d" ? "3天精简" : "长周期 ~9天";
          setAgnssStatus(null);
          setAgnssProgress({
            stage: "准备星历包",
            percent: null,
            detail: `正在拉取 /api/epo (${profLabel}) 与参考位置…`
          });
          const prepared = await prepareLc76gEpoUpload(epoProfile);
          const rawTotalBytes = prepared.payload.byteLength;
          const useCompressed = (bleService.getCapabilities() & CAP_EPOC_V1) !== 0;

          let uploadPayload = prepared.payload;
          if (useCompressed) {
            uploadPayload = compressEpoToEpocV1(prepared.payload);
            const pctRatio = ((uploadPayload.byteLength / rawTotalBytes) * 100).toFixed(1);
            logger.log(
              `EPOC v1 lossless compression: ${(rawTotalBytes / 1024).toFixed(1)} KB -> ${(uploadPayload.byteLength / 1024).toFixed(1)} KB (${pctRatio}%)`
            );
          }

          const startedAt = performance.now();
          let lastUiMs = 0;
          setAgnssProgress({
            stage: "阶段 1/2 · 蓝牙传输",
            percent: 0,
            detail: `0.0 / ${(uploadPayload.byteLength / 1024).toFixed(1)} KB${useCompressed ? " (EPOC 压缩)" : ""}`
          });
          await bleService.uploadAgnssStream({
            profileCode: prepared.profileCode,
            totalBytes: rawTotalBytes,
            compressed: useCompressed,
            refUtcSec: Math.floor(Date.now() / 1000),
            refLat: prepared.geo.hasPosition ? prepared.geo.latitude : undefined,
            refLon: prepared.geo.hasPosition ? prepared.geo.longitude : undefined,
            refAltM: prepared.geo.hasPosition ? prepared.geo.altitude : undefined,
            payload: uploadPayload,
            onProgress: (sentBytes, wireTotal) => {
              const now = performance.now();
              if (sentBytes < wireTotal && now - lastUiMs < 100) return;
              lastUiMs = now;
              const pct = wireTotal > 0 ? Math.min(100, Math.round((sentBytes / wireTotal) * 100)) : 100;
              const elapsedS = Math.max(0.05, (now - startedAt) / 1000);
              const kbps = (sentBytes / 1024 / elapsedS).toFixed(1);
              setAgnssProgress({
                stage: "阶段 1/2 · 蓝牙传输",
                percent: pct,
                detail: `${(sentBytes / 1024).toFixed(1)} / ${(wireTotal / 1024).toFixed(1)} KB · ${kbps} KB/s`
              });
            }
          });
          const elapsedS = Math.max(0.05, (performance.now() - startedAt) / 1000);
          logger.log(
            `LC76G EPO BLE upload complete (${useCompressed ? "EPOC v1" : "raw"}): ${(uploadPayload.byteLength / 1024).toFixed(1)} KB wire in ${elapsedS.toFixed(2)} s (${(uploadPayload.byteLength / 1024 / elapsedS).toFixed(1)} KB/s)`
          );

          setAgnssProgress({
            stage: "阶段 2/2 · 写入芯片 Flash",
            percent: null,
            detail: "正在唤醒 LC76G 擦除旧星历并准备写入…"
          });

          const pollDeadline = Date.now() + 90_000;
          let latest: AgnssInfo | null = null;
          while (Date.now() < pollDeadline && bleService.isConnected()) {
            await new Promise((r) => setTimeout(r, 600));
            latest = await bleService.getAgnssInfo();
            setAgnssInfo(latest);
            if (latest.state === CONSTANTS.AGNSS_STATE.INJECTING) {
              const pct =
                latest.totalRecords > 0 && latest.sentRecords > 0
                  ? Math.min(100, Math.round((latest.sentRecords / latest.totalRecords) * 100))
                  : null;
              setAgnssProgress({
                stage: "阶段 2/2 · 写入芯片 Flash",
                percent: pct,
                detail:
                  latest.totalRecords > 0 && latest.sentRecords > 0
                    ? `已写入 ${latest.sentRecords} / ${latest.totalRecords} 条星历记录`
                    : "正在擦除旧星历并准备写入…"
              });
              continue;
            }
            break;
          }

          setAgnssProgress(null);
          if (latest?.state === CONSTANTS.AGNSS_STATE.VERIFIED_OK) {
            const summary = describeAgnssValidity(latest);
            const okMsg = `写入校验完成 · ${summary.headline}`;
            setAgnssStatus(okMsg);
            logger.success(okMsg);
          } else if (latest?.state === CONSTANTS.AGNSS_STATE.FAILED) {
            throw new Error(`LC76G Flash EPO 注入失败 (err=${latest.lastError})`);
          } else {
            setAgnssStatus("已下发至设备，请稍后确认校验结果");
            logger.log("LC76G EPO upload finished; injection still in progress.");
          }
        } else {
          setAgnssStatus(null);
          setAgnssProgress({
            stage: "拉取 CASIC 实时星历",
            percent: null,
            detail: "正在从 agnss.mgt.moe 获取广播星历与浏览器定位…"
          });
          const result = await processAGNSSData();
          if (!result || !Array.isArray(result) || result.length === 0) {
            throw new Error("No AGNSS data received.");
          }
          const casicMessages = result.filter(
            (chunk): chunk is Uint8Array => chunk instanceof Uint8Array && chunk.length > 0
          );
          if (casicMessages.length === 0) {
            throw new Error("No AGNSS data received.");
          }

          const totalBytes = casicMessages.reduce((acc, m) => acc + m.byteLength, 0);
          const startedAt = performance.now();
          let lastUiMs = 0;
          setAgnssProgress({
            stage: "阶段 1/2 · 蓝牙传输",
            percent: 0,
            detail: `0.0 / ${(totalBytes / 1024).toFixed(1)} KB (${casicMessages.length} 条报文)`
          });
          await bleService.uploadAgnssStream({
            profileCode: 0,
            totalBytes,
            payload: casicMessages,
            onProgress: (sentBytes, wireTotal) => {
              const now = performance.now();
              if (sentBytes < wireTotal && now - lastUiMs < 80) return;
              lastUiMs = now;
              const pct = wireTotal > 0 ? Math.min(100, Math.round((sentBytes / wireTotal) * 100)) : 100;
              const elapsedS = Math.max(0.05, (now - startedAt) / 1000);
              const kbps = (sentBytes / 1024 / elapsedS).toFixed(1);
              setAgnssProgress({
                stage: "阶段 1/2 · 蓝牙传输",
                percent: pct,
                detail: `${(sentBytes / 1024).toFixed(1)} / ${(wireTotal / 1024).toFixed(1)} KB · ${kbps} KB/s`
              });
            }
          });
          const elapsedS = Math.max(0.05, (performance.now() - startedAt) / 1000);
          logger.log(
            `CASIC AGNSS upload complete: ${casicMessages.length} msgs (${totalBytes} B) in ${elapsedS.toFixed(2)} s (${(totalBytes / 1024 / elapsedS).toFixed(1)} KB/s)`
          );

          setAgnssProgress({
            stage: "阶段 2/2 · 注入 L76K 模块",
            percent: null,
            detail: "正在唤醒 L76K 并写入 RAM 实时星历…"
          });
          const pollStart = Date.now();
          const pollDeadline = pollStart + 25_000;
          let sawInjecting = false;
          while (Date.now() < pollDeadline && bleService.isConnected()) {
            await new Promise((r) => setTimeout(r, 600));
            try {
              const info = await bleService.getAgnssInfo();
              setAgnssInfo(info);
              if (info.state === CONSTANTS.AGNSS_STATE.INJECTING) {
                sawInjecting = true;
                const total = Math.max(casicMessages.length, info.totalRecords);
                const pct =
                  total > 0 && info.sentRecords > 0
                    ? Math.min(100, Math.round((info.sentRecords / total) * 100))
                    : null;
                setAgnssProgress({
                  stage: "阶段 2/2 · 注入 L76K 模块",
                  percent: pct,
                  detail:
                    info.sentRecords > 0
                      ? `已发送 ${info.sentRecords} / ${total} 条 CASIC 报文`
                      : "正在唤醒 L76K 并注入星历…"
                });
                continue;
              }
              if (sawInjecting || Date.now() - pollStart >= 3000) {
                break;
              }
            } catch {
              break;
            }
          }

          setAgnssProgress(null);
          setAgnssStatus(`已注入 ${casicMessages.length} 条 CASIC 实时星历报文`);
          logger.success(`CASIC AGNSS injection completed (${casicMessages.length} msgs).`);
        }
      } catch (error) {
        setAgnssProgress(null);
        const msg = error instanceof Error ? error.message : String(error);
        setAgnssStatus(`Failed: ${msg}`);
        logger.error(`AGNSS failed: ${msg}`);
      } finally {
        setAgnssProgress(null);
        setIsAgnssBusy(false);
        setTimeout(() => setAgnssStatus(null), 8000);
        resetStatus(1600);
      }
    },
    [agnssInfo, epoProfile, logger, resetStatus]
  );

  const handleAgnss = useCallback(() => {
    void runAgnssSync();
  }, [runAgnssSync]);

  const runAgnssSyncRef = useRef(runAgnssSync);
  runAgnssSyncRef.current = runAgnssSync;

  useEffect(() => {
    if (
      !isConnected ||
      !autoRenewAgnss ||
      !isOnline ||
      isAgnssBusy ||
      didAutoRenewSessionRef.current ||
      !agnssInfo ||
      agnssInfo.protocol !== CONSTANTS.AGNSS_PROTOCOL.LC76G_FLASH_EPO
    ) {
      return;
    }
    const validity = describeAgnssValidity(agnssInfo);
    if (!validity.needsAutoRenew) return;
    const battery = sysInfoRef.current?.batteryPercent;
    if (battery !== undefined && battery < 20) {
      logger.log(`星历需续期，但设备电量较低 (${battery}%)，已跳过自动推送`);
      didAutoRenewSessionRef.current = true;
      return;
    }
    didAutoRenewSessionRef.current = true;
    logger.log(`A-GNSS 自动续期触发：${validity.headline}`);
    void runAgnssSyncRef.current(agnssInfo);
  }, [agnssInfo, autoRenewAgnss, isAgnssBusy, isConnected, isOnline, logger]);

  const handleBleSyncToCloud = useCallback(
    async (entry: FileEntry) => {
      const fileService = fileServiceRef.current;
      if (!fileService) return;
      setActiveFileAction(entry.path);
      try {
        setStatusMessage(`Downloading ${entry.name} over BLE...`);
        const rawBuf = await fileService.downloadRawBuffer(
          entry.path,
          entry.name,
          entry.size
        );
        const lowerName = entry.name.toLowerCase();
        const fileName =
          lowerName.endsWith(".gpz") || lowerName.endsWith(".gpsl0") || lowerName.endsWith(".gl0")
            ? entry.name
            : `${entry.name}.gpz`;
        const [basePack, loadedRegions] = await Promise.all([
          fogPack ? Promise.resolve(cloneFogPack(fogPack)) : ensureFogPack(),
          ensureVisitedRegions
            ? ensureVisitedRegions()
            : Promise.resolve<VisitedRegion[] | null>(existingVisitedRegions)
        ]);
        const etl = await runBrowserTrackEtl({
          file: { name: fileName, buffer: rawBuf },
          baseFogPack: basePack,
          existingVisitedRegions: loadedRegions ?? undefined,
          encodeFogBinary: true,
          onStage: (stage) => setStatusMessage(`${fileName}: ${stage}`)
        });
        setStatusMessage(`Uploading pre-computed ${fileName} to R2 & D1...`);
        const res = await uploadPreparedTrackWithFogRetry({
          track: etl.track,
          gpsl0Bytes: etl.gpsl0Bytes,
          tiles: etl.tiles,
          fogPack: etl.fogPack,
          fogBytes: etl.fogBytes,
          pendingTrackTiles: [etl.trackTiles],
          trackRegions: etl.trackRegions,
          visitedRegions: etl.visitedRegions
        });
        onTrackUploaded(res.track, etl.points, res.fogPack, etl.visitedRegions);
        logger.success(`Synced ${fileName} to Cloud R2 + D1!`);
        setStatusMessage(`Synced ${fileName}`);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        logger.error(`Sync failed: ${msg}`);
        setStatusMessage(`Sync failed: ${msg}`);
      } finally {
        setActiveFileAction(null);
        resetStatus(1800);
      }
    },
    [
      ensureFogPack,
      ensureVisitedRegions,
      existingVisitedRegions,
      fogPack,
      logger,
      onTrackUploaded,
      resetStatus
    ]
  );

  const handleBlePreview = useCallback(
    async (entry: FileEntry) => {
      const fileService = fileServiceRef.current;
      if (!fileService) return;
      setActiveFileAction(entry.path);
      try {
        const rawBuf = await fileService.downloadRawBuffer(
          entry.path,
          entry.name,
          entry.size
        );
        await initGpsl0Wasm();
        let pts;
        if (isGpsl0Buffer(rawBuf) || /\.(gpsl0|gl0)$/i.test(entry.name)) {
          pts = decodeGpsl0ToPoints(new Uint8Array(rawBuf));
        } else {
          pts = createGpsDecoder().decode(rawBuf);
        }
        if (pts.length > 0) {
          onPreviewLocalTrack(entry.name, pts);
          onClose?.();
        } else {
          logger.error(`No points found in ${entry.name}`);
        }
      } catch (err) {
        logger.error(`Preview failed: ${err}`);
      } finally {
        setActiveFileAction(null);
        resetStatus(1200);
      }
    },
    [logger, onClose, onPreviewLocalTrack, resetStatus]
  );

  const handleBleDownloadGpx = useCallback(
    async (entry: FileEntry) => {
      const fileService = fileServiceRef.current;
      if (!fileService) return;
      setActiveFileAction(entry.path);
      try {
        const rawBuf = await fileService.downloadRawBuffer(
          entry.path,
          entry.name,
          entry.size
        );
        await initGpsl0Wasm();
        let pts;
        if (isGpsl0Buffer(rawBuf) || /\.(gpsl0|gl0)$/i.test(entry.name)) {
          pts = decodeGpsl0ToPoints(new Uint8Array(rawBuf));
        } else {
          pts = createGpsDecoder().decode(rawBuf);
        }
        if (pts.length === 0) {
          logger.error(`No points found in ${entry.name}`);
          setStatusMessage(`No points found in ${entry.name}`);
          return;
        }
        const converter = createGpxConverter(logger);
        const gpx = converter.pointsToGpxString(pts, entry.name);
        if (gpx) converter.saveGpxFile(gpx, entry.name);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        logger.error(`GPX export failed: ${msg}`);
        setStatusMessage(`GPX export failed: ${msg}`);
      } finally {
        setActiveFileAction(null);
        resetStatus(1200);
      }
    },
    [logger, resetStatus]
  );

  const handleBleDownloadRaw = useCallback(
    async (entry: FileEntry) => {
      const fileService = fileServiceRef.current;
      if (!fileService) return;
      setActiveFileAction(entry.path);
      try {
        await fileService.downloadFile(entry.path, entry.name, entry.size);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        logger.error(`Raw download failed: ${msg}`);
        setStatusMessage(`Download failed: ${msg}`);
      } finally {
        setActiveFileAction(null);
        resetStatus(1200);
      }
    },
    [logger, resetStatus]
  );

  const handleBleDelete = useCallback(
    async (entry: FileEntry) => {
      const fileService = fileServiceRef.current;
      if (!fileService) return;
      setActiveFileAction(entry.path);
      try {
        await fileService.deleteFile(entry.path);
        setConfirmDeletePath(null);
        logger.success(`Deleted ${entry.name}`);
        await listDirectory(currentPath);
      } catch (err) {
        logger.error(`Delete failed: ${err}`);
      } finally {
        setActiveFileAction(null);
        resetStatus(1200);
      }
    },
    [currentPath, listDirectory, logger, resetStatus]
  );

  // FindMy handlers
  const handleFindMyGenerate = () => {
    setFindMyKeys(generateFindMyKeys());
    logger.success("FindMy keys generated.");
  };
  const handleFindMyProvision = async () => {
    const ble = bleServiceRef.current;
    if (!ble || !findMyKeys) return;
    setFindMyBusy(true);
    try {
      const res = await ble.writeFindMyKeys(findMyKeys.packed);
      if (res.success) {
        setFindMyEnabled(true);
        logger.success("FindMy keys written to device.");
      } else {
        logger.error("Device rejected FindMy keys.");
      }
    } finally {
      setFindMyBusy(false);
    }
  };
  const handleFindMyDump = async () => {
    const ble = bleServiceRef.current;
    if (!ble) return;
    setFindMyBusy(true);
    try {
      const res = await ble.readFindMyKeys();
      if (res.success && res.keys) {
        const bundle = unpackKeys(res.keys);
        if (bundle) {
          setFindMyKeys(bundle);
          logger.success("FindMy keys read from device.");
        }
      }
    } finally {
      setFindMyBusy(false);
    }
  };
  const handleFindMyStatus = async () => {
    const ble = bleServiceRef.current;
    if (!ble) return;
    const res = await ble.getFindMyStatus();
    setFindMyEnabled(res.enabled);
    logger.log(`FindMy status: ${res.enabled ? "enabled" : "disabled"}`);
  };
  const handleFindMyExport = () => {
    if (!findMyKeys) return;
    const json = exportKeysAsJson(findMyKeys);
    const blob = new Blob([json], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `findmy-keys-${findMyKeys.epoch}.json`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 100);
  };

  const info = useMemo(() => formatSysInfo(sysInfo), [sysInfo]);

  if (variant === "modal" && !isOpen) return null;

  const isPage = variant === "page";

  return (
    <div
      className={
        isPage
          ? "flex h-screen w-screen flex-col bg-background text-foreground"
          : "fixed inset-0 z-50 flex items-center justify-center bg-background/80 p-4 backdrop-blur-sm"
      }
    >
      <div
        className={
          isPage
            ? "mx-auto flex h-full w-full max-w-5xl flex-col overflow-hidden border-x border-border bg-card text-card-foreground"
            : "flex max-h-[90vh] w-full max-w-4xl flex-col overflow-hidden rounded-lg border border-border bg-card text-card-foreground shadow-2xl"
        }
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-border px-5 py-3.5">
          <div className="flex items-center gap-3">
            <div className="flex h-8 w-8 items-center justify-center rounded-md border border-border bg-muted text-foreground">
              <Bluetooth className="h-4 w-4" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold tracking-tight text-foreground">
                  {isPage
                    ? staticMode
                      ? "Traceveil · 蓝牙设备控制台"
                      : "Traceveil · 设备与入库"
                    : "设备同步与轨迹入库中心"}
                </h2>
                <span
                  className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium ${
                    isOnline
                      ? "border-emerald-600/30 bg-emerald-500/10 text-emerald-700"
                      : "border-amber-600/30 bg-amber-500/10 text-amber-700"
                  }`}
                >
                  <span
                    className={`h-1.5 w-1.5 rounded-full ${
                      isOnline ? "bg-emerald-600" : "bg-amber-500"
                    }`}
                  />
                  {isOnline ? "在线" : "离线模式 (SW)"}
                </span>
                {hardwareBadge && (
                  <span
                    className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[10px] font-semibold ${
                      isBoardV2
                        ? "border-sky-500/30 bg-sky-500/10 text-sky-700 dark:text-sky-300"
                        : "border-indigo-500/30 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300"
                    }`}
                  >
                    {hardwareBadge}
                  </span>
                )}
              </div>
              <p className="text-xs text-muted-foreground">
                设备状态: {statusMessage} {mtuSize ? `· MTU ${mtuSize}` : ""}
              </p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            {onOpenMap && (
              <button
                type="button"
                onClick={onOpenMap}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent hover:text-accent-foreground"
              >
                <MapIcon className="h-3.5 w-3.5 text-muted-foreground" />
                <span>打开地图</span>
              </button>
            )}
            {!isPage && onClose && (
              <button
                type="button"
                onClick={onClose}
                className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                <X className="h-4 w-4" />
              </button>
            )}
          </div>
        </div>

        {/* Tabs */}
        <div className="overflow-x-auto border-b border-border bg-muted/30 px-3 py-2 sm:px-5">
          <div className="inline-flex min-w-max items-center rounded-md bg-muted p-1">
            {(
              [
                ["ble", "蓝牙设备 & 存储", Bluetooth],
                ["antenna", "GNSS 仪表盘", Satellite],
                ...(staticMode
                  ? []
                  : ([["upload", "轨迹上传入库", Upload]] as const)),
                ["findmy", "Find My 密钥", Key],
                ["logs", `运行日志 (${logEntries.length})`, Terminal]
              ] as const
            ).map(([id, label, Icon]) => (
              <button
                key={id}
                type="button"
                onClick={() => setActiveTab(id)}
                className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-sm px-2.5 py-1.5 text-xs font-medium transition-colors sm:px-3 sm:py-1 ${
                  activeTab === id
                    ? "bg-background text-foreground shadow-sm"
                    : "text-muted-foreground hover:text-foreground"
                }`}
              >
                <Icon className="h-3.5 w-3.5" />
                <span>{label}</span>
              </button>
            ))}
          </div>
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto p-3 scrollbar-thin sm:p-5">
          {activeTab === "upload" && (
            <div className="space-y-4">
              <div
                onDrop={(e) => {
                  e.preventDefault();
                  setIsDragOver(false);
                  if (e.dataTransfer.files.length > 0) {
                    handleUploadFiles(e.dataTransfer.files);
                  }
                }}
                onDragOver={(e) => {
                  e.preventDefault();
                  setIsDragOver(true);
                }}
                onDragLeave={(e) => {
                  e.preventDefault();
                  setIsDragOver(false);
                }}
                className={`flex flex-col items-center justify-center rounded-lg border border-dashed p-10 text-center transition-colors ${
                  isDragOver
                    ? "border-foreground bg-accent/60"
                    : "border-border bg-muted/20 hover:border-muted-foreground/60"
                }`}
              >
                <CloudUpload className="mb-3 h-9 w-9 text-muted-foreground" />
                <p className="text-sm font-medium text-foreground">
                  拖拽一个或多个 <code className="rounded bg-muted px-1 py-0.5 font-mono text-xs">.gpx</code> /{" "}
                  <code className="rounded bg-muted px-1 py-0.5 font-mono text-xs">.gpz</code> /{" "}
                  <code className="rounded bg-muted px-1 py-0.5 font-mono text-xs">.gpsl0</code> /{" "}
                  <code className="rounded bg-muted px-1 py-0.5 font-mono text-xs">.gl0</code> 文件到此处
                </p>
                <p className="mt-1.5 text-xs text-muted-foreground">
                  浏览器端闭环 ETL：解析 XML / GPZ / GPSL0 → GPSL0 压缩 → 光栅化 Z15/Z21 迷雾位图，Worker 零计算纯 I/O 落盘 R2 & D1
                </p>
                <label className="mt-4 inline-flex h-8 cursor-pointer items-center rounded-md bg-primary px-4 text-xs font-medium text-primary-foreground shadow-sm transition-colors hover:bg-primary/90">
                  {isUploading ? "正在处理..." : "选择本地文件"}
                  <input
                    type="file"
                    multiple
                    accept=".gpx,.gpz,.gpsl0,.gl0"
                    disabled={isUploading}
                    onChange={(e) => {
                      if (e.target.files && e.target.files.length > 0) {
                        handleUploadFiles(e.target.files);
                      }
                      e.target.value = "";
                    }}
                    className="hidden"
                  />
                </label>
              </div>

              {uploadQueue.length > 0 && (
                <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
                  <div className="text-xs font-medium text-foreground">
                    入库队列
                  </div>
                  {uploadQueue.map((item, idx) => (
                    <div
                      key={`${item.name}-${idx}`}
                      className="flex items-center justify-between rounded-md border border-border bg-background px-3 py-2 text-xs"
                    >
                      <span className="font-mono text-foreground">
                        {item.name}
                      </span>
                      <span
                        className={
                          item.ok === true
                            ? "font-medium text-emerald-600"
                            : item.ok === false
                              ? "font-medium text-red-600"
                              : "text-muted-foreground"
                        }
                      >
                        {item.status}
                      </span>
                    </div>
                  ))}
                </div>
              )}

              <div className="flex items-center justify-between rounded-lg border border-border bg-muted/20 px-4 py-3">
                <div>
                  <div className="text-xs font-medium text-foreground">
                    从 D1 轨迹真源全量重刷全局迷雾
                  </div>
                  <div className="text-[11px] text-muted-foreground">
                    删除或覆盖坏轨迹后，在浏览器端拉取全部 GPSL0（~1.1 MB）重新光栅化并覆写 R2
                  </div>
                </div>
                <button
                  type="button"
                  disabled={Boolean(rebuildStage) || !isOnline}
                  onClick={async () => {
                    setRebuildStage("拉取 GPSL0...");
                    try {
                      let rebuiltRegions: VisitedRegion[] | undefined;
                      const rebuilt = await rebuildGlobalFogInBrowser(
                        (msg) => setRebuildStage(msg),
                        (regions) => {
                          rebuiltRegions = regions;
                        }
                      );
                      onFogRebuilt?.(rebuilt, rebuiltRegions);
                      logger.success(
                        `全局迷雾重刷完成: ${rebuilt.tileCount} 瓦片 · ${rebuilt.exploredAreaKm2} km²`
                      );
                    } catch (err) {
                      logger.error(
                        `重刷失败: ${err instanceof Error ? err.message : String(err)}`
                      );
                    } finally {
                      setRebuildStage(null);
                    }
                  }}
                  className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-50"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${rebuildStage ? "animate-spin" : ""}`}
                  />
                  <span>{rebuildStage || "重刷全局迷雾"}</span>
                </button>
              </div>
            </div>
          )}

          {activeTab === "ble" && (
            <div className="space-y-5">
              {!isBluetoothSupported && (
                <div className="flex items-center gap-2 rounded-md border border-destructive/40 bg-destructive/10 p-3 text-xs text-destructive">
                  <AlertTriangle className="h-4 w-4 shrink-0 text-destructive" />
                  <span>
                    当前浏览器不支持 Web Bluetooth，请使用桌面/Android 版 Chrome 或 Edge。
                  </span>
                </div>
              )}

              {/* Connection & Commands */}
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  onClick={handleConnect}
                  disabled={!isBluetoothSupported || isConnecting}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground shadow-sm transition-colors hover:bg-primary/90 disabled:opacity-50"
                >
                  <Power className="h-3.5 w-3.5" />
                  {isConnected ? "断开连接" : "连接设备"}
                </button>
                <button
                  type="button"
                  onClick={handleQueryStatus}
                  disabled={!isConnected}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-40"
                >
                  <Activity className="h-3.5 w-3.5" />
                  查询状态
                </button>
                {agnssInfo?.protocol === CONSTANTS.AGNSS_PROTOCOL.LC76G_FLASH_EPO && (
                  <select
                    aria-label="LC76G EPO 档位"
                    value={epoProfile}
                    disabled={!isConnected || isAgnssBusy}
                    onChange={(e) => setEpoProfile(e.target.value as EpoProfile)}
                    className="h-8 rounded-md border border-input bg-background px-2 text-xs text-foreground shadow-sm disabled:opacity-40"
                  >
                    <option value="3d">3天精简 (~96KB)</option>
                    <option value="14d">长周期 (~9天 · ~310KB)</option>
                  </select>
                )}
                <button
                  type="button"
                  onClick={handleAgnss}
                  disabled={!isConnected || isAgnssBusy}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-40"
                >
                  <Satellite className="h-3.5 w-3.5" />
                  {isCasicV1 ? "注入 CASIC 实时星历" : "同步 EPO 星历"}
                </button>
                <button
                  type="button"
                  onClick={handleGpsWakeup}
                  disabled={!isConnected}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-40"
                >
                  <RefreshCw className="h-3.5 w-3.5" />
                  唤醒 GPS
                </button>
                <div className="flex flex-wrap items-center gap-1.5">
                  <div className="inline-flex h-8 items-center rounded-md border border-border bg-muted/40 p-0.5 text-[11px]">
                    {(
                      [
                        { label: "30m", min: 30 },
                        { label: "1h", min: 60 },
                        { label: "2h", min: 120 },
                        { label: "4h", min: 240 },
                        { label: "8h", min: 480 },
                        { label: "12h", min: 720 }
                      ] as const
                    ).map((preset) => (
                      <button
                        key={preset.min}
                        type="button"
                        disabled={!isConnected}
                        onClick={() => void applyKeepAliveMinutes(preset.min)}
                        className={`h-7 rounded px-2 font-medium transition-colors disabled:opacity-40 ${
                          keepAliveMinutes === preset.min && isKeepAliveActive
                            ? "bg-amber-500 text-white shadow-sm"
                            : "text-muted-foreground hover:bg-background hover:text-foreground"
                        }`}
                      >
                        {preset.label}
                      </button>
                    ))}
                  </div>
                  <input
                    type="number"
                    min={1}
                    max={720}
                    value={keepAliveMinutes}
                    disabled={!isConnected || isKeepAliveActive}
                    onChange={(e) =>
                      setKeepAliveMinutes(
                        Math.max(1, Math.min(720, Number(e.target.value) || 1))
                      )
                    }
                    className="h-8 w-16 rounded-md border border-input bg-background px-2 py-1 text-center text-xs text-foreground shadow-sm"
                  />
                  <button
                    type="button"
                    onClick={handleKeepAlive}
                    disabled={!isConnected}
                    className={`inline-flex h-8 items-center gap-1.5 rounded-md border px-3 text-xs font-medium transition-colors disabled:opacity-40 ${
                      isKeepAliveActive
                        ? "border-rose-500/40 bg-rose-500/10 text-rose-700 hover:bg-rose-500/20"
                        : "border-border bg-background text-foreground hover:bg-accent"
                    }`}
                  >
                    <Timer className="h-3.5 w-3.5" />
                    {isKeepAliveActive
                      ? `取消保活 (${keepAliveRemainingText})`
                      : "GPS 保活(分)"}
                  </button>
                </div>
                {isConnected &&
                  ((bleServiceRef.current?.getCapabilities() ?? 0) & CAP_TRACK_PROFILE) !== 0 && (
                    <div
                      className="inline-flex h-8 items-center rounded-md border border-border bg-muted/40 p-0.5 text-xs"
                      title="导航模式 (Profile)：切换 GNSS 动态模型（LC76G / L76K）、速度上限与休眠门限"
                    >
                      {(
                        [
                          { id: 1 as TrackProfile, label: "步行" },
                          { id: 0 as TrackProfile, label: "驾车·高铁" },
                          { id: 2 as TrackProfile, label: "飞行" }
                        ] as const
                      ).map((opt) => {
                        const active = trackProfile === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            disabled={isProfileBusy}
                            onClick={() => void handleSetTrackProfile(opt.id)}
                            className={`h-7 rounded px-2.5 text-xs font-medium transition-colors disabled:opacity-50 ${
                              active
                                ? "bg-indigo-600 text-white shadow-sm"
                                : "text-muted-foreground hover:text-foreground"
                            }`}
                          >
                            {opt.label}
                          </button>
                        );
                      })}
                    </div>
                  )}
                {isConnected &&
                  ((bleServiceRef.current?.getCapabilities() ?? 0) & CAP_DISPLAY_BRIGHTNESS) !==
                    0 && (
                    <div
                      className="inline-flex h-8 items-center rounded-md border border-border bg-muted/40 p-0.5 text-xs"
                      title="OLED 亮度模式：自动模式依日出日落切换夜间低亮/白天标准，息屏前 10 秒统一渐暗"
                    >
                      <span className="px-2 text-[11px] font-medium text-muted-foreground">
                        亮度
                      </span>
                      {(
                        [
                          { id: 0 as DisplayBrightnessMode, label: "自动" },
                          { id: 1 as DisplayBrightnessMode, label: "低" },
                          { id: 2 as DisplayBrightnessMode, label: "中" },
                          { id: 3 as DisplayBrightnessMode, label: "高" }
                        ] as const
                      ).map((opt) => {
                        const active = displayBrightness === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            disabled={isBrightnessBusy}
                            onClick={() => void handleSetDisplayBrightness(opt.id)}
                            className={`h-7 rounded px-2 text-xs font-medium transition-colors disabled:opacity-50 ${
                              active
                                ? "bg-amber-600 text-white shadow-sm"
                                : "text-muted-foreground hover:text-foreground"
                            }`}
                          >
                            {opt.label}
                          </button>
                        );
                      })}
                    </div>
                  )}
              </div>

              {agnssProgress && (
                <div className="space-y-1.5 rounded-lg border border-indigo-500/30 bg-indigo-500/10 px-3.5 py-2.5 text-xs">
                  <div className="flex items-center justify-between font-semibold text-indigo-700 dark:text-indigo-300">
                    <span>{agnssProgress.stage}</span>
                    {agnssProgress.percent !== null && (
                      <span className="tabular-nums">{agnssProgress.percent}%</span>
                    )}
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-indigo-500/20">
                    {agnssProgress.percent !== null ? (
                      <div
                        className="h-full rounded-full bg-indigo-600 transition-all duration-150"
                        style={{ width: `${agnssProgress.percent}%` }}
                      />
                    ) : (
                      <div className="h-full w-1/3 animate-pulse rounded-full bg-indigo-600" />
                    )}
                  </div>
                  <div className="text-[11px] text-muted-foreground tabular-nums">
                    {agnssProgress.detail}
                  </div>
                </div>
              )}
              {!agnssProgress && agnssStatus && (
                <div className="rounded-lg border border-sky-500/30 bg-sky-500/10 px-3 py-2 text-xs text-sky-800 dark:text-sky-200">
                  A-GNSS: {agnssStatus}
                </div>
              )}
              {isConnected && isCasicV1 && !agnssProgress && (
                <div className="rounded-lg border border-sky-500/30 bg-sky-500/10 px-3.5 py-2.5 text-xs text-sky-900 dark:text-sky-200">
                  <div className="flex items-center gap-2">
                    <span className="inline-flex items-center rounded-full bg-sky-500/15 px-2 py-0.5 text-[10px] font-semibold text-sky-700 dark:text-sky-300">
                      实时按需
                    </span>
                    <span className="font-semibold">V1 (L76K) 使用实时 CASIC 广播星历</span>
                  </div>
                  <div className="mt-1 text-[11px] opacity-80">
                    写入模块 RAM（有效约 2–4 小时，不支持 Flash 持久存储或余量查询），出发前联网点击「注入 CASIC 实时星历」即可加速冷启动
                  </div>
                </div>
              )}
              {isConnected &&
                !agnssProgress &&
                agnssInfo?.protocol === CONSTANTS.AGNSS_PROTOCOL.LC76G_FLASH_EPO &&
                (() => {
                  const v = describeAgnssValidity(agnssInfo);
                  const toneStyles: Record<AgnssValidityView["tone"], string> = {
                    emerald: "border-emerald-500/30 bg-emerald-500/10 text-emerald-900 dark:text-emerald-200",
                    amber: "border-amber-500/35 bg-amber-500/10 text-amber-900 dark:text-amber-200",
                    rose: "border-rose-500/35 bg-rose-500/10 text-rose-900 dark:text-rose-200",
                    sky: "border-sky-500/30 bg-sky-500/10 text-sky-900 dark:text-sky-200",
                    muted: "border-border bg-muted/40 text-muted-foreground"
                  };
                  const pillStyles: Record<AgnssValidityView["tone"], string> = {
                    emerald: "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300",
                    amber: "bg-amber-500/15 text-amber-700 dark:text-amber-300",
                    rose: "bg-rose-500/15 text-rose-700 dark:text-rose-300",
                    sky: "bg-sky-500/15 text-sky-700 dark:text-sky-300",
                    muted: "bg-muted text-muted-foreground"
                  };
                  return (
                    <div className={`rounded-lg border px-3.5 py-2.5 text-xs ${toneStyles[v.tone]}`}>
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <span
                            className={`inline-flex items-center rounded-full px-2 py-0.5 text-[10px] font-semibold ${pillStyles[v.tone]}`}
                          >
                            {v.pill}
                          </span>
                          <span className="font-semibold">{v.headline}</span>
                        </div>
                        <label className="inline-flex cursor-pointer items-center gap-1.5 text-[11px] font-medium opacity-90 select-none">
                          <input
                            type="checkbox"
                            checked={autoRenewAgnss}
                            onChange={(e) => {
                              const next = e.target.checked;
                              setAutoRenewAgnss(next);
                              try {
                                window.localStorage.setItem(
                                  AGNSS_AUTO_RENEW_STORAGE_KEY,
                                  String(next)
                                );
                              } catch {
                                // Ignore storage errors
                              }
                            }}
                            className="h-3.5 w-3.5 rounded border-current accent-primary"
                          />
                          <span>连接时自动续期 (任一星座 &lt;24h)</span>
                        </label>
                      </div>
                      {v.subline && (
                        <div className="mt-1 text-[11px] opacity-80">{v.subline}</div>
                      )}
                      {v.hasSets && (
                        <div className="mt-2 flex flex-wrap gap-1.5 text-[11px] font-medium">
                          {v.constellations.map((c) => (
                            <span
                              key={c.label}
                              className={`rounded px-2 py-0.5 ${
                                c.expired
                                  ? "bg-rose-500/15 text-rose-700 dark:text-rose-300"
                                  : c.soon
                                    ? "bg-amber-500/15 text-amber-700 dark:text-amber-300"
                                    : "bg-background/60"
                              }`}
                            >
                              {c.label} {c.text}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  );
                })()}
              {sysInfoError && (
                <div className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-700">
                  {sysInfoError}
                </div>
              )}

              {/* System Snapshot */}
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                {[
                  ["纬度", info.latitude],
                  ["经度", info.longitude],
                  ["海拔", info.altitude],
                  ["卫星 / HDOP", `${info.satellites} / ${info.hdop}`],
                  ["速度", info.speed],
                  ["电量", info.battery],
                  ["GPS 状态", info.gpsState],
                  ["温压", `${info.temperature} · ${info.pressure}`]
                ].map(([label, value]) => (
                  <div
                    key={label}
                    className="rounded-lg border border-border bg-muted/35 p-2.5"
                  >
                    <div className="text-[10px] text-muted-foreground">{label}</div>
                    <div className="mt-0.5 font-mono text-xs font-medium text-foreground">
                      {value}
                    </div>
                  </div>
                ))}
              </div>

              {/* Device File Browser */}
              {(() => {
                const anyFileBusy = activeFileAction !== null || isListing;
                return (
              <div className="space-y-3 rounded-xl border border-border bg-muted/25 p-3.5">
                <div className="flex items-center justify-between">
                  <div className="flex items-center gap-2 text-xs font-semibold text-foreground">
                    <FolderOpen className="h-4 w-4 text-sky-600" />
                    <span>设备文件系统 ({currentPath})</span>
                  </div>
                  <div className="flex items-center gap-2">
                    {activeFileAction && (
                      <button
                        type="button"
                        onClick={() => void fileServiceRef.current?.abortDownload()}
                        className="inline-flex items-center gap-1 rounded-md border border-rose-500/40 bg-rose-500/10 px-2.5 py-1 text-xs font-medium text-rose-700 hover:bg-rose-500/20"
                      >
                        <X className="h-3 w-3" />
                        取消传输
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => listDirectory(currentPath)}
                      disabled={!isConnected || anyFileBusy}
                      className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2.5 py-1 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-40"
                    >
                      <RefreshCw className="h-3 w-3" />
                      {isListing ? "刷新中..." : "刷新目录"}
                    </button>
                  </div>
                </div>

                <div className="max-h-60 space-y-1.5 overflow-y-auto scrollbar-thin">
                  {displayEntries.length === 0 ? (
                    <div className="py-6 text-center text-xs text-muted-foreground">
                      {isConnected ? "当前目录为空" : "连接蓝牙设备后可浏览设备轨迹"}
                    </div>
                  ) : (
                    displayEntries.map((entry) => {
                      const isDir = entry.type === ENTRY_TYPE.DIRECTORY;
                      return (
                        <div
                          key={entry.path}
                          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-background px-3 py-2 shadow-sm"
                        >
                          <div className="flex items-center gap-2">
                            {isDir ? (
                              <Folder className="h-4 w-4 text-amber-500" />
                            ) : (
                              <FileDown className="h-4 w-4 text-muted-foreground" />
                            )}
                            <button
                              type="button"
                              disabled={!isDir || anyFileBusy}
                              onClick={() => isDir && listDirectory(entry.path)}
                              className={`text-xs font-medium disabled:opacity-40 ${
                                isDir
                                  ? "text-amber-700 hover:underline"
                                  : "text-foreground"
                              }`}
                            >
                              {entry.name}
                            </button>
                            {!isDir && (
                              <span className="font-mono text-[10px] text-muted-foreground">
                                {formatFileSize(entry.size)}
                              </span>
                            )}
                          </div>

                          {!isDir && (
                            <div className="flex flex-wrap gap-1.5">
                              {!staticMode && (
                                <button
                                  type="button"
                                  disabled={anyFileBusy}
                                  onClick={() => handleBleSyncToCloud(entry)}
                                  className="inline-flex items-center gap-1 rounded-md border border-sky-500/30 bg-sky-500/10 px-2 py-1 text-[11px] font-medium text-sky-700 hover:bg-sky-500/20 disabled:opacity-40"
                                >
                                  <CloudUpload className="h-3 w-3" />
                                  入库
                                </button>
                              )}
                              <button
                                type="button"
                                disabled={anyFileBusy}
                                onClick={() => handleBlePreview(entry)}
                                className="inline-flex items-center gap-1 rounded-md border border-border bg-secondary px-2 py-1 text-[11px] font-medium text-secondary-foreground hover:bg-accent disabled:opacity-40"
                              >
                                <Eye className="h-3 w-3" />
                                预览
                              </button>
                              <button
                                type="button"
                                disabled={anyFileBusy}
                                onClick={() => handleBleDownloadGpx(entry)}
                                className="inline-flex items-center gap-1 rounded-md border border-border bg-secondary px-2 py-1 text-[11px] font-medium text-secondary-foreground hover:bg-accent disabled:opacity-40"
                              >
                                <MapIcon className="h-3 w-3" />
                                GPX
                              </button>
                              <button
                                type="button"
                                disabled={anyFileBusy}
                                title="下载原始文件"
                                onClick={() => handleBleDownloadRaw(entry)}
                                className="inline-flex items-center gap-1 rounded-md border border-border bg-secondary px-2 py-1 text-[11px] font-medium text-secondary-foreground hover:bg-accent disabled:opacity-40"
                              >
                                <Download className="h-3 w-3" />
                                原文件
                              </button>
                              {confirmDeletePath === entry.path ? (
                                <button
                                  type="button"
                                  disabled={anyFileBusy}
                                  onClick={() => handleBleDelete(entry)}
                                  className="inline-flex items-center gap-1 rounded-md bg-rose-600 px-2 py-1 text-[11px] text-white disabled:opacity-40"
                                >
                                  确认删除
                                </button>
                              ) : (
                                <button
                                  type="button"
                                  disabled={anyFileBusy}
                                  onClick={() => setConfirmDeletePath(entry.path)}
                                  className="inline-flex items-center gap-1 rounded-md border border-rose-500/30 px-2 py-1 text-[11px] text-rose-600 hover:bg-rose-500/10 disabled:opacity-40"
                                >
                                  <Trash2 className="h-3 w-3" />
                                </button>
                              )}
                            </div>
                          )}
                        </div>
                      );
                    })
                  )}
                </div>
              </div>
                );
              })()}
            </div>
          )}

          {activeTab === "antenna" && (
            <AntennaPanel
              bleService={bleServiceRef.current}
              isConnected={isConnected}
              sysInfo={sysInfo}
              logger={logger}
            />
          )}

          {activeTab === "findmy" && (
            <div className="space-y-4">
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  onClick={handleFindMyGenerate}
                  disabled={findMyBusy}
                  className="rounded-md border border-border bg-background px-3.5 py-2 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-40"
                >
                  生成密钥
                </button>
                <button
                  type="button"
                  onClick={handleFindMyProvision}
                  disabled={!isConnected || !findMyKeys || findMyBusy}
                  className="rounded-md bg-primary px-3.5 py-2 text-xs font-semibold text-primary-foreground shadow-sm transition-colors hover:bg-primary/90 disabled:opacity-40"
                >
                  写入设备
                </button>
                <button
                  type="button"
                  onClick={handleFindMyDump}
                  disabled={!isConnected || findMyBusy}
                  className="rounded-md border border-border bg-background px-3.5 py-2 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-40"
                >
                  读取设备密钥
                </button>
                <button
                  type="button"
                  onClick={handleFindMyStatus}
                  disabled={!isConnected || findMyBusy}
                  className="rounded-md border border-border bg-background px-3.5 py-2 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-40"
                >
                  查询广播状态
                </button>
              </div>
              {findMyEnabled !== null && (
                <div className="text-xs text-muted-foreground">
                  状态:{" "}
                  <span
                    className={
                      findMyEnabled ? "font-medium text-emerald-600" : "text-muted-foreground"
                    }
                  >
                    {findMyEnabled ? "FindMy Active" : "FindMy Inactive"}
                  </span>
                </div>
              )}
              {findMyKeys && (
                <div className="space-y-2 rounded-xl border border-border bg-muted/35 p-3 font-mono text-xs text-foreground">
                  <div>
                    Epoch: {new Date(findMyKeys.epoch * 1000).toISOString()}
                  </div>
                  <div className="break-all">
                    PubKey (x):{" "}
                    {Array.from(findMyKeys.publicKey.slice(1, 29))
                      .map((b) => b.toString(16).padStart(2, "0"))
                      .join("")}
                  </div>
                  <button
                    type="button"
                    onClick={handleFindMyExport}
                    className="mt-2 inline-flex items-center gap-1.5 rounded-md border border-border bg-background px-3 py-1.5 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent"
                  >
                    <Download className="h-3.5 w-3.5" />
                    导出 JSON 备份
                  </button>
                </div>
              )}
            </div>
          )}

          {activeTab === "logs" && (
            <div className="space-y-2">
              <div className="flex justify-end">
                <button
                  type="button"
                  onClick={clearLogs}
                  className="rounded-md border border-border bg-background px-2.5 py-1 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent"
                >
                  清空日志
                </button>
              </div>
              <div className="max-h-80 space-y-1.5 overflow-y-auto rounded-xl border border-border bg-muted/35 p-3 font-mono text-xs scrollbar-thin">
                {logEntries.length === 0 ? (
                  <div className="text-muted-foreground">暂无日志</div>
                ) : (
                  logEntries.map((entry) => (
                    <div key={entry.id} className="flex gap-2">
                      <span className="text-muted-foreground">[{entry.time}]</span>
                      <span
                        className={
                          entry.level === "error"
                            ? "text-rose-600"
                            : entry.level === "success"
                              ? "text-emerald-600"
                              : "text-foreground"
                        }
                      >
                        {entry.message}
                      </span>
                    </div>
                  ))
                )}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};

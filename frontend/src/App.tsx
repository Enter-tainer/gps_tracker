import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { Loader2 } from "lucide-react";

import { DeviceSyncModal } from "./components/DeviceSyncModal.tsx";
import { computeTrackStatsAndOverview } from "./services/gpsCodec.ts";
import { initGpsl0Wasm } from "./services/gpsl0/index.ts";
import { createEmptyFogPack } from "./services/fogEngine.ts";
import {
  fetchAndDecodeFog,
  setTrackPointsInCache
} from "./services/trackCache.ts";
import type {
  BootstrapResponse,
  BootstrapStats,
  FogPackData,
  GpsPoint,
  TrackMetadata,
  VisitedRegion
} from "./types/track.ts";

const MapWorkspace = lazy(() => import("./components/MapWorkspace.tsx"));

const IS_STATIC_MODE = import.meta.env.VITE_STATIC_MODE === "true";
const BASE_PREFIX = (import.meta.env.BASE_URL || "/").replace(/\/+$/, "");

type AppRoute = "/" | "/map";

function readRoute(): AppRoute {
  if (typeof window === "undefined") return "/";
  const pathname = window.location.pathname;
  const rel =
    BASE_PREFIX && pathname.startsWith(BASE_PREFIX)
      ? pathname.slice(BASE_PREFIX.length) || "/"
      : pathname;
  return rel.startsWith("/map") ? "/map" : "/";
}

const EMPTY_STATS: BootstrapStats = {
  trackCount: 0,
  totalPoints: 0,
  totalDistanceM: 0,
  totalDurationS: 0,
  totalElevGainM: 0,
  firstDate: null,
  lastDate: null,
  visitedTilesZ15: 0,
  exploredCellsZ21: 0,
  exploredAreaKm2: 0
};

export default function App() {
  const [route, setRoute] = useState<AppRoute>(readRoute);
  const [hasVisitedMap, setHasVisitedMap] = useState<boolean>(
    () => readRoute() === "/map"
  );
  const [tracks, setTracks] = useState<TrackMetadata[]>([]);
  const [visitedRegions, setVisitedRegions] = useState<VisitedRegion[]>([]);
  const [stats, setStats] = useState<BootstrapStats>(EMPTY_STATS);
  const [fogPack, setFogPack] = useState<FogPackData | null>(null);
  const [loadedTrackPoints, setLoadedTrackPoints] = useState<
    Record<string, GpsPoint[]>
  >({});
  const [selectedTrackIds, setSelectedTrackIds] = useState<string[]>([]);
  const [hasBootstrapped, setHasBootstrapped] = useState(false);
  const visitedRegionsLoadedRef = useRef(false);

  const navigate = useCallback((nextRoute: AppRoute) => {
    if (!IS_STATIC_MODE) {
      const targetPath =
        nextRoute === "/map" ? `${BASE_PREFIX}/map` : `${BASE_PREFIX}/`;
      if (window.location.pathname !== targetPath) {
        window.history.pushState(null, "", targetPath);
      }
    }
    if (nextRoute === "/map") {
      setHasVisitedMap(true);
    }
    setRoute(nextRoute);
  }, []);

  useEffect(() => {
    const onPopState = () => {
      const next = readRoute();
      if (next === "/map") setHasVisitedMap(true);
      setRoute(next);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const ensureFogPack = useCallback(async (): Promise<FogPackData> => {
    if (fogPack) return fogPack;
    if (IS_STATIC_MODE) {
      const empty = createEmptyFogPack();
      setFogPack(empty);
      return empty;
    }
    const loaded = await fetchAndDecodeFog();
    setFogPack(loaded);
    return loaded;
  }, [fogPack]);

  const ensureVisitedRegions = useCallback(async (): Promise<
    VisitedRegion[] | null
  > => {
    if (IS_STATIC_MODE) return [];
    if (hasBootstrapped || visitedRegionsLoadedRef.current) {
      return visitedRegions;
    }
    try {
      const resp = await fetch("/api/bootstrap", { redirect: "manual" });
      if (resp.type === "opaqueredirect" || !resp.ok) {
        return null;
      }
      const boot = (await resp.json()) as BootstrapResponse;
      if (Array.isArray(boot.regions)) {
        visitedRegionsLoadedRef.current = true;
        setVisitedRegions(boot.regions);
        return boot.regions;
      }
      return null;
    } catch {
      return null;
    }
  }, [hasBootstrapped, visitedRegions]);

  const handleFogRebuilt = useCallback(
    (rebuiltPack: FogPackData, rebuiltRegions?: VisitedRegion[]) => {
      setFogPack(rebuiltPack);
      if (rebuiltRegions) {
        visitedRegionsLoadedRef.current = true;
        setVisitedRegions(rebuiltRegions);
      }
      setStats((prev) => ({
        ...prev,
        visitedTilesZ15: rebuiltPack.tileCount,
        exploredCellsZ21: rebuiltPack.totalCells,
        exploredAreaKm2: rebuiltPack.exploredAreaKm2
      }));
    },
    []
  );

  const handleTrackUploaded = useCallback(
    (
      track: TrackMetadata,
      points: GpsPoint[],
      updatedFogPack: FogPackData,
      updatedVisitedRegions?: VisitedRegion[]
    ) => {
      setTrackPointsInCache(track.id, points);
      setLoadedTrackPoints((prev) => ({ ...prev, [track.id]: points }));
      setFogPack(updatedFogPack);
      if (updatedVisitedRegions) {
        setVisitedRegions(updatedVisitedRegions);
      }
      setTracks((prev) => {
        const nextTracks = [
          track,
          ...prev.filter((t) => t.id !== track.id)
        ].sort(
          (a, b) => b.date.localeCompare(a.date) || b.start_time - a.start_time
        );
        const dates = nextTracks.map((t) => t.date).sort();
        setStats({
          trackCount: nextTracks.length,
          totalPoints: nextTracks.reduce((s, t) => s + t.point_count, 0),
          totalDistanceM: Math.round(
            nextTracks.reduce((s, t) => s + t.distance_m, 0)
          ),
          totalDurationS: nextTracks.reduce((s, t) => s + t.duration_s, 0),
          totalElevGainM: Math.round(
            nextTracks.reduce((s, t) => s + t.elev_gain_m, 0)
          ),
          firstDate: dates[0] ?? null,
          lastDate: dates[dates.length - 1] ?? null,
          visitedTilesZ15: updatedFogPack.tileCount,
          exploredCellsZ21: updatedFogPack.totalCells,
          exploredAreaKm2: updatedFogPack.exploredAreaKm2
        });
        return nextTracks;
      });
      setSelectedTrackIds([track.id]);
    },
    []
  );

  const handlePreviewLocalTrack = useCallback(
    async (name: string, points: GpsPoint[]) => {
      await initGpsl0Wasm();
      const previewId = `preview-${name}`;
      const summary = computeTrackStatsAndOverview(points);
      const previewTrack: TrackMetadata = {
        id: previewId,
        date: new Date((summary.startTime || Date.now() / 1000) * 1000)
          .toISOString()
          .slice(0, 10),
        title: `预览: ${name}`,
        source_file: name,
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
        r2_key: "",
        overview_coords: summary.overviewCoords,
        created_at: Math.floor(Date.now() / 1000)
      };
      setTrackPointsInCache(previewId, points);
      setLoadedTrackPoints((prev) => ({ ...prev, [previewId]: points }));
      setTracks((prev) => [
        previewTrack,
        ...prev.filter((t) => t.id !== previewId)
      ]);
      setSelectedTrackIds([previewId]);
      navigate("/map");
    },
    [navigate]
  );

  return (
    <>
      {/* Keep DeviceSyncModal mounted across route switches so Web Bluetooth stays connected */}
      <div className={route === "/" ? "contents" : "hidden"}>
        <DeviceSyncModal
          variant="page"
          staticMode={IS_STATIC_MODE}
          isRouteVisible={route === "/"}
          onOpenMap={
            IS_STATIC_MODE
              ? tracks.length > 0
                ? () => navigate("/map")
                : undefined
              : () => navigate("/map")
          }
          fogPack={fogPack}
          existingVisitedRegions={visitedRegions}
          ensureFogPack={ensureFogPack}
          ensureVisitedRegions={ensureVisitedRegions}
          onTrackUploaded={handleTrackUploaded}
          onPreviewLocalTrack={handlePreviewLocalTrack}
          onFogRebuilt={handleFogRebuilt}
        />
      </div>

      {/* Lazy-load MapWorkspace only after /map is visited */}
      {hasVisitedMap && (
        <div className={route === "/map" ? "contents" : "hidden"}>
          <Suspense
            fallback={
              <div className="flex h-viewport w-screen items-center justify-center bg-background text-sm text-muted-foreground">
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                <span>正在加载地图引擎...</span>
              </div>
            }
          >
            <MapWorkspace
              staticMode={IS_STATIC_MODE}
              tracks={tracks}
              setTracks={setTracks}
              visitedRegions={visitedRegions}
              setVisitedRegions={setVisitedRegions}
              stats={stats}
              setStats={setStats}
              fogPack={fogPack}
              setFogPack={setFogPack}
              loadedTrackPoints={loadedTrackPoints}
              setLoadedTrackPoints={setLoadedTrackPoints}
              selectedTrackIds={selectedTrackIds}
              setSelectedTrackIds={setSelectedTrackIds}
              hasBootstrapped={hasBootstrapped}
              setHasBootstrapped={setHasBootstrapped}
              onNavigateDevice={() => navigate("/")}
              onFogRebuilt={handleFogRebuilt}
            />
          </Suspense>
        </div>
      )}
    </>
  );
}

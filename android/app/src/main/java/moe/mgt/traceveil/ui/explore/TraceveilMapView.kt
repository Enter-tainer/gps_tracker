package moe.mgt.traceveil.ui.explore

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.PointF
import android.os.Bundle
import android.view.Gravity
import android.view.View
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import moe.mgt.traceveil.core.cloud.CloudVisitedRegion
import moe.mgt.traceveil.core.track.PreviewCoord
import org.maplibre.android.MapLibre
import org.maplibre.android.camera.CameraPosition
import org.maplibre.android.camera.CameraUpdateFactory
import org.maplibre.android.geometry.LatLng
import org.maplibre.android.geometry.LatLngBounds
import org.maplibre.android.maps.MapLibreMap
import org.maplibre.android.maps.MapView
import org.maplibre.android.maps.Style
import org.maplibre.android.style.expressions.Expression
import org.maplibre.android.style.layers.CircleLayer
import org.maplibre.android.style.layers.FillLayer
import org.maplibre.android.style.layers.Layer
import org.maplibre.android.style.layers.LineLayer
import org.maplibre.android.style.layers.Property
import org.maplibre.android.style.layers.PropertyFactory
import org.maplibre.android.style.layers.RasterLayer
import org.maplibre.android.style.layers.SymbolLayer
import org.maplibre.android.style.sources.GeoJsonSource
import org.maplibre.android.style.sources.RasterSource
import org.maplibre.android.style.sources.TileSet
import org.maplibre.android.style.sources.VectorSource
import java.util.Locale
import kotlin.math.asin
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sin
import kotlin.math.sqrt
import android.graphics.Color as AndroidColor

/** One administrative-region vector source layer and the zoom window where it is shown. */
private data class RegionTier(
    val sourceLayer: String,
    val minZoom: Float,
    val maxZoom: Float,
)

/**
 * Full-screen MapLibre GL map with OpenFreeMap styles, a local Rust-rendered fog/region raster overlay,
 * and GeoJSON layers for cloud track overviews, the selected track, playback pin and the live BLE trail.
 *
 * Every coordinate (camera, GeoJSON layers, long-press reports) is plain WGS-84: the OpenFreeMap
 * basemap and all Traceveil data share the same datum, so no display correction is applied.
 */
@Composable
fun TraceveilMapView(
    snapshot: MapDataSnapshot,
    styleChoice: MapStyleChoice,
    cameraRequest: MapCameraRequest?,
    mvtFetcher: suspend (z: Int, x: Int, y: Int) -> ByteArray,
    onZoomChanged: (Double) -> Unit,
    onLongPressWgs: (Double, Double) -> Unit,
    onStyleLoaded: () -> Unit,
    modifier: Modifier = Modifier,
    showRailway: Boolean = false,
    showTerrain: Boolean = false,
    isDrawingBbox: Boolean = false,
    onBboxDrawnWgs: (minLat: Double, minLon: Double, maxLat: Double, maxLon: Double) -> Unit = { _, _, _, _ -> },
) {
    val context = LocalContext.current
    val density = LocalDensity.current.density

    val latestMvtFetcher by rememberUpdatedState(mvtFetcher)
    val latestZoom by rememberUpdatedState(onZoomChanged)
    val latestLongPress by rememberUpdatedState(onLongPressWgs)
    val latestStyleLoaded by rememberUpdatedState(onStyleLoaded)
    val latestBboxDrawn by rememberUpdatedState(onBboxDrawnWgs)
    var dragStart by remember { mutableStateOf<Offset?>(null) }
    var dragCurrent by remember { mutableStateOf<Offset?>(null) }

    val server = remember { OverlayTileServer { z, x, y -> latestMvtFetcher(z, x, y) } }
    val controller =
        remember {
            TraceveilMapController(
                context = context,
                server = server,
                density = density,
                zoomCallback = { latestZoom(it) },
                longPressCallback = { lat, lon -> latestLongPress(lat, lon) },
                styleCallback = { latestStyleLoaded() },
            )
        }

    val mapView =
        remember {
            MapLibre.getInstance(context)
            MapView(context).apply { onCreate(Bundle()) }
        }
    var mapBound by remember { mutableStateOf(false) }

    LaunchedEffect(mapView) {
        mapView.getMapAsync { map ->
            controller.bind(map)
            mapBound = true
            controller.setStyleIfNeeded(styleChoice, showRailway, showTerrain)
        }
    }
    SideEffect { controller.submitSnapshot(snapshot) }
    LaunchedEffect(snapshot) { controller.submitSnapshot(snapshot) }
    LaunchedEffect(styleChoice, showRailway, showTerrain, mapBound) {
        if (mapBound) controller.setStyleIfNeeded(styleChoice, showRailway, showTerrain)
    }
    LaunchedEffect(cameraRequest?.token, mapBound) {
        if (cameraRequest != null) controller.submitCamera(cameraRequest)
    }
    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner, mapView) {
        val lifecycle = lifecycleOwner.lifecycle
        val observer =
            LifecycleEventObserver { _, event ->
                when (event) {
                    Lifecycle.Event.ON_START -> mapView.onStart()
                    Lifecycle.Event.ON_RESUME -> mapView.onResume()
                    Lifecycle.Event.ON_PAUSE -> mapView.onPause()
                    Lifecycle.Event.ON_STOP -> mapView.onStop()
                    else -> Unit
                }
            }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            try {
                mapView.onPause()
            } catch (_: Exception) {
            }
            try {
                mapView.onStop()
            } catch (_: Exception) {
            }
            try {
                mapView.onDestroy()
            } catch (_: Exception) {
            }
            controller.destroy()
            server.close()
        }
    }

    Box(modifier.fillMaxSize().background(MaterialTheme.colorScheme.surfaceContainer)) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { mapView },
        )
        if (isDrawingBbox) {
            Canvas(
                modifier =
                    Modifier
                        .fillMaxSize()
                        .pointerInput(Unit) {
                            detectDragGestures(
                                onDragStart = { start ->
                                    dragStart = start
                                    dragCurrent = start
                                },
                                onDrag = { change, _ ->
                                    change.consume()
                                    dragCurrent = change.position
                                },
                                onDragCancel = {
                                    dragStart = null
                                    dragCurrent = null
                                },
                                onDragEnd = {
                                    val s = dragStart
                                    val e = dragCurrent
                                    dragStart = null
                                    dragCurrent = null
                                    if (s != null && e != null) {
                                        val dx = kotlin.math.abs(e.x - s.x)
                                        val dy = kotlin.math.abs(e.y - s.y)
                                        if (dx >= 12f && dy >= 12f) {
                                            val proj = controller.map?.projection
                                            if (proj != null) {
                                                val p1 = proj.fromScreenLocation(PointF(min(s.x, e.x), min(s.y, e.y)))
                                                val p2 = proj.fromScreenLocation(PointF(maxOf(s.x, e.x), maxOf(s.y, e.y)))
                                                val minLat = min(p1.latitude, p2.latitude)
                                                val maxLat = maxOf(p1.latitude, p2.latitude)
                                                val minLon = min(p1.longitude, p2.longitude)
                                                val maxLon = maxOf(p1.longitude, p2.longitude)
                                                latestBboxDrawn(minLat, minLon, maxLat, maxLon)
                                            }
                                        }
                                    }
                                },
                            )
                        },
            ) {
                val s = dragStart
                val e = dragCurrent
                if (s != null && e != null) {
                    val left = min(s.x, e.x)
                    val top = min(s.y, e.y)
                    val w = kotlin.math.abs(e.x - s.x)
                    val h = kotlin.math.abs(e.y - s.y)
                    drawRect(
                        color = Color(0x2E6366F1),
                        topLeft = Offset(left, top),
                        size = Size(w, h),
                    )
                    drawRect(
                        color = Color(0xFF6366F1),
                        topLeft = Offset(left, top),
                        size = Size(w, h),
                        style =
                            Stroke(
                                width = 2.5f * density,
                                pathEffect = PathEffect.dashPathEffect(floatArrayOf(12f * density, 8f * density)),
                            ),
                    )
                }
            }
        }
        if (!controller.styleReady) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                CircularProgressIndicator(color = MaterialTheme.colorScheme.primary)
            }
        }
    }
}

@SuppressLint("MissingPermission")
private class TraceveilMapController(
    private val context: Context,
    private val server: OverlayTileServer,
    private val density: Float,
    private val zoomCallback: (Double) -> Unit,
    private val longPressCallback: (Double, Double) -> Unit,
    private val styleCallback: () -> Unit,
) {
    var map: MapLibreMap? = null
    var style: Style? = null

    // Compose-observable: hides the first-load progress ring as soon as the style is usable.
    var styleReady by mutableStateOf(false)
        private set

    private var currentStyleKey: String? = null
    private var loadingStyleKey: String? = null
    private var styleRequestId: Int = 0
    private val styleScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var styleComposeJob: Job? = null
    private var latestSnapshot = MapDataSnapshot()
    private var hasSnapshot = false
    private var latestCamera: MapCameraRequest? = null
    private var appliedCameraToken: String? = null

    private var anchorBelowLabels: String? = null
    private var overlaySourceId: String? = null
    private var overlayLayerId: String? = null
    private var overlayTemplate: String? = null

    // Last geometry actually encoded into each line source. Playback advances 20×/s but only
    // the playback dot changes; avoid rebuilding/sending a 500 KB overview JSON every tick.
    private var overviewGeom: List<List<PreviewCoord>>? = null
    private var selectedGeom: List<List<PreviewCoord>>? = null
    private var liveTrailGeom: List<List<PreviewCoord>>? = null

    // Native vector admin-region state: visibility, fog-dependent opacities and property-driven paint.
    private var regionLayersVisible: Boolean? = null
    private var regionPaintKey: String? = null
    private var regionStateVisited: List<CloudVisitedRegion>? = null
    private var regionStateSelected: Int? = null
    private var latestZoom = 5.0

    private val satelliteStyleJson: String by lazy {
        context.assets
            .open("map_style_satellite.json")
            .bufferedReader()
            .use { it.readText() }
    }

    fun bind(map: MapLibreMap) {
        this.map = map
        val d = density
        map.uiSettings.apply {
            setCompassEnabled(true)
            setCompassGravity(Gravity.TOP or Gravity.END)
            setCompassMargins(0, (118 * d).toInt(), (68 * d).toInt(), 0)
            setAttributionEnabled(true)
            setLogoEnabled(false)
            setRotateGesturesEnabled(true)
            setTiltGesturesEnabled(false)
            setScrollGesturesEnabled(true)
            setZoomGesturesEnabled(true)
            setDoubleTapGesturesEnabled(true)
            setZoomRate(1.0f)
            setScaleVelocityAnimationEnabled(true)
            setRotateVelocityAnimationEnabled(true)
        }
        try {
            map.setMinZoomPreference(1.2)
        } catch (_: Throwable) {
        }
        try {
            map.setMaxZoomPreference(19.5)
        } catch (_: Throwable) {
        }
        map.cameraPosition =
            CameraPosition
                .Builder()
                .target(LatLng(31.23, 121.47))
                .zoom(4.8)
                .build()
        map.addOnMapLongClickListener { latLng ->
            if (latLng != null) longPressCallback(latLng.latitude, latLng.longitude)
            true
        }
        map.addOnCameraIdleListener {
            val z =
                try {
                    map.cameraPosition.zoom.toDouble()
                } catch (_: Exception) {
                    return@addOnCameraIdleListener
                }
            if (kotlin.math.abs(z - latestZoom) > 0.05) {
                latestZoom = z
                zoomCallback(z)
            }
        }
    }

    fun setStyleIfNeeded(
        choice: MapStyleChoice,
        showRailway: Boolean = false,
        showTerrain: Boolean = false,
    ) {
        val styleKey = "${choice.raw}|r=$showRailway|t=$showTerrain"
        val m =
            map ?: run {
                currentStyleKey = styleKey
                return
            }
        if (currentStyleKey == styleKey && (style != null || styleReady || loadingStyleKey == styleKey)) return
        currentStyleKey = styleKey
        loadingStyleKey = styleKey
        styleReady = false
        style = null
        overlaySourceId = null
        overlayLayerId = null
        overlayTemplate = null
        val requestId = ++styleRequestId
        styleComposeJob?.cancel()

        fun applyBuilder(builder: Style.Builder) {
            if (requestId != styleRequestId || map == null) return
            m.setStyle(builder) { loaded ->
                if (requestId != styleRequestId) return@setStyle
                loadingStyleKey = null
                style = loaded
                setUpLayers(loaded)
                applySnapshot(loaded, latestSnapshot, forceOverlay = true)
                styleReady = true
                styleCallback()
                applyCameraIfNeeded()
                try {
                    zoomCallback(m.cameraPosition.zoom.toDouble())
                } catch (_: Exception) {
                }
            }
        }

        if (!showRailway && !showTerrain) {
            val builder =
                if (choice.url != null) {
                    Style.Builder().fromUrl(choice.url)
                } else {
                    Style.Builder().fromJson(satelliteStyleJson)
                }
            applyBuilder(builder)
            return
        }

        styleComposeJob =
            styleScope.launch {
                val composed =
                    AtlasMapStyleComposer.loadComposedStyleJson(
                        choice = choice,
                        satelliteStyleJson = satelliteStyleJson,
                        showRailway = showRailway,
                        showTerrain = showTerrain,
                    )
                if (requestId != styleRequestId) return@launch
                val builder =
                    if (composed != null) {
                        Style.Builder().fromJson(composed)
                    } else if (choice.url != null) {
                        Style.Builder().fromUrl(choice.url)
                    } else {
                        Style.Builder().fromJson(satelliteStyleJson)
                    }
                applyBuilder(builder)
            }
    }

    private fun setUpLayers(mStyle: Style) {
        anchorBelowLabels =
            mStyle.layers
                .firstOrNull { layer ->
                    val id = layer.id
                    id.startsWith("label_") || id.startsWith("water_name") || id.startsWith("highway-name") ||
                        id.startsWith("waterway_line_label") || id.startsWith("poi_") || id.startsWith("airport")
                }?.id
        // GeoJSON sources (empty until data arrives).
        mStyle.addSource(GeoJsonSource(SRC_OVERVIEW, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_SELECTED, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_LIVE_TRAIL, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_EPE, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_SPATIAL_AREA, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_LIVE, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_PLAYBACK, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_PIN, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_START, EMPTY_FC))
        mStyle.addSource(GeoJsonSource(SRC_END, EMPTY_FC))
        val regionTiles =
            TileSet(REGION_TILESET_ID, server.currentRegionUrlTemplate()).apply {
                name = "Traceveil Administrative Regions"
                description = "Cloud-cached admin region vector tiles (l0-l3)"
                attribution = "Traceveil Regions"
                minZoom = 0f
                maxZoom = 10f
            }
        mStyle.addSource(VectorSource(SRC_REGIONS, regionTiles))
        mStyle.addSource(GeoJsonSource(SRC_REGION_SHROUD, worldShroudGeoJson()))
        overviewGeom = null
        selectedGeom = null
        liveTrailGeom = null
        regionLayersVisible = null
        regionPaintKey = null
        regionStateVisited = null
        regionStateSelected = null

        // Admin-region vectors sit above the basemap but below all track lines, markers and labels.
        addRegionLayers(mStyle)

        mStyle.addLayer(
            LineLayer("tv-overview-line", SRC_OVERVIEW).withProperties(
                PropertyFactory.lineColor(0xFF32ADE6.toInt()),
                PropertyFactory.lineOpacity(0.62f),
                PropertyFactory.lineWidth(2.2f),
                PropertyFactory.lineCap(Property.LINE_CAP_ROUND),
                PropertyFactory.lineJoin(Property.LINE_JOIN_ROUND),
            ),
        )
        mStyle.addLayer(
            LineLayer("tv-selected-line", SRC_SELECTED).withProperties(
                PropertyFactory.lineColor(0xFFF97316.toInt()),
                PropertyFactory.lineWidth(4.2f),
            ),
        )
        mStyle.addLayer(
            LineLayer("tv-live-trail-line", SRC_LIVE_TRAIL).withProperties(
                PropertyFactory.lineColor(0xFF3B82F6.toInt()),
                PropertyFactory.lineWidth(3.5f),
                PropertyFactory.lineCap(Property.LINE_CAP_ROUND),
                PropertyFactory.lineJoin(Property.LINE_JOIN_ROUND),
            ),
        )
        mStyle.addLayer(
            FillLayer("tv-epe-fill", SRC_EPE).withProperties(
                PropertyFactory.fillColor(0xFF3B82F6.toInt()),
                PropertyFactory.fillOpacity(0.14f),
                PropertyFactory.fillOutlineColor(0x803B82F6.toInt()),
            ),
        )
        mStyle.addLayer(
            FillLayer("tv-spatial-fill", SRC_SPATIAL_AREA).withProperties(
                PropertyFactory.fillColor(0xFF6366F1.toInt()),
                PropertyFactory.fillOpacity(0.16f),
            ),
        )
        mStyle.addLayer(
            LineLayer("tv-spatial-line", SRC_SPATIAL_AREA).withProperties(
                PropertyFactory.lineColor(0xFF6366F1.toInt()),
                PropertyFactory.lineWidth(2.2f),
                PropertyFactory.lineOpacity(0.92f),
            ),
        )
        mStyle.addLayer(
            CircleLayer("tv-live-dot", SRC_LIVE).withProperties(
                PropertyFactory.circleColor(0xFF2563EB.toInt()),
                PropertyFactory.circleRadius(8f),
                PropertyFactory.circleStrokeWidth(3f),
                PropertyFactory.circleStrokeColor(AndroidColor.WHITE),
                PropertyFactory.circlePitchAlignment(Property.CIRCLE_PITCH_ALIGNMENT_MAP),
            ),
        )
        mStyle.addLayer(
            CircleLayer("tv-playback-dot", SRC_PLAYBACK).withProperties(
                PropertyFactory.circleColor(0xFFF97316.toInt()),
                PropertyFactory.circleRadius(7.5f),
                PropertyFactory.circleStrokeWidth(3f),
                PropertyFactory.circleStrokeColor(AndroidColor.WHITE),
            ),
        )
        mStyle.addLayer(
            CircleLayer("tv-query-dot", SRC_PIN).withProperties(
                PropertyFactory.circleColor(0xFF6366F1.toInt()),
                PropertyFactory.circleRadius(9f),
                PropertyFactory.circleStrokeWidth(3f),
                PropertyFactory.circleStrokeColor(AndroidColor.WHITE),
                PropertyFactory.circleOpacity(0.95f),
            ),
        )
        mStyle.addLayer(
            CircleLayer("tv-start-dot", SRC_START).withProperties(
                PropertyFactory.circleColor(0xFF10B981.toInt()),
                PropertyFactory.circleRadius(10f),
                PropertyFactory.circleStrokeWidth(3f),
                PropertyFactory.circleStrokeColor(AndroidColor.WHITE),
            ),
        )
        mStyle.addLayer(
            CircleLayer("tv-end-dot", SRC_END).withProperties(
                PropertyFactory.circleColor(0xFFEF4444.toInt()),
                PropertyFactory.circleRadius(10f),
                PropertyFactory.circleStrokeWidth(3f),
                PropertyFactory.circleStrokeColor(AndroidColor.WHITE),
            ),
        )
        mStyle.addLayer(
            SymbolLayer("tv-start-label", SRC_START).withProperties(
                PropertyFactory.textField("S"),
                PropertyFactory.textFont(arrayOf("Noto Sans Bold")),
                PropertyFactory.textSize(10f),
                PropertyFactory.textColor(AndroidColor.WHITE),
                PropertyFactory.textAllowOverlap(true),
                PropertyFactory.textIgnorePlacement(true),
            ),
        )
        mStyle.addLayer(
            SymbolLayer("tv-end-label", SRC_END).withProperties(
                PropertyFactory.textField("E"),
                PropertyFactory.textFont(arrayOf("Noto Sans Bold")),
                PropertyFactory.textSize(10f),
                PropertyFactory.textColor(AndroidColor.WHITE),
                PropertyFactory.textAllowOverlap(true),
                PropertyFactory.textIgnorePlacement(true),
            ),
        )
    }

    /** Adds the hidden-by-default native vector region layers below basemap labels. */
    private fun addRegionLayers(mStyle: Style) {
        val anchor = anchorBelowLabels?.takeIf { mStyle.getLayer(it) != null }

        fun add(layer: Layer) {
            if (anchor != null) mStyle.addLayerBelow(layer, anchor) else mStyle.addLayer(layer)
        }
        add(
            FillLayer(LAYER_REGION_SHROUD, SRC_REGION_SHROUD).withProperties(
                PropertyFactory.fillColor(REGION_SHROUD_COLOR),
                PropertyFactory.fillOpacity(0.55f),
                PropertyFactory.visibility(Property.NONE),
            ),
        )
        for (tier in REGION_TIERS) {
            val fill =
                FillLayer(regionFillId(tier), SRC_REGIONS)
                    .withSourceLayer(tier.sourceLayer)
                    .withProperties(
                        PropertyFactory.fillColor(REGION_SHROUD_COLOR),
                        PropertyFactory.fillOpacity(1f),
                        PropertyFactory.visibility(Property.NONE),
                    )
            fill.setMinZoom(tier.minZoom)
            fill.setMaxZoom(tier.maxZoom)
            add(fill)
            val line =
                LineLayer(regionLineId(tier), SRC_REGIONS)
                    .withSourceLayer(tier.sourceLayer)
                    .withProperties(
                        PropertyFactory.lineColor(Expression.rgba(148, 163, 184, 0.30)),
                        PropertyFactory.lineWidth(0.55f),
                        PropertyFactory.lineOpacity(1f),
                        PropertyFactory.lineJoin(Property.LINE_JOIN_ROUND),
                        PropertyFactory.lineCap(Property.LINE_CAP_ROUND),
                        PropertyFactory.visibility(Property.NONE),
                    )
            line.setMinZoom(tier.minZoom)
            line.setMaxZoom(tier.maxZoom)
            add(line)
        }
    }

    /**
     * Mirrors Web `FogMapView` admin-region semantics with native vector layers: visited regions are
     * filled/tinted by heat, unvisited regions keep the dark shroud tint and subtle border, and the
     * selected region gets a white outline. Paint expressions key on the tile's `rid` property so
     * colouring needs no vector feature-state round trips; fog opacity and mode drive the fade.
     */
    private fun applyRegionVectors(
        mStyle: Style,
        snap: MapDataSnapshot,
    ) {
        val show = snap.usesNativeRegionVectors
        if (show != regionLayersVisible) {
            val visibility = if (show) Property.VISIBLE else Property.NONE
            mStyle.getLayer(LAYER_REGION_SHROUD)?.setProperties(PropertyFactory.visibility(visibility))
            for (tier in REGION_TIERS) {
                mStyle.getLayer(regionFillId(tier))?.setProperties(PropertyFactory.visibility(visibility))
                mStyle.getLayer(regionLineId(tier))?.setProperties(PropertyFactory.visibility(visibility))
            }
            regionLayersVisible = show
        }
        if (!show) return

        val hybrid = snap.strategy == MapOverlayStrategy.HYBRID
        val shroudInt =
            (snap.fogOpacity * if (snap.strategy == MapOverlayStrategy.REGIONS_ONLY) 0.68 else 0.86)
                .roundToInt()
                .coerceIn(50, 235)
        val shroudAlpha = shroudInt / 255f
        val paintKey = "${snap.strategy.raw}_$shroudInt"
        val regions = snap.visitedRegions
        val stateChanged = regions !== regionStateVisited || snap.selectedRegionRid != regionStateSelected
        if (paintKey != regionPaintKey || stateChanged) {
            mStyle.getLayerAs<FillLayer>(LAYER_REGION_SHROUD)?.setProperties(PropertyFactory.fillOpacity(shroudAlpha))
            for (tier in REGION_TIERS) {
                mStyle.getLayerAs<FillLayer>(regionFillId(tier))?.setProperties(
                    PropertyFactory.fillColor(regionFillColorExpression(regions, shroudAlpha)),
                    PropertyFactory.fillOpacity(zoomFadeExpression(tier.sourceLayer, hybrid)),
                )
                mStyle.getLayerAs<LineLayer>(regionLineId(tier))?.setProperties(
                    PropertyFactory.lineColor(regionLineColorExpression(regions, snap.selectedRegionRid)),
                    PropertyFactory.lineWidth(regionLineWidthExpression(regions, snap.selectedRegionRid)),
                    PropertyFactory.lineOpacity(zoomFadeExpression(tier.sourceLayer, hybrid)),
                )
            }
            regionPaintKey = paintKey
            regionStateVisited = regions
            regionStateSelected = snap.selectedRegionRid
        }

        // HYBRID hands over to the fine fog raster at z11; REGIONS_ONLY keeps overzooming l3.
        val l3MaxZoom = if (hybrid) 11f else 22f
        mStyle.getLayer(LAYER_REGION_SHROUD)?.setMaxZoom(l3MaxZoom)
        val last = REGION_TIERS.last()
        mStyle.getLayer(regionFillId(last))?.setMaxZoom(l3MaxZoom)
        mStyle.getLayer(regionLineId(last))?.setMaxZoom(l3MaxZoom)
    }

    fun submitSnapshot(next: MapDataSnapshot) {
        val changed = server.updateSnapshot(next)
        if (!changed && hasSnapshot && next == latestSnapshot) return
        latestSnapshot = next
        hasSnapshot = true
        val mStyle = style ?: return
        applySnapshot(mStyle, next, forceOverlay = changed)
    }

    private fun applySnapshot(
        mStyle: Style,
        snap: MapDataSnapshot,
        forceOverlay: Boolean,
    ) {
        // --- Fog / region overlay raster source ---
        // Native vector regions replace the raster region renderer; HYBRID keeps the raster only
        // for fine fog above z11. Missing vector state still uses the Rust raster.
        val vectorRegions = snap.usesNativeRegionVectors
        val needsRasterOverlay =
            snap.strategy != MapOverlayStrategy.NONE &&
                (snap.fogHandle != null || snap.regionHandle != null) &&
                !(vectorRegions && snap.strategy == MapOverlayStrategy.REGIONS_ONLY)
        val template = server.currentUrlTemplate()
        if (forceOverlay || template != overlayTemplate) {
            removeOverlay(mStyle)
            if (needsRasterOverlay) {
                val suffix = template.hashCode().toUInt().toString(16)
                val sourceId = "tv-overlay-src-$suffix"
                val layerId = "tv-overlay-layer-$suffix"
                val tileSet =
                    TileSet("traceveil-overlay", template).apply {
                        name = "Traceveil Fog & Regions"
                        description = "Rust ETL rendered fog / region tiles"
                        attribution = "Traceveil ETL"
                        minZoom = 0f
                        maxZoom = 19f
                    }
                try {
                    mStyle.addSource(RasterSource(sourceId, tileSet, 256))
                    val layer =
                        RasterLayer(layerId, sourceId).withProperties(
                            PropertyFactory.rasterOpacity(1f),
                            PropertyFactory.rasterFadeDuration(0f),
                            PropertyFactory.rasterResampling(Property.RASTER_RESAMPLING_LINEAR),
                        )
                    if (vectorRegions && snap.strategy == MapOverlayStrategy.HYBRID) layer.setMinZoom(11f)
                    val anchor = anchorBelowLabels
                    if (anchor != null && mStyle.getLayer(anchor) != null) mStyle.addLayerBelow(layer, anchor) else mStyle.addLayer(layer)
                    overlaySourceId = sourceId
                    overlayLayerId = layerId
                    overlayTemplate = template
                } catch (_: Exception) {
                    overlaySourceId = null
                    overlayLayerId = null
                }
            } else {
                overlayTemplate = null
            }
        }

        fun pt(p: PreviewCoord): LatLng = LatLng(p.lat, p.lon)

        // Track linework: only re-encode when its geometry changed.
        if (snap.overviewSegments !== overviewGeom) {
            overviewGeom = snap.overviewSegments
            mStyle.getSourceAs<GeoJsonSource>(SRC_OVERVIEW)?.setGeoJson(
                multiLineFeature(snap.overviewSegments.map { seg -> seg.map(::pt) }),
            )
        }
        if (snap.selectedSegments !== selectedGeom) {
            selectedGeom = snap.selectedSegments
            mStyle.getSourceAs<GeoJsonSource>(SRC_SELECTED)?.setGeoJson(
                multiLineFeature(snap.selectedSegments.map { seg -> seg.map(::pt) }),
            )
        }
        if (snap.liveTrailSegments !== liveTrailGeom) {
            liveTrailGeom = snap.liveTrailSegments
            mStyle.getSourceAs<GeoJsonSource>(SRC_LIVE_TRAIL)?.setGeoJson(
                multiLineFeature(snap.liveTrailSegments.map { seg -> seg.map(::pt) }),
            )
        }
        // Live point
        mStyle.getSourceAs<GeoJsonSource>(SRC_LIVE)?.setGeoJson(pointFeature(snap.liveCoord?.let(::pt)))
        // Playback marker
        mStyle.getSourceAs<GeoJsonSource>(SRC_PLAYBACK)?.setGeoJson(pointFeature(snap.playbackPoint?.let(::pt)))
        // Query pin & spatial radius/bbox area
        val effectivePin =
            when (val shape = snap.spatialShape) {
                is SpatialQueryShape.Point -> PreviewCoord(shape.lat, shape.lon)
                is SpatialQueryShape.Bbox -> null
                null -> snap.queryPin
            }
        mStyle.getSourceAs<GeoJsonSource>(SRC_PIN)?.setGeoJson(pointFeature(effectivePin?.let(::pt)))
        val spatialAreaJson =
            when (val shape = snap.spatialShape) {
                is SpatialQueryShape.Point -> {
                    polygonFeature(geodesicCircle(LatLng(shape.lat, shape.lon), shape.radiusMeters.coerceIn(10.0, 50_000.0)))
                }

                is SpatialQueryShape.Bbox -> {
                    val loLat = min(shape.minLat, shape.maxLat)
                    val hiLat = maxOf(shape.minLat, shape.maxLat)
                    val loLon = min(shape.minLon, shape.maxLon)
                    val hiLon = maxOf(shape.minLon, shape.maxLon)
                    polygonFeature(
                        listOf(
                            LatLng(loLat, loLon),
                            LatLng(loLat, hiLon),
                            LatLng(hiLat, hiLon),
                            LatLng(hiLat, loLon),
                            LatLng(loLat, loLon),
                        ),
                    )
                }

                null -> {
                    EMPTY_FC
                }
            }
        mStyle.getSourceAs<GeoJsonSource>(SRC_SPATIAL_AREA)?.setGeoJson(spatialAreaJson)
        // Start / end markers
        mStyle.getSourceAs<GeoJsonSource>(SRC_START)?.setGeoJson(pointFeature(snap.startPoint?.let(::pt)))
        mStyle.getSourceAs<GeoJsonSource>(SRC_END)?.setGeoJson(pointFeature(snap.endPoint?.let(::pt)))

        // EPE uncertainty circle (geodesic polygon)
        val live = snap.liveCoord
        val epe = snap.liveEpeMeters
        val epeJson =
            if (live != null && epe != null && epe > 1.0 && epe < 1000.0) {
                polygonFeature(geodesicCircle(pt(live), epe))
            } else {
                EMPTY_FC
            }
        mStyle.getSourceAs<GeoJsonSource>(SRC_EPE)?.setGeoJson(epeJson)

        applyRegionVectors(mStyle, snap)
    }

    private fun removeOverlay(mStyle: Style) {
        try {
            overlayLayerId?.let { id -> if (mStyle.getLayer(id) != null) mStyle.removeLayer(id) }
            overlaySourceId?.let { id -> if (mStyle.getSource(id) != null) mStyle.removeSource(id) }
        } catch (_: Exception) {
        }
        overlayLayerId = null
        overlaySourceId = null
        overlayTemplate = null
    }

    fun submitCamera(request: MapCameraRequest) {
        latestCamera = request
        applyCameraIfNeeded()
    }

    private fun applyCameraIfNeeded() {
        val m = map ?: return
        if (style == null) return
        val req = latestCamera ?: return
        if (appliedCameraToken == req.token) return
        appliedCameraToken = req.token
        try {
            when (req) {
                is MapCameraRequest.Centered -> {
                    m.animateCamera(CameraUpdateFactory.newLatLngZoom(LatLng(req.lat, req.lon), req.zoom), 520)
                }

                is MapCameraRequest.Fitting -> {
                    val minLat = min(req.minLat, req.maxLat)
                    val maxLat = maxOf(req.minLat, req.maxLat)
                    val minLon = min(req.minLon, req.maxLon)
                    val maxLon = maxOf(req.minLon, req.maxLon)
                    if (maxLat - minLat < 1e-5 && maxLon - minLon < 1e-5) {
                        m.animateCamera(CameraUpdateFactory.newLatLngZoom(LatLng((minLat + maxLat) / 2, (minLon + maxLon) / 2), 15.0), 520)
                    } else {
                        val bounds =
                            LatLngBounds
                                .Builder()
                                .include(LatLng(maxLat, minLon))
                                .include(LatLng(minLat, maxLon))
                                .build()
                        if (req.insetLeftDp > 0 || req.insetTopDp > 0 || req.insetRightDp > 0 || req.insetBottomDp > 0) {
                            val left = (req.insetLeftDp * density).toInt()
                            val top = (req.insetTopDp * density).toInt()
                            val right = (req.insetRightDp * density).toInt()
                            val bottom = (req.insetBottomDp * density).toInt()
                            m.animateCamera(CameraUpdateFactory.newLatLngBounds(bounds, left, top, right, bottom), 520)
                        } else {
                            m.animateCamera(CameraUpdateFactory.newLatLngBounds(bounds, req.padding), 520)
                        }
                    }
                }
            }
        } catch (_: Exception) {
        }
    }

    fun destroy() {
        styleComposeJob?.cancel()
        styleScope.cancel()
        map = null
        style = null
    }

    companion object {
        private const val SRC_OVERVIEW = "tv-overview-src"
        private const val SRC_SELECTED = "tv-selected-src"
        private const val SRC_LIVE_TRAIL = "tv-live-trail-src"
        private const val SRC_EPE = "tv-epe-src"
        private const val SRC_SPATIAL_AREA = "tv-spatial-area-src"
        private const val SRC_LIVE = "tv-live-src"
        private const val SRC_PLAYBACK = "tv-playback-src"
        private const val SRC_PIN = "tv-pin-src"
        private const val SRC_START = "tv-start-src"
        private const val SRC_END = "tv-end-src"
        private const val SRC_REGIONS = "tv-regions-src"
        private const val SRC_REGION_SHROUD = "tv-region-shroud-src"
        private const val REGION_TILESET_ID = "traceveil-regions"
        private const val LAYER_REGION_SHROUD = "tv-region-shroud"
        private const val EMPTY_FC = "{\"type\":\"FeatureCollection\",\"features\":[]}"
        private val REGION_SHROUD_COLOR = 0xFF070C18.toInt()
        private val REGION_TIERS =
            listOf(
                RegionTier("l0", 0f, 4.5f),
                RegionTier("l1", 3.2f, 6.9f),
                RegionTier("l2", 5.6f, 8.9f),
                RegionTier("l3", 7.6f, 22f),
            )

        private fun regionFillId(tier: RegionTier): String = "tv-region-${tier.sourceLayer}-fill"

        private fun regionLineId(tier: RegionTier): String = "tv-region-${tier.sourceLayer}-line"

        private val FILL_HEAT_STOPS =
            listOf(
                0.15f to 0x0284C7,
                0.35f to 0x06B6D4,
                0.55f to 0x10B981,
                0.72f to 0xFACC15,
                0.88f to 0xF97316,
                1.00f to 0xF43F5E,
            )
        private val LINE_HEAT_STOPS =
            listOf(
                0.15f to 0x38BDF8,
                0.35f to 0x22D3EE,
                0.55f to 0x34D399,
                0.72f to 0xFDE047,
                0.88f to 0xFB923C,
                1.00f to 0xFB7185,
            )

        /** Region key from the MVT `rid` property, falling back to the feature id if absent. */
        private fun regionKeyExpression(): Expression = Expression.coalesce(Expression.get("rid"), Expression.id())

        private fun sampleHeatRamp(
            heat: Float,
            stops: List<Pair<Float, Int>>,
        ): Triple<Int, Int, Int> {
            val h = heat.coerceIn(0f, 1f)

            fun rgb(c: Int) = Triple((c shr 16) and 0xFF, (c shr 8) and 0xFF, c and 0xFF)
            if (h <= stops.first().first) return rgb(stops.first().second)
            for (i in 0 until stops.size - 1) {
                val (h0, c0) = stops[i]
                val (h1, c1) = stops[i + 1]
                if (h <= h1) {
                    val t = (h - h0) / (h1 - h0)
                    val a = rgb(c0)
                    val b = rgb(c1)

                    fun lerp(
                        x: Int,
                        y: Int,
                    ) = Math.round(x + (y - x) * t)
                    return Triple(lerp(a.first, b.first), lerp(a.second, b.second), lerp(a.third, b.third))
                }
            }
            return rgb(stops.last().second)
        }

        /** Fill colour+alpha for a visited region at [heat], matching Web heat ramp and 0.24-0.48 alpha. */
        private fun fillColorForHeat(heat: Float): Expression {
            val (r, g, b) = sampleHeatRamp(heat, FILL_HEAT_STOPS)
            val h = heat.coerceIn(0f, 1f)
            val alpha =
                when {
                    h <= 0.15f -> 0.24f
                    h <= 0.55f -> 0.24f + (h - 0.15f) / 0.40f * 0.10f
                    else -> 0.34f + (h - 0.55f) / 0.45f * 0.14f
                }
            return Expression.rgba(r, g, b, alpha)
        }

        private fun lineColorForHeat(heat: Float): Expression {
            val (r, g, b) = sampleHeatRamp(heat, LINE_HEAT_STOPS)
            return Expression.rgba(r, g, b, 1.0)
        }

        private fun uniqueRegions(regions: List<CloudVisitedRegion>): List<CloudVisitedRegion> = regions.distinctBy { it.rid }

        /**
         * Property-driven choropleth: one `match(rid)` stop per visited region. This avoids vector
         * feature-state (which did not colour tiles on MapLibre Android 13.8 during emulator tests).
         */
        private fun regionFillColorExpression(
            regions: List<CloudVisitedRegion>,
            shroudAlpha: Float,
        ): Expression {
            val unvisited = Expression.rgba(7, 12, 24, shroudAlpha)
            val unique = uniqueRegions(regions)
            if (unique.isEmpty()) return unvisited
            val stops = unique.map { r -> Expression.stop(r.rid, fillColorForHeat(r.heat.toFloat())) }.toTypedArray()
            return Expression.match(regionKeyExpression(), unvisited, *stops)
        }

        /** White selected outline, heat-tinted visited borders, faint slate borders for unvisited regions. */
        private fun regionLineColorExpression(
            regions: List<CloudVisitedRegion>,
            selectedRid: Int,
        ): Expression {
            val unique = uniqueRegions(regions)
            val unvisited = Expression.rgba(148, 163, 184, 0.30)
            val byHeat =
                if (unique.isEmpty()) {
                    unvisited
                } else {
                    val stops = unique.map { r -> Expression.stop(r.rid, lineColorForHeat(r.heat.toFloat())) }.toTypedArray()
                    Expression.match(regionKeyExpression(), unvisited, *stops)
                }
            if (selectedRid == 0) return byHeat
            return Expression.switchCase(
                Expression.eq(regionKeyExpression(), Expression.literal(selectedRid)),
                Expression.color(AndroidColor.WHITE),
                byHeat,
            )
        }

        private fun regionLineWidthExpression(
            regions: List<CloudVisitedRegion>,
            selectedRid: Int,
        ): Expression {
            val unique = uniqueRegions(regions)
            val byHeat =
                if (unique.isEmpty()) {
                    Expression.literal(0.55f)
                } else {
                    val stops =
                        unique
                            .map { r ->
                                Expression.stop(r.rid, Expression.literal(if (r.rid == selectedRid) 2.4f else 1.3f))
                            }.toTypedArray()
                    Expression.match(regionKeyExpression(), Expression.literal(0.55f), *stops)
                }
            if (selectedRid == 0) return byHeat
            return Expression.switchCase(
                Expression.eq(regionKeyExpression(), Expression.literal(selectedRid)),
                Expression.literal(2.4f),
                byHeat,
            )
        }

        private fun zoomFadeStops(
            sourceLayer: String,
            hybrid: Boolean,
        ): List<Pair<Float, Float>> =
            when (sourceLayer) {
                "l0" -> {
                    listOf(3.6f to 1f, 4.2f to 0f)
                }

                "l1" -> {
                    listOf(3.4f to 0f, 4.0f to 1f, 6.0f to 1f, 6.6f to 0f)
                }

                "l2" -> {
                    listOf(5.8f to 0f, 6.4f to 1f, 8.0f to 1f, 8.6f to 0f)
                }

                else -> {
                    if (hybrid) {
                        listOf(7.8f to 0f, 8.4f to 1f, 9.8f to 1f, 11.0f to 0f)
                    } else {
                        listOf(7.8f to 0f, 8.4f to 1f)
                    }
                }
            }

        /** Per-tier zoom fade (0..1) as a scalar layer opacity; colour alpha already encodes heat/selected state. */
        private fun zoomFadeExpression(
            sourceLayer: String,
            hybrid: Boolean,
        ): Expression {
            val stops: Array<Expression.Stop> =
                zoomFadeStops(sourceLayer, hybrid)
                    .map { (z, fade) -> Expression.stop(z, fade) }
                    .toTypedArray()
            return Expression.interpolate(Expression.linear(), Expression.zoom(), *stops)
        }

        /** Eight WGS-84 rectangles covering the Web Mercator world, matching Web `WORLD_SHROUD_GEOJSON`. */
        private fun worldShroudGeoJson(): String {
            val lons = doubleArrayOf(-180.0, -90.0, 0.0, 90.0, 180.0)
            val lats = doubleArrayOf(-85.051129, 0.0, 85.051129)
            val features = ArrayList<String>(8)
            for (i in 0 until 4) {
                for (j in 0 until 2) {
                    val w = lons[i]
                    val e = lons[i + 1]
                    val s = lats[j]
                    val n = lats[j + 1]
                    val ring =
                        listOf(w to s, e to s, e to n, w to n, w to s)
                            .joinToString(",") { (lon, lat) -> formatCoord(lon, lat) }
                    features += "{\"type\":\"Feature\",\"properties\":{},\"geometry\":{\"type\":\"Polygon\",\"coordinates\":[[$ring]]}}"
                }
            }
            return "{\"type\":\"FeatureCollection\",\"features\":[${features.joinToString(",")}]}"
        }

        private fun featureCollection(featuresJson: String): String = "{\"type\":\"FeatureCollection\",\"features\":[$featuresJson]}"

        /** All linework as one MultiLineString feature; skips non-finite or out-of-range fixes. */
        private fun multiLineFeature(lines: List<List<LatLng>>): String {
            val encoded =
                lines.mapNotNull { points ->
                    val valid =
                        points.filter {
                            it.latitude.isFinite() && it.longitude.isFinite() &&
                                kotlin.math.abs(it.latitude) <= 90.0 && kotlin.math.abs(it.longitude) <= 180.0
                        }
                    if (valid.size < 2) {
                        null
                    } else {
                        "[" + valid.joinToString(",") { formatCoord(it.longitude, it.latitude) } + "]"
                    }
                }
            if (encoded.isEmpty()) return EMPTY_FC
            return "{\"type\":\"FeatureCollection\",\"features\":[{\"type\":\"Feature\",\"properties\":{},\"geometry\":" +
                "{\"type\":\"MultiLineString\",\"coordinates\":[${encoded.joinToString(",")}]}}]}"
        }

        private fun pointFeature(p: LatLng?): String {
            if (p == null) return EMPTY_FC
            val coord = formatCoord(p.longitude, p.latitude)
            return "{\"type\":\"FeatureCollection\",\"features\":[{\"type\":\"Feature\",\"properties\":{},\"geometry\":" +
                "{\"type\":\"Point\",\"coordinates\":$coord}}]}"
        }

        private fun polygonFeature(ring: List<LatLng>): String {
            if (ring.size < 4) return EMPTY_FC
            val coords = ring.joinToString(",") { formatCoord(it.longitude, it.latitude) }
            return "{\"type\":\"FeatureCollection\",\"features\":[{\"type\":\"Feature\",\"properties\":{},\"geometry\":" +
                "{\"type\":\"Polygon\",\"coordinates\":[[$coords]]}}]}"
        }

        private fun formatCoord(
            lon: Double,
            lat: Double,
        ): String = String.format(Locale.US, "[%.7f,%.7f]", lon, lat)

        /** Geodesic circle approximated by 64 vertices on the WGS-84 sphere. */
        private fun geodesicCircle(
            center: LatLng,
            radiusMeters: Double,
        ): List<LatLng> {
            val earth = 6_371_000.0
            val lat1 = Math.toRadians(center.latitude)
            val lon1 = Math.toRadians(center.longitude)
            val angular = radiusMeters / earth
            val pts = ArrayList<LatLng>(65)
            for (i in 0..64) {
                val bearing = 2.0 * Math.PI * i / 64.0
                val lat2 = asin(min(1.0, sin(lat1) * cos(angular) + cos(lat1) * sin(angular) * cos(bearing)))
                val lon2 = lon1 + kotlin.math.atan2(sin(bearing) * sin(angular) * cos(lat1), cos(angular) - sin(lat1) * sin(lat2))
                pts += LatLng(Math.toDegrees(lat2), Math.toDegrees(lon2))
            }
            return pts
        }
    }
}

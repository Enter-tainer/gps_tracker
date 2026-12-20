package moe.mgt.traceveil.ui.explore

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.OkHttpClient
import okhttp3.Request
import java.net.URLEncoder
import java.nio.charset.StandardCharsets
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit

/**
 * Composes MapLibre style JSON for Android with optional OpenRailwayMap vector overlays
 * (`https://map.mgt.moe`) and Mapterhorn DEM hillshade (`https://tiles.mapterhorn.com`),
 * mirroring `@atlas-realm/map/src/compose.ts`.
 */
object AtlasMapStyleComposer {
    const val DEFAULT_ORM_ORIGIN: String = "https://map.mgt.moe"
    const val ORM_SOURCE_ID: String = "openrailwaymap"
    const val MAPTERHORN_TERRAIN_URL: String = "https://tiles.mapterhorn.com/{z}/{x}/{y}.webp"
    const val HILLSHADE_SOURCE_ID: String = "hillshadeSource"
    const val HILLSHADE_LAYER_ID: String = "trip-hillshade"
    private const val BASE_RELIEF_SOURCE: String = "ne2_shaded"

    private val TUNNEL_OR_BRIDGE_MARK = Regex("^railway_.*_(tunnel_cover|bridge_railing)$")
    private val ORM_FONT_PATTERN = Regex("(?:Noto Sans|Fira Code)")
    private val DROPPED_ORM_SOURCES = setOf("dem", "search", "route", "route_stops")

    private val json = Json { ignoreUnknownKeys = true }
    private val httpClient: OkHttpClient by lazy {
        OkHttpClient
            .Builder()
            .connectTimeout(10, TimeUnit.SECONDS)
            .readTimeout(15, TimeUnit.SECONDS)
            .build()
    }

    private val baseStyleCache = ConcurrentHashMap<String, JsonObject>()

    @Volatile private var cachedOrmStyle: JsonObject? = null

    @Volatile private var cachedOrmTileUrl: String? = null

    /**
     * Returns composed style JSON when [showRailway] or [showTerrain] is enabled,
     * or null when the unmodified base style URL/JSON should be used directly.
     */
    suspend fun loadComposedStyleJson(
        choice: MapStyleChoice,
        satelliteStyleJson: String,
        showRailway: Boolean,
        showTerrain: Boolean,
        ormOrigin: String = DEFAULT_ORM_ORIGIN,
    ): String? {
        if (!showRailway && !showTerrain) return null
        return withContext(Dispatchers.IO) {
            val base =
                try {
                    loadBaseStyle(choice, satelliteStyleJson)
                } catch (_: Exception) {
                    return@withContext null
                }
            val darkTheme = choice == MapStyleChoice.DARK || choice == MapStyleChoice.FIORD || choice == MapStyleChoice.SATELLITE
            var composed = if (showTerrain) dropBaseRelief(base) else base

            if (showRailway) {
                val ormData = runCatching { loadOrmStyleAndTileUrl(ormOrigin) }.getOrNull()
                if (ormData != null) {
                    val rewritten =
                        rewriteOrmStyle(
                            ormStyle = ormData.first,
                            tileUrl = ormData.second,
                            ormOrigin = ormOrigin,
                            darkTheme = darkTheme,
                        )
                    composed = mergeBaseAndOrm(composed, rewritten)
                }
            }

            if (showTerrain) {
                composed = addMapterhornHillshade(composed, darkTheme = darkTheme)
            }

            composed.toString()
        }
    }

    private fun loadBaseStyle(
        choice: MapStyleChoice,
        satelliteStyleJson: String,
    ): JsonObject {
        val url = choice.url ?: return json.parseToJsonElement(satelliteStyleJson).jsonObject
        baseStyleCache[url]?.let { return it }
        val text = fetchText(url)
        val parsed = json.parseToJsonElement(text).jsonObject
        baseStyleCache[url] = parsed
        return parsed
    }

    private fun loadOrmStyleAndTileUrl(ormOrigin: String): Pair<JsonObject, String> {
        val origin = ormOrigin.trimEnd('/')
        val style =
            cachedOrmStyle ?: run {
                val parsed = json.parseToJsonElement(fetchText("$origin/orm/style/standard.json")).jsonObject
                cachedOrmStyle = parsed
                parsed
            }
        val tileUrl =
            cachedOrmTileUrl ?: run {
                val version =
                    runCatching {
                        val root = json.parseToJsonElement(fetchText("$origin/tiles/openrailwaymap/version")).jsonObject
                        root["version"]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotBlank() }
                    }.getOrNull()
                val query =
                    if (version != null) {
                        "?v=${URLEncoder.encode(version, StandardCharsets.UTF_8.name())}"
                    } else {
                        ""
                    }
                val resolved = "$origin/tiles/openrailwaymap/{z}/{x}/{y}.mvt$query"
                cachedOrmTileUrl = resolved
                resolved
            }
        return style to tileUrl
    }

    private fun fetchText(url: String): String {
        val req =
            Request
                .Builder()
                .url(url)
                .get()
                .build()
        httpClient.newCall(req).execute().use { resp ->
            if (!resp.isSuccessful) error("HTTP ${resp.code} loading $url")
            return resp.body?.string() ?: error("Empty body loading $url")
        }
    }

    /** Removes OpenFreeMap's pre-rendered `ne2_shaded` relief layer and source. */
    internal fun dropBaseRelief(style: JsonObject): JsonObject {
        val layers = style["layers"]?.jsonArray ?: return style
        val kept =
            layers.filter { el ->
                el.jsonObject["source"]?.jsonPrimitive?.contentOrNull != BASE_RELIEF_SOURCE
            }
        if (kept.size == layers.size) return style
        val sources = style["sources"]?.jsonObject?.toMutableMap() ?: mutableMapOf()
        sources.remove(BASE_RELIEF_SOURCE)
        return replaceFields(
            style,
            mapOf(
                "sources" to JsonObject(sources),
                "layers" to JsonArray(kept),
            ),
        )
    }

    /**
     * Rewrites an OpenRailwayMap style JSON for MapLibre Android:
     * - merges all local vector sources into [ORM_SOURCE_ID] pointing at [tileUrl]
     * - drops Mapzen `dem` / interactive `search`/`route` sources and their layers
     * - normalizes fonts, namespaces sprites (`orm:` / `sdf:`), hides tunnel/bridge marks
     * - inlines `["global-state", key]` expressions with defaults so MapLibre Native evaluates cleanly
     */
    internal fun rewriteOrmStyle(
        ormStyle: JsonObject,
        tileUrl: String,
        ormOrigin: String,
        darkTheme: Boolean = false,
    ): JsonObject {
        val origin = ormOrigin.trimEnd('/')
        val stateDefaults = buildStateDefaults(darkTheme)

        val origSources = ormStyle["sources"]?.jsonObject ?: JsonObject(emptyMap())
        val localVectorNames = HashSet<String>()
        var firstLocalSource: JsonObject? = null
        val newSources = LinkedHashMap<String, JsonElement>()
        for ((name, srcEl) in origSources) {
            if (name in DROPPED_ORM_SOURCES) continue
            val srcObj = srcEl as? JsonObject
            val type = srcObj?.get("type")?.jsonPrimitive?.contentOrNull
            val url = srcObj?.get("url")?.jsonPrimitive?.contentOrNull
            if (type == "vector" && url != null && url.startsWith("/")) {
                localVectorNames += name
                if (firstLocalSource == null) firstLocalSource = srcObj
            } else {
                newSources[name] = srcEl
            }
        }
        if (localVectorNames.isNotEmpty()) {
            newSources[ORM_SOURCE_ID] =
                buildJsonObject {
                    put("type", "vector")
                    put("tiles", buildJsonArray { add(JsonPrimitive(tileUrl)) })
                    firstLocalSource?.get("attribution")?.let { put("attribution", it) }
                    firstLocalSource?.get("bounds")?.let { put("bounds", it) }
                    put("maxzoom", 15)
                }
        }

        val origLayers = ormStyle["layers"]?.jsonArray ?: JsonArray(emptyList())
        val newLayers = ArrayList<JsonElement>(origLayers.size)
        for (layerEl in origLayers) {
            val layerObj = layerEl as? JsonObject ?: continue
            val srcName = layerObj["source"]?.jsonPrimitive?.contentOrNull
            if (srcName != null && srcName in DROPPED_ORM_SOURCES) continue

            val layerId = layerObj["id"]?.jsonPrimitive?.contentOrNull.orEmpty()
            val remapped =
                if (srcName != null && srcName in localVectorNames) {
                    replaceFields(layerObj, mapOf("source" to JsonPrimitive(ORM_SOURCE_ID)))
                } else {
                    layerObj
                }
            val normalized = transformOrmLayer(remapped, stateDefaults)
            val finalLayer =
                if (TUNNEL_OR_BRIDGE_MARK.matches(layerId)) {
                    val layout = normalized["layout"]?.jsonObject?.toMutableMap() ?: mutableMapOf()
                    layout["visibility"] = JsonPrimitive("none")
                    replaceFields(normalized, mapOf("layout" to JsonObject(layout)))
                } else {
                    normalized
                }
            newLayers += finalLayer
        }

        val ormSprites =
            coerceSpriteList(ormStyle["sprite"], "orm").map { (id, url) ->
                val mappedId = if (id == "default") "orm" else id
                mappedId to resolveOrmUrl(url, origin)
            }
        val updates = LinkedHashMap<String, JsonElement>()
        updates["sources"] = JsonObject(newSources)
        updates["layers"] = JsonArray(newLayers)
        ormStyle["glyphs"]?.jsonPrimitive?.contentOrNull?.let { g ->
            updates["glyphs"] = JsonPrimitive(resolveOrmUrl(g, origin))
        }
        if (ormSprites.isNotEmpty()) {
            updates["sprite"] =
                JsonArray(
                    ormSprites.map { (id, url) ->
                        buildJsonObject {
                            put("id", id)
                            put("url", url)
                        }
                    },
                )
        }
        return replaceFields(ormStyle, updates)
    }

    internal fun mergeBaseAndOrm(
        baseStyle: JsonObject,
        ormStyle: JsonObject,
    ): JsonObject {
        val mergedSources = LinkedHashMap<String, JsonElement>()
        baseStyle["sources"]?.jsonObject?.let { mergedSources.putAll(it) }
        ormStyle["sources"]?.jsonObject?.let { mergedSources.putAll(it) }

        val baseLayers = baseStyle["layers"]?.jsonArray ?: JsonArray(emptyList())
        val ormLayers = ormStyle["layers"]?.jsonArray ?: JsonArray(emptyList())
        val mergedLayers = JsonArray(baseLayers + ormLayers)

        val sprites = ArrayList<Pair<String, String>>()
        val seenIds = HashSet<String>()
        for (pair in coerceSpriteList(baseStyle["sprite"], "default") + coerceSpriteList(ormStyle["sprite"], "orm")) {
            if (seenIds.add(pair.first)) sprites += pair
        }

        val updates = LinkedHashMap<String, JsonElement>()
        updates["sources"] = JsonObject(mergedSources)
        updates["layers"] = mergedLayers
        if (baseStyle["glyphs"] == null && ormStyle["glyphs"] != null) {
            updates["glyphs"] = ormStyle["glyphs"]!!
        }
        if (sprites.isNotEmpty()) {
            updates["sprite"] =
                JsonArray(
                    sprites.map { (id, url) ->
                        buildJsonObject {
                            put("id", id)
                            put("url", url)
                        }
                    },
                )
        }
        return replaceFields(baseStyle, updates)
    }

    /** Inserts Mapterhorn `raster-dem` source and `trip-hillshade` layer before the first symbol layer. */
    internal fun addMapterhornHillshade(
        style: JsonObject,
        darkTheme: Boolean = false,
        minzoom: Int = 8,
    ): JsonObject {
        val sources = LinkedHashMap<String, JsonElement>()
        style["sources"]?.jsonObject?.let { sources.putAll(it) }
        sources[HILLSHADE_SOURCE_ID] =
            buildJsonObject {
                put("type", "raster-dem")
                put("tiles", buildJsonArray { add(JsonPrimitive(MAPTERHORN_TERRAIN_URL)) })
                put("encoding", "terrarium")
                put("tileSize", 512)
                put("maxzoom", 17)
                put("attribution", "© Mapterhorn")
            }

        val hillshadeLayer =
            buildJsonObject {
                put("id", HILLSHADE_LAYER_ID)
                put("type", "hillshade")
                put("source", HILLSHADE_SOURCE_ID)
                put("minzoom", minzoom)
                put(
                    "paint",
                    buildJsonObject {
                        put("hillshade-shadow-color", if (darkTheme) "rgba(0, 0, 0, 0.5)" else "rgba(20, 24, 36, 0.34)")
                        put(
                            "hillshade-highlight-color",
                            if (darkTheme) "rgba(148, 163, 184, 0.16)" else "rgba(255, 255, 255, 0.28)",
                        )
                        put("hillshade-illumination-direction", 315)
                        put("hillshade-exaggeration", if (darkTheme) 0.32 else 0.26)
                    },
                )
            }

        val layers = (style["layers"]?.jsonArray ?: JsonArray(emptyList())).toMutableList()
        val firstSymbolIdx = layers.indexOfFirst { (it as? JsonObject)?.get("type")?.jsonPrimitive?.contentOrNull == "symbol" }
        val insertIdx = if (firstSymbolIdx >= 0) firstSymbolIdx else layers.size
        layers.add(insertIdx, hillshadeLayer)

        return replaceFields(
            style,
            mapOf(
                "sources" to JsonObject(sources),
                "layers" to JsonArray(layers),
            ),
        )
    }

    private fun buildStateDefaults(darkTheme: Boolean): Map<String, JsonElement> =
        mapOf(
            "date" to JsonPrimitive(2026),
            "allDates" to JsonPrimitive(false),
            "theme" to JsonPrimitive(if (darkTheme) "dark" else "light"),
            "stationLowZoomLabel" to JsonPrimitive("label"),
            "openHistoricalMap" to JsonPrimitive(true),
            "showAbandonedInfrastructure" to JsonPrimitive(false),
            "showRazedInfrastructure" to JsonPrimitive(false),
            "showConstructionInfrastructure" to JsonPrimitive(true),
            "showProposedInfrastructure" to JsonPrimitive(true),
            "hillshade" to JsonPrimitive(false),
            "showBaseMap" to JsonPrimitive(true),
            "electrificationRailwayLine" to JsonPrimitive("voltageFrequency"),
            "trackRailwayLine" to JsonPrimitive("gauge"),
        )

    private fun transformOrmLayer(
        obj: JsonObject,
        stateDefaults: Map<String, JsonElement>,
    ): JsonObject =
        JsonObject(
            obj.mapValues { (key, value) ->
                when (key) {
                    "text-font" -> normalizeTextFont(inlineGlobalState(value, stateDefaults))
                    "icon-image", "fill-pattern", "line-pattern" -> namespaceImageRef(inlineGlobalState(value, stateDefaults))
                    else -> transformOrmElement(value, stateDefaults)
                }
            },
        )

    private fun transformOrmElement(
        el: JsonElement,
        stateDefaults: Map<String, JsonElement>,
    ): JsonElement =
        when (el) {
            is JsonObject -> transformOrmLayer(el, stateDefaults)
            is JsonArray -> inlineGlobalState(el, stateDefaults)
            else -> el
        }

    private fun inlineGlobalState(
        el: JsonElement,
        stateDefaults: Map<String, JsonElement>,
    ): JsonElement {
        if (el is JsonObject) {
            return JsonObject(el.mapValues { (_, v) -> inlineGlobalState(v, stateDefaults) })
        }
        if (el !is JsonArray) return el
        if (el.size == 2 &&
            el[0] is JsonPrimitive &&
            el[0].jsonPrimitive.isString &&
            el[0].jsonPrimitive.content == "global-state"
        ) {
            val stateKey = el[1].jsonPrimitive.contentOrNull
            if (stateKey != null && stateDefaults.containsKey(stateKey)) {
                return stateDefaults.getValue(stateKey)
            }
        }
        return JsonArray(el.map { inlineGlobalState(it, stateDefaults) })
    }

    private fun isFontStack(el: JsonElement): Boolean {
        val arr = el as? JsonArray ?: return false
        if (arr.isEmpty()) return false
        return arr.all { it is JsonPrimitive && it.isString } &&
            arr.any { ORM_FONT_PATTERN.containsMatchIn(it.jsonPrimitive.content) }
    }

    private fun normalizeFontName(name: String): String =
        when {
            name.contains("Italic") -> "Noto Sans Italic"
            name.contains("Bold") || name.contains("Fira Code") -> "Noto Sans Bold"
            else -> "Noto Sans Regular"
        }

    private fun normalizeTextFont(el: JsonElement): JsonElement {
        if (isFontStack(el)) {
            val first =
                el.jsonArray
                    .first()
                    .jsonPrimitive.content
            return buildJsonArray { add(JsonPrimitive(normalizeFontName(first))) }
        }
        val arr = el as? JsonArray ?: return el
        if (arr.size >= 2 &&
            arr[0] is JsonPrimitive &&
            arr[0].jsonPrimitive.contentOrNull == "literal" &&
            isFontStack(arr[1])
        ) {
            val first =
                arr[1]
                    .jsonArray
                    .first()
                    .jsonPrimitive.content
            return buildJsonArray {
                add(JsonPrimitive("literal"))
                add(buildJsonArray { add(JsonPrimitive(normalizeFontName(first))) })
            }
        }
        return JsonArray(arr.map(::normalizeTextFont))
    }

    private fun namespaceImageId(id: String): String = if (id.isEmpty() || id.startsWith("sdf:") || id.startsWith("orm:")) id else "orm:$id"

    private fun namespaceImageRef(el: JsonElement): JsonElement {
        if (el is JsonPrimitive && el.isString) {
            return JsonPrimitive(namespaceImageId(el.content))
        }
        val arr = el as? JsonArray ?: return el
        if (arr.isEmpty()) return arr
        val op = (arr[0] as? JsonPrimitive)?.contentOrNull ?: return arr
        return when (op) {
            "image" -> {
                if (arr.size >= 2) {
                    buildJsonArray {
                        add(JsonPrimitive("image"))
                        add(namespaceImageRef(arr[1]))
                    }
                } else {
                    arr
                }
            }

            "concat" -> {
                val firstArg = (arr.getOrNull(1) as? JsonPrimitive)?.contentOrNull
                if (firstArg != null && (firstArg.startsWith("sdf:") || firstArg.startsWith("orm:"))) {
                    arr
                } else {
                    buildJsonArray {
                        add(JsonPrimitive("concat"))
                        add(JsonPrimitive("orm:"))
                        for (i in 1 until arr.size) add(arr[i])
                    }
                }
            }

            "case" -> {
                JsonArray(
                    arr.mapIndexed { idx, item ->
                        if (idx >= 2 && (idx % 2 == 0 || idx == arr.size - 1)) namespaceImageRef(item) else item
                    },
                )
            }

            "match" -> {
                JsonArray(
                    arr.mapIndexed { idx, item ->
                        if ((idx > 2 && idx % 2 == 1) || idx == arr.size - 1) namespaceImageRef(item) else item
                    },
                )
            }

            "step" -> {
                JsonArray(
                    arr.mapIndexed { idx, item ->
                        if (idx == 2 || (idx > 3 && idx % 2 == 0)) namespaceImageRef(item) else item
                    },
                )
            }

            "coalesce" -> {
                buildJsonArray {
                    add(JsonPrimitive("coalesce"))
                    for (i in 1 until arr.size) add(namespaceImageRef(arr[i]))
                }
            }

            else -> {
                buildJsonArray {
                    add(JsonPrimitive("concat"))
                    add(JsonPrimitive("orm:"))
                    add(arr)
                }
            }
        }
    }

    private fun coerceSpriteList(
        spriteEl: JsonElement?,
        defaultId: String,
    ): List<Pair<String, String>> {
        if (spriteEl == null) return emptyList()
        if (spriteEl is JsonPrimitive && spriteEl.isString) {
            return listOf(defaultId to spriteEl.content)
        }
        val arr = spriteEl as? JsonArray ?: return emptyList()
        return arr.mapNotNull { item ->
            val obj = item as? JsonObject ?: return@mapNotNull null
            val url = obj["url"]?.jsonPrimitive?.contentOrNull ?: return@mapNotNull null
            val id = obj["id"]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotBlank() } ?: defaultId
            id to url
        }
    }

    private fun resolveOrmUrl(
        path: String,
        origin: String,
    ): String =
        when {
            path.startsWith("http://") || path.startsWith("https://") -> path
            path.startsWith("/orm/") -> "$origin$path"
            path.startsWith("/") -> "$origin/orm$path"
            else -> "$origin/$path"
        }

    private fun replaceFields(
        obj: JsonObject,
        updates: Map<String, JsonElement>,
    ): JsonObject {
        val map = LinkedHashMap<String, JsonElement>(obj.size + updates.size)
        map.putAll(obj)
        map.putAll(updates)
        return JsonObject(map)
    }
}

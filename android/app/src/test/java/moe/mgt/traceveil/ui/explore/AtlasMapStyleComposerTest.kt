package moe.mgt.traceveil.ui.explore

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AtlasMapStyleComposerTest {
    private val json = Json { ignoreUnknownKeys = true }

    @Test
    fun dropBaseReliefRemovesNe2ShadedSourceAndLayer() {
        val raw =
            json
                .parseToJsonElement(
                    """
                    {
                      "version": 8,
                      "sources": {
                        "openmaptiles": { "type": "vector", "url": "https://tiles.openfreemap.org/planet" },
                        "ne2_shaded": { "type": "raster", "tiles": ["https://example.com/{z}/{x}/{y}.png"] }
                      },
                      "layers": [
                        { "id": "background", "type": "background" },
                        { "id": "ne2_shaded", "type": "raster", "source": "ne2_shaded" },
                        { "id": "place_label", "type": "symbol", "source": "openmaptiles" }
                      ]
                    }
                    """.trimIndent(),
                ).jsonObject

        val dropped = AtlasMapStyleComposer.dropBaseRelief(raw)
        assertNull(dropped["sources"]!!.jsonObject["ne2_shaded"])
        assertNotNull(dropped["sources"]!!.jsonObject["openmaptiles"])
        val ids = dropped["layers"]!!.jsonArray.map { it.jsonObject["id"]!!.jsonPrimitive.content }
        assertEquals(listOf("background", "place_label"), ids)
    }

    @Test
    fun rewriteOrmStyleInlinesGlobalStateNamespacesSpritesAndHidesTunnelCover() {
        val ormRaw =
            json
                .parseToJsonElement(
                    """
                    {
                      "version": 8,
                      "sprite": [
                        { "id": "sdf", "url": "/sdf_sprite/standard" },
                        { "id": "default", "url": "/sprite/standard" }
                      ],
                      "sources": {
                        "standard_railway_line_low": { "type": "vector", "url": "/standard_railway_line_low" },
                        "dem": { "type": "raster-dem", "tiles": ["https://s3.amazonaws.com/{z}/{x}/{y}.png"] }
                      },
                      "layers": [
                        {
                          "id": "hillshade_orm",
                          "type": "hillshade",
                          "source": "dem"
                        },
                        {
                          "id": "railway_line_tunnel_cover",
                          "type": "line",
                          "source": "standard_railway_line_low",
                          "layout": { "visibility": "visible" }
                        },
                        {
                          "id": "railway_station_label",
                          "type": "symbol",
                          "source": "standard_railway_line_low",
                          "filter": ["==", ["global-state", "theme"], "dark"],
                          "layout": {
                            "text-font": ["Fira Code Regular"],
                            "icon-image": "station_dot"
                          }
                        }
                      ]
                    }
                    """.trimIndent(),
                ).jsonObject

        val rewritten =
            AtlasMapStyleComposer.rewriteOrmStyle(
                ormStyle = ormRaw,
                tileUrl = "https://map.mgt.moe/tiles/openrailwaymap/{z}/{x}/{y}.mvt?v=42",
                ormOrigin = "https://map.mgt.moe",
                darkTheme = true,
            )

        val sources = rewritten["sources"]!!.jsonObject
        assertNull(sources["dem"])
        assertNull(sources["standard_railway_line_low"])
        val ormSource = sources[AtlasMapStyleComposer.ORM_SOURCE_ID]!!.jsonObject
        assertEquals(
            "https://map.mgt.moe/tiles/openrailwaymap/{z}/{x}/{y}.mvt?v=42",
            ormSource["tiles"]!!.jsonArray[0].jsonPrimitive.content,
        )

        val layers = rewritten["layers"]!!.jsonArray
        assertEquals(2, layers.size)
        val tunnel = layers[0].jsonObject
        assertEquals("none", tunnel["layout"]!!.jsonObject["visibility"]!!.jsonPrimitive.content)

        val label = layers[1].jsonObject
        assertEquals(AtlasMapStyleComposer.ORM_SOURCE_ID, label["source"]!!.jsonPrimitive.content)
        assertFalse(label.toString().contains("global-state"))
        assertEquals("dark", label["filter"]!!.jsonArray[1].jsonPrimitive.content)
        assertEquals(
            "Noto Sans Bold",
            label["layout"]!!
                .jsonObject["text-font"]!!
                .jsonArray[0]
                .jsonPrimitive.content,
        )
        assertEquals("orm:station_dot", label["layout"]!!.jsonObject["icon-image"]!!.jsonPrimitive.content)

        val sprites = rewritten["sprite"]!!.jsonArray
        assertEquals("sdf", sprites[0].jsonObject["id"]!!.jsonPrimitive.content)
        assertEquals("https://map.mgt.moe/orm/sdf_sprite/standard", sprites[0].jsonObject["url"]!!.jsonPrimitive.content)
        assertEquals("orm", sprites[1].jsonObject["id"]!!.jsonPrimitive.content)
        assertEquals("https://map.mgt.moe/orm/sprite/standard", sprites[1].jsonObject["url"]!!.jsonPrimitive.content)
    }

    @Test
    fun addMapterhornHillshadeInsertsBeforeFirstSymbolLayer() {
        val base =
            json
                .parseToJsonElement(
                    """
                    {
                      "version": 8,
                      "sources": { "openmaptiles": { "type": "vector" } },
                      "layers": [
                        { "id": "background", "type": "background" },
                        { "id": "road", "type": "line", "source": "openmaptiles" },
                        { "id": "city_label", "type": "symbol", "source": "openmaptiles" }
                      ]
                    }
                    """.trimIndent(),
                ).jsonObject

        val withHillshade = AtlasMapStyleComposer.addMapterhornHillshade(base, darkTheme = false)
        val dem = withHillshade["sources"]!!.jsonObject[AtlasMapStyleComposer.HILLSHADE_SOURCE_ID]!!.jsonObject
        assertEquals("raster-dem", dem["type"]!!.jsonPrimitive.content)
        assertEquals("terrarium", dem["encoding"]!!.jsonPrimitive.content)
        assertEquals(512, dem["tileSize"]!!.jsonPrimitive.content.toInt())

        val ids = withHillshade["layers"]!!.jsonArray.map { it.jsonObject["id"]!!.jsonPrimitive.content }
        assertEquals(listOf("background", "road", AtlasMapStyleComposer.HILLSHADE_LAYER_ID, "city_label"), ids)
        assertTrue(ids.indexOf(AtlasMapStyleComposer.HILLSHADE_LAYER_ID) < ids.indexOf("city_label"))
    }
}

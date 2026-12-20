package moe.mgt.traceveil.ui

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import moe.mgt.traceveil.core.epo.EpoProfile
import moe.mgt.traceveil.core.native.FogRenderStyle
import moe.mgt.traceveil.ui.explore.FogLodPreference
import moe.mgt.traceveil.ui.explore.MapStyleChoice

/** User preferences shared by Compose screens, persisted under the same keys as iOS where applicable. */
class AppSettings(
    context: Context,
) {
    private val prefs = context.applicationContext.getSharedPreferences("traceveil_settings", Context.MODE_PRIVATE)

    val mapStyle: StateFlow<MapStyleChoice> =
        MutableStateFlow(
            MapStyleChoice.fromRaw(prefs.getString(KEY_MAP_STYLE, null)?.takeIf { it.isNotBlank() } ?: "bright"),
        )
    private val _mapStyle = mapStyle as MutableStateFlow<MapStyleChoice>

    fun setMapStyle(choice: MapStyleChoice) {
        _mapStyle.value = choice
        prefs.edit().putString(KEY_MAP_STYLE, choice.raw).apply()
    }

    val fogStyle: StateFlow<FogRenderStyle> =
        MutableStateFlow(
            FogRenderStyle.fromWire(prefs.getInt(KEY_FOG_STYLE, FogRenderStyle.DARK.wire)) ?: FogRenderStyle.DARK,
        )
    private val _fogStyle = fogStyle as MutableStateFlow<FogRenderStyle>

    fun setFogStyle(style: FogRenderStyle) {
        _fogStyle.value = style
        prefs.edit().putInt(KEY_FOG_STYLE, style.wire).apply()
    }

    val fogLod: StateFlow<FogLodPreference> =
        MutableStateFlow(
            FogLodPreference.fromRaw(prefs.getString(KEY_FOG_LOD, null)),
        )
    private val _fogLod = fogLod as MutableStateFlow<FogLodPreference>

    fun setFogLod(pref: FogLodPreference) {
        _fogLod.value = pref
        prefs.edit().putString(KEY_FOG_LOD, pref.raw).apply()
    }

    val fogOpacity: StateFlow<Int> = MutableStateFlow(prefs.getInt(KEY_FOG_OPACITY, 215).coerceIn(80, 245))
    private val _fogOpacity = fogOpacity as MutableStateFlow<Int>

    fun setFogOpacity(value: Int) {
        val clamped = value.coerceIn(80, 245)
        _fogOpacity.value = clamped
        prefs.edit().putInt(KEY_FOG_OPACITY, clamped).apply()
    }

    val keepAliveCustomMinutes: StateFlow<Int> = MutableStateFlow(prefs.getInt(KEY_KEEP_ALIVE_CUSTOM, 180).coerceIn(15, 720))
    private val _keepAliveCustomMinutes = keepAliveCustomMinutes as MutableStateFlow<Int>

    fun setKeepAliveCustomMinutes(value: Int) {
        val clamped = value.coerceIn(15, 720)
        _keepAliveCustomMinutes.value = clamped
        prefs.edit().putInt(KEY_KEEP_ALIVE_CUSTOM, clamped).apply()
    }

    val epoProfile: StateFlow<EpoProfile> =
        MutableStateFlow(
            EpoProfile.fromRaw(prefs.getString(KEY_EPO_PROFILE, null)),
        )
    private val _epoProfile = epoProfile as MutableStateFlow<EpoProfile>

    fun setEpoProfile(profile: EpoProfile) {
        _epoProfile.value = profile
        prefs.edit().putString(KEY_EPO_PROFILE, profile.raw).apply()
    }

    /** Device picker: also list non-MGT NUS peripherals (iOS `traceveil.picker.showAllNus`, default off). */
    val showAllNusDevices: StateFlow<Boolean> = MutableStateFlow(prefs.getBoolean(KEY_PICKER_SHOW_ALL_NUS, false))
    private val _showAllNusDevices = showAllNusDevices as MutableStateFlow<Boolean>

    fun setShowAllNusDevices(value: Boolean) {
        _showAllNusDevices.value = value
        prefs.edit().putBoolean(KEY_PICKER_SHOW_ALL_NUS, value).apply()
    }

    /** OpenRailwayMap vector overlay on Android MapLibre (matches Web default on). */
    val showRailway: StateFlow<Boolean> = MutableStateFlow(prefs.getBoolean(KEY_SHOW_RAILWAY, true))
    private val _showRailway = showRailway as MutableStateFlow<Boolean>

    fun setShowRailway(value: Boolean) {
        _showRailway.value = value
        prefs.edit().putBoolean(KEY_SHOW_RAILWAY, value).apply()
    }

    /** Mapterhorn DEM hillshade overlay on Android MapLibre (matches Web default on). */
    val showTerrain: StateFlow<Boolean> = MutableStateFlow(prefs.getBoolean(KEY_SHOW_TERRAIN, true))
    private val _showTerrain = showTerrain as MutableStateFlow<Boolean>

    fun setShowTerrain(value: Boolean) {
        _showTerrain.value = value
        prefs.edit().putBoolean(KEY_SHOW_TERRAIN, value).apply()
    }

    companion object {
        const val KEY_MAP_STYLE = "traceveil.map.style"
        const val KEY_FOG_STYLE = "traceveil.fog.style"
        const val KEY_FOG_LOD = "traceveil.fog.lodPref"
        const val KEY_FOG_OPACITY = "traceveil.fog.opacity"
        const val KEY_KEEP_ALIVE_CUSTOM = "traceveil.keepAlive.customMin"
        const val KEY_EPO_PROFILE = "traceveil.agnss.profile"
        const val KEY_PICKER_SHOW_ALL_NUS = "traceveil.picker.showAllNus"
        const val KEY_SHOW_RAILWAY = "traceveil.map.showRailway"
        const val KEY_SHOW_TERRAIN = "traceveil.map.showTerrain"
    }
}

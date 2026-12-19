package moe.mgt.traceveil.core.track

import kotlinx.serialization.Serializable

@Serializable
data class PreviewCoord(
    val lat: Double,
    val lon: Double,
)

@Serializable
data class GpsPoint(
    val timestamp: Long,
    val lat1e7: Int,
    val lon1e7: Int,
    val alt1e1: Int,
) {
    val latitude: Double get() = lat1e7 / 1e7
    val longitude: Double get() = lon1e7 / 1e7
    val altitudeM: Double get() = alt1e1 / 10.0
}

@Serializable
data class TrackStats(
    val pointCount: Int,
    val distanceMeters: Double,
    val durationSeconds: Long,
    val elevationGainMeters: Double,
    val startTimestamp: Long?,
    val endTimestamp: Long?,
)

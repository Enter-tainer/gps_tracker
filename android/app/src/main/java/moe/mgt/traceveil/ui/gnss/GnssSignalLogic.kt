package moe.mgt.traceveil.ui.gnss

import moe.mgt.traceveil.core.gnss.ConstellationId
import moe.mgt.traceveil.core.gnss.SatRecord
import java.util.Locale

/** Sort choices offered above the satellite list. */
internal enum class GnssSatSort(
    val label: String,
) {
    CN0("C/N0"),
    CONSTELLATION("星座"),
    ELEVATION("仰角"),
}

/**
 * Pure view-model logic for the GNSS screen, kept separate from Compose so the
 * ordering and formatting rules from `GnssSignalView.swift` can be unit tested.
 */
internal fun filterAndSortSatellites(
    satellites: List<SatRecord>,
    constellation: ConstellationId?,
    sortMode: GnssSatSort,
): List<SatRecord> {
    val base = if (constellation == null) satellites else satellites.filter { it.constellation == constellation }
    return when (sortMode) {
        // Strongest C/N0 first; ties fall back to PRN so the list never flickers.
        GnssSatSort.CN0 -> {
            base.sortedWith(
                compareByDescending<SatRecord> { it.cn0 ?: -1 }
                    .thenBy { it.prn }
                    .thenBy { it.key },
            )
        }

        // The iOS source compares raw constellation identifiers (GA, GB, GL, GP, GQ, SB)
        // rather than enum order, then signal strength. Keep that wire-compatible order.
        GnssSatSort.CONSTELLATION -> {
            base.sortedWith(
                compareBy<SatRecord> { it.constellation.raw }
                    .thenByDescending { it.cn0 ?: -1 }
                    .thenBy { it.prn }
                    .thenBy { it.key },
            )
        }

        // Highest elevation first, unknown elevation last, then strongest C/N0.
        GnssSatSort.ELEVATION -> {
            base.sortedWith(
                compareByDescending<SatRecord> { it.elevation ?: -1.0 }
                    .thenByDescending { it.cn0 ?: -1 }
                    .thenBy { it.prn }
                    .thenBy { it.key },
            )
        }
    }
}

internal fun formatEpe(meters: Double): String =
    when {
        !meters.isFinite() -> "--"
        meters >= 100.0 -> String.format(Locale.US, "%.0f m", meters)
        else -> String.format(Locale.US, "%.1f m", meters)
    }

internal fun epeQualityLabel(meters: Double): String =
    when {
        meters <= 3.0 -> "极佳"
        meters <= 8.0 -> "良好"
        meters <= 20.0 -> "一般"
        else -> "漂移较大"
    }

/** Mirrors the iOS "Δ +1.2 dB" / "Δ -0.4 m" baseline comparison text. */
internal fun baselineDelta(
    current: Double?,
    baseline: Double?,
    unit: String,
): String? {
    if (current == null || baseline == null) return null
    val delta = current - baseline
    return String.format(Locale.US, "Δ %s%.1f %s", if (delta >= 0.0) "+" else "", delta, unit)
}

internal fun formatDop(value: Double?): String = value?.takeIf { it.isFinite() }?.let { String.format(Locale.US, "%.1f", it) } ?: "--"

internal fun formatElevation(value: Double?): String = value?.takeIf { it.isFinite() }?.let { "${Math.round(it)}°" } ?: "--"

internal fun formatAzimuth(value: Double?): String = value?.takeIf { it.isFinite() }?.let { "${Math.round(it)}°" } ?: "--"

internal fun satellitePrnLabel(sat: SatRecord): String = String.format(Locale.US, "%s%02d", sat.constellation.shortName, sat.prn)

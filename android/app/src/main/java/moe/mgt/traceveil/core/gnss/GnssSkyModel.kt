package moe.mgt.traceveil.core.gnss

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update

/** Live GNSS telemetry aggregator, ported from ios/Traceveil/Core/NmeaParser.swift. */
class GnssSkyModel {
    private val _state = MutableStateFlow(GnssSkyState())
    val state: StateFlow<GnssSkyState> = _state

    private val lock = Any()
    private val satMap = LinkedHashMap<String, SatRecord>()
    private val activePrnsByConst = HashMap<ConstellationId, Set<Int>>()
    private var lastTrendAt: Long = 0L
    private val staleIntervalMs = 6_500L

    fun reset() =
        synchronized(lock) {
            satMap.clear()
            activePrnsByConst.clear()
            lastTrendAt = 0L
            _state.value = GnssSkyState()
        }

    fun resetDrift() =
        synchronized(lock) {
            _state.update { it.copy(positionHistory = emptyList(), lockedOrigin = null) }
        }

    fun toggleLockOrigin() =
        synchronized(lock) {
            val cur = _state.value
            if (cur.lockedOrigin != null) {
                _state.update { it.copy(lockedOrigin = null) }
            } else {
                val lat = cur.lastGga?.latitude
                val lon = cur.lastGga?.longitude
                if (lat != null && lon != null) _state.update { it.copy(lockedOrigin = lat to lon) }
            }
        }

    fun startTtffIfUnfixed(now: Long = System.currentTimeMillis()) =
        synchronized(lock) {
            if ((_state.value.lastGga?.fixQuality ?: 0) == 0) {
                _state.update { it.copy(ttffStartAt = now, ttffCompletedS = null) }
            }
        }

    fun toggleBaseline(now: Long = System.currentTimeMillis()) =
        synchronized(lock) {
            val cur = _state.value
            if (cur.baseline != null) {
                _state.update { it.copy(baseline = null) }
                return@synchronized
            }
            val top4 = cur.top4MeanCn0
            val mean = cur.meanCn0
            if (top4 != null && mean != null) {
                _state.update {
                    it.copy(
                        baseline = BaselineSnapshot(now, top4, mean, cur.trackedCount, cur.lastEpe?.epe2dM),
                    )
                }
            }
        }

    fun setPaused(paused: Boolean) {
        _state.update { it.copy(isPaused = paused) }
    }

    fun feed(
        line: String,
        now: Long = System.currentTimeMillis(),
    ) = synchronized(lock) {
        val cur = _state.value
        if (cur.isPaused) return@synchronized
        val lines = (cur.rawNmeaLines + line).let { if (it.size > 120) it.takeLast(120) else it }
        _state.value = cur.copy(rawNmeaLines = lines)

        when (val event = NmeaParser.parseLine(line, now)) {
            is ParsedNmeaEvent.Gsv -> {
                for (incoming in event.sats) {
                    val inUse = activePrnsByConst[incoming.constellation]?.contains(incoming.prn) == true
                    satMap[incoming.key] = incoming.copy(inUse = inUse)
                }
                pruneAndPublish(now)
            }

            is ParsedNmeaEvent.Gga -> {
                val gga = event.fix
                _state.update { s ->
                    var ns = s.copy(lastGga = gga, hdop = gga.hdop ?: s.hdop)
                    if (gga.fixQuality > 0) {
                        val start = ns.ttffStartAt
                        if (start != null && ns.ttffCompletedS == null) {
                            ns = ns.copy(ttffCompletedS = (now - start) / 1000.0)
                        }
                        val lat = gga.latitude
                        val lon = gga.longitude
                        if (lat != null && lon != null) {
                            val next = (ns.positionHistory + PositionSample(lat, lon, gga.altitudeM, ns.lastEpe?.epe2dM, now))
                            ns = ns.copy(positionHistory = if (next.size > 120) next.takeLast(120) else next)
                        }
                    }
                    ns
                }
                maybeAppendTrend(now)
            }

            is ParsedNmeaEvent.Rmc -> {
                _state.update { it.copy(lastRmc = event.fix) }
            }

            is ParsedNmeaEvent.Gsa -> {
                val gsa = event.dop
                gsa.constellation?.let { activePrnsByConst[it] = gsa.activePrns.toSet() }
                _state.update { s ->
                    s.copy(
                        fixType = if (gsa.fixType > 0) gsa.fixType else s.fixType,
                        pdop = gsa.pdop ?: s.pdop,
                        hdop = gsa.hdop ?: s.hdop,
                        vdop = gsa.vdop ?: s.vdop,
                    )
                }
                val keys = satMap.keys.toList()
                for (k in keys) {
                    val sat = satMap[k] ?: continue
                    satMap[k] = sat.copy(inUse = activePrnsByConst[sat.constellation]?.contains(sat.prn) == true)
                }
                pruneAndPublish(now)
            }

            is ParsedNmeaEvent.PqtmEpeEvent -> {
                _state.update { it.copy(lastEpe = event.epe) }
            }

            null -> {
                Unit
            }
        }
    }

    private fun pruneAndPublish(now: Long) {
        satMap.entries.removeAll { now - it.value.seenAt > staleIntervalMs }
        val list =
            satMap.values.sortedWith(
                compareByDescending<SatRecord> { it.cn0 ?: -1 }
                    .thenBy { it.constellation.ordinal }
                    .thenBy { it.prn },
            )
        _state.update { it.copy(satellites = list) }
        maybeAppendTrend(now)
    }

    private fun maybeAppendTrend(now: Long) {
        if (now - lastTrendAt < 1_000L) return
        val vals = satMap.values.mapNotNull { it.cn0 }
        if (vals.isEmpty()) return
        lastTrendAt = now
        val maxC = vals.max()
        val meanC = vals.sum().toDouble() / vals.size
        val top4 = vals.sortedDescending().take(4)
        val top4Mean = top4.sum().toDouble() / top4.size
        _state.update { s ->
            val next =
                s.trend +
                    Cn0TrendSample(
                        timestamp = now,
                        maxCn0 = maxC,
                        top4MeanCn0 = top4Mean,
                        meanCn0 = meanC,
                        trackedCount = vals.size,
                        epe2dM = s.lastEpe?.epe2dM,
                    )
            s.copy(trend = if (next.size > 90) next.takeLast(90) else next)
        }
    }
}

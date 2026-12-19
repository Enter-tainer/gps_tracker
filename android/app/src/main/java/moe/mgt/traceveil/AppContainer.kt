package moe.mgt.traceveil

import android.content.Context
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import moe.mgt.traceveil.core.ble.BleLogLevel
import moe.mgt.traceveil.core.ble.BleManager
import moe.mgt.traceveil.core.cloud.CloudAuthManager
import moe.mgt.traceveil.core.cloud.CloudSyncStore
import moe.mgt.traceveil.core.epo.CasicAgnssCodec
import moe.mgt.traceveil.core.epo.EpoCacheManager
import moe.mgt.traceveil.core.epo.EpoCodec
import moe.mgt.traceveil.core.epo.EpoProfile
import moe.mgt.traceveil.core.epo.PreparedEpoUpload
import moe.mgt.traceveil.core.etl.RustCloudEtlAdapter
import moe.mgt.traceveil.core.location.PhoneLocationFix
import moe.mgt.traceveil.core.location.PhoneLocationHelper
import moe.mgt.traceveil.core.native.FogRendererHandle
import moe.mgt.traceveil.core.native.RegionRendererHandle
import moe.mgt.traceveil.core.track.LocalTrackStore
import moe.mgt.traceveil.ui.AppSettings

/**
 * Process-wide dependency graph. Owns BLE, local tracks, cloud auth/sync, EPO cache and the
 * auto-renew orchestration that mirrors ios/Traceveil/Core/BleManager.swift:863-953.
 */
class AppContainer(
    context: Context,
) {
    private val appContext = context.applicationContext
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    val settings = AppSettings(appContext)
    val ble = BleManager(appContext)
    val trackStore = LocalTrackStore(appContext.filesDir)
    val cloudAuth = CloudAuthManager(appContext)
    val cloudEtl = RustCloudEtlAdapter()
    val cloudSync =
        CloudSyncStore(
            context = appContext,
            auth = cloudAuth,
            etl = cloudEtl,
            fogHandleFactory = { bytes -> FogRendererHandle(bytes) },
            regionHandleFactory = { regions -> RegionRendererHandle(regions) },
        )
    val epoCache = EpoCacheManager.getInstance(appContext)
    val locationHelper = PhoneLocationHelper(appContext)

    private val _epoAutoRenewing = MutableStateFlow(false)
    val epoAutoRenewing: StateFlow<Boolean> = _epoAutoRenewing
    private val _epoPreparingNote = MutableStateFlow<String?>(null)
    val epoPreparingNote: StateFlow<String?> = _epoPreparingNote

    private val autoRenewAttempts = AutoRenewAttemptTracker()
    private val autoRenewRuns = AutoRenewRunGuard()
    private var autoRenewJob: Job? = null
    private var epoRefreshJob: Job? = null

    init {
        ble.onLc76gConnected = { scheduleAgnssCheckAndAutoRenew() }
        ble.onRefreshEpoCache = { force -> refreshEpoCacheInBackground(force) }
        ble.onTransportReset = { handleTransportReset() }
    }

    /**
     * Transport reset (disconnect / adapter off / connection switch): mirrors iOS resetting
     * `lastAutoRenewAttemptAt` and cancelling the in-flight auto-renew task. Any pending upload
     * or poll must stop immediately and never write while disconnected.
     */
    private fun handleTransportReset() {
        // Invalidate first: the cancelled job's catch/finally must not write stale state after reset.
        autoRenewRuns.invalidate()
        autoRenewJob?.cancel()
        autoRenewJob = null
        autoRenewAttempts.reset()
        _epoAutoRenewing.value = false
        _epoPreparingNote.value = null
        ble.setAgnssAutoRenewing(false)
        ble.clearAgnssTransferPhase()
    }

    private fun refreshEpoCacheInBackground(forceCheck: Boolean) {
        epoRefreshJob?.cancel()
        epoRefreshJob =
            scope.launch {
                when (val outcome = runCatching { epoCache.refreshIfStale(forceCheck = forceCheck) }.getOrNull()) {
                    is EpoCacheManager.RefreshOutcome.Downloaded -> {
                        ble
                            .log("离线星历已自动更新 (${outcome.bundle.manifest.records} 条记录)", BleLogLevel.OK)
                    }

                    is EpoCacheManager.RefreshOutcome.Failed -> {
                        ble.log("自动检查在线星历失败: ${outcome.message}", BleLogLevel.WARN)
                    }

                    else -> {
                        Unit
                    }
                }
            }
    }

    /** Called by the root when returning to the foreground while a LC76G device is connected. */
    fun handleForegroundResumeAgnssCheck() {
        if (!ble.phase.value.isConnected || !ble.isLc76gEpoSupported || _epoAutoRenewing.value) return
        scheduleAgnssCheckAndAutoRenew()
    }

    private fun scheduleAgnssCheckAndAutoRenew() {
        // Start a new generation before cancelling the old job: if the old job's finally runs
        // synchronously during cancel(), it is already stale and must leave the new run's state alone.
        val run = autoRenewRuns.beginRun()
        autoRenewJob?.cancel()
        // The superseded run no longer owns the shared state; clear its running indicators here.
        // The new run republishes them only when it enters renewal, after which its guarded
        // finally/catch clears them; an early return before that leaves them cleared.
        _epoAutoRenewing.value = false
        ble.setAgnssAutoRenewing(false)
        _epoPreparingNote.value = null
        autoRenewJob =
            scope.launch {
                val info = runCatchingCancellable { ble.getAgnssInfo() }.getOrNull() ?: return@launch
                if (!autoRenewRuns.isCurrent(run)) return@launch
                if (!ble.autoRenewAgnss.value) return@launch
                if (!autoRenewAttempts.canAttempt()) return@launch
                if (info.protocolId != 1 || !info.needsAutoRenew()) return@launch

                if (ble.sysInfo.value == null) {
                    delay(1_500)
                    if (!ble.phase.value.isConnected) return@launch
                }
                val battery = ble.sysInfo.value?.batteryPercent
                if (battery != null && battery < 20) {
                    if (!autoRenewRuns.isCurrent(run)) return@launch
                    ble.log("星历需续期，但设备电量较低 ($battery%)，已跳过自动推送", BleLogLevel.WARN)
                    ble.setAgnssStatusNote("电量低于 20%，已暂停自动续期星历")
                    return@launch
                }

                if (!autoRenewRuns.isCurrent(run)) return@launch
                autoRenewAttempts.markAttempt()
                _epoAutoRenewing.value = true
                ble.setAgnssAutoRenewing(true)
                ble.setAgnssStatusNote("检测到星历即将过期或缺失，正在自动续期…")
                ble.log("A-GNSS 自动续期触发：${info.headlineSummary()}", BleLogLevel.INFO)
                try {
                    _epoPreparingNote.value = "检查在线星历更新…"
                    ble.setAgnssPreparing("检查在线星历更新…")
                    val outcome = runCatchingCancellable { epoCache.refreshIfStale(forceCheck = true) }.getOrNull()
                    var bundle = epoCache.loadCached()
                    when (outcome) {
                        is EpoCacheManager.RefreshOutcome.Downloaded -> {
                            bundle = outcome.bundle
                            ble.log("自动续期：已拉取最新星历包 (${outcome.bundle.manifest.records} 条)", BleLogLevel.OK)
                        }

                        is EpoCacheManager.RefreshOutcome.AlreadyUpToDate -> {
                            bundle = outcome.bundle
                        }

                        is EpoCacheManager.RefreshOutcome.SkippedCooldown -> {
                            outcome.bundle?.let { bundle = it }
                        }

                        is EpoCacheManager.RefreshOutcome.Failed -> {
                            if (bundle != null) ble.log("自动续期：离线/拉取失败 (${outcome.message})，使用本机缓存星历", BleLogLevel.INFO)
                        }

                        null -> {
                            Unit
                        }
                    }
                    val cachedBundle =
                        bundle ?: run {
                            ble.clearAgnssTransferPhase()
                            ble.setAgnssStatusNote("自动续期失败：无网络且本机无星历缓存")
                            ble.log("自动续期跳过：无网络且本机无星历缓存", BleLogLevel.WARN)
                            return@launch
                        }
                    if (!ble.phase.value.isConnected) {
                        ble.clearAgnssTransferPhase()
                        return@launch
                    }
                    val profile = settings.epoProfile.value
                    val selection = EpoCodec.selectProfile(cachedBundle.data, cachedBundle.manifest, profile)
                    val loc = locationHelper.requestSilentOneShot(2_000L)
                    if (!ble.phase.value.isConnected) return@launch
                    val prepared =
                        PreparedEpoUpload(
                            profile = profile,
                            rawPayload = selection.payload,
                            recordCount = selection.recordCount,
                            setsBySystem = selection.setsBySystem,
                            manifest = cachedBundle.manifest,
                            refUtcSec = System.currentTimeMillis() / 1000L,
                            refLat = loc?.latitude,
                            refLon = loc?.longitude,
                            refAltM = loc?.altitude,
                        )
                    currentCoroutineContext().ensureActive()
                    if (!autoRenewRuns.isCurrent(run)) return@launch
                    ble.doUploadEpo(prepared)
                    ble.setAgnssStatusNote("星历已推送，等待 LC76G 写入并校验…")
                    val settled = ble.pollAgnssUntilSettled(60_000L)
                    if (settled != null && settled.state == moe.mgt.traceveil.core.ble.AgnssStateKind.VERIFIED_OK) {
                        val msg = "已自动续期 · ${settled.headlineSummary()}"
                        ble.setAgnssStatusNote(msg)
                        ble.log("A-GNSS 自动续期完成：${settled.headlineSummary()}", BleLogLevel.OK)
                    } else if (settled != null && settled.state == moe.mgt.traceveil.core.ble.AgnssStateKind.FAILED) {
                        ble.setAgnssStatusNote("自动续期校验失败 (错误码 ${settled.lastError})")
                        ble.log("A-GNSS 自动续期失败 (err=${settled.lastError})", BleLogLevel.WARN)
                    } else {
                        ble.setAgnssStatusNote("已自动推送星历，模块仍在后台写入")
                    }
                } catch (e: CancellationException) {
                    // Job cancelled by transport reset / shutdown / a newer attempt: never report as failure.
                    throw e
                } catch (e: Exception) {
                    // A synchronously thrown disconnect error after concurrent cancellation must also
                    // propagate as cancellation instead of being logged as a renewal failure.
                    currentCoroutineContext().ensureActive()
                    // A superseded/stale run must not publish a failure into the new run's UI state.
                    if (!autoRenewRuns.isCurrent(run)) throw CancellationException("自动续期已被新的任务取代")
                    ble.clearAgnssTransferPhase()
                    ble.setAgnssStatusNote("自动续期失败: ${e.message}")
                    ble.log("A-GNSS 自动续期失败: ${e.message}", BleLogLevel.WARN)
                } finally {
                    // Only the run that still owns the state may clear it; an old cancelled run's
                    // finally must never clobber a newly scheduled run after a quick reconnect.
                    if (autoRenewRuns.isCurrent(run)) {
                        _epoAutoRenewing.value = false
                        ble.setAgnssAutoRenewing(false)
                        _epoPreparingNote.value = null
                    }
                }
            }
    }

    /** Mirrors EpoCacheManager.shared.refreshIfStale from the UI card. */
    suspend fun refreshEpoCache(forceCheck: Boolean = false): EpoCacheManager.RefreshOutcome =
        epoCache.refreshIfStale(forceCheck = forceCheck)

    /**
     * Select the configured profile from the cached bundle, attach an optional phone location,
     * upload through CH_BULK_UP and poll the chip until the write settles.
     */
    suspend fun prepareAndPushEpo(
        profile: EpoProfile,
        silentLocation: Boolean = false,
    ): Pair<Int, moe.mgt.traceveil.core.ble.AgnssInfo?> {
        val cache = epoCache.loadCached() ?: throw IllegalStateException("本机尚无离线星历缓存，请先在有网时更新")
        val selection = EpoCodec.selectProfile(cache.data, cache.manifest, profile)
        val loc: PhoneLocationFix? =
            if (silentLocation) {
                locationHelper.requestSilentOneShot(2_000L)
            } else {
                locationHelper
                    .requestOneShot(3_000L)
            }
        val prepared =
            PreparedEpoUpload(
                profile = profile,
                rawPayload = selection.payload,
                recordCount = selection.recordCount,
                setsBySystem = selection.setsBySystem,
                manifest = cache.manifest,
                refUtcSec = System.currentTimeMillis() / 1000L,
                refLat = loc?.latitude,
                refLon = loc?.longitude,
                refAltM = loc?.altitude,
            )
        ble.doUploadEpo(prepared)
        ble.setAgnssStatusNote("星历已推送，等待 LC76G 写入并校验…")
        val settled = ble.pollAgnssUntilSettled(60_000L)
        return selection.recordCount to settled
    }

    /** Board v1 L76K: download live CASIC ephemerides, inject them over CH_BULK_UP and poll until done. */
    suspend fun fetchAndPushCasic(silentLocation: Boolean = false): Pair<Int, Boolean> {
        val loc = if (silentLocation) locationHelper.requestSilentOneShot(2_000L) else locationHelper.requestOneShot(3_000L)
        val packets = CasicAgnssCodec.fetchAndPrepare(loc)
        ble.uploadCasicAgnss(packets)
        runCatching { ble.pollCasicAgnssUntilDone(packets.size, 25_000L) }
        return packets.size to (loc != null)
    }

    fun shutdown() {
        autoRenewJob?.cancel()
        epoRefreshJob?.cancel()
        ble.close()
    }
}

/**
 * Generation guard for auto-renew runs. Each scheduled run owns a monotonically increasing token;
 * only the token matching the current generation may publish or clear the shared auto-renew
 * UI/running state. Transport reset invalidates the generation so a cancelled job becomes stale.
 */
internal class AutoRenewRunGuard {
    private var generation: Long = 0L

    /** Begin a new run, superseding all earlier tokens. */
    fun beginRun(): Long = ++generation

    /** Invalidate the current run without starting a new one (transport reset/shutdown). */
    fun invalidate() {
        generation++
    }

    fun isCurrent(run: Long): Boolean = run == generation
}

/**
 * Pure auto-renew attempt bookkeeping (6 h cooldown measured from attempt start, reset on
 * transport reset). Mirrors the iOS `lastAutoRenewAttemptAt` field without Android dependencies.
 */
internal class AutoRenewAttemptTracker(
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    var lastAttemptAtMs: Long = 0L
        private set

    /** Cooldown has elapsed (or no attempt has been made since the last transport reset). */
    fun canAttempt(nowMs: Long = clockMs()): Boolean {
        val last = lastAttemptAtMs
        return last == 0L || nowMs - last >= ATTEMPT_COOLDOWN_MS
    }

    fun markAttempt(nowMs: Long = clockMs()) {
        lastAttemptAtMs = nowMs
    }

    /** Called on transport reset (disconnect / adapter off / connection switch). */
    fun reset() {
        lastAttemptAtMs = 0L
    }

    companion object {
        const val ATTEMPT_COOLDOWN_MS = 6 * 60 * 60 * 1000L
    }
}

/**
 * Like [runCatching], but coroutine cancellation is rethrown instead of being captured as a
 * failure Result (which would turn transport-reset cancellation into a logged renewal error).
 */
internal suspend fun <T> runCatchingCancellable(block: suspend () -> T): Result<T> =
    try {
        Result.success(block())
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Result.failure(e)
    }

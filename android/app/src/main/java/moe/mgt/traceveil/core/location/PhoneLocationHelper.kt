package moe.mgt.traceveil.core.location

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.resume

/**
 * 单次定位结果（供 A-GNSS 上传的参考位置使用）。
 * 对应 iOS `CLLocation` 的 `coordinate.latitude / longitude / altitude`。
 */
data class PhoneLocationFix(
    val latitude: Double,
    val longitude: Double,
    val altitude: Double = 0.0,
    val timeMs: Long = 0L,
    val accuracyM: Float? = null,
)

/**
 * Android 平台一次性定位（仅 `LocationManager`，不依赖 Google Play Services）。
 * 行为对齐 `ios/Traceveil/Core/EpoCodec.swift:639-714` 的 `PhoneLocationHelper`：
 *
 * - 先看最近一次已知位置，若年龄 `< 300 s` 直接返回（不发起新定位）。
 * - `requestOneShot(timeoutMs = 4000)`：需要 `ACCESS_FINE_LOCATION` 或 `ACCESS_COARSE_LOCATION` 已授权；
 *   未授权时返回 null（可选地通过构造参数 [onPermissionRequired] 通知宿主 Activity 发起系统权限申请，
 *   Android 的运行时权限弹窗必须由 Activity 发起，本类无法自行弹出）。
 * - `requestSilentOneShot(timeoutMs = 2000)`：仅当权限已授予时才定位，绝不触发权限申请（用于自动续期）。
 * - 超时、无权限、无可用 provider、定位服务关闭或任何框架异常一律返回 null，不抛异常
 *   （仅协程取消会正常向上传播）。
 * - 所有 `LocationManager` 调用都在主线程（`Looper.getMainLooper()`）执行，可从任意线程/协程上下文调用，
 *   协程恢复发生在主线程。
 *
 * 与 iOS 的差异：Android 允许同时使用多个 provider；这里在有多个可用 provider 时并发请求
 * NETWORK 与 GPS，取最先返回的有效位置（iOS `requestLocation()` 由 CoreLocation 内部做等价选择）。
 */
class PhoneLocationHelper(
    context: Context,
    private val onPermissionRequired: (() -> Unit)? = null,
) {
    private val appContext: Context = context.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())

    private val locationManager: LocationManager?
        get() =
            try {
                appContext.getSystemService(Context.LOCATION_SERVICE) as? LocationManager
            } catch (_: Throwable) {
                null
            }

    /** 是否已获得粗略或精确位置权限。 */
    fun hasLocationPermission(): Boolean =
        try {
            ContextCompat.checkSelfPermission(appContext, Manifest.permission.ACCESS_FINE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED ||
                ContextCompat.checkSelfPermission(appContext, Manifest.permission.ACCESS_COARSE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED
        } catch (_: Throwable) {
            false
        }

    /**
     * 手动请求一次位置（对应 iOS `requestOneShot`）。未授权时返回 null 并触发 [onPermissionRequired]。
     */
    suspend fun requestOneShot(timeoutMs: Long = 4_000L): PhoneLocationFix? {
        return try {
            if (!hasLocationPermission()) {
                notifyPermissionRequired()
                return null
            }
            freshCachedFix()?.let { return it }
            awaitFix(timeoutMs)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Throwable) {
            null
        }
    }

    /**
     * 静默请求一次位置（对应 iOS `requestSilentOneShot`）：仅已授权时执行，不弹权限框。
     */
    suspend fun requestSilentOneShot(timeoutMs: Long = 2_000L): PhoneLocationFix? {
        return try {
            if (!hasLocationPermission()) return null
            freshCachedFix()?.let { return it }
            awaitFix(timeoutMs)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Throwable) {
            null
        }
    }

    private fun notifyPermissionRequired() {
        val callback = onPermissionRequired ?: return
        mainHandler.post {
            try {
                callback()
            } catch (_: Throwable) {
                // 宿主回调异常不应传播到定位调用方。
            }
        }
    }

    /** 最近一次已知位置中年龄 `< 300 s` 的最新一条；否则 null。 */
    @SuppressLint("MissingPermission")
    private fun freshCachedFix(): PhoneLocationFix? {
        val lm = locationManager ?: return null
        val providers =
            try {
                lm.getProviders(true) ?: emptyList()
            } catch (_: Throwable) {
                return null
            }
        var best: Location? = null
        for (provider in providers) {
            val loc =
                try {
                    lm.getLastKnownLocation(provider)
                } catch (_: Throwable) {
                    null
                } ?: continue
            if (best == null || loc.elapsedRealtimeNanos > best.elapsedRealtimeNanos) {
                best = loc
            }
        }
        val loc = best ?: return null
        val ageMs = Math.abs(System.currentTimeMillis() - loc.time)
        if (loc.time > 0L && ageMs < CACHE_FRESH_MS) {
            return loc.toFix()
        }
        return null
    }

    /**
     * 在主线程注册一次性定位监听，超时由外层 [withTimeoutOrNull] 控制。
     * 取消/超时时通过 [suspendCancellableCoroutine] 的取消回调在主线程注销监听。
     */
    @SuppressLint("MissingPermission")
    private suspend fun awaitFix(timeoutMs: Long): PhoneLocationFix? =
        withTimeoutOrNull(timeoutMs.coerceAtLeast(1L)) {
            suspendCancellableCoroutine { cont ->
                val lm = locationManager
                if (lm == null) {
                    if (cont.isActive) cont.resume(null)
                    return@suspendCancellableCoroutine
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    val enabled =
                        try {
                            lm.isLocationEnabled
                        } catch (_: Throwable) {
                            false
                        }
                    if (!enabled) {
                        if (cont.isActive) cont.resume(null)
                        return@suspendCancellableCoroutine
                    }
                }
                val enabledProviders =
                    try {
                        lm.getProviders(true) ?: emptyList()
                    } catch (_: Throwable) {
                        emptyList()
                    }
                val providers =
                    buildList {
                        if (enabledProviders.contains(LocationManager.NETWORK_PROVIDER)) add(LocationManager.NETWORK_PROVIDER)
                        if (enabledProviders.contains(LocationManager.GPS_PROVIDER)) add(LocationManager.GPS_PROVIDER)
                        if (isEmpty() && enabledProviders.contains(LocationManager.PASSIVE_PROVIDER)) add(LocationManager.PASSIVE_PROVIDER)
                    }
                if (providers.isEmpty()) {
                    if (cont.isActive) cont.resume(null)
                    return@suspendCancellableCoroutine
                }

                // 以下状态只在主线程读写。
                val cleanups = ArrayList<() -> Unit>()
                var settled = false

                fun finish(fix: PhoneLocationFix?) {
                    if (settled) return
                    settled = true
                    for (cleanup in cleanups) {
                        try {
                            cleanup()
                        } catch (_: Throwable) {
                        }
                    }
                    cleanups.clear()
                    if (cont.isActive) cont.resume(fix)
                }

                cont.invokeOnCancellation {
                    mainHandler.post {
                        if (!settled) {
                            settled = true
                            for (cleanup in cleanups) {
                                try {
                                    cleanup()
                                } catch (_: Throwable) {
                                }
                            }
                            cleanups.clear()
                        }
                    }
                }

                mainHandler.post {
                    if (settled) return@post
                    for (provider in providers) {
                        if (settled) break
                        val cleanupMark = cleanups.size
                        try {
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                                val signal = CancellationSignal()
                                cleanups.add {
                                    try {
                                        signal.cancel()
                                    } catch (_: Throwable) {
                                    }
                                }
                                lm.getCurrentLocation(
                                    provider,
                                    signal,
                                    appContext.mainExecutor,
                                ) { location ->
                                    if (location != null) finish(location.toFix())
                                }
                            } else {
                                @Suppress("DEPRECATION")
                                val listener =
                                    object : LocationListener {
                                        override fun onLocationChanged(location: Location) {
                                            finish(location.toFix())
                                        }

                                        override fun onProviderEnabled(provider: String) {}

                                        override fun onProviderDisabled(provider: String) {}

                                        @Deprecated("Deprecated in Java")
                                        override fun onStatusChanged(
                                            provider: String?,
                                            status: Int,
                                            extras: Bundle?,
                                        ) {}
                                    }
                                cleanups.add {
                                    try {
                                        @Suppress("DEPRECATION")
                                        lm.removeUpdates(listener)
                                    } catch (_: Throwable) {
                                    }
                                }
                                @Suppress("DEPRECATION")
                                lm.requestLocationUpdates(
                                    provider,
                                    0L,
                                    0.0f,
                                    listener,
                                    Looper.getMainLooper(),
                                )
                            }
                        } catch (_: Throwable) {
                            // 单个 provider 失败（如被关闭/无权限）不影响其它 provider；
                            // 回滚本 provider 预先登记的清理项，便于全部失败时立即返回 null。
                            while (cleanups.size > cleanupMark) {
                                cleanups.removeAt(cleanups.size - 1)
                            }
                        }
                    }
                    if (!settled && cleanups.isEmpty()) {
                        finish(null)
                    }
                }
            }
        }

    private fun Location.toFix(): PhoneLocationFix =
        PhoneLocationFix(
            latitude = latitude,
            longitude = longitude,
            altitude = if (hasAltitude()) altitude else 0.0,
            timeMs = time,
            accuracyM = if (hasAccuracy()) accuracy else null,
        )

    private companion object {
        const val CACHE_FRESH_MS = 300_000L
    }
}

package moe.mgt.traceveil.core.ble

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Application
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.ParcelUuid
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import moe.mgt.traceveil.core.epo.PreparedEpoUpload
import moe.mgt.traceveil.core.gnss.GnssSkyModel
import moe.mgt.traceveil.core.track.PreviewCoord
import java.io.ByteArrayOutputStream
import java.nio.charset.StandardCharsets
import java.util.UUID
import kotlin.math.abs
import kotlin.math.asin
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin
import kotlin.math.sqrt

open class BleException(
    message: String,
) : Exception(message)

class BleDisconnectedException : BleException("设备已断开连接")

class BleTimeoutException(
    message: String,
) : BleException("操作超时: $message")

class BleAbortedException : BleException("传输已中止")

class BleOffsetMismatchException(
    val expected: Long,
    val got: Long,
) : BleException("偏移校验不匹配 (期望 $expected, 实际 $got)")

class BleGattException(
    message: String,
) : BleException(message)

data class PendingRpc(
    val op: Int,
    val fragments: MutableList<ByteArray>,
    val deferred: CompletableDeferred<ByteArray>,
)

/**
 * Pure completion holder for one bulk download. It is allocated together with [ActiveDownload]
 * (before DOWN_OPEN is written) so a DATA/FIN or error notification that arrives before the
 * opener resumes from `opened.await()` can never be lost. First completion wins; later
 * completion/failure attempts are harmless no-ops.
 */
class DownloadCompletion {
    val opened = CompletableDeferred<Pair<Long, Int>>()
    val done = CompletableDeferred<ByteArray>()

    /** OPEN response accepted: `(totalSize, actualFlags)`. */
    fun completeOpen(
        totalSize: Long,
        actualFlags: Int,
    ) {
        opened.complete(totalSize to actualFlags)
    }

    /** Terminal failure (open error, DATA error, offset mismatch, watchdog, abort, disconnect). */
    fun fail(error: Throwable) {
        opened.completeExceptionally(error)
        done.completeExceptionally(error)
    }

    /**
     * FIN received. Usually OPEN was already accepted; if not (early/out-of-order FIN) `opened`
     * is failed instead of staying pending forever, so the downloader cannot hang.
     */
    fun completeDone(data: ByteArray) {
        if (!opened.isCompleted) opened.completeExceptionally(BleMuxException("下载在 OPEN 响应前结束"))
        done.complete(data)
    }
}

data class ActiveDownload(
    val xferId: Int,
    val filename: String,
    var expectedOffset: Long,
    var totalSize: Long = 0,
    var opened: Boolean = false,
    var bytesSinceCredit: Int = 0,
    val chunks: MutableList<ByteArray> = mutableListOf(),
    val startedAt: Long = System.currentTimeMillis(),
    var watchdog: Job? = null,
    var lastProgressAt: Long = System.currentTimeMillis(),
    val completion: DownloadCompletion = DownloadCompletion(),
)

/**
 * Pure serialized GATT setup state machine: request ATT MTU → enable local notification + write
 * RX CCCD → wait for descriptor-write success → only then allow the mux handshake.
 *
 * MTU negotiation is best-effort (proceed on callback, immediate failure, or timeout so legacy
 * devices without `onMtuChanged` still work). The CCCD write is mandatory: missing descriptor,
 * failed write start, error status, or timeout ends in [State.FAILED] and never yields
 * [Step.BeginHandshake]. Late/duplicate callbacks after a state moved on are ignored.
 */
internal class GattSetupMachine(
    val mtuTimeoutMs: Long = 1_300L,
    val cccdTimeoutMs: Long = 3_000L,
    val pairingTimeoutMs: Long = 45_000L,
) {
    enum class State { IDLE, REQUESTING_MTU, WRITING_CCCD, AWAITING_DESCRIPTOR_WRITE, AWAITING_BOND, HANDSHAKING, FAILED }

    sealed class Step {
        data object Wait : Step()

        data object WriteCccd : Step()

        data object AwaitBond : Step()

        data object BeginHandshake : Step()

        data class Fail(
            val reason: String,
        ) : Step()
    }

    var state: State = State.IDLE
        private set

    /** Start a new setup attempt. Repeated/duplicate service-discovery callbacks are ignored. */
    fun onServicesDiscovered(): Step {
        if (state != State.IDLE) return Step.Wait
        state = State.REQUESTING_MTU
        return Step.Wait
    }

    /** `requestMtu()` finished: `started=false` (returned false/threw) skips the MTU wait. */
    fun onMtuRequestFinished(started: Boolean): Step {
        if (state != State.REQUESTING_MTU) return Step.Wait
        if (started) return Step.Wait
        state = State.WRITING_CCCD
        return Step.WriteCccd
    }

    /** onMtuChanged arrived (success or failure): proceed with whatever MTU is currently active. */
    fun onMtuResult(): Step {
        if (state != State.REQUESTING_MTU) return Step.Wait
        state = State.WRITING_CCCD
        return Step.WriteCccd
    }

    /** MTU callback timed out: proceed with current MTU (devices that never invoke onMtuChanged). */
    fun onMtuTimeout(): Step = onMtuResult()

    fun onCccdUnavailable(reason: String): Step {
        if (state != State.WRITING_CCCD) return Step.Wait
        state = State.FAILED
        return Step.Fail(reason)
    }

    /** Result of `setCharacteristicNotification` + `writeDescriptor` start attempt. */
    fun onCccdWriteStarted(started: Boolean): Step {
        if (state != State.WRITING_CCCD) return Step.Wait
        return if (started) {
            state = State.AWAITING_DESCRIPTOR_WRITE
            Step.Wait
        } else {
            state = State.FAILED
            Step.Fail("写入 RX CCCD 失败")
        }
    }

    /** onDescriptorWrite for the RX CCCD; `status == 0` is BluetoothGatt.GATT_SUCCESS. */
    fun onDescriptorWrite(status: Int): Step {
        if (state != State.AWAITING_DESCRIPTOR_WRITE) return Step.Wait
        return when (status) {
            0 -> {
                state = State.HANDSHAKING
                Step.BeginHandshake
            }
            // GATT_INSUFFICIENT_AUTHENTICATION (5), GATT_INSUFFICIENT_ENCRYPTION (15), GATT_AUTH_FAIL (137)
            5, 15, 137 -> {
                state = State.AWAITING_BOND
                Step.AwaitBond
            }
            else -> {
                state = State.FAILED
                Step.Fail("开启 RX 通知失败 (status=$status)")
            }
        }
    }

    /** OS entered BOND_BONDING while waiting on encrypted CCCD write. */
    fun onBondingStarted(): Step {
        if (state == State.AWAITING_DESCRIPTOR_WRITE || state == State.AWAITING_BOND) {
            state = State.AWAITING_BOND
            return Step.AwaitBond
        }
        return Step.Wait
    }

    /** OS transitioned to BOND_BONDED: retry enabling RX notifications over the encrypted link. */
    fun onBonded(): Step {
        if (state == State.AWAITING_BOND) {
            state = State.WRITING_CCCD
            return Step.WriteCccd
        }
        return Step.Wait
    }

    /** OS pairing was canceled or failed. */
    fun onBondFailed(reason: String): Step {
        if (state == State.AWAITING_BOND || state == State.AWAITING_DESCRIPTOR_WRITE) {
            state = State.FAILED
            return Step.Fail(reason)
        }
        return Step.Wait
    }

    fun onCccdTimeout(): Step {
        if (state != State.AWAITING_DESCRIPTOR_WRITE && state != State.AWAITING_BOND) return Step.Wait
        val msg =
            if (state == State.AWAITING_BOND) {
                "蓝牙配对超时：请先超长按追踪器按键 5 秒进入配对模式，核对 6 位码并短按确认"
            } else {
                "开启 RX 通知超时"
            }
        state = State.FAILED
        return Step.Fail(msg)
    }

    fun reset() {
        state = State.IDLE
    }
}

/** Pure auto-reconnect gating and bounded-backoff policy (no Android dependencies). */
internal object AutoReconnectPolicy {
    private val BACKOFF_MS = longArrayOf(1_500L, 3_000L, 6_000L, 12_000L, 24_000L, 30_000L)

    /** Delay before the next attempt: 1.5 s, 3 s, 6 s, 12 s, 24 s, then capped at 30 s forever. */
    fun delayForAttempt(attempt: Int): Long = BACKOFF_MS[attempt.coerceIn(0, BACKOFF_MS.lastIndex)]

    fun shouldSchedule(
        autoReconnect: Boolean,
        userDisconnected: Boolean,
        bluetoothEnabled: Boolean,
        connectPermissionGranted: Boolean,
        hasRememberedDevice: Boolean,
        isScanning: Boolean,
        phase: ConnectionPhase,
    ): Boolean {
        if (!autoReconnect || userDisconnected || !bluetoothEnabled || !connectPermissionGranted) return false
        if (!hasRememberedDevice || isScanning) return false
        return phase == ConnectionPhase.Disconnected
    }
}

data class ActiveUpload(
    val xferId: Int,
    var credit: Int = 0,
    var ackedOffset: Long = 0,
    var error: Throwable? = null,
    val creditWaiters: MutableList<CompletableDeferred<Unit>> = mutableListOf(),
    var startDeferred: CompletableDeferred<BleMuxCodec.UpStartResp>? = null,
    var finishDeferred: CompletableDeferred<Unit>? = null,
)

/**
 * Android BLE central implementation of Traceveil mux v2 (NUS GATT + RPC / bulk down / bulk up / telemetry).
 * Wire compatible with ios/Traceveil/Core/BleManager.swift.
 */
@SuppressLint("MissingPermission")
class BleManager(
    context: Context,
) {
    private val appContext = context.applicationContext
    private val bluetoothManager = appContext.getSystemService(Context.BLUETOOTH_SERVICE) as BluetoothManager
    private val adapter: BluetoothAdapter? get() = bluetoothManager.adapter
    private val prefs = appContext.getSharedPreferences("traceveil_ble", Context.MODE_PRIVATE)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    val skyModel = GnssSkyModel()

    private val _phase = MutableStateFlow<ConnectionPhase>(ConnectionPhase.Disconnected)
    val phase: StateFlow<ConnectionPhase> = _phase
    private val _isScanning = MutableStateFlow(false)
    val isScanning: StateFlow<Boolean> = _isScanning
    private val _discoveredDevices = MutableStateFlow<List<DiscoveredTracker>>(emptyList())
    val discoveredDevices: StateFlow<List<DiscoveredTracker>> = _discoveredDevices
    private val _helloInfo = MutableStateFlow<HelloInfo?>(null)
    val helloInfo: StateFlow<HelloInfo?> = _helloInfo
    private val _sysInfo = MutableStateFlow<SysInfo?>(null)
    val sysInfo: StateFlow<SysInfo?> = _sysInfo
    private val _lastSysInfoAt = MutableStateFlow<Long?>(null)
    val lastSysInfoAt: StateFlow<Long?> = _lastSysInfoAt
    private val _liveTrailSegments = MutableStateFlow<List<List<PreviewCoord>>>(emptyList())
    val liveTrailSegments: StateFlow<List<List<PreviewCoord>>> = _liveTrailSegments
    private val _telemetryStatus = MutableStateFlow<TelemetryStatus?>(null)
    val telemetryStatus: StateFlow<TelemetryStatus?> = _telemetryStatus
    private val _trackProfile = MutableStateFlow<TrackProfile?>(null)
    val trackProfile: StateFlow<TrackProfile?> = _trackProfile
    private val _displayBrightness = MutableStateFlow<DisplayBrightnessMode?>(null)
    val displayBrightness: StateFlow<DisplayBrightnessMode?> = _displayBrightness
    private val _agnssInfo = MutableStateFlow<AgnssInfo?>(null)
    val agnssInfo: StateFlow<AgnssInfo?> = _agnssInfo
    private val _agnssAutoRenewing = MutableStateFlow(false)
    val agnssAutoRenewing: StateFlow<Boolean> = _agnssAutoRenewing
    private val _agnssStatusNote = MutableStateFlow<String?>(null)
    val agnssStatusNote: StateFlow<String?> = _agnssStatusNote
    private val _agnssTransferPhase = MutableStateFlow<AgnssTransferPhase>(AgnssTransferPhase.Idle)
    val agnssTransferPhase: StateFlow<AgnssTransferPhase> = _agnssTransferPhase
    private val _activeDownloadProgress = MutableStateFlow<TransferProgress?>(null)
    val activeDownloadProgress: StateFlow<TransferProgress?> = _activeDownloadProgress
    private val _activeUploadProgress = MutableStateFlow<TransferProgress?>(null)
    val activeUploadProgress: StateFlow<TransferProgress?> = _activeUploadProgress
    private val _logs = MutableStateFlow<List<BleLogEntry>>(emptyList())
    val logs: StateFlow<List<BleLogEntry>> = _logs
    private val _autoReconnect = MutableStateFlow(prefs.getBoolean(KEY_AUTO_RECONNECT, true))
    val autoReconnect: StateFlow<Boolean> = _autoReconnect
    private val _autoRenewAgnss = MutableStateFlow(prefs.getBoolean(KEY_AUTO_RENEW, true))
    val autoRenewAgnss: StateFlow<Boolean> = _autoRenewAgnss

    /** Wired by the application container to run LC76G EPO auto-renew once connected. */
    var onLc76gConnected: (() -> Unit)? = null

    /** Wired by the application container to check cached EPO freshness. */
    var onRefreshEpoCache: ((Boolean) -> Unit)? = null

    /** Wired by the application container to reset A-GNSS auto-renew state on transport reset. */
    var onTransportReset: (() -> Unit)? = null

    val lastDeviceName: String? get() = prefs.getString(KEY_LAST_NAME, null)
    val hasRememberedDevice: Boolean get() = !prefs.getString(KEY_LAST_ADDRESS, null).isNullOrEmpty()
    val isBoardV2: Boolean get() = _helloInfo.value?.isBoardV2 == true
    val isLc76gEpoSupported: Boolean get() = _helloInfo.value?.isLc76gEpoSupported == true
    val hardwareRevisionBadge: String?
        get() {
            val caps = _helloInfo.value?.capabilities ?: return null
            return when {
                caps and DeviceCapabilities.BOARD_V2 != 0 -> if (caps and DeviceCapabilities.LC76G_EPO != 0) "V2 · LC76G" else "V2"
                else -> "V1 · L76K"
            }
        }
    val lastLiveTrailCoord: PreviewCoord? get() = _liveTrailSegments.value.lastOrNull()?.lastOrNull()
    val liveTrailPointCount: Int get() = _liveTrailSegments.value.sumOf { it.size }

    // GATT / connection internals
    private var activeGatt: BluetoothGatt? = null
    private var txChar: BluetoothGattCharacteristic? = null
    private var rxChar: BluetoothGattCharacteristic? = null
    private var connectingName: String = "Traceveil"
    private var userDisconnect = false
    private var reconnectAttempts = 0
    private var reconnectJob: Job? = null
    private var handshakeJob: Job? = null
    private var telemetrySyncJob: Job? = null
    private var telemetrySyncGen = 0L
    private var scanPruneJob: Job? = null
    private var scanCallback: ScanCallback? = null
    private val gattSetup = GattSetupMachine()
    private var setupMtuTimeoutJob: Job? = null
    private var setupCccdTimeoutJob: Job? = null
    private var setupGeneration = 0L
    private var bluetoothReceiverRegistered = false
    private var activityCallbacksRegistered = false

    @Volatile private var closed = false

    private val scanDevices = HashMap<String, BluetoothDevice>()
    private val advertisedNames = HashMap<String, String>()
    private val lastScanUiUpdate = HashMap<String, Long>()

    @Volatile private var negotiatedMtu = 23

    @Volatile private var maxPayload = 20
    private var nextRpcSeq = 1
    private var nextXferId = 1
    private val seqLock = Any()
    private val pendingLock = Any()
    private val pendingRpcs = HashMap<Int, PendingRpc>()
    private val telemSysInfoFrags = ArrayList<ByteArray>()
    private val nmeaBuffer = ByteArrayOutputStream()
    private var gnssSleeping = false
    private val writeMutex = Mutex()
    private var writeAck: CompletableDeferred<Unit>? = null
    private var activeDownload: ActiveDownload? = null
    private var activeUpload: ActiveUpload? = null
    private val downloadLock = Any()
    private val uploadLock = Any()
    private var isAppInForeground = true
    private var isLiveTelemetryTabVisible = true
    private var lastLiveTrailSampleAt: Long? = null
    private var liveTrailBreakPending = false

    private val bluetoothStateReceiver =
        object : BroadcastReceiver() {
            override fun onReceive(
                context: Context?,
                intent: Intent?,
            ) {
                when (intent?.action) {
                    BluetoothAdapter.ACTION_STATE_CHANGED -> {
                        when (intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR)) {
                            BluetoothAdapter.STATE_ON -> onBluetoothAdapterOn()
                            BluetoothAdapter.STATE_TURNING_OFF, BluetoothAdapter.STATE_OFF -> onBluetoothAdapterOff()
                        }
                    }

                    BluetoothDevice.ACTION_BOND_STATE_CHANGED -> {
                        val device =
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE, BluetoothDevice::class.java)
                            } else {
                                @Suppress("DEPRECATION")
                                intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE)
                            }
                        val bondState = intent.getIntExtra(BluetoothDevice.EXTRA_BOND_STATE, BluetoothDevice.ERROR)
                        val prevState = intent.getIntExtra(BluetoothDevice.EXTRA_PREVIOUS_BOND_STATE, BluetoothDevice.ERROR)
                        if (device != null) {
                            scope.launch { onBondStateChanged(device, prevState, bondState) }
                        }
                    }
                }
            }
        }

    // A foreground resume is another chance to reconnect on cold start / after the adapter was
    // re-enabled while the process stayed alive. Existing backoff jobs are left untouched.
    private val activityLifecycleCallbacks =
        object : Application.ActivityLifecycleCallbacks {
            override fun onActivityCreated(
                activity: Activity,
                savedInstanceState: Bundle?,
            ) {}

            override fun onActivityStarted(activity: Activity) {}

            override fun onActivityResumed(activity: Activity) {
                scheduleReconnectIfNeeded()
            }

            override fun onActivityPaused(activity: Activity) {}

            override fun onActivityStopped(activity: Activity) {}

            override fun onActivitySaveInstanceState(
                activity: Activity,
                outState: Bundle,
            ) {}

            override fun onActivityDestroyed(activity: Activity) {}
        }

    init {
        _autoReconnect.value = prefs.getBoolean(KEY_AUTO_RECONNECT, true)
        _autoRenewAgnss.value = prefs.getBoolean(KEY_AUTO_RENEW, true)
        registerBluetoothStateReceiver()
        registerActivityCallbacks()
        scheduleReconnectIfNeeded()
    }

    fun setAutoReconnect(value: Boolean) {
        _autoReconnect.value = value
        prefs.edit().putBoolean(KEY_AUTO_RECONNECT, value).apply()
        reconnectAttempts = 0
        if (!value) {
            cancelReconnectJob()
        } else {
            scheduleReconnectIfNeeded()
        }
    }

    fun setAutoRenewAgnss(value: Boolean) {
        _autoRenewAgnss.value = value
        prefs.edit().putBoolean(KEY_AUTO_RENEW, value).apply()
    }

    fun log(
        message: String,
        level: BleLogLevel = BleLogLevel.INFO,
    ) {
        _logs.update { old ->
            val next = old + BleLogEntry(message = message, level = level)
            if (next.size > 250) next.takeLast(250) else next
        }
    }

    fun clearLogs() {
        _logs.value = emptyList()
    }

    private fun isBluetoothEnabled(): Boolean =
        try {
            adapter?.isEnabled == true
        } catch (_: SecurityException) {
            false
        }

    // MARK: - Scanning & connection

    fun startScanning() {
        // A manual scan (DevicePicker) takes precedence over any automatic reconnect/backoff.
        cancelReconnectJob()
        if (!isBluetoothEnabled()) {
            log("蓝牙未就绪，请检查系统蓝牙开关与附近设备权限", BleLogLevel.WARN)
            return
        }
        val scanner =
            try {
                adapter?.bluetoothLeScanner
            } catch (e: SecurityException) {
                null
            }
        if (scanner == null) {
            log("无法获取 BLE 扫描器，请检查蓝牙开关与权限", BleLogLevel.WARN)
            return
        }
        stopScanningInternal(stopScanner = true)
        scanDevices.clear()
        advertisedNames.clear()
        lastScanUiUpdate.clear()
        _discoveredDevices.value = emptyList()
        _isScanning.value = true
        if (!_phase.value.isConnected) _phase.value = ConnectionPhase.Scanning

        // Include bonded/GATT-connected trackers held by Android OS (they pause NUS advertising while connected).
        try {
            val now = System.currentTimeMillis()
            val connectedGatt = bluetoothManager.getConnectedDevices(BluetoothProfile.GATT)
            for (dev in connectedGatt) {
                val addr = dev.address ?: continue
                val name = dev.name?.trim()?.takeIf { it.isNotEmpty() } ?: continue
                if (!isMgtTrackerName(name)) continue
                scanDevices[addr] = dev
                advertisedNames[addr] = name
                lastScanUiUpdate[addr] = now
                if (_discoveredDevices.value.none { it.id == addr }) {
                    _discoveredDevices.value =
                        sortDiscovered(
                            _discoveredDevices.value +
                                DiscoveredTracker(addr, name, hasRealName = true, isMgtTracker = true, rssi = -50, lastSeen = now),
                        )
                }
            }
        } catch (_: SecurityException) {
        }

        val callback =
            object : ScanCallback() {
                override fun onScanResult(
                    callbackType: Int,
                    result: ScanResult,
                ) = handleScanResult(result)

                override fun onBatchScanResults(results: MutableList<ScanResult>) = results.forEach(::handleScanResult)

                override fun onScanFailed(errorCode: Int) {
                    log("BLE 扫描启动失败 (code=$errorCode)", BleLogLevel.ERROR)
                    _isScanning.value = false
                }
            }
        scanCallback = callback
        val filter =
            ScanFilter
                .Builder()
                .setServiceUuid(ParcelUuid(UUID.fromString(BleConstants.UART_SERVICE_UUID)))
                .build()
        val settings =
            ScanSettings
                .Builder()
                .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
                .setCallbackType(ScanSettings.CALLBACK_TYPE_ALL_MATCHES)
                .setMatchMode(ScanSettings.MATCH_MODE_AGGRESSIVE)
                .setReportDelay(0L)
                .build()
        try {
            scanner.startScan(listOf(filter), settings, callback)
        } catch (e: SecurityException) {
            log("缺少附近设备权限，无法扫描", BleLogLevel.ERROR)
            _isScanning.value = false
            scanCallback = null
            return
        } catch (e: Exception) {
            log("开始扫描失败: ${e.message}", BleLogLevel.ERROR)
            _isScanning.value = false
            scanCallback = null
            return
        }
        scanPruneJob =
            scope.launch {
                while (isActive && _isScanning.value) {
                    delay(2_000)
                    val cutoff = System.currentTimeMillis() - 12_000
                    val before = _discoveredDevices.value
                    val after = before.filter { it.lastSeen >= cutoff }
                    if (after.size != before.size) {
                        val alive = after.map { it.id }.toSet()
                        lastScanUiUpdate.keys.retainAll(alive)
                        scanDevices.keys.retainAll(alive)
                        advertisedNames.keys.retainAll(alive)
                        _discoveredDevices.value = after
                    }
                }
            }
        log("开始扫描附近 MGT Tracker 设备…")
    }

    private fun handleScanResult(result: ScanResult) {
        if (!_isScanning.value) return
        val device = result.device ?: return
        val address = device.address ?: return
        val now = System.currentTimeMillis()
        val advName =
            result.scanRecord
                ?.deviceName
                ?.trim()
                ?.takeIf { it.isNotEmpty() }
        if (advName != null) advertisedNames[address] = advName
        val cachedName =
            try {
                device.name?.trim()?.takeIf { it.isNotEmpty() }
            } catch (_: SecurityException) {
                null
            }
        val resolved = advertisedNames[address] ?: cachedName
        val display = resolved ?: "未命名 NUS 设备 (${address.replace(":", "").takeLast(4)})"
        val hasRealName = resolved != null
        val isMgt = resolved?.let(::isMgtTrackerName) ?: false
        val rssiVal = if (result.rssi == 127) -99 else result.rssi
        scanDevices[address] = device

        val old = _discoveredDevices.value.firstOrNull { it.id == address }
        if (old != null) {
            val nameChanged = old.name != display || old.hasRealName != hasRealName
            val lastUi = lastScanUiUpdate[address] ?: 0L
            if (!nameChanged && now - lastUi < 800) return
            val smoothed = ((old.rssi * 0.65) + (rssiVal * 0.35)).roundToInt()
            var list =
                _discoveredDevices.value.map {
                    if (it.id ==
                        address
                    ) {
                        it.copy(name = display, hasRealName = hasRealName, isMgtTracker = isMgt, rssi = smoothed, lastSeen = now)
                    } else {
                        it
                    }
                }
            if (nameChanged) list = sortDiscovered(list)
            _discoveredDevices.value = list
            lastScanUiUpdate[address] = now
        } else {
            val item = DiscoveredTracker(address, display, hasRealName, isMgt, rssiVal, now)
            _discoveredDevices.value = sortDiscovered(_discoveredDevices.value + item)
            lastScanUiUpdate[address] = now
        }
    }

    private fun sortDiscovered(list: List<DiscoveredTracker>): List<DiscoveredTracker> =
        list.sortedWith(compareByDescending<DiscoveredTracker> { it.isMgtTracker }.thenByDescending { it.rssi })

    private fun stopScanningInternal(stopScanner: Boolean) {
        scanPruneJob?.cancel()
        scanPruneJob = null
        _isScanning.value = false
        val cb = scanCallback
        scanCallback = null
        if (stopScanner && cb != null) {
            try {
                adapter?.bluetoothLeScanner?.stopScan(cb)
            } catch (_: Exception) {
            }
        }
    }

    fun stopScanning() {
        stopScanningInternal(stopScanner = true)
        if (_phase.value == ConnectionPhase.Scanning) _phase.value = ConnectionPhase.Disconnected
        // Closing the picker without picking a device resumes the auto-reconnect opportunity
        // (subject to backoff, explicit-user-disconnect and autoReconnect preference).
        scheduleReconnectIfNeeded()
    }

    fun connect(tracker: DiscoveredTracker) {
        cancelReconnectJob()
        reconnectAttempts = 0
        val device =
            scanDevices[tracker.id] ?: try {
                adapter?.getRemoteDevice(tracker.id)
            } catch (_: Exception) {
                null
            }
        if (device == null) {
            log("找不到外设实例，请重新扫描", BleLogLevel.WARN)
            return
        }
        connectDevice(device, tracker.name)
    }

    fun reconnectLastDevice() {
        cancelReconnectJob()
        reconnectAttempts = 0
        userDisconnect = false
        if (!isBluetoothEnabled()) {
            log("蓝牙未就绪", BleLogLevel.WARN)
            return
        }
        val address = prefs.getString(KEY_LAST_ADDRESS, null)
        if (address.isNullOrEmpty()) {
            startScanning()
            return
        }
        val device =
            try {
                adapter?.getRemoteDevice(address)
            } catch (_: Exception) {
                null
            }
        if (device == null) startScanning() else connectDevice(device, lastDeviceName ?: "Traceveil")
    }

    private fun connectDevice(
        device: BluetoothDevice,
        displayName: String,
    ) {
        stopScanningInternal(stopScanner = true)
        reconnectJob?.cancel()
        reconnectJob = null
        disconnectInternal("切换连接", userInitiated = true)
        userDisconnect = false
        connectingName = displayName
        _phase.value = ConnectionPhase.Connecting(displayName)
        log("正在连接 $displayName…")
        val gatt =
            try {
                device.connectGatt(appContext, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
            } catch (e: SecurityException) {
                log("缺少蓝牙连接权限", BleLogLevel.ERROR)
                _phase.value = ConnectionPhase.Disconnected
                null
            } catch (e: Exception) {
                log("连接失败: ${e.message}", BleLogLevel.ERROR)
                _phase.value = ConnectionPhase.Disconnected
                null
            }
        if (gatt == null) {
            scheduleReconnectIfNeeded()
            return
        }
        activeGatt = gatt
    }

    fun disconnect() {
        userDisconnect = true
        reconnectAttempts = 0
        cancelReconnectJob()
        disconnectInternal("用户主动断开", userInitiated = true)
    }

    private fun disconnectInternal(
        reason: String,
        userInitiated: Boolean,
    ) {
        if (userInitiated) userDisconnect = true
        handshakeJob?.cancel()
        handshakeJob = null
        telemetrySyncJob?.cancel()
        telemetrySyncJob = null
        telemetrySyncGen++
        val gatt = activeGatt
        activeGatt = null
        txChar = null
        rxChar = null
        if (gatt != null) {
            try {
                gatt.disconnect()
            } catch (_: Exception) {
            }
            try {
                gatt.close()
            } catch (_: Exception) {
            }
        }
        resetTransportState(reason)
        if (!userInitiated) scheduleReconnectIfNeeded()
    }

    private fun cancelReconnectJob() {
        reconnectJob?.cancel()
        reconnectJob = null
    }

    private fun scheduleReconnectIfNeeded() {
        if (closed) return
        if (reconnectJob?.isActive == true) return
        val address = prefs.getString(KEY_LAST_ADDRESS, null)
        val allowed =
            AutoReconnectPolicy.shouldSchedule(
                autoReconnect = _autoReconnect.value,
                userDisconnected = userDisconnect,
                bluetoothEnabled = isBluetoothEnabled(),
                connectPermissionGranted = hasBluetoothConnectPermission(),
                hasRememberedDevice = !address.isNullOrEmpty(),
                isScanning = _isScanning.value,
                phase = _phase.value,
            )
        if (!allowed || address.isNullOrEmpty()) return
        val delayMs = AutoReconnectPolicy.delayForAttempt(reconnectAttempts)
        reconnectAttempts++
        reconnectJob =
            scope.launch {
                delay(delayMs)
                if (closed) return@launch
                val stillAllowed =
                    AutoReconnectPolicy.shouldSchedule(
                        autoReconnect = _autoReconnect.value,
                        userDisconnected = userDisconnect,
                        bluetoothEnabled = isBluetoothEnabled(),
                        connectPermissionGranted = hasBluetoothConnectPermission(),
                        hasRememberedDevice = true,
                        isScanning = _isScanning.value,
                        phase = _phase.value,
                    )
                if (!stillAllowed) return@launch
                val device =
                    try {
                        adapter?.getRemoteDevice(address)
                    } catch (_: Exception) {
                        null
                    } ?: return@launch
                // Hand off to connectDevice; a synchronous failure there must be able to schedule again.
                reconnectJob = null
                connectDevice(device, lastDeviceName ?: "Traceveil")
            }
    }

    private fun hasBluetoothConnectPermission(): Boolean =
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                ContextCompat.checkSelfPermission(appContext, Manifest.permission.BLUETOOTH_CONNECT) ==
                    PackageManager.PERMISSION_GRANTED
            } else {
                true
            }
        } catch (_: Throwable) {
            false
        }

    private fun onBluetoothAdapterOn() {
        if (closed) return
        // Adapter became ready: forget previous backoff and offer an immediate attempt.
        reconnectAttempts = 0
        scheduleReconnectIfNeeded()
    }

    private fun onBluetoothAdapterOff() {
        if (closed) return
        cancelReconnectJob()
        stopScanningInternal(stopScanner = false)
        if (activeGatt != null || _phase.value != ConnectionPhase.Disconnected) {
            disconnectInternal("蓝牙已关闭", userInitiated = false)
        }
    }

    private fun registerBluetoothStateReceiver() {
        if (bluetoothReceiverRegistered) return
        try {
            val filter =
                IntentFilter().apply {
                    addAction(BluetoothAdapter.ACTION_STATE_CHANGED)
                    addAction(BluetoothDevice.ACTION_BOND_STATE_CHANGED)
                }
            ContextCompat.registerReceiver(
                appContext,
                bluetoothStateReceiver,
                filter,
                ContextCompat.RECEIVER_EXPORTED,
            )
            bluetoothReceiverRegistered = true
        } catch (_: Exception) {
            bluetoothReceiverRegistered = false
        }
    }

    private fun unregisterBluetoothStateReceiver() {
        if (!bluetoothReceiverRegistered) return
        bluetoothReceiverRegistered = false
        try {
            appContext.unregisterReceiver(bluetoothStateReceiver)
        } catch (_: Exception) {
        }
    }

    private fun registerActivityCallbacks() {
        if (activityCallbacksRegistered) return
        val app = appContext as? Application ?: return
        try {
            app.registerActivityLifecycleCallbacks(activityLifecycleCallbacks)
            activityCallbacksRegistered = true
        } catch (_: Exception) {
            activityCallbacksRegistered = false
        }
    }

    private fun unregisterActivityCallbacks() {
        if (!activityCallbacksRegistered) return
        activityCallbacksRegistered = false
        try {
            (appContext as? Application)?.unregisterActivityLifecycleCallbacks(activityLifecycleCallbacks)
        } catch (_: Exception) {
        }
    }

    private fun resetTransportState(reason: String) {
        // Notify the container first so an in-flight auto-renew job is cancelled before pending
        // RPC/upload deferreds are failed below (cancellation must win over BleDisconnectedException).
        try {
            onTransportReset?.invoke()
        } catch (_: Throwable) {
        }
        val err = BleDisconnectedException()
        resetGattSetup()
        _helloInfo.value = null
        _telemetryStatus.value = null
        _trackProfile.value = null
        _displayBrightness.value = null
        _agnssInfo.value = null
        _agnssAutoRenewing.value = false
        _agnssStatusNote.value = null
        _agnssTransferPhase.value = AgnssTransferPhase.Idle
        maxPayload = 20
        negotiatedMtu = 23
        telemSysInfoFrags.clear()
        nmeaBuffer.reset()
        gnssSleeping = false
        skyModel.reset()
        _activeDownloadProgress.value = null
        _activeUploadProgress.value = null
        markLiveTrailGap()

        val ack = writeAck
        writeAck = null
        ack?.completeExceptionally(err)

        synchronized(pendingLock) {
            pendingRpcs.values.forEach { it.deferred.completeExceptionally(err) }
            pendingRpcs.clear()
        }

        synchronized(downloadLock) {
            activeDownload?.let { dl ->
                dl.watchdog?.cancel()
                dl.completion.fail(err)
            }
            activeDownload = null
        }

        synchronized(uploadLock) {
            activeUpload?.let { up ->
                up.error = err
                up.startDeferred?.completeExceptionally(err)
                up.finishDeferred?.completeExceptionally(err)
                up.creditWaiters.forEach { it.completeExceptionally(err) }
                up.creditWaiters.clear()
            }
            activeUpload = null
        }

        if (_phase.value.isConnected) log("连接已断开: $reason", BleLogLevel.WARN)
        _phase.value = ConnectionPhase.Disconnected
    }

    private fun cancelSetupTimers() {
        setupMtuTimeoutJob?.cancel()
        setupMtuTimeoutJob = null
        setupCccdTimeoutJob?.cancel()
        setupCccdTimeoutJob = null
    }

    private fun resetGattSetup() {
        setupGeneration++
        cancelSetupTimers()
        gattSetup.reset()
    }

    private fun armMtuTimeout(gatt: BluetoothGatt) {
        setupMtuTimeoutJob?.cancel()
        val gen = setupGeneration
        setupMtuTimeoutJob =
            scope.launch {
                delay(gattSetup.mtuTimeoutMs)
                if (gen != setupGeneration || gatt !== activeGatt) return@launch
                setupMtuTimeoutJob = null
                val step = gattSetup.onMtuTimeout()
                if (step == GattSetupMachine.Step.WriteCccd) {
                    log("ATT MTU 协商超时，使用当前 MTU $negotiatedMtu", BleLogLevel.WARN)
                    proceedToCccd(gatt)
                }
            }
    }

    private fun armCccdTimeout(
        gatt: BluetoothGatt,
        timeoutMs: Long = gattSetup.cccdTimeoutMs,
    ) {
        setupCccdTimeoutJob?.cancel()
        val gen = setupGeneration
        setupCccdTimeoutJob =
            scope.launch {
                delay(timeoutMs)
                if (gen != setupGeneration || gatt !== activeGatt) return@launch
                setupCccdTimeoutJob = null
                val step = gattSetup.onCccdTimeout()
                if (step is GattSetupMachine.Step.Fail) failGattSetup(gatt, step.reason)
            }
    }

    private fun onBondStateChanged(
        device: BluetoothDevice,
        prevState: Int,
        bondState: Int,
    ) {
        val gatt = activeGatt ?: return
        if (gatt.device?.address != device.address) return
        when (bondState) {
            BluetoothDevice.BOND_BONDING -> {
                if (gattSetup.onBondingStarted() == GattSetupMachine.Step.AwaitBond) {
                    log("正在配对：请核对追踪器屏幕 6 位码并短按机身按键确认…")
                    armCccdTimeout(gatt, gattSetup.pairingTimeoutMs)
                }
            }

            BluetoothDevice.BOND_BONDED -> {
                log("蓝牙 LESC 配对完成，正在启用加密通知…", BleLogLevel.OK)
                if (gattSetup.onBonded() == GattSetupMachine.Step.WriteCccd) {
                    proceedToCccd(gatt)
                }
            }

            BluetoothDevice.BOND_NONE -> {
                if (prevState == BluetoothDevice.BOND_BONDING || gattSetup.state == GattSetupMachine.State.AWAITING_BOND) {
                    val step =
                        gattSetup.onBondFailed(
                            "蓝牙配对未完成：请先超长按追踪器按键 5 秒进入 60s 配对模式，再核对 6 位码并短按确认",
                        )
                    if (step is GattSetupMachine.Step.Fail) {
                        userDisconnect = true
                        failGattSetup(gatt, step.reason)
                    }
                }
            }
        }
    }

    /** State is already [GattSetupMachine.State.WRITING_CCCD] when called. */
    private fun proceedToCccd(gatt: BluetoothGatt) {
        if (gatt !== activeGatt) return
        setupMtuTimeoutJob?.cancel()
        setupMtuTimeoutJob = null
        val rxTmp = rxChar
        if (rxTmp == null) {
            val step = gattSetup.onCccdUnavailable("RX 特征不可用")
            if (step is GattSetupMachine.Step.Fail) failGattSetup(gatt, step.reason)
            return
        }
        val enabledLocal =
            try {
                gatt.setCharacteristicNotification(rxTmp, true)
            } catch (_: Exception) {
                false
            }
        if (!enabledLocal) {
            val step = gattSetup.onCccdUnavailable("开启 RX 本地通知失败")
            if (step is GattSetupMachine.Step.Fail) failGattSetup(gatt, step.reason)
            return
        }
        val cccd = rxTmp.getDescriptor(UUID.fromString(CCCD_UUID))
        if (cccd == null) {
            val step = gattSetup.onCccdUnavailable("RX 特征无 CCCD")
            if (step is GattSetupMachine.Step.Fail) failGattSetup(gatt, step.reason)
            return
        }
        val started =
            try {
                if (Build.VERSION.SDK_INT >= 33) {
                    gatt.writeDescriptor(cccd, ENABLE_NOTIFICATION_VALUE) == BluetoothStatusCodes.SUCCESS
                } else {
                    @Suppress("DEPRECATION")
                    cccd.value = ENABLE_NOTIFICATION_VALUE
                    @Suppress("DEPRECATION")
                    gatt.writeDescriptor(cccd)
                }
            } catch (_: Exception) {
                false
            }
        val step = gattSetup.onCccdWriteStarted(started)
        if (step is GattSetupMachine.Step.Fail) {
            failGattSetup(gatt, step.reason)
            return
        }
        val alreadyBonded =
            try {
                gatt.device?.bondState == BluetoothDevice.BOND_BONDED
            } catch (_: SecurityException) {
                false
            }
        if (!alreadyBonded) {
            log("首次连接需要蓝牙配对：请核对追踪器屏幕 6 位码并短按机身按键确认…")
        }
        armCccdTimeout(gatt, if (alreadyBonded) gattSetup.cccdTimeoutMs else gattSetup.pairingTimeoutMs)
    }

    private fun failGattSetup(
        gatt: BluetoothGatt,
        reason: String,
    ) {
        if (gatt !== activeGatt) return
        log(reason, BleLogLevel.ERROR)
        disconnectInternal(reason, userInitiated = false)
    }

    private val gattCallback =
        object : BluetoothGattCallback() {
            override fun onConnectionStateChange(
                gatt: BluetoothGatt,
                status: Int,
                newState: Int,
            ) {
                scope.launch {
                    if (gatt !== activeGatt) return@launch
                    if (status == BluetoothGatt.GATT_SUCCESS && newState == BluetoothProfile.STATE_CONNECTED) {
                        log("GATT 已连接，正在发现 NUS 服务…")
                        try {
                            gatt.discoverServices()
                        } catch (e: SecurityException) {
                            log("缺少蓝牙权限，无法发现服务", BleLogLevel.ERROR)
                            disconnectInternal("缺少蓝牙权限", userInitiated = false)
                        }
                    } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                        val wasConnected = _phase.value.isConnected
                        val failed = status != BluetoothGatt.GATT_SUCCESS
                        log(
                            if (failed) {
                                "连接失败/断开 (status=$status)"
                            } else if (wasConnected) {
                                "远端断开"
                            } else {
                                "连接失败"
                            },
                            BleLogLevel.WARN,
                        )
                        disconnectInternal(if (failed) "连接失败 (status=$status)" else "远端断开", userInitiated = false)
                    }
                }
            }

            override fun onServicesDiscovered(
                gatt: BluetoothGatt,
                status: Int,
            ) {
                scope.launch {
                    if (gatt !== activeGatt) return@launch
                    if (status != BluetoothGatt.GATT_SUCCESS) {
                        log("服务发现失败 (status=$status)", BleLogLevel.ERROR)
                        disconnectInternal("服务发现失败", userInitiated = false)
                        return@launch
                    }
                    val serviceUuid = UUID.fromString(BleConstants.UART_SERVICE_UUID)
                    val txUuid = UUID.fromString(BleConstants.UART_TX_CHAR_UUID)
                    val rxUuid = UUID.fromString(BleConstants.UART_RX_CHAR_UUID)
                    val service = gatt.getService(serviceUuid)
                    if (service == null) {
                        log("未找到 Nordic UART Service", BleLogLevel.ERROR)
                        disconnectInternal("无 NUS 服务", userInitiated = false)
                        return@launch
                    }
                    var txTmp: BluetoothGattCharacteristic? = null
                    var rxTmp: BluetoothGattCharacteristic? = null
                    for (ch in service.characteristics) {
                        if (ch.uuid == txUuid) txTmp = ch
                        if (ch.uuid == rxUuid) rxTmp = ch
                    }
                    txChar = txTmp
                    rxChar = rxTmp
                    if (txTmp == null || rxTmp == null) {
                        log("NUS TX/RX 特征不完整", BleLogLevel.ERROR)
                        disconnectInternal("NUS 特征不完整", userInitiated = false)
                        return@launch
                    }
                    // Serialized setup: requestMtu → (onMtuChanged | failure | timeout) → CCCD write
                    // → onDescriptorWrite SUCCESS → beginMuxHandshake. Never handshake without the
                    // RX notification descriptor being acknowledged.
                    val startStep = gattSetup.onServicesDiscovered()
                    if (startStep != GattSetupMachine.Step.Wait) return@launch
                    if (gattSetup.state != GattSetupMachine.State.REQUESTING_MTU) return@launch
                    val mtuStarted =
                        try {
                            gatt.requestMtu(517)
                        } catch (_: Exception) {
                            false
                        }
                    when (val step = gattSetup.onMtuRequestFinished(mtuStarted)) {
                        is GattSetupMachine.Step.WriteCccd -> proceedToCccd(gatt)
                        else -> if (mtuStarted) armMtuTimeout(gatt)
                    }
                }
            }

            override fun onDescriptorWrite(
                gatt: BluetoothGatt,
                descriptor: BluetoothGattDescriptor,
                status: Int,
            ) {
                scope.launch {
                    if (gatt !== activeGatt) return@launch
                    if (descriptor.uuid != UUID.fromString(CCCD_UUID)) return@launch
                    when (val step = gattSetup.onDescriptorWrite(status)) {
                        is GattSetupMachine.Step.BeginHandshake -> {
                            cancelSetupTimers()
                            beginMuxHandshake(connectingName)
                        }

                        is GattSetupMachine.Step.AwaitBond -> {
                            log("需要认证配对：请先超长按追踪器按键 5 秒进入配对模式，核对 6 位码并短按按键确认…")
                            armCccdTimeout(gatt, gattSetup.pairingTimeoutMs)
                            try {
                                if (gatt.device?.bondState == BluetoothDevice.BOND_NONE) {
                                    gatt.device.createBond()
                                }
                            } catch (_: SecurityException) {
                            }
                        }

                        is GattSetupMachine.Step.Fail -> {
                            failGattSetup(gatt, step.reason)
                        }

                        else -> {
                            Unit // late/duplicate descriptor callback: ignored
                        }
                    }
                }
            }

            override fun onMtuChanged(
                gatt: BluetoothGatt,
                mtu: Int,
                status: Int,
            ) {
                scope.launch {
                    if (gatt !== activeGatt) return@launch
                    if (status == BluetoothGatt.GATT_SUCCESS) {
                        negotiatedMtu = mtu
                        recomputeMaxPayload()
                        log("ATT MTU 协商完成: $mtu（单帧有效负载 $maxPayload B）")
                    } else {
                        log("ATT MTU 协商未成功 (status=$status)，使用默认 23", BleLogLevel.WARN)
                    }
                    val step = gattSetup.onMtuResult()
                    if (step == GattSetupMachine.Step.WriteCccd) {
                        setupMtuTimeoutJob?.cancel()
                        setupMtuTimeoutJob = null
                        proceedToCccd(gatt)
                    }
                }
            }

            // Old-signature callbacks are still dispatched on API 33+ through the compatibility default methods.
            @Deprecated("Deprecated in Java")
            override fun onCharacteristicChanged(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
            ) {
                if (gatt !== activeGatt) return
                val value =
                    try {
                        characteristic.value
                    } catch (_: Exception) {
                        null
                    } ?: return
                scope.launch { handleNotification(value) }
            }

            @Deprecated("Deprecated in Java")
            override fun onCharacteristicWrite(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
                status: Int,
            ) {
                scope.launch {
                    if (gatt !== activeGatt) return@launch
                    if (characteristic.uuid != UUID.fromString(BleConstants.UART_TX_CHAR_UUID)) return@launch
                    val ack = writeAck
                    if (status == BluetoothGatt.GATT_SUCCESS) {
                        ack?.complete(Unit)
                    } else {
                        ack?.completeExceptionally(BleGattException("GATT 写入失败 (status=$status)"))
                    }
                }
            }
        }

    private fun recomputeMaxPayload() {
        val helloMax = _helloInfo.value?.maxPayload ?: BleConstants.MAX_GATT_PAYLOAD
        val link = if (negotiatedMtu > 23) negotiatedMtu - 3 else 20
        maxPayload = max(20, min(helloMax, min(BleConstants.MAX_GATT_PAYLOAD, link)))
    }

    private fun allocSeq(): Int =
        synchronized(seqLock) {
            val s = nextRpcSeq
            nextRpcSeq = if (nextRpcSeq == 255) 1 else nextRpcSeq + 1
            s
        }

    private fun allocXferId(): Int =
        synchronized(seqLock) {
            val id = nextXferId
            nextXferId = if (nextXferId == 255) 1 else nextXferId + 1
            id
        }

    private suspend fun rawWrite(frame: ByteArray) {
        writeMutex.withLock {
            val gatt = activeGatt ?: throw BleDisconnectedException()
            val tx = txChar ?: throw BleDisconnectedException()
            val ack = CompletableDeferred<Unit>()
            writeAck = ack
            val started: Boolean =
                try {
                    if (Build.VERSION.SDK_INT >= 33) {
                        gatt.writeCharacteristic(tx, frame, BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE) ==
                            BluetoothStatusCodes.SUCCESS
                    } else {
                        @Suppress("DEPRECATION")
                        tx.writeType = BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
                        @Suppress("DEPRECATION")
                        tx.value = frame
                        @Suppress("DEPRECATION")
                        gatt.writeCharacteristic(tx)
                    }
                } catch (_: SecurityException) {
                    false
                } catch (_: Exception) {
                    false
                }
            if (!started) {
                if (writeAck === ack) writeAck = null
                throw BleGattException("GATT 写入启动失败")
            }
            try {
                withTimeout(3_000L) { ack.await() }
            } catch (e: TimeoutCancellationException) {
                throw BleTimeoutException("GATT 写入")
            } finally {
                if (writeAck === ack) writeAck = null
            }
        }
    }

    // MARK: - RPC

    suspend fun rpc(
        op: RpcOp,
        payload: ByteArray = ByteArray(0),
        timeoutMs: Long = 5_000L,
    ): ByteArray {
        if (activeGatt == null || txChar == null) throw BleDisconnectedException()
        val seq = allocSeq()
        val frames = BleMuxCodec.encodeRpcFrames(op, seq, payload, maxPayload)
        val deferred = CompletableDeferred<ByteArray>()
        val pending = PendingRpc(op.wire, mutableListOf(), deferred)
        synchronized(pendingLock) { pendingRpcs[seq] = pending }
        val timeoutJob =
            scope.launch {
                delay(timeoutMs)
                val removed = synchronized(pendingLock) { pendingRpcs.remove(seq) }
                if (removed != null) removed.deferred.completeExceptionally(BleTimeoutException("RPC 0x%02X".format(op.wire)))
            }
        try {
            for (frame in frames) rawWrite(frame)
            return deferred.await()
        } finally {
            timeoutJob.cancel()
            synchronized(pendingLock) { pendingRpcs.remove(seq) }
        }
    }

    // MARK: - Public device APIs

    suspend fun hello(): HelloInfo {
        val rsp = rpc(RpcOp.HELLO, byteArrayOf(BleConstants.PROTO_VERSION.toByte()))
        val info = BleMuxCodec.parseHelloPayload(rsp)
        _helloInfo.value = info
        recomputeMaxPayload()
        return info
    }

    suspend fun setTelemetry(
        sysinfoIntervalDs: Int = 10,
        nmeaMask: Int = BleConstants.NmeaMask.DEFAULT,
        nmeaWakeS: Int = 0,
    ): TelemetryStatus {
        val cfg = TelemetryConfig(sysinfoIntervalDs, nmeaMask, nmeaWakeS)
        val rsp = rpc(RpcOp.SET_TELEMETRY, BleMuxCodec.encodeTelemetryPayload(cfg))
        val status = BleMuxCodec.parseTelemetryStatus(rsp)
        _telemetryStatus.value = status
        return status
    }

    fun updateTelemetryDemand(
        appInForeground: Boolean? = null,
        liveTabVisible: Boolean? = null,
        force: Boolean = false,
    ) {
        if (appInForeground != null) {
            isAppInForeground = appInForeground
            if (!appInForeground) markLiveTrailGap()
        }
        if (liveTabVisible != null) isLiveTelemetryTabVisible = liveTabVisible
        if (!_phase.value.isConnected) return
        val wants = isAppInForeground && isLiveTelemetryTabVisible
        val desiredDs = if (wants) 10 else 0
        val desiredMask = if (wants) BleConstants.NmeaMask.DEFAULT else 0
        val st = _telemetryStatus.value
        if (!force && telemetrySyncJob == null && st?.sysinfoIntervalDs == desiredDs && st.nmeaMask == desiredMask) return
        telemetrySyncJob?.cancel()
        telemetrySyncGen++
        val myGen = telemetrySyncGen
        _telemetryStatus.value = null
        telemetrySyncJob =
            scope.launch {
                try {
                    val maxAttempts = if (wants) 2 else 1
                    for (attempt in 1..maxAttempts) {
                        if (!isActive || telemetrySyncGen != myGen || !_phase.value.isConnected) return@launch
                        try {
                            val rsp =
                                rpc(RpcOp.SET_TELEMETRY, BleMuxCodec.encodeTelemetryPayload(TelemetryConfig(desiredDs, desiredMask, 0)))
                            val status = BleMuxCodec.parseTelemetryStatus(rsp)
                            if (telemetrySyncGen != myGen) return@launch
                            _telemetryStatus.value = status
                            if (status.sysinfoIntervalDs == 0) {
                                log("已暂停 1 Hz 遥测推送（后台/非监控页省电）")
                            } else {
                                log("已恢复 1 Hz 遥测推送（SysInfo + NMEA）")
                            }
                            return@launch
                        } catch (e: Exception) {
                            if (!isActive || telemetrySyncGen != myGen) return@launch
                            if (attempt < maxAttempts) {
                                delay(600)
                                continue
                            }
                            log("切换遥测推送状态失败: ${e.message}", BleLogLevel.WARN)
                        }
                    }
                } finally {
                    if (telemetrySyncGen == myGen) telemetrySyncJob = null
                }
            }
    }

    suspend fun fetchSysInfo(): SysInfo {
        val rsp = rpc(RpcOp.GET_SYS_INFO)
        val info = BleMuxCodec.parseSysInfoPayload(rsp)
        applySysInfo(info)
        return info
    }

    fun clearLiveTrail() {
        _liveTrailSegments.value = emptyList()
        lastLiveTrailSampleAt = null
        liveTrailBreakPending = false
    }

    fun markLiveTrailGap() {
        if (_liveTrailSegments.value.isNotEmpty()) liveTrailBreakPending = true
    }

    private fun applySysInfo(info: SysInfo) {
        val now = System.currentTimeMillis()
        if (gpsStateClearsGnssData(info.gpsState)) {
            if (!gnssSleeping) {
                gnssSleeping = true
                nmeaBuffer.reset()
                skyModel.reset()
            }
        } else {
            gnssSleeping = false
        }
        _sysInfo.value = info
        _lastSysInfoAt.value = now
        if (!info.locationValid || !info.latitude.isFinite() || !info.longitude.isFinite()) return
        if (abs(info.latitude) > 90 || abs(info.longitude) > 180 || (info.latitude == 0.0 && info.longitude == 0.0)) return
        val coord = PreviewCoord(info.latitude, info.longitude)
        val segments = _liveTrailSegments.value.map { it.toMutableList() }.toMutableList()
        val lastSample = lastLiveTrailSampleAt
        var breakPending = liveTrailBreakPending
        val newLastSample = LiveTrail.append(segments, lastSample, breakPending, coord, now)
        // append() resets breakPending via returned value below
        liveTrailBreakPending = false
        lastLiveTrailSampleAt = newLastSample
        _liveTrailSegments.value = segments.map { it.toList() }
    }

    suspend fun triggerGpsWakeup() {
        rpc(RpcOp.GPS_WAKEUP)
        log("已发送 GPS 唤醒指令", BleLogLevel.OK)
    }

    suspend fun setGpsKeepAlive(minutes: Int): SysInfo? {
        val clamped = min(minutes, 1092)
        val payload = LeWriter(2).u16(clamped).toByteArray()
        rpc(RpcOp.GPS_KEEP_ALIVE, payload)
        log(if (clamped == 0) "已发送取消 GPS Keep-Alive" else "已发送 GPS Keep-Alive: $clamped 分钟", BleLogLevel.OK)
        var latest = runCatching { fetchSysInfo() }.getOrNull()
        if (clamped > 0 && latest != null && latest.keepAliveRemainingS == 0) {
            delay(350)
            runCatching { rpc(RpcOp.GPS_KEEP_ALIVE, payload) }
            latest = runCatching { fetchSysInfo() }.getOrNull()
        }
        return latest
    }

    suspend fun getTrackProfile(): TrackProfile {
        val rsp = rpc(RpcOp.GET_PROFILE)
        val raw = rsp.firstOrNull()?.toInt()?.and(0xFF) ?: throw BleMuxException("GET_PROFILE payload ${rsp.size}B")
        val profile = TrackProfile.fromCode(raw) ?: throw BleMuxException("GET_PROFILE payload ${rsp.size}B")
        _trackProfile.value = profile
        return profile
    }

    suspend fun setTrackProfile(profile: TrackProfile): TrackProfile {
        val rsp = rpc(RpcOp.SET_PROFILE, byteArrayOf(profile.code.toByte()))
        val applied =
            rsp
                .firstOrNull()
                ?.toInt()
                ?.and(0xFF)
                ?.let(TrackProfile::fromCode) ?: profile
        _trackProfile.value = applied
        log("已切换导航模式: ${applied.title}", BleLogLevel.OK)
        return applied
    }

    suspend fun getDisplayBrightness(): DisplayBrightnessMode {
        val rsp = rpc(RpcOp.GET_BRIGHTNESS)
        val mode = BleMuxCodec.parseDisplayBrightnessPayload(rsp)
        _displayBrightness.value = mode
        return mode
    }

    suspend fun setDisplayBrightness(mode: DisplayBrightnessMode): DisplayBrightnessMode {
        val rsp = rpc(RpcOp.SET_BRIGHTNESS, BleMuxCodec.encodeDisplayBrightnessPayload(mode))
        val applied = BleMuxCodec.parseDisplayBrightnessApplied(rsp, mode)
        _displayBrightness.value = applied
        log("已切换屏幕亮度: ${applied.title}", BleLogLevel.OK)
        return applied
    }

    fun refreshEpoCacheIfNeeded(forceCheck: Boolean = false) {
        onRefreshEpoCache?.invoke(forceCheck)
    }

    suspend fun listDirectory(path: String = "/"): List<DeviceFileEntry> {
        val payload = if (path == "/") ByteArray(0) else path.toByteArray(StandardCharsets.UTF_8)
        val rsp = rpc(RpcOp.LIST_DIR, payload, timeoutMs = 10_000)
        return BleMuxCodec.parseDirEntries(rsp, path)
    }

    suspend fun deleteFile(path: String) {
        rpc(RpcOp.DELETE_FILE, path.toByteArray(StandardCharsets.UTF_8))
        log("已删除设备文件: $path", BleLogLevel.OK)
    }

    suspend fun getAgnssInfo(): AgnssInfo {
        val rsp = rpc(RpcOp.GET_AGNSS_INFO)
        val parsed = BleMuxCodec.parseAgnssInfoPayload(rsp)
        _agnssInfo.value = parsed
        return parsed
    }

    suspend fun pollAgnssUntilSettled(timeoutMs: Long = 60_000L): AgnssInfo? {
        try {
            val deadline = System.currentTimeMillis() + timeoutMs
            var latest: AgnssInfo? = null
            while (System.currentTimeMillis() < deadline && _phase.value.isConnected) {
                delay(800)
                if (!_phase.value.isConnected) break
                val info = runCatching { getAgnssInfo() }.getOrNull() ?: continue
                latest = info
                if (info.state == AgnssStateKind.INJECTING || info.state == AgnssStateKind.UPLOADING) {
                    _agnssTransferPhase.value = AgnssTransferPhase.WritingFlash(info.sentRecords, info.totalRecords)
                } else {
                    break
                }
            }
            return latest
        } finally {
            _agnssTransferPhase.value = AgnssTransferPhase.Idle
        }
    }

    suspend fun pollCasicAgnssUntilDone(
        totalPackets: Int,
        timeoutMs: Long = 25_000L,
    ): AgnssInfo? {
        try {
            val start = System.currentTimeMillis()
            val deadline = start + timeoutMs
            var sawInjecting = false
            var latest: AgnssInfo? = null
            while (System.currentTimeMillis() < deadline && _phase.value.isConnected) {
                delay(600)
                if (!_phase.value.isConnected) break
                val info = runCatching { getAgnssInfo() }.getOrNull() ?: continue
                latest = info
                if (info.state == AgnssStateKind.INJECTING || info.state == AgnssStateKind.UPLOADING) {
                    sawInjecting = true
                    _agnssTransferPhase.value = AgnssTransferPhase.InjectingCasic(info.sentRecords, max(totalPackets, info.totalRecords))
                } else if (sawInjecting || System.currentTimeMillis() - start >= 3_000L) {
                    return info
                }
            }
            return latest
        } finally {
            _agnssTransferPhase.value = AgnssTransferPhase.Idle
        }
    }

    fun setAgnssPreparing(note: String) {
        _agnssTransferPhase.value = AgnssTransferPhase.Preparing(note)
    }

    fun clearAgnssTransferPhase() {
        _agnssTransferPhase.value = AgnssTransferPhase.Idle
    }

    fun setAgnssStatusNote(note: String?) {
        _agnssStatusNote.value = note
    }

    fun setAgnssAutoRenewing(value: Boolean) {
        _agnssAutoRenewing.value = value
    }

    suspend fun getFindMyStatus(): Boolean {
        val rsp = rpc(RpcOp.GET_FIND_MY_STATUS)
        return rsp.isNotEmpty() && rsp[0].toInt() != 0
    }

    suspend fun readFindMyKeys(): ByteArray? {
        val rsp = rpc(RpcOp.READ_FIND_MY_KEYS)
        return if (rsp.size == BleConstants.FIND_MY_KEY_SIZE) rsp else null
    }

    suspend fun writeFindMyKeys(packed: ByteArray) {
        require(packed.size == BleConstants.FIND_MY_KEY_SIZE) { "Find My key bundle must be 68 bytes" }
        rpc(RpcOp.WRITE_FIND_MY_KEYS, packed)
        log("Find My 68 字节密钥已写入设备", BleLogLevel.OK)
    }

    // MARK: - Bulk download

    suspend fun downloadFile(
        path: String,
        preferCompressed: Boolean? = null,
    ): ByteArray {
        if (!_phase.value.isConnected) throw BleDisconnectedException()
        val useCompressed = preferCompressed ?: (_helloInfo.value?.isGpsl0Dl == true)
        val xferId = allocXferId()
        val filename = path.substringAfterLast('/')
        // Completion holder is allocated before OPEN is written: DATA/FIN/error notifications
        // racing ahead of the opener's resumption complete these already-registered deferreds.
        val dl = ActiveDownload(xferId, filename, 0)
        synchronized(downloadLock) {
            if (activeDownload != null) throw BleMuxException("已有下载任务在进行中")
            activeDownload = dl
        }
        _activeDownloadProgress.value = TransferProgress(filename, 0, 0, 0.0)

        fun armWatchdog(timeoutMs: Long) {
            dl.watchdog?.cancel()
            dl.watchdog =
                scope.launch {
                    while (isActive) {
                        delay(500)
                        if (System.currentTimeMillis() - dl.lastProgressAt <= timeoutMs) continue
                        val shouldFail =
                            synchronized(downloadLock) {
                                if (activeDownload !== dl) {
                                    false
                                } else {
                                    activeDownload = null
                                    true
                                }
                            }
                        if (shouldFail) {
                            _activeDownloadProgress.value = null
                            val err = BleTimeoutException("文件下载流超时")
                            scope.launch {
                                runCatching {
                                    rawWrite(BleMuxCodec.encodeFrame(MuxChannel.BULK_DOWN, op = BulkDownOp.ABORT.wire, seq = xferId))
                                }
                            }
                            dl.completion.fail(err)
                        }
                        break
                    }
                }
        }

        try {
            armWatchdog(20_000)
            val openPayload = BleMuxCodec.encodeDownOpenPayload(path, useCompressed, 0, BleConstants.DEFAULT_DOWN_CREDIT_BYTES.toLong())
            val openFrame = BleMuxCodec.encodeFrame(MuxChannel.BULK_DOWN, op = BulkDownOp.OPEN.wire, seq = xferId, payload = openPayload)
            var totalSize = 0L
            val completion = dl.completion
            try {
                rawWrite(openFrame)
                val (size, _) = completion.opened.await()
                totalSize = size
                dl.lastProgressAt = System.currentTimeMillis()
                synchronized(downloadLock) {
                    dl.totalSize = totalSize
                    dl.opened = true
                }
            } catch (e: Exception) {
                completion.fail(e)
                synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
                dl.watchdog?.cancel()
                throw e
            }
            // If FIN/error already won the race while we were resuming, do not re-arm a watchdog.
            if (!completion.done.isCompleted && synchronized(downloadLock) { activeDownload === dl }) armWatchdog(8_000)
            log("开始下载 $filename ($totalSize B)")
            val data = completion.done.await()
            _activeDownloadProgress.value = null
            return data
        } catch (e: Exception) {
            dl.completion.fail(e)
            synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
            dl.watchdog?.cancel()
            _activeDownloadProgress.value = null
            throw e
        }
    }

    fun abortDownload() {
        val dl =
            synchronized(downloadLock) {
                val d = activeDownload
                activeDownload = null
                d
            } ?: return
        dl.watchdog?.cancel()
        _activeDownloadProgress.value = null
        scope.launch {
            runCatching { rawWrite(BleMuxCodec.encodeFrame(MuxChannel.BULK_DOWN, op = BulkDownOp.ABORT.wire, seq = dl.xferId)) }
        }
        dl.completion.fail(BleAbortedException())
        log("已中止下载", BleLogLevel.WARN)
    }

    // MARK: - Bulk upload (EPO / CASIC)

    private suspend fun waitForUploadCredit(
        up: ActiveUpload,
        needed: Int,
    ) {
        while (true) {
            var waiter: CompletableDeferred<Unit>? = null
            synchronized(uploadLock) {
                up.error?.let { throw it }
                if (up.credit >= needed) return
                waiter = CompletableDeferred()
                up.creditWaiters += waiter!!
            }
            waiter?.await()
        }
    }

    private fun uploadCreditFail(
        up: ActiveUpload,
        err: Throwable,
    ) {
        val waiters =
            synchronized(uploadLock) {
                up.error = err
                val list = up.creditWaiters.toList()
                up.creditWaiters.clear()
                list
            }
        waiters.forEach { it.completeExceptionally(err) }
    }

    fun uploadEpo(prepared: PreparedEpoUpload) {
        scope.launch {
            try {
                doUploadEpo(prepared)
            } catch (e: Exception) {
                log("EPO 上传失败: ${e.message}", BleLogLevel.ERROR)
                _agnssStatusNote.value = "星历推送失败: ${e.message}"
            }
        }
    }

    suspend fun doUploadEpo(prepared: PreparedEpoUpload) {
        if (!_phase.value.isConnected) throw BleDisconnectedException()
        val canEpoc = _helloInfo.value?.isEpocV1 == true
        val wireData: ByteArray
        val compressed: Boolean
        if (canEpoc) {
            val wire =
                moe.mgt.traceveil.core.epo.EpoCodec
                    .compressToEpocV1(prepared.rawPayload)
            wireData = wire
            compressed = true
            val ratio = (wire.size * 100.0 / prepared.rawPayload.size).toInt()
            log("EPOC v1 压缩完成: ${prepared.rawPayload.size}B → ${wire.size}B ($ratio%)")
        } else {
            wireData = prepared.rawPayload
            compressed = false
        }
        _activeUploadProgress.value = TransferProgress("A-GNSS EPO (${prepared.profile.raw})", 0, wireData.size, 0.0)
        _agnssTransferPhase.value = AgnssTransferPhase.UploadingBle(0, wireData.size, 0.0)
        try {
            uploadWire(
                profileCode = prepared.profile.profileCode,
                rawTotalBytes = prepared.rawPayload.size.toLong(),
                wireData = wireData,
                compressed = compressed,
                refUtcSec = prepared.refUtcSec,
                refLat = prepared.refLat,
                refLon = prepared.refLon,
                refAltM = prepared.refAltM,
                label = "A-GNSS EPO (${prepared.profile.raw})",
                discretePackets = false,
            )
            _activeUploadProgress.value = null
            _agnssTransferPhase.value = AgnssTransferPhase.WritingFlash(0, prepared.recordCount)
            log("EPO 星历传输完成 (${prepared.recordCount} 条记录)，等待模块写入验证", BleLogLevel.OK)
        } catch (e: Exception) {
            _activeUploadProgress.value = null
            _agnssTransferPhase.value = AgnssTransferPhase.Idle
            throw e
        }
    }

    suspend fun uploadCasicAgnss(packets: List<ByteArray>) {
        if (!_phase.value.isConnected) throw BleDisconnectedException()
        val nonEmpty = packets.filter { it.isNotEmpty() }
        if (nonEmpty.isEmpty()) throw BleMuxException("CASIC 星历报文为空")
        val totalWireBytes = nonEmpty.sumOf { it.size }
        _activeUploadProgress.value = TransferProgress("A-GNSS CASIC", 0, totalWireBytes, 0.0)
        _agnssTransferPhase.value = AgnssTransferPhase.UploadingBle(0, totalWireBytes, 0.0)
        try {
            val sentPackets =
                uploadWire(
                    profileCode = 0,
                    rawTotalBytes = totalWireBytes.toLong(),
                    wireData = nonEmpty.fold(ByteArray(0)) { acc, b -> acc + b },
                    compressed = false,
                    refUtcSec = 0,
                    refLat = null,
                    refLon = null,
                    refAltM = null,
                    label = "A-GNSS CASIC",
                    discretePackets = true,
                    packets = nonEmpty,
                )
            _activeUploadProgress.value = null
            _agnssTransferPhase.value = AgnssTransferPhase.InjectingCasic(0, sentPackets)
            log("CASIC 星历传输完成 ($sentPackets 条报文，$totalWireBytes B)，正在注入 L76K", BleLogLevel.OK)
        } catch (e: Exception) {
            _activeUploadProgress.value = null
            _agnssTransferPhase.value = AgnssTransferPhase.Idle
            throw e
        }
    }

    private suspend fun uploadWire(
        profileCode: Int,
        rawTotalBytes: Long,
        wireData: ByteArray,
        compressed: Boolean,
        refUtcSec: Long,
        refLat: Double?,
        refLon: Double?,
        refAltM: Double?,
        label: String,
        discretePackets: Boolean,
        packets: List<ByteArray> = emptyList(),
    ): Int {
        val xferId = allocXferId()
        val up = ActiveUpload(xferId)
        synchronized(uploadLock) {
            if (activeUpload != null) throw BleMuxException("已有上传任务在进行中")
            activeUpload = up
        }
        val startedAt = System.currentTimeMillis()
        var lastUiUpdate = 0L
        try {
            val startPayload = BleMuxCodec.encodeUpStartPayload(profileCode, rawTotalBytes, compressed, refUtcSec, refLat, refLon, refAltM)
            val startFrame = BleMuxCodec.encodeFrame(MuxChannel.BULK_UP, op = BulkUpOp.START.wire, seq = xferId, payload = startPayload)
            val startDef = CompletableDeferred<BleMuxCodec.UpStartResp>()
            synchronized(uploadLock) { up.startDeferred = startDef }
            rawWrite(startFrame)
            val meta =
                try {
                    withTimeout(10_000L) { startDef.await() }
                } catch (e: TimeoutCancellationException) {
                    throw BleTimeoutException("UP_START")
                }
            val maxChunk = max(16, min(meta.maxChunkBytes, maxPayload - 7))
            var wireOffset = 0
            var sentPackets = 0

            suspend fun sendChunk(chunk: ByteArray) {
                waitForUploadCredit(up, chunk.size)
                val frame =
                    BleMuxCodec.encodeFrame(
                        MuxChannel.BULK_UP,
                        op = BulkUpOp.DATA.wire,
                        seq = xferId,
                        payload = BleMuxCodec.encodeUpDataPayload(wireOffset.toLong(), chunk),
                    )
                rawWrite(frame)
                synchronized(uploadLock) { up.credit -= chunk.size }
                wireOffset += chunk.size
                val now = System.currentTimeMillis()
                if (wireOffset >= wireData.size || now - lastUiUpdate >= 80) {
                    lastUiUpdate = now
                    val dt = max(50L, now - startedAt)
                    val speed = wireOffset * 1000.0 / dt
                    _activeUploadProgress.value = TransferProgress(label, wireOffset, wireData.size, speed)
                    _agnssTransferPhase.value = AgnssTransferPhase.UploadingBle(wireOffset, wireData.size, speed)
                }
            }

            if (discretePackets) {
                for (pkt in packets) {
                    if (pkt.size > maxChunk) {
                        log("跳过超长 CASIC 报文 (${pkt.size}B > ${maxChunk}B)", BleLogLevel.WARN)
                        continue
                    }
                    sendChunk(pkt)
                    sentPackets++
                }
            } else {
                var offset = 0
                while (offset < wireData.size) {
                    val len = min(maxChunk, wireData.size - offset)
                    sendChunk(wireData.copyOfRange(offset, offset + len))
                    offset += len
                }
                sentPackets = 1
            }

            val finishDef = CompletableDeferred<Unit>()
            synchronized(uploadLock) { up.finishDeferred = finishDef }
            rawWrite(BleMuxCodec.encodeFrame(MuxChannel.BULK_UP, op = BulkUpOp.FINISH.wire, seq = xferId))
            try {
                withTimeout(15_000L) { finishDef.await() }
            } catch (e: TimeoutCancellationException) {
                throw BleTimeoutException("UP_FINISH")
            }
            synchronized(uploadLock) { if (activeUpload === up) activeUpload = null }
            return sentPackets
        } catch (e: Exception) {
            var stillActive = false
            synchronized(uploadLock) {
                if (activeUpload === up) {
                    activeUpload = null
                    stillActive = true
                }
            }
            if (stillActive && _phase.value.isConnected) {
                runCatching { rawWrite(BleMuxCodec.encodeFrame(MuxChannel.BULK_UP, op = BulkUpOp.ABORT.wire, seq = xferId)) }
            }
            throw e
        }
    }

    // MARK: - Inbound notification dispatch

    private fun handleNotification(data: ByteArray) {
        val frame = BleMuxCodec.decodeFrame(data) ?: return
        when (frame.channel) {
            MuxChannel.TELEM -> handleTelemFrame(frame)
            MuxChannel.RPC -> handleRpcFrame(frame)
            MuxChannel.BULK_DOWN -> handleBulkDownFrame(frame)
            MuxChannel.BULK_UP -> handleBulkUpFrame(frame)
        }
    }

    private fun handleTelemFrame(frame: DecodedMuxFrame) {
        if (frame.op == TelemOp.SYS_INFO) {
            telemSysInfoFrags += frame.payload
            if (frame.isMore) {
                if (telemSysInfoFrags.size > 16) telemSysInfoFrags.clear()
                return
            }
            val full = telemSysInfoFrags.fold(ByteArray(0)) { acc, b -> acc + b }
            telemSysInfoFrags.clear()
            try {
                applySysInfo(BleMuxCodec.parseSysInfoPayload(full))
            } catch (e: Exception) {
                log("SysInfo 解析失败 (${full.size}B): ${e.message}", BleLogLevel.WARN)
            }
        } else if (frame.op == TelemOp.NMEA) {
            nmeaBuffer.write(frame.payload)
            val all = nmeaBuffer.toByteArray()
            var start = 0
            for (i in all.indices) {
                if (all[i] == 0x0A.toByte()) {
                    var end = i
                    if (end > start && all[end - 1] == 0x0D.toByte()) end--
                    val rawLine = String(all, start, end - start, StandardCharsets.UTF_8)
                    if (rawLine.startsWith("$") && !gnssSleeping) skyModel.feed(rawLine)
                    start = i + 1
                }
            }
            nmeaBuffer.reset()
            if (start < all.size) nmeaBuffer.write(all, start, all.size - start)
            if (nmeaBuffer.size() > 1024) nmeaBuffer.reset()
        }
    }

    private fun handleRpcFrame(frame: DecodedMuxFrame) {
        val pending = synchronized(pendingLock) { pendingRpcs[frame.seq] } ?: return
        if (frame.isErr) {
            synchronized(pendingLock) { pendingRpcs.remove(frame.seq) }
            val code =
                frame.payload
                    .firstOrNull()
                    ?.toInt()
                    ?.and(0xFF) ?: 0
            pending.deferred.completeExceptionally(RpcException(frame.op, code))
            return
        }
        pending.fragments += frame.payload
        if (frame.isMore) return
        synchronized(pendingLock) { pendingRpcs.remove(frame.seq) }
        val full = pending.fragments.fold(ByteArray(0)) { acc, b -> acc + b }
        pending.deferred.complete(full)
    }

    private fun handleBulkDownFrame(frame: DecodedMuxFrame) {
        val dl = synchronized(downloadLock) { activeDownload } ?: return
        if (frame.seq != dl.xferId) return
        if (frame.op == BulkDownOp.OPEN.wire && frame.isResp) {
            if (frame.isErr) {
                val code =
                    frame.payload
                        .firstOrNull()
                        ?.toInt()
                        ?.and(0xFF) ?: 0
                val err = RpcException(frame.op, code)
                synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
                dl.watchdog?.cancel()
                _activeDownloadProgress.value = null
                dl.completion.fail(err)
                return
            }
            try {
                val meta = BleMuxCodec.parseDownOpenResp(frame.payload)
                dl.totalSize = meta.first
                dl.opened = true
                _activeDownloadProgress.value = TransferProgress(dl.filename, 0, meta.first.toInt(), 0.0)
                dl.completion.completeOpen(meta.first, meta.second)
            } catch (e: Exception) {
                synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
                dl.watchdog?.cancel()
                _activeDownloadProgress.value = null
                dl.completion.fail(e)
            }
            return
        }
        if (frame.op == BulkDownOp.ABORT.wire && frame.isResp) {
            synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
            dl.watchdog?.cancel()
            _activeDownloadProgress.value = null
            val e = BleAbortedException()
            dl.completion.fail(e)
            return
        }
        if (frame.op == BulkDownOp.DATA.wire) {
            dl.lastProgressAt = System.currentTimeMillis()
            if (frame.isErr) {
                val code =
                    frame.payload
                        .firstOrNull()
                        ?.toInt()
                        ?.and(0xFF) ?: 0
                synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
                dl.watchdog?.cancel()
                _activeDownloadProgress.value = null
                dl.completion.fail(RpcException(frame.op, code))
                return
            }
            val parsed = BleMuxCodec.parseDownDataPayload(frame.payload) ?: return
            val (offset, data) = parsed
            if (offset != dl.expectedOffset) {
                synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
                dl.watchdog?.cancel()
                _activeDownloadProgress.value = null
                scope.launch {
                    runCatching { rawWrite(BleMuxCodec.encodeFrame(MuxChannel.BULK_DOWN, op = BulkDownOp.ABORT.wire, seq = dl.xferId)) }
                }
                dl.completion.fail(BleOffsetMismatchException(dl.expectedOffset, offset))
                return
            }
            if (data.isNotEmpty()) {
                dl.chunks += data
                dl.expectedOffset += data.size
                dl.bytesSinceCredit += data.size
                val dt = max(0.05, (System.currentTimeMillis() - dl.startedAt) / 1000.0)
                _activeDownloadProgress.value =
                    TransferProgress(dl.filename, dl.expectedOffset.toInt(), dl.totalSize.toInt(), dl.expectedOffset / dt)
            }
            if (frame.isFin) {
                synchronized(downloadLock) { if (activeDownload === dl) activeDownload = null }
                dl.watchdog?.cancel()
                _activeDownloadProgress.value = null
                val full = dl.chunks.fold(ByteArray(0)) { acc, b -> acc + b }
                dl.completion.completeDone(full)
                return
            }
            if (dl.bytesSinceCredit >= BleConstants.DOWN_CREDIT_REFILL_THRESHOLD) {
                val grant = dl.bytesSinceCredit
                dl.bytesSinceCredit = 0
                val creditFrame =
                    BleMuxCodec.encodeFrame(
                        MuxChannel.BULK_DOWN,
                        op = BulkDownOp.CREDIT.wire,
                        seq = dl.xferId,
                        payload = BleMuxCodec.encodeDownCreditPayload(grant.toLong()),
                    )
                scope.launch { runCatching { rawWrite(creditFrame) } }
            }
        }
    }

    private fun handleBulkUpFrame(frame: DecodedMuxFrame) {
        val up = synchronized(uploadLock) { activeUpload } ?: return
        if (frame.seq != up.xferId) return
        if (frame.op == BulkUpOp.START.wire && frame.isResp) {
            val def = synchronized(uploadLock) { up.startDeferred.also { up.startDeferred = null } } ?: return
            if (frame.isErr) {
                val code =
                    frame.payload
                        .firstOrNull()
                        ?.toInt()
                        ?.and(0xFF) ?: 0
                synchronized(uploadLock) { if (activeUpload === up) activeUpload = null }
                def.completeExceptionally(RpcException(frame.op, code))
                return
            }
            try {
                val meta = BleMuxCodec.parseUpStartResp(frame.payload)
                synchronized(uploadLock) { up.credit = meta.initialCredit.toInt() }
                def.complete(meta)
            } catch (e: Exception) {
                synchronized(uploadLock) { if (activeUpload === up) activeUpload = null }
                def.completeExceptionally(e)
            }
            return
        }
        if (frame.op == BulkUpOp.CREDIT.wire) {
            if (frame.isErr) {
                val code =
                    frame.payload
                        .firstOrNull()
                        ?.toInt()
                        ?.and(0xFF) ?: 0
                uploadCreditFail(up, RpcException(frame.op, code))
                return
            }
            BleMuxCodec.parseUpCreditPayload(frame.payload)?.let { (acked, add) ->
                val waiters =
                    synchronized(uploadLock) {
                        up.ackedOffset = acked
                        up.credit += add.toInt()
                        val list = up.creditWaiters.toList()
                        up.creditWaiters.clear()
                        list
                    }
                waiters.forEach { it.complete(Unit) }
            }
            return
        }
        if (frame.op == BulkUpOp.FINISH.wire && frame.isResp) {
            val def =
                synchronized(uploadLock) {
                    val d = up.finishDeferred
                    up.finishDeferred = null
                    if (activeUpload === up) activeUpload = null
                    d
                } ?: return
            if (frame.isErr) {
                val code =
                    frame.payload
                        .firstOrNull()
                        ?.toInt()
                        ?.and(0xFF) ?: 0
                def.completeExceptionally(RpcException(frame.op, code))
            } else {
                def.complete(Unit)
            }
        }
    }

    // MARK: - Handshake

    private fun beginMuxHandshake(deviceName: String) {
        _phase.value = ConnectionPhase.Handshaking(deviceName)
        handshakeJob?.cancel()
        handshakeJob =
            scope.launch {
                try {
                    val info = hello()
                    log(
                        "Mux v${info.protoVersion} 就绪 · MTU=${info.attMtu} · payload=${maxPayload}B · ${DeviceCapabilities.labels(
                            info.capabilities,
                        ).joinToString(", ")}",
                        BleLogLevel.OK,
                    )
                    try {
                        val wants = isAppInForeground && isLiveTelemetryTabVisible
                        val st =
                            setTelemetry(
                                sysinfoIntervalDs = if (wants) 10 else 0,
                                nmeaMask = if (wants) BleConstants.NmeaMask.DEFAULT else 0,
                                nmeaWakeS = 0,
                            )
                        if (wants) {
                            log("遥测已就绪 · SysInfo ${st.sysinfoIntervalDs / 10.0}s · NMEA 0x%02X".format(st.nmeaMask), BleLogLevel.OK)
                        } else {
                            runCatching { fetchSysInfo() }
                            log("已连接（当前非监控页，周期遥测暂挂省电）", BleLogLevel.OK)
                        }
                    } catch (e: Exception) {
                        log("开启默认遥测失败: ${e.message}", BleLogLevel.WARN)
                    }
                    val addr =
                        try {
                            activeGatt?.device?.address
                        } catch (_: Exception) {
                            null
                        }
                    if (addr != null) {
                        prefs
                            .edit()
                            .putString(KEY_LAST_ADDRESS, addr)
                            .putString(KEY_LAST_NAME, deviceName)
                            .apply()
                    }
                    reconnectAttempts = 0
                    userDisconnect = false
                    _phase.value = ConnectionPhase.Connected(deviceName)
                    if (info.isTrackProfile) {
                        runCatching { getTrackProfile() }.onSuccess { p -> log("当前导航模式: ${p.title}") }
                    }
                    if (info.isDisplayBrightness) {
                        runCatching { getDisplayBrightness() }.onSuccess { m -> log("当前屏幕亮度: ${m.title}") }
                    }
                    if (info.isLc76gEpoSupported) onLc76gConnected?.invoke()
                } catch (e: Exception) {
                    if (e is BleDisconnectedException) return@launch
                    log("握手失败: ${e.message}", BleLogLevel.ERROR)
                    disconnectInternal(e.message ?: "握手失败", userInitiated = false)
                }
            }
    }

    fun close() {
        closed = true
        cancelReconnectJob()
        disconnect()
        stopScanningInternal(stopScanner = true)
        unregisterBluetoothStateReceiver()
        unregisterActivityCallbacks()
        scope.cancel()
    }

    companion object {
        private const val CCCD_UUID = "00002902-0000-1000-8000-00805f9b34fb"
        private val ENABLE_NOTIFICATION_VALUE = byteArrayOf(0x01, 0x00)
        private const val KEY_LAST_ADDRESS = "traceveil.lastPeripheralAddress"
        private const val KEY_LAST_NAME = "traceveil.lastPeripheralName"
        private const val KEY_AUTO_RECONNECT = "traceveil.autoReconnect"
        private const val KEY_AUTO_RENEW = "traceveil.agnss.autoRenew"
        const val AGNSS_PROFILE_KEY = "traceveil.agnss.profile"

        fun isMgtTrackerName(name: String): Boolean {
            val lower = name.lowercase()
            return lower.startsWith("mgt ") || lower.startsWith("mgt-") || lower.startsWith("traceveil")
        }
    }
}

/** Pure live-trail segmentation helper (maps to BleManager.appendLiveTrailSample on iOS). */
object LiveTrail {
    fun append(
        segments: MutableList<MutableList<PreviewCoord>>,
        lastSampleAt: Long?,
        breakPending: Boolean,
        coord: PreviewCoord,
        now: Long,
        maxTotalPoints: Int = 1200,
        maxGapMs: Long = 20_000,
        maxJumpMeters: Double = 250.0,
        minStepMeters: Double = 2.5,
    ): Long {
        val prev = segments.lastOrNull()?.lastOrNull()
        val shouldSplit =
            breakPending || prev == null ||
                (lastSampleAt != null && now - lastSampleAt > maxGapMs) ||
                (prev != null && haversineMeters(prev.lat, prev.lon, coord.lat, coord.lon) > maxJumpMeters)
        var resultLast: Long = lastSampleAt ?: now
        if (shouldSplit) {
            if (segments.lastOrNull()?.size == 1) {
                segments[segments.lastIndex] = mutableListOf(coord)
            } else {
                segments += mutableListOf(coord)
            }
            resultLast = now
        } else if (prev != null) {
            val dist = haversineMeters(prev.lat, prev.lon, coord.lat, coord.lon)
            resultLast = now
            if (dist >= minStepMeters) segments[segments.lastIndex].add(coord)
        }
        var total = segments.sumOf { it.size }
        while (total > maxTotalPoints && segments.isNotEmpty()) {
            val excess = total - maxTotalPoints
            if (segments.first().size <= excess) {
                total -= segments.first().size
                segments.removeAt(0)
            } else {
                repeat(excess) { segments.first().removeAt(0) }
                if (segments.first().size < 2 && segments.size > 1) {
                    total -= segments.first().size
                    segments.removeAt(0)
                }
                break
            }
        }
        return resultLast
    }

    fun haversineMeters(
        lat1: Double,
        lon1: Double,
        lat2: Double,
        lon2: Double,
    ): Double {
        val r = 6_371_000.0
        val dLat = (lat2 - lat1) * Math.PI / 180.0
        val dLon = (lon2 - lon1) * Math.PI / 180.0
        val a = sin(dLat / 2) * sin(dLat / 2) + cos(lat1 * Math.PI / 180.0) * cos(lat2 * Math.PI / 180.0) * sin(dLon / 2) * sin(dLon / 2)
        return 2 * r * asin(min(1.0, sqrt(a)))
    }
}

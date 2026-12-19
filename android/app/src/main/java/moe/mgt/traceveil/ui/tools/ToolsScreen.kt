@file:OptIn(ExperimentalLayoutApi::class)

package moe.mgt.traceveil.ui.tools

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.Logout
import androidx.compose.material.icons.automirrored.rounded.ShowChart
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.CloudUpload
import androidx.compose.material.icons.rounded.FileDownload
import androidx.compose.material.icons.rounded.FileUpload
import androidx.compose.material.icons.rounded.IosShare
import androidx.compose.material.icons.rounded.Key
import androidx.compose.material.icons.rounded.Layers
import androidx.compose.material.icons.rounded.Lock
import androidx.compose.material.icons.rounded.Public
import androidx.compose.material.icons.rounded.Radar
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Terminal
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import moe.mgt.traceveil.core.ble.BleLogEntry
import moe.mgt.traceveil.core.ble.BleLogLevel
import moe.mgt.traceveil.core.ble.BleManager
import moe.mgt.traceveil.core.cloud.CloudAuthError
import moe.mgt.traceveil.core.cloud.CloudAuthManager
import moe.mgt.traceveil.core.cloud.CloudAuthState
import moe.mgt.traceveil.core.cloud.CloudBootstrapStats
import moe.mgt.traceveil.core.cloud.CloudCredentials
import moe.mgt.traceveil.core.cloud.CloudSyncState
import moe.mgt.traceveil.core.cloud.CloudSyncStore
import moe.mgt.traceveil.core.findmy.FindMyKeyBundle
import moe.mgt.traceveil.core.findmy.FindMyKeyCodec
import moe.mgt.traceveil.core.track.LocalTrackStore
import moe.mgt.traceveil.ui.components.BannerMessage
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.components.OutlineActionButton
import moe.mgt.traceveil.ui.components.PlainTextButton
import moe.mgt.traceveil.ui.components.PrimaryActionButton
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.components.SectionTitle
import moe.mgt.traceveil.ui.components.StatusPill
import moe.mgt.traceveil.ui.components.TonalActionButton
import moe.mgt.traceveil.ui.components.traceColors
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

internal const val FIND_MY_PUBLIC_KEY_PREVIEW_CHARS = 24
internal const val FIND_MY_SHARE_SUBJECT = "Traceveil Find My Keys"
internal const val TOOLS_LOG_LIMIT = 30

/**
 * Newest-first slice of BLE log entries displayed by the Tools console.
 *
 * The manager keeps the latest 250 entries; the UI mirrors iOS
 * `ble.logs.suffix(30).reversed()` and shows at most the latest 30, newest at the top.
 */
internal fun recentLogs(
    logs: List<BleLogEntry>,
    limit: Int = TOOLS_LOG_LIMIT,
): List<BleLogEntry> {
    if (limit <= 0 || logs.isEmpty()) return emptyList()
    return logs.takeLast(limit).asReversed()
}

/** Textual severity prefix so the log level is not conveyed by colour alone. */
internal fun logLevelPrefix(level: BleLogLevel): String =
    when (level) {
        BleLogLevel.INFO -> "[信息]"
        BleLogLevel.OK -> "[OK]"
        BleLogLevel.WARN -> "[警告]"
        BleLogLevel.ERROR -> "[错误]"
    }

/** 24-hour local log timestamp, including milliseconds, matching the monospaced console row. */
internal fun formatLogTime(
    epochMs: Long,
    timeZone: TimeZone = TimeZone.getDefault(),
): String =
    SimpleDateFormat("HH:mm:ss.SSS", Locale.US)
        .apply { this.timeZone = timeZone }
        .format(Date(epochMs))

/** Only the first 12 public-key bytes (24 hex chars) are shown; never include private material. */
internal fun formatPublicKeyPreview(publicKey: ByteArray): String =
    "公钥: ${FindMyKeyBundle.hex(publicKey).take(FIND_MY_PUBLIC_KEY_PREVIEW_CHARS)}…"

/** Human-readable epoch for the Find My key panel. */
internal fun formatFindMyEpoch(
    epochDateMs: Long,
    timeZone: TimeZone = TimeZone.getDefault(),
): String =
    SimpleDateFormat("yyyy年M月d日 HH:mm", Locale.CHINA)
        .apply { this.timeZone = timeZone }
        .format(Date(epochDateMs))

/** Mirrors iOS `creds.email ?? (creds.localDev ? "本地开发模式" : "Cloudflare Access 已授权")`. */
internal fun credentialDisplayName(creds: CloudCredentials): String =
    creds.email?.takeIf { it.isNotBlank() }
        ?: if (creds.localDev) "本地开发模式" else "Cloudflare Access 已授权"

/** The three cloud summary labels shown inside the credentials panel. */
internal fun cloudStatsLabels(
    stats: CloudBootstrapStats,
    visitedRegionCount: Int,
): List<String> =
    listOf(
        "${stats.trackCount} 条轨迹",
        String.format(Locale.US, "%.1f km² 迷雾", stats.exploredAreaKm2),
        "$visitedRegionCount 区域",
    )

internal fun canSubmitServerUrl(input: String): Boolean = input.trim().isNotEmpty()

/** Auth errors take precedence over sync errors, matching iOS `cloudAuth.authError ?? cloudSync.syncError`. */
internal fun cloudErrorText(
    authError: String?,
    syncError: String?,
): String? = authError?.takeIf { it.isNotBlank() } ?: syncError?.takeIf { it.isNotBlank() }

private tailrec fun Context.findActivity(): Activity? =
    when (this) {
        is Activity -> this
        is ContextWrapper -> baseContext?.findActivity()
        else -> null
    }

private fun shareFindMyBackup(
    context: Context,
    json: String,
) {
    val send =
        Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_TITLE, "findmy_keys.json")
            putExtra(Intent.EXTRA_SUBJECT, FIND_MY_SHARE_SUBJECT)
            putExtra(Intent.EXTRA_TEXT, json)
        }
    val chooser = Intent.createChooser(send, "分享 Find My 密钥备份")
    val activity = context.findActivity()
    if (activity != null) {
        activity.startActivity(chooser)
    } else {
        chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        context.startActivity(chooser)
    }
}

/**
 * UI state retained by the Activity's ViewModelStore while the Tools tab is switched away.
 *
 * Keeps a freshly generated Find My bundle in memory so the user can leave the tab to read the
 * backup warning and still find the same key when returning. It is deliberately not persisted
 * to saved-instance-state or disk; the bundle disappears with the Activity process.
 */
internal class ToolsViewModel : ViewModel() {
    var findMyEnabled by mutableStateOf<Boolean?>(null)
    var findMyBundle by mutableStateOf<FindMyKeyBundle?>(null)
    var findMyBusy by mutableStateOf(false)
    var findMyMessage by mutableStateOf<String?>(null)
    var showConfirmProvision by mutableStateOf(false)
    var loginRequested by mutableStateOf(false)
    var loggingOut by mutableStateOf(false)
}

/**
 * Tools tab content: cloud sync / Cloudflare Access, Apple Find My keys, and the BLE log console.
 *
 * The host root owns the edge-to-edge backdrop, the "工具与云端" title and the connection pill.
 * This composable adds its own 16 dp horizontal margins, top/bottom spacing, IME and navigation-bar
 * insets, and scrolls as a LazyColumn so the URL field stays reachable above the keyboard.
 */
@Composable
fun ToolsContent(
    ble: BleManager,
    trackStore: LocalTrackStore,
    cloudAuth: CloudAuthManager,
    cloudSync: CloudSyncStore,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val activity = remember(context) { context.findActivity() }
    val haptics = LocalHapticFeedback.current
    val extra = traceColors()
    val scope = rememberCoroutineScope()

    val phase by ble.phase.collectAsStateWithLifecycle()
    val logs by ble.logs.collectAsStateWithLifecycle()
    val authState by cloudAuth.state.collectAsStateWithLifecycle()
    val syncState by cloudSync.state.collectAsStateWithLifecycle()
    val connected = phase.isConnected
    val state: ToolsViewModel = viewModel()

    // Refresh the Find My status whenever a device becomes connected (and on first appearance
    // already connected), mirroring ToolsView onAppear / onChange(ble.phase). Failures are silent.
    LaunchedEffect(phase) {
        if (phase.isConnected) {
            try {
                state.findMyEnabled = ble.getFindMyStatus()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // Device without Find My support or a transient RPC failure: keep the current pill.
            }
        }
    }

    val onReadFindMy: () -> Unit = {
        if (connected && !state.findMyBusy) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            state.findMyBusy = true
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    state.findMyEnabled = ble.getFindMyStatus()
                    val raw = ble.readFindMyKeys()
                    val bundle = raw?.let { FindMyKeyCodec.unpack(it) }
                    if (bundle != null) {
                        state.findMyBundle = bundle
                        state.findMyMessage = "已从设备读取 Find My 密钥"
                        haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                    } else {
                        state.findMyMessage = "设备尚未写入有效的 Find My 密钥"
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    haptics.performHapticFeedback(HapticFeedbackType.Reject)
                    state.findMyMessage = "读取失败: ${e.message ?: e.toString()}"
                } finally {
                    state.findMyBusy = false
                }
            }
        }
    }

    val onGenerateFindMy: () -> Unit = {
        if (!state.findMyBusy) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            state.findMyBusy = true
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    val bundle = withContext(Dispatchers.Default) { FindMyKeyCodec.generate() }
                    state.findMyBundle = bundle
                    state.findMyMessage = "已生成新的 P-224 密钥对，建议先导出备份再写入设备"
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    haptics.performHapticFeedback(HapticFeedbackType.Reject)
                    state.findMyMessage = "生成密钥失败: ${e.message ?: e.toString()}"
                } finally {
                    state.findMyBusy = false
                }
            }
        }
    }

    val onRequestWriteFindMy: () -> Unit = {
        if (connected && state.findMyBundle != null && !state.findMyBusy) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            state.showConfirmProvision = true
        }
    }

    val provisionFindMy: (FindMyKeyBundle) -> Unit = { bundle ->
        if (!state.findMyBusy) {
            state.findMyBusy = true
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    ble.writeFindMyKeys(bundle.packed)
                    val refreshed =
                        try {
                            ble.getFindMyStatus()
                        } catch (e: CancellationException) {
                            throw e
                        } catch (_: Exception) {
                            null
                        }
                    if (refreshed != null) state.findMyEnabled = refreshed
                    state.findMyMessage = "密钥写入成功！"
                    haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    haptics.performHapticFeedback(HapticFeedbackType.Reject)
                    state.findMyMessage = "写入失败: ${e.message ?: e.toString()}"
                } finally {
                    state.findMyBusy = false
                }
            }
        }
    }

    val onExportFindMy: () -> Unit = {
        val bundle = state.findMyBundle
        if (bundle != null) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            runCatching {
                shareFindMyBackup(activity ?: context, bundle.exportJson())
            }.onSuccess {
                state.findMyMessage = "已生成 Find My 密钥 JSON 备份，请在分享面板中保存"
            }.onFailure { error ->
                haptics.performHapticFeedback(HapticFeedbackType.Reject)
                state.findMyMessage = "导出失败: ${error.message ?: error.toString()}"
            }
        }
    }

    val onSubmitLogin: () -> Unit = {
        val loading = state.loginRequested || authState.isAuthenticating
        if (!loading && canSubmitServerUrl(authState.serverUrlInput)) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            state.loginRequested = true
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    cloudAuth.startLogin(activity ?: context)
                    haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                    // startLogin already updated credentials; pulling bootstrap/fog immediately
                    // mirrors ToolsView's post-login refresh.
                    cloudSync.refreshFromCloud(trackStore.asCloudTrackStore())
                } catch (e: CancellationException) {
                    throw e
                } catch (_: CloudAuthError.Cancelled) {
                    // User backed out of Custom Tabs / loopback: no error banner or haptic.
                    cloudAuth.authStatusMessage = null
                } catch (e: Exception) {
                    haptics.performHapticFeedback(HapticFeedbackType.Reject)
                    cloudAuth.authError = e.message ?: e.toString()
                } finally {
                    state.loginRequested = false
                }
            }
        }
    }

    val onCancelLogin: () -> Unit = {
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        cloudAuth.cancelLogin()
    }

    val onRefreshCloud: () -> Unit = {
        if (!syncState.isRefreshing) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                cloudSync.refreshFromCloud(trackStore.asCloudTrackStore())
            }
        }
    }

    val onLogout: () -> Unit = {
        if (!state.loggingOut) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            state.loggingOut = true
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                var logoutError: String? = null
                try {
                    cloudAuth.logout()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    logoutError = e.message ?: e.toString()
                } finally {
                    // Local cloud caches belong to the signed-out account and must never survive
                    // logout, even if revocation failed; local Documents/Tracks are untouched.
                    val cacheError = runCatching { cloudSync.clearOfflineCache() }.exceptionOrNull()
                    when {
                        logoutError != null -> cloudAuth.authError = "退出失败: $logoutError"
                        cacheError != null -> cloudAuth.authError = "清除云端缓存失败: ${cacheError.message ?: cacheError.toString()}"
                    }
                    state.loggingOut = false
                }
            }
        }
    }

    LazyColumn(
        modifier =
            modifier
                .fillMaxSize()
                .navigationBarsPadding()
                .imePadding(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item(key = "cloud-sync") {
            CloudSyncCard(
                authState = authState,
                syncState = syncState,
                loginRequested = state.loginRequested,
                loggingOut = state.loggingOut,
                onServerUrlChange = { cloudAuth.serverUrlInput = it },
                onSubmitLogin = onSubmitLogin,
                onCancelLogin = onCancelLogin,
                onRefresh = onRefreshCloud,
                onLogout = onLogout,
            )
        }
        item(key = "find-my") {
            FindMyCard(
                connected = connected,
                enabled = state.findMyEnabled,
                bundle = state.findMyBundle,
                busy = state.findMyBusy,
                message = state.findMyMessage,
                onRead = onReadFindMy,
                onGenerate = onGenerateFindMy,
                onRequestWrite = onRequestWriteFindMy,
                onExport = onExportFindMy,
            )
        }
        item(key = "console-logs") {
            ConsoleLogsCard(
                logs = logs,
                onClear = {
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    ble.clearLogs()
                },
            )
        }
    }

    if (state.showConfirmProvision) {
        AlertDialog(
            onDismissRequest = { state.showConfirmProvision = false },
            title = { Text("写入新的 Find My 密钥？") },
            text = {
                Text("将覆盖设备上的 Find My 密钥。请务必先导出 JSON 备份，否则将无法解密历史位置报告。")
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        state.showConfirmProvision = false
                        state.findMyBundle?.let(provisionFindMy)
                    },
                    colors = ButtonDefaults.textButtonColors(contentColor = extra.rose),
                ) {
                    Text("写入设备")
                }
            },
            dismissButton = {
                TextButton(onClick = { state.showConfirmProvision = false }) {
                    Text("取消")
                }
            },
            shape = RoundedCornerShape(28.dp),
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        )
    }
}

@Composable
private fun CloudSyncCard(
    authState: CloudAuthState,
    syncState: CloudSyncState,
    loginRequested: Boolean,
    loggingOut: Boolean,
    onServerUrlChange: (String) -> Unit,
    onSubmitLogin: () -> Unit,
    onCancelLogin: () -> Unit,
    onRefresh: () -> Unit,
    onLogout: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val creds = authState.credentials
    val signedIn = creds != null
    val authLoading = authState.isAuthenticating || loginRequested

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(16.dp),
    ) {
        SectionTitle(
            icon = Icons.Rounded.CloudUpload,
            title = "Traceveil 云端同步",
            tint = extra.sky,
            trailing = {
                if (signedIn) {
                    StatusPill(
                        text = "已登录",
                        color = extra.emerald,
                        container = extra.emerald.copy(alpha = 0.15f),
                    )
                } else {
                    StatusPill(
                        text = "未登录",
                        color = cs.onSurfaceVariant,
                        container = cs.onSurfaceVariant.copy(alpha = 0.12f),
                    )
                }
            },
        )
        Spacer(Modifier.height(12.dp))

        if (creds != null) {
            CredentialPanel(
                creds = creds,
                stats = syncState.stats,
                visitedRegionCount = syncState.visitedRegions.size,
                lastSyncedAtMillis = syncState.lastSyncedAtMillis,
            )
            Spacer(Modifier.height(12.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                PrimaryActionButton(
                    text = "刷新云端数据",
                    onClick = onRefresh,
                    modifier = Modifier.weight(1f),
                    icon = Icons.Rounded.Refresh,
                    enabled = !syncState.isRefreshing && !loggingOut,
                    loading = syncState.isRefreshing,
                    containerColor = extra.sky,
                    contentColor = cs.onSecondary,
                    height = 46,
                )
                OutlineActionButton(
                    text = if (loggingOut) "退出中…" else "退出",
                    onClick = onLogout,
                    modifier = Modifier.height(46.dp),
                    icon = Icons.AutoMirrored.Rounded.Logout,
                    enabled = !loggingOut,
                    contentColor = extra.rose,
                    height = 46,
                )
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    "服务器地址",
                    style = MaterialTheme.typography.labelMedium,
                    color = cs.onSurfaceVariant,
                )
                OutlinedTextField(
                    value = authState.serverUrlInput,
                    onValueChange = onServerUrlChange,
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !authLoading,
                    singleLine = true,
                    shape = RoundedCornerShape(16.dp),
                    textStyle =
                        MaterialTheme.typography.bodyMedium.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 13.sp,
                            lineHeight = 19.sp,
                        ),
                    placeholder = {
                        Text(
                            "https://your-traceveil.example.com",
                            style =
                                MaterialTheme.typography.bodyMedium.copy(
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 13.sp,
                                ),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    },
                    keyboardOptions =
                        KeyboardOptions(
                            capitalization = KeyboardCapitalization.None,
                            autoCorrectEnabled = false,
                            keyboardType = KeyboardType.Uri,
                            imeAction = ImeAction.Go,
                        ),
                    keyboardActions = KeyboardActions(onGo = { onSubmitLogin() }),
                    colors =
                        OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = extra.sky,
                            unfocusedBorderColor = cs.outlineVariant.copy(alpha = 0.6f),
                            disabledBorderColor = cs.outlineVariant.copy(alpha = 0.38f),
                            focusedContainerColor = cs.primary.copy(alpha = 0.04f),
                            unfocusedContainerColor = cs.primary.copy(alpha = 0.04f),
                            disabledContainerColor = cs.primary.copy(alpha = 0.025f),
                            cursorColor = extra.sky,
                        ),
                )
                Text(
                    "通过 Cloudflare Access Managed OAuth 登录（与 CLI 相同机制，Token 安全存于系统钥匙串）",
                    style = MaterialTheme.typography.bodySmall,
                    color = cs.onSurfaceVariant,
                )
                PrimaryActionButton(
                    text = if (authLoading) "正在授权…" else "Cloudflare Access 登录",
                    onClick = onSubmitLogin,
                    modifier = Modifier.fillMaxWidth(),
                    icon = Icons.Rounded.Lock,
                    enabled = !authLoading && canSubmitServerUrl(authState.serverUrlInput),
                    loading = authLoading,
                    containerColor = extra.sky,
                    contentColor = cs.onSecondary,
                    height = 50,
                )
                if (authLoading) {
                    TonalActionButton(
                        text = "取消登录",
                        onClick = onCancelLogin,
                        modifier = Modifier.fillMaxWidth(),
                        icon = Icons.Rounded.Close,
                        containerColor = cs.surfaceContainerHighest,
                        contentColor = cs.onSurface,
                        height = 46,
                    )
                }
            }
        }

        val statusMessage = authState.authStatusMessage
        if (statusMessage != null) {
            Spacer(Modifier.height(10.dp))
            Text(
                text = statusMessage,
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant,
            )
        }
        val errorText = cloudErrorText(authState.authError, syncState.syncError)
        if (errorText != null) {
            Spacer(Modifier.height(10.dp))
            BannerMessage(text = errorText, isError = true)
        }
    }
}

@Composable
private fun CredentialPanel(
    creds: CloudCredentials,
    stats: CloudBootstrapStats?,
    visitedRegionCount: Int,
    lastSyncedAtMillis: Long?,
    modifier: Modifier = Modifier,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(18.dp),
        color = cs.surfaceContainerHighest.copy(alpha = 0.42f),
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.35f)),
    ) {
        Column(Modifier.fillMaxWidth().padding(12.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Box(
                    modifier =
                        Modifier
                            .size(34.dp)
                            .clip(CircleShape)
                            .background(extra.emerald.copy(alpha = 0.14f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        Icons.Rounded.CheckCircle,
                        contentDescription = null,
                        tint = extra.emerald,
                        modifier = Modifier.size(18.dp),
                    )
                }
                Column(Modifier.weight(1f)) {
                    Text(
                        text = credentialDisplayName(creds),
                        style = MaterialTheme.typography.titleSmall,
                        color = cs.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = creds.url,
                        style =
                            MaterialTheme.typography.bodySmall.copy(
                                fontFamily = FontFamily.Monospace,
                                fontSize = 11.sp,
                                lineHeight = 15.sp,
                            ),
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            if (stats != null) {
                val labels = cloudStatsLabels(stats, visitedRegionCount)
                Spacer(Modifier.height(10.dp))
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    StatBadge(icon = Icons.AutoMirrored.Rounded.ShowChart, text = labels[0], tint = extra.sky)
                    StatBadge(icon = Icons.Rounded.Layers, text = labels[1], tint = extra.emerald)
                    StatBadge(icon = Icons.Rounded.Public, text = labels[2], tint = extra.indigo)
                }
            }
            if (lastSyncedAtMillis != null) {
                Spacer(Modifier.height(8.dp))
                Text(
                    text = "上次同步：${Formatters.dateTime(lastSyncedAtMillis)}",
                    style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal),
                    color = cs.onSurfaceVariant.copy(alpha = 0.82f),
                )
            }
        }
    }
}

@Composable
private fun StatBadge(
    icon: ImageVector,
    text: String,
    tint: Color,
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(15.dp))
        Spacer(Modifier.width(4.dp))
        Text(
            text = text,
            style =
                MaterialTheme.typography.labelSmall.copy(
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.Medium,
                ),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
        )
    }
}

@Composable
private fun FindMyCard(
    connected: Boolean,
    enabled: Boolean?,
    bundle: FindMyKeyBundle?,
    busy: Boolean,
    message: String?,
    onRead: () -> Unit,
    onGenerate: () -> Unit,
    onRequestWrite: () -> Unit,
    onExport: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(16.dp),
    ) {
        SectionTitle(
            icon = Icons.Rounded.Radar,
            title = "Apple Find My 离线定位",
            tint = extra.sky,
            trailing = {
                when (enabled) {
                    true -> {
                        StatusPill(
                            text = "已启用",
                            color = extra.emerald,
                            container = extra.emerald.copy(alpha = 0.15f),
                        )
                    }

                    false -> {
                        StatusPill(
                            text = "未配置",
                            color = cs.onSurfaceVariant,
                            container = cs.onSurfaceVariant.copy(alpha = 0.13f),
                        )
                    }

                    null -> {
                        Unit
                    }
                }
            },
        )
        Spacer(Modifier.height(12.dp))

        if (bundle != null) {
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
                color = cs.surfaceContainerHighest.copy(alpha = 0.42f),
                border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.35f)),
            ) {
                Column(Modifier.fillMaxWidth().padding(12.dp)) {
                    Text(
                        text = formatPublicKeyPreview(bundle.publicKey),
                        style =
                            MaterialTheme.typography.bodySmall.copy(
                                fontFamily = FontFamily.Monospace,
                                fontSize = 12.sp,
                                lineHeight = 17.sp,
                            ),
                        color = cs.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Spacer(Modifier.height(2.dp))
                    Text(
                        text = "Epoch: ${formatFindMyEpoch(bundle.epochDateMs)}",
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal),
                        color = cs.onSurfaceVariant,
                    )
                }
            }
            Spacer(Modifier.height(12.dp))
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CompactToolButton(
                text = "读取",
                icon = Icons.Rounded.FileDownload,
                enabled = connected && !busy,
                onClick = onRead,
                modifier = Modifier.weight(1f),
            )
            CompactToolButton(
                text = "新密钥",
                icon = Icons.Rounded.Key,
                enabled = !busy,
                onClick = onGenerate,
                modifier = Modifier.weight(1f),
            )
            CompactToolButton(
                text = "写入",
                icon = Icons.Rounded.FileUpload,
                enabled = connected && bundle != null && !busy,
                onClick = onRequestWrite,
                primary = true,
                modifier = Modifier.weight(1f),
            )
        }

        if (bundle != null) {
            Spacer(Modifier.height(10.dp))
            OutlineActionButton(
                text = "导出 JSON 密钥备份",
                onClick = onExport,
                modifier = Modifier.fillMaxWidth(),
                icon = Icons.Rounded.IosShare,
                contentColor = extra.emerald,
                height = 44,
            )
        }

        if (message != null) {
            Spacer(Modifier.height(10.dp))
            Text(
                text = message,
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun CompactToolButton(
    text: String,
    icon: ImageVector,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    primary: Boolean = false,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val content: @Composable () -> Unit = {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp))
            Spacer(Modifier.width(4.dp))
            Text(
                text = text,
                style = MaterialTheme.typography.labelMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
    if (primary) {
        Button(
            onClick = onClick,
            enabled = enabled,
            modifier = modifier.height(44.dp),
            shape = RoundedCornerShape(15.dp),
            colors =
                ButtonDefaults.buttonColors(
                    containerColor = extra.sky,
                    contentColor = cs.onSecondary,
                    disabledContainerColor = extra.sky.copy(alpha = 0.25f),
                    disabledContentColor = cs.onSecondary.copy(alpha = 0.55f),
                ),
            contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
        ) {
            content()
        }
    } else {
        OutlinedButton(
            onClick = onClick,
            enabled = enabled,
            modifier = modifier.height(44.dp),
            shape = RoundedCornerShape(15.dp),
            colors = ButtonDefaults.outlinedButtonColors(contentColor = cs.onSurface),
            border =
                BorderStroke(
                    1.dp,
                    cs.outlineVariant.copy(alpha = if (enabled) 0.9f else 0.35f),
                ),
            contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
        ) {
            content()
        }
    }
}

@Composable
private fun ConsoleLogsCard(
    logs: List<BleLogEntry>,
    onClear: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val visible = remember(logs) { recentLogs(logs) }

    SectionCard(
        modifier = modifier,
        contentPadding = PaddingValues(16.dp),
    ) {
        SectionTitle(
            icon = Icons.Rounded.Terminal,
            title = "蓝牙通信日志 (${logs.size})",
            tint = extra.indigo,
            trailing = {
                PlainTextButton(
                    text = "清空",
                    onClick = onClear,
                    enabled = logs.isNotEmpty(),
                    color = cs.onSurfaceVariant,
                )
            },
        )
        Spacer(Modifier.height(8.dp))

        if (logs.isEmpty()) {
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
                color = cs.surfaceContainerHighest.copy(alpha = 0.34f),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        Icons.Rounded.Terminal,
                        contentDescription = null,
                        tint = cs.onSurfaceVariant.copy(alpha = 0.55f),
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        text = "暂无日志",
                        style = MaterialTheme.typography.bodySmall,
                        color = cs.onSurfaceVariant,
                    )
                }
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                visible.forEach { item ->
                    key(item.id) { ConsoleLogRow(item) }
                }
            }
        }
    }
}

@Composable
private fun ConsoleLogRow(item: BleLogEntry) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val messageColor =
        when (item.level) {
            BleLogLevel.INFO -> cs.onSurface
            BleLogLevel.OK -> extra.emerald
            BleLogLevel.WARN -> extra.amber
            BleLogLevel.ERROR -> extra.rose
        }
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Text(
            text = formatLogTime(item.time),
            style =
                MaterialTheme.typography.labelSmall.copy(
                    fontFamily = FontFamily.Monospace,
                    fontSize = 10.sp,
                    lineHeight = 15.sp,
                    fontWeight = FontWeight.Normal,
                ),
            color = cs.onSurfaceVariant.copy(alpha = 0.65f),
            maxLines = 1,
        )
        Text(
            text = "${logLevelPrefix(item.level)} ${item.message}",
            modifier = Modifier.weight(1f),
            style =
                MaterialTheme.typography.bodySmall.copy(
                    fontFamily = FontFamily.Monospace,
                    fontSize = 11.sp,
                    lineHeight = 16.sp,
                ),
            color = messageColor,
        )
    }
}

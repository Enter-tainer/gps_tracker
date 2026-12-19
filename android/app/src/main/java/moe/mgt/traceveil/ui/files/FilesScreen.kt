package moe.mgt.traceveil.ui.files

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.DeleteOutline
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import moe.mgt.traceveil.AppContainer
import moe.mgt.traceveil.core.ble.DeviceFileEntry
import moe.mgt.traceveil.core.ble.TransferProgress
import moe.mgt.traceveil.core.track.LocalTrackStore
import moe.mgt.traceveil.core.track.StoredTrackCloudRecord
import moe.mgt.traceveil.core.track.StoredTrackRecord
import moe.mgt.traceveil.core.track.TrackCodec
import moe.mgt.traceveil.ui.components.AppBackdrop
import moe.mgt.traceveil.ui.components.BannerMessage
import moe.mgt.traceveil.ui.components.ConnectionPill
import moe.mgt.traceveil.ui.components.ScreenHeader
import moe.mgt.traceveil.ui.components.TraceSegmentedControl
import moe.mgt.traceveil.ui.components.TransferProgressBanner
import moe.mgt.traceveil.ui.theme.LocalTraceExtra
import java.io.File

/** Bookkeeping for the directory listing coroutine (generation token + cancellable job). */
private class DirectorySession {
    var generation: Int = 0
    var job: Job? = null
}

/**
 * 「同步」 tab — 同步与轨迹 (iOS `FilesView`).
 *
 * Two sources behind a segmented control:
 *  - 「设备 Flash」: browse the tracker SD card over BLE, download GPX/GPZ/GPSL0 files into the
 *    offline library, delete device files (with confirmation) and refresh the directory.
 *  - 「本机离线 (N)」: the downloaded track library, with a cloud batch-ingest bar, animated mini
 *    map previews (tap to replay in Explore), stats, export/share via FileProvider and cache
 *    deletion (with confirmation).
 *
 * Banners (download progress → cloud ingest stage → success → error) sit under the segmented
 * control and stay pinned while the active pane scrolls; both panes are single LazyColumns with no
 * nested scrolling. System bar insets are handled by the host shell; this screen only keeps 24dp
 * of bottom content padding.
 */
@Composable
fun FilesScreen(
    container: AppContainer,
    onOpenDevicePicker: () -> Unit,
    onPreviewInExplore: (StoredTrackRecord) -> Unit,
    modifier: Modifier = Modifier,
) {
    val ble = container.ble
    val trackStore = container.trackStore
    val cloudAuth = container.cloudAuth
    val cloudSync = container.cloudSync
    val appContext = LocalContext.current.applicationContext
    val uiScope = rememberCoroutineScope()
    // Unstructured operations (downloads, ingestion, export, deletion) survive tab switches.
    val opScope = FilesOperations.scope
    val haptics = LocalHapticFeedback.current

    val phase by ble.phase.collectAsStateWithLifecycle()
    val downloadProgress by ble.activeDownloadProgress.collectAsStateWithLifecycle()
    val tracks by trackStore.tracks.collectAsStateWithLifecycle()
    val cloudState by cloudSync.state.collectAsStateWithLifecycle()
    val authState by cloudAuth.state.collectAsStateWithLifecycle()
    val styleChoice by container.settings.mapStyle.collectAsStateWithLifecycle()

    val isConnected = phase.isConnected
    val isSignedIn = authState.isSignedIn

    // ---- Screen state ---------------------------------------------------------------------------
    var selectedTab by rememberSaveable { mutableIntStateOf(FILES_TAB_DEVICE) }
    var currentPath by rememberSaveable { mutableStateOf("/") }
    var entries by remember { mutableStateOf<List<DeviceFileEntry>>(emptyList()) }
    var isLoadingDir by remember { mutableStateOf(false) }
    var directoryLoadFailed by remember { mutableStateOf(false) }
    // One-shot feedback stays transient: it must not reappear after process recreation/tab restore.
    var statusBanner by remember { mutableStateOf<String?>(null) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    var downloadingPath by remember { mutableStateOf<String?>(null) }
    var deletingPath by remember { mutableStateOf<String?>(null) }
    var exportingGpxId by remember { mutableStateOf<String?>(null) }
    var batchIngesting by remember { mutableStateOf(false) }
    var pendingDeviceDeletion by remember { mutableStateOf<DeviceFileEntry?>(null) }
    var pendingLocalDeletion by remember { mutableStateOf<StoredTrackRecord?>(null) }
    val dirSession = remember { DirectorySession() }

    // ---- Device Flash actions -------------------------------------------------------------------
    fun refreshDirectory(path: String) {
        if (isLoadingDir || dirSession.job?.isActive == true) return
        isLoadingDir = true
        directoryLoadFailed = false
        errorMessage = null
        val generation = ++dirSession.generation
        dirSession.job =
            uiScope.launch {
                try {
                    val list = ble.listDirectory(path)
                    if (generation == dirSession.generation && ble.phase.value.isConnected) {
                        currentPath = path
                        entries = list
                        directoryLoadFailed = false
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (generation == dirSession.generation) {
                        errorMessage = e.message ?: e.toString()
                        directoryLoadFailed = entries.isEmpty()
                    }
                } finally {
                    if (generation == dirSession.generation) {
                        isLoadingDir = false
                    }
                }
            }
    }

    // Auto-load the directory on first entering the screen while connected and whenever the
    // tracker (re)connects with an empty listing; drop stale state when it disconnects.
    LaunchedEffect(isConnected) {
        if (isConnected) {
            if (entries.isEmpty() && !isLoadingDir) refreshDirectory(currentPath)
        } else {
            dirSession.generation++
            dirSession.job?.cancel()
            dirSession.job = null
            if (isLoadingDir) isLoadingDir = false
            directoryLoadFailed = false
            if (entries.isNotEmpty()) entries = emptyList()
            if (currentPath != "/") currentPath = "/"
        }
    }

    fun downloadEntry(entry: DeviceFileEntry) {
        if (downloadingPath != null || ble.activeDownloadProgress.value != null || deletingPath != null) return
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        errorMessage = null
        statusBanner = null
        downloadingPath = entry.path
        opScope.launch {
            try {
                val data = ble.downloadFile(entry.path)
                val saved = trackStore.saveDownloaded(entry.name, data)
                haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                statusBanner = trackDownloadedMessage(saved)
                selectedTab = FILES_TAB_LOCAL
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                haptics.performHapticFeedback(HapticFeedbackType.Reject)
                errorMessage = downloadFailureMessage(e.message ?: e.toString())
            } finally {
                downloadingPath = null
            }
        }
    }

    fun deleteDeviceEntry(entry: DeviceFileEntry) {
        if (deletingPath != null) return
        deletingPath = entry.path
        opScope.launch {
            try {
                ble.deleteFile(entry.path)
                entries = entries.filterNot { it.id == entry.id }
                haptics.performHapticFeedback(HapticFeedbackType.Confirm)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                haptics.performHapticFeedback(HapticFeedbackType.Reject)
                errorMessage = e.message ?: e.toString()
            } finally {
                deletingPath = null
            }
        }
    }

    // ---- Local tracks actions -------------------------------------------------------------------
    fun ingestRecord(rec: StoredTrackRecord) {
        if (batchIngesting ||
            cloudSync.state.value.ingestingRecordIds
                .isNotEmpty()
        ) {
            return
        }
        if (!cloudAuth.isSignedIn) {
            statusBanner = null
            haptics.performHapticFeedback(HapticFeedbackType.Reject)
            errorMessage = FILES_NOT_SIGNED_IN_MESSAGE
            return
        }
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        errorMessage = null
        statusBanner = null
        opScope.launch {
            try {
                val uploaded =
                    cloudSync.ingestLocalTrack(
                        record = StoredTrackCloudRecord(rec),
                        trackStore = trackStore.asCloudTrackStore(),
                    )
                haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                statusBanner = trackIngestedMessage(uploaded)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                haptics.performHapticFeedback(HapticFeedbackType.Reject)
                errorMessage = ingestFailureMessage(e.message ?: e.toString())
            }
        }
    }

    fun ingestAllPending() {
        if (batchIngesting ||
            cloudSync.state.value.ingestingRecordIds
                .isNotEmpty()
        ) {
            return
        }
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        errorMessage = null
        statusBanner = null
        batchIngesting = true
        opScope.launch {
            try {
                val result = cloudSync.ingestAllPending(trackStore.asCloudTrackStore())
                val feedback = batchIngestFeedback(result)
                if (feedback.isError) {
                    haptics.performHapticFeedback(HapticFeedbackType.Reject)
                    errorMessage = feedback.message
                } else {
                    haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                    statusBanner = feedback.message
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                haptics.performHapticFeedback(HapticFeedbackType.Reject)
                errorMessage = ingestFailureMessage(e.message ?: e.toString())
            } finally {
                batchIngesting = false
            }
        }
    }

    fun exportGpx(rec: StoredTrackRecord) {
        if (exportingGpxId != null) return
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        errorMessage = null
        exportingGpxId = rec.id.toString()
        opScope.launch {
            try {
                val canonicalGpx =
                    trackStore.gpxFile(rec)
                        ?: File(trackStore.directoryFor(rec), LocalTrackStore.GPX_FILENAME)
                val existing = canonicalGpx.takeIf { it.isFile && it.length() > 0L }
                val file =
                    existing ?: run {
                        val points = trackStore.loadFullPoints(rec)
                        if (points.isEmpty()) throw IllegalStateException("该轨迹没有可导出的 GPX 数据")
                        withContext(Dispatchers.IO) {
                            canonicalGpx.parentFile?.mkdirs()
                            canonicalGpx.writeText(
                                TrackCodec.toGpxString(points, rec.displayTitle),
                                Charsets.UTF_8,
                            )
                        }
                        canonicalGpx
                    }
                TrackShare.shareGpx(appContext, rec, file)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                haptics.performHapticFeedback(HapticFeedbackType.Reject)
                errorMessage = exportFailureMessage(e.message ?: e.toString())
            } finally {
                exportingGpxId = null
            }
        }
    }

    fun exportRaw(rec: StoredTrackRecord) {
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        errorMessage = null
        try {
            TrackShare.shareRaw(appContext, rec, trackStore.rawFile(rec))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            haptics.performHapticFeedback(HapticFeedbackType.Reject)
            errorMessage = exportFailureMessage(e.message ?: e.toString())
        }
    }

    fun deleteLocalRecord(rec: StoredTrackRecord) {
        opScope.launch {
            try {
                trackStore.delete(rec)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                errorMessage = deleteFailureMessage(e.message ?: e.toString())
            }
        }
    }

    // ---- Layout ---------------------------------------------------------------------------------
    AppBackdrop(modifier = modifier.fillMaxSize()) {
        Column(modifier = Modifier.fillMaxSize()) {
            ScreenHeader(
                title = "同步与轨迹",
                trailing = {
                    ConnectionPill(
                        phase = phase,
                        onClick = onOpenDevicePicker,
                    )
                },
            )
            TraceSegmentedControl(
                options = listOf("设备 Flash", "本机离线 (${tracks.size})"),
                selectedIndex = selectedTab,
                onSelect = { selectedTab = it },
                modifier =
                    Modifier
                        .padding(horizontal = 16.dp)
                        .padding(top = 2.dp, bottom = 6.dp),
            )

            // Banners keep the exact priority of iOS FilesView: download → ingest stage → success → error.
            Column(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp),
            ) {
                AnimatedBannerSlot(downloadProgress) { progress ->
                    Box(Modifier.padding(bottom = 8.dp)) {
                        TransferProgressBanner(
                            progress = progress,
                            onAbort = { ble.abortDownload() },
                        )
                    }
                }
                AnimatedBannerSlot(cloudState.activeIngestStage) { stage ->
                    Box(Modifier.padding(bottom = 8.dp)) {
                        CloudIngestStageBanner(stage = stage)
                    }
                }
                AnimatedBannerSlot(statusBanner) { message ->
                    Box(Modifier.padding(bottom = 8.dp)) {
                        BannerMessage(
                            text = message,
                            isSuccess = true,
                            onDismiss = { statusBanner = null },
                        )
                    }
                }
                AnimatedBannerSlot(errorMessage) { message ->
                    Box(Modifier.padding(bottom = 8.dp)) {
                        BannerMessage(
                            text = message,
                            isError = true,
                            onDismiss = { errorMessage = null },
                        )
                    }
                }
            }

            Crossfade(
                targetState = selectedTab,
                modifier =
                    Modifier
                        .weight(1f)
                        .fillMaxWidth(),
                animationSpec = tween(durationMillis = 220),
                label = "filesSourceTab",
            ) { tab ->
                when (tab) {
                    FILES_TAB_LOCAL -> {
                        LocalTracksPane(
                            tracks = tracks,
                            isSignedIn = isSignedIn,
                            ingestingRecordIds = cloudState.ingestingRecordIds,
                            batchIngesting = batchIngesting,
                            gpxExportingId = exportingGpxId,
                            styleChoice = styleChoice,
                            onBrowseDevice = { selectedTab = FILES_TAB_DEVICE },
                            onPreviewInExplore = { rec ->
                                haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                onPreviewInExplore(rec)
                            },
                            onIngest = ::ingestRecord,
                            onIngestAll = ::ingestAllPending,
                            onExportGpx = ::exportGpx,
                            onExportRaw = ::exportRaw,
                            onDeleteRequest = { rec -> pendingLocalDeletion = rec },
                            modifier = Modifier.fillMaxSize(),
                        )
                    }

                    else -> {
                        DeviceFlashPane(
                            isConnected = isConnected,
                            currentPath = currentPath,
                            entries = entries,
                            isLoadingDir = isLoadingDir,
                            directoryLoadFailed = directoryLoadFailed,
                            isDownloadActive = downloadProgress != null || downloadingPath != null,
                            downloadingPath = downloadingPath,
                            deletingPath = deletingPath,
                            onOpenDevicePicker = onOpenDevicePicker,
                            onRefresh = ::refreshDirectory,
                            onNavigateParent = { refreshDirectory(filesParentPath(currentPath)) },
                            onOpenFolder = { entry -> refreshDirectory(entry.path) },
                            onDownload = ::downloadEntry,
                            onDeleteRequest = { entry -> pendingDeviceDeletion = entry },
                            modifier = Modifier.fillMaxSize(),
                        )
                    }
                }
            }
        }

        val deviceToDelete = pendingDeviceDeletion
        if (deviceToDelete != null) {
            DeleteConfirmDialog(
                icon = Icons.Rounded.DeleteOutline,
                title = "删除设备文件？",
                text = "将从追踪器 Flash 中永久删除「${deviceToDelete.name}」，此操作无法撤销。",
                confirmLabel = "删除",
                onConfirm = {
                    pendingDeviceDeletion = null
                    deleteDeviceEntry(deviceToDelete)
                },
                onDismiss = { pendingDeviceDeletion = null },
            )
        }
        val localToDelete = pendingLocalDeletion
        if (localToDelete != null) {
            DeleteConfirmDialog(
                icon = Icons.Rounded.DeleteOutline,
                title = "删除本机缓存？",
                text = "将删除「${localToDelete.displayTitle}」的本机原始文件与 GPX，此操作无法撤销。",
                confirmLabel = "删除",
                onConfirm = {
                    pendingLocalDeletion = null
                    deleteLocalRecord(localToDelete)
                },
                onDismiss = { pendingLocalDeletion = null },
            )
        }
    }
}

/**
 * Collapsing banner slot that keeps rendering the last non-null value while its exit animation
 * runs, so a dismissed banner slides shut instead of vanishing abruptly.
 */
@Composable
private fun <T : Any> AnimatedBannerSlot(
    value: T?,
    modifier: Modifier = Modifier,
    content: @Composable (T) -> Unit,
) {
    val holder = remember { arrayOfNulls<Any>(1) }
    if (value != null) holder[0] = value
    AnimatedVisibility(
        visible = value != null,
        modifier = modifier,
        enter = fadeIn(tween(durationMillis = 180)) + expandVertically(tween(durationMillis = 240)),
        exit = fadeOut(tween(durationMillis = 140)) + shrinkVertically(tween(durationMillis = 200)),
    ) {
        @Suppress("UNCHECKED_CAST")
        val last = holder[0] as? T
        if (last != null) content(last)
    }
}

/** Sky-tinted progress strip shown while `CloudSyncStore.activeIngestStage` is non-null. */
@Composable
private fun CloudIngestStageBanner(
    stage: String,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = extra.sky.copy(alpha = 0.12f),
        border = BorderStroke(1.dp, extra.sky.copy(alpha = 0.22f)),
    ) {
        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CircularProgressIndicator(
                modifier = Modifier.size(16.dp),
                color = extra.sky,
                strokeWidth = 2.dp,
            )
            Spacer(Modifier.width(9.dp))
            AnimatedContent(
                targetState = stage,
                modifier = Modifier.weight(1f),
                transitionSpec = {
                    val enter =
                        fadeIn(tween(durationMillis = 200)) +
                            slideInVertically(tween(durationMillis = 220)) { height -> height / 2 }
                    val exit =
                        fadeOut(tween(durationMillis = 140)) +
                            slideOutVertically(tween(durationMillis = 160)) { height -> -height / 2 }
                    enter togetherWith exit
                },
                label = "cloudIngestStage",
            ) { text ->
                Text(
                    text = text,
                    style =
                        MaterialTheme.typography.bodySmall.copy(
                            fontWeight = FontWeight.Medium,
                            fontSize = 12.sp,
                            lineHeight = 16.sp,
                        ),
                    color = extra.sky,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun DeleteConfirmDialog(
    icon: ImageVector,
    title: String,
    text: String,
    confirmLabel: String,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    AlertDialog(
        onDismissRequest = onDismiss,
        icon = {
            Box(
                modifier =
                    Modifier
                        .size(48.dp)
                        .clip(CircleShape)
                        .background(extra.rose.copy(alpha = 0.13f)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = icon,
                    contentDescription = null,
                    tint = extra.rose,
                    modifier = Modifier.size(24.dp),
                )
            }
        },
        title = {
            Text(
                text = title,
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                textAlign = TextAlign.Center,
                modifier = Modifier.fillMaxWidth(),
            )
        },
        text = {
            Text(
                text = text,
                style = MaterialTheme.typography.bodyMedium,
                color = cs.onSurfaceVariant,
                textAlign = TextAlign.Center,
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = {
            Button(
                onClick = onConfirm,
                shape = RoundedCornerShape(14.dp),
                colors =
                    ButtonDefaults.buttonColors(
                        containerColor = cs.error,
                        contentColor = cs.onError,
                    ),
            ) {
                Text(confirmLabel, fontWeight = FontWeight.SemiBold)
            }
        },
        dismissButton = {
            TextButton(
                onClick = onDismiss,
                shape = RoundedCornerShape(14.dp),
            ) {
                Text("取消", color = cs.onSurfaceVariant, fontWeight = FontWeight.SemiBold)
            }
        },
        containerColor = cs.surfaceContainerHigh,
        shape = RoundedCornerShape(28.dp),
    )
}

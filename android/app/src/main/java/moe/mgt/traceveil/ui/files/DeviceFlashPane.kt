package moe.mgt.traceveil.ui.files

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ArrowUpward
import androidx.compose.material.icons.rounded.ChevronRight
import androidx.compose.material.icons.rounded.DeleteOutline
import androidx.compose.material.icons.rounded.Description
import androidx.compose.material.icons.rounded.Download
import androidx.compose.material.icons.rounded.Folder
import androidx.compose.material.icons.rounded.FolderOpen
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Route
import androidx.compose.material.icons.rounded.SdStorage
import androidx.compose.material.icons.rounded.Storage
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import moe.mgt.traceveil.core.ble.DeviceFileEntry
import moe.mgt.traceveil.ui.components.EmptyState
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.theme.LocalTraceExtra

/**
 * 「设备 Flash」 pane: browse the tracker's SD card over BLE, download tracks to the local
 * library and delete files from the device. Mirrors the device branch of iOS `FilesView`.
 */
@Composable
internal fun DeviceFlashPane(
    isConnected: Boolean,
    currentPath: String,
    entries: List<DeviceFileEntry>,
    isLoadingDir: Boolean,
    directoryLoadFailed: Boolean,
    isDownloadActive: Boolean,
    downloadingPath: String?,
    deletingPath: String?,
    onOpenDevicePicker: () -> Unit,
    onRefresh: (String) -> Unit,
    onNavigateParent: () -> Unit,
    onOpenFolder: (DeviceFileEntry) -> Unit,
    onDownload: (DeviceFileEntry) -> Unit,
    onDeleteRequest: (DeviceFileEntry) -> Unit,
    modifier: Modifier = Modifier,
) {
    AnimatedContent(
        targetState = isConnected,
        modifier = modifier.fillMaxSize(),
        transitionSpec = {
            (fadeIn(tween(durationMillis = 260, delayMillis = 40)) togetherWith fadeOut(tween(durationMillis = 160)))
        },
        label = "deviceFlashConnection",
    ) { connected ->
        if (!connected) {
            Box(
                modifier = Modifier.fillMaxSize(),
                contentAlignment = Alignment.Center,
            ) {
                EmptyState(
                    icon = Icons.Rounded.Storage,
                    title = "未连接追踪器",
                    description = "连接设备后即可浏览 Flash 轨迹并高速下载到本机离线保存",
                    actionText = "连接设备",
                    onAction = onOpenDevicePicker,
                    modifier = Modifier.padding(horizontal = 8.dp),
                )
            }
        } else {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = FilesListPadding,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                item(key = "files_path_bar", contentType = "path") {
                    DirectoryPathCard(
                        currentPath = currentPath,
                        isLoading = isLoadingDir,
                        actionsEnabled = !isDownloadActive,
                        canGoUp = currentPath != "/",
                        onGoUp = onNavigateParent,
                        onRefresh = { onRefresh(currentPath) },
                    )
                }
                if (entries.isEmpty() && isLoadingDir) {
                    item(key = "files_dir_loading", contentType = "placeholder") {
                        DirectoryLoadingPlaceholder()
                    }
                } else if (entries.isEmpty() && directoryLoadFailed) {
                    item(key = "files_dir_failed", contentType = "placeholder") {
                        DirectoryLoadFailedState(
                            enabled = !isLoadingDir,
                            onRetry = { onRefresh(currentPath) },
                        )
                    }
                } else if (entries.isEmpty()) {
                    item(key = "files_dir_empty", contentType = "placeholder") {
                        DirectoryEmptyState(
                            enabled = !isLoadingDir,
                            onRefresh = { onRefresh(currentPath) },
                        )
                    }
                } else {
                    items(
                        items = entries,
                        key = { entry -> entry.path },
                        contentType = { entry -> if (entry.isDirectory) "folder" else "file" },
                    ) { entry ->
                        if (entry.isDirectory) {
                            FolderRow(
                                name = entry.name,
                                // Browsing is paused while a transfer/delete is in flight so the
                                // listing cannot shift under the active row.
                                enabled = !isLoadingDir && !isDownloadActive && deletingPath == null,
                                onClick = { onOpenFolder(entry) },
                                modifier = Modifier.animateItem(),
                            )
                        } else {
                            val downloadingThis = downloadingPath == entry.path
                            val deletingThis = deletingPath == entry.path
                            DeviceFileRow(
                                entry = entry,
                                rowDownloading = downloadingThis,
                                downloadEnabled = !isDownloadActive && !isLoadingDir && deletingPath == null,
                                rowDeleting = deletingThis,
                                deleteEnabled = !isDownloadActive && !isLoadingDir && deletingPath == null,
                                onDownload = { onDownload(entry) },
                                onDelete = { onDeleteRequest(entry) },
                                modifier = Modifier.animateItem(),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun DirectoryPathCard(
    currentPath: String,
    isLoading: Boolean,
    actionsEnabled: Boolean,
    canGoUp: Boolean,
    onGoUp: () -> Unit,
    onRefresh: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = filesCardShape(),
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, filesCardBorder()),
    ) {
        Column(Modifier.fillMaxWidth()) {
            Row(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(start = 12.dp, end = 8.dp, top = 10.dp, bottom = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier =
                        Modifier
                            .size(36.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .background(extra.sky.copy(alpha = 0.13f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = Icons.Rounded.SdStorage,
                        contentDescription = null,
                        tint = extra.sky,
                        modifier = Modifier.size(19.dp),
                    )
                }
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        text = "设备路径",
                        style = MaterialTheme.typography.labelSmall.copy(letterSpacing = 0.5.sp),
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                    )
                    Spacer(Modifier.height(1.dp))
                    Text(
                        text = currentPath,
                        style =
                            MaterialTheme.typography.bodySmall.copy(
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.SemiBold,
                                fontSize = 12.sp,
                                lineHeight = 16.sp,
                                letterSpacing = 0.sp,
                            ),
                        color = cs.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.MiddleEllipsis,
                    )
                }
                if (canGoUp) {
                    Spacer(Modifier.width(6.dp))
                    FilesPillButton(
                        text = "返回上级",
                        onClick = onGoUp,
                        enabled = !isLoading && actionsEnabled,
                        icon = Icons.Rounded.ArrowUpward,
                        containerColor = extra.sky.copy(alpha = 0.13f),
                        contentColor = extra.sky,
                        height = 32.dp,
                        horizontalPadding = 9.dp,
                    )
                }
                Spacer(Modifier.width(4.dp))
                FilesIconButton(
                    icon = Icons.Rounded.Refresh,
                    contentDescription = if (isLoading) "正在刷新目录" else "刷新目录",
                    onClick = onRefresh,
                    enabled = !isLoading && actionsEnabled,
                    loading = isLoading,
                    tint = extra.sky,
                    containerColor = cs.surfaceContainerHigh.copy(alpha = 0.75f),
                    size = 36.dp,
                )
            }
            AnimatedVisibility(
                visible = isLoading,
                enter = fadeIn(tween(durationMillis = 120)),
                exit = fadeOut(tween(durationMillis = 200)),
            ) {
                LinearProgressIndicator(
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .height(3.dp),
                    color = extra.sky,
                    trackColor = extra.sky.copy(alpha = 0.12f),
                )
            }
        }
    }
}

@Composable
private fun FolderRow(
    name: String,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    Surface(
        onClick = onClick,
        enabled = enabled,
        modifier =
            modifier
                .fillMaxWidth()
                .alpha(if (enabled) 1f else 0.55f),
        shape = filesCardShape(),
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, filesCardBorder()),
    ) {
        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                modifier =
                    Modifier
                        .size(38.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(extra.amber.copy(alpha = 0.15f)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = Icons.Rounded.Folder,
                    contentDescription = null,
                    tint = extra.amber,
                    modifier = Modifier.size(21.dp),
                )
            }
            Spacer(Modifier.width(12.dp))
            Text(
                text = name,
                style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.SemiBold),
                color = cs.onSurface,
                maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
                modifier = Modifier.weight(1f),
            )
            Spacer(Modifier.width(8.dp))
            Icon(
                imageVector = Icons.Rounded.ChevronRight,
                contentDescription = null,
                tint = cs.onSurfaceVariant.copy(alpha = 0.72f),
                modifier = Modifier.size(18.dp),
            )
        }
    }
}

@Composable
private fun DeviceFileRow(
    entry: DeviceFileEntry,
    rowDownloading: Boolean,
    downloadEnabled: Boolean,
    rowDeleting: Boolean,
    deleteEnabled: Boolean,
    onDownload: () -> Unit,
    onDelete: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val isTrack = isTrackFileName(entry.name)
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = filesCardShape(),
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, filesCardBorder()),
    ) {
        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(start = 12.dp, end = 5.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                modifier =
                    Modifier
                        .size(38.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(extra.sky.copy(alpha = 0.13f)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = if (isTrack) Icons.Rounded.Route else Icons.Rounded.Description,
                    contentDescription = null,
                    tint = extra.sky,
                    modifier = Modifier.size(20.dp),
                )
            }
            Spacer(Modifier.width(10.dp))
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = entry.name,
                    style =
                        MaterialTheme.typography.bodySmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.Bold,
                            fontSize = 13.sp,
                            lineHeight = 17.sp,
                            letterSpacing = 0.sp,
                        ),
                    color = cs.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.MiddleEllipsis,
                )
                val size = entry.size
                if (size != null) {
                    Spacer(Modifier.height(2.dp))
                    Text(
                        text = Formatters.bytes(size.toLong() and 0xFFFF_FFFFL),
                        style =
                            MaterialTheme.typography.labelSmall.copy(
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.Medium,
                                fontSize = 11.sp,
                                lineHeight = 14.sp,
                                letterSpacing = 0.sp,
                            ),
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                    )
                }
            }
            Spacer(Modifier.width(6.dp))
            FilesPillButton(
                text = if (rowDownloading) "下载中" else "下载",
                onClick = onDownload,
                icon = if (rowDownloading) null else Icons.Rounded.Download,
                loading = rowDownloading,
                enabled = downloadEnabled || rowDownloading,
                containerColor = cs.secondary,
                contentColor = cs.onSecondary,
                height = 34.dp,
                horizontalPadding = 10.dp,
            )
            Spacer(Modifier.width(1.dp))
            FilesIconButton(
                icon = Icons.Rounded.DeleteOutline,
                contentDescription = "删除 ${entry.name}",
                onClick = onDelete,
                enabled = deleteEnabled || rowDeleting,
                loading = rowDeleting,
                tint = extra.rose,
                containerColor = Color.Transparent,
                size = 34.dp,
            )
        }
    }
}

@Composable
private fun DirectoryLoadingPlaceholder(modifier: Modifier = Modifier) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val transition = rememberInfiniteTransition(label = "directoryLoading")
    val pulse by transition.animateFloat(
        initialValue = 0.32f,
        targetValue = 0.82f,
        animationSpec =
            infiniteRepeatable(
                animation = tween(durationMillis = 720, easing = FastOutSlowInEasing),
                repeatMode = RepeatMode.Reverse,
            ),
        label = "directoryLoadingPulse",
    )
    Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 4.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CircularProgressIndicator(
                modifier = Modifier.size(16.dp),
                color = extra.sky,
                strokeWidth = 2.dp,
            )
            Spacer(Modifier.width(8.dp))
            Text(
                text = "正在读取目录…",
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant,
            )
        }
        repeat(3) { index ->
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = filesCardShape(),
                color = cs.surfaceContainerLow,
                border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.3f)),
            ) {
                Row(
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 12.dp, vertical = 13.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(
                        modifier =
                            Modifier
                                .size(38.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(cs.onSurface.copy(alpha = pulse * 0.08f)),
                    )
                    Spacer(Modifier.width(12.dp))
                    Box(
                        modifier =
                            Modifier
                                .weight(if (index == 1) 0.5f else 0.62f)
                                .height(11.dp)
                                .clip(RoundedCornerShape(6.dp))
                                .background(cs.onSurface.copy(alpha = pulse * 0.10f)),
                    )
                }
            }
        }
    }
}

@Composable
private fun DirectoryEmptyState(
    enabled: Boolean,
    onRefresh: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 26.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            modifier =
                Modifier
                    .size(68.dp)
                    .clip(CircleShape)
                    .background(extra.amber.copy(alpha = 0.11f))
                    .border(1.dp, extra.amber.copy(alpha = 0.22f), CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                imageVector = Icons.Rounded.FolderOpen,
                contentDescription = null,
                tint = extra.amber,
                modifier = Modifier.size(30.dp),
            )
        }
        Spacer(Modifier.height(14.dp))
        Text(
            text = "目录为空",
            style = MaterialTheme.typography.titleMedium,
            color = cs.onSurface,
        )
        Spacer(Modifier.height(4.dp))
        Text(
            text = "此目录下没有文件或子文件夹",
            style = MaterialTheme.typography.bodySmall,
            color = cs.onSurfaceVariant,
        )
        Spacer(Modifier.height(12.dp))
        FilesPillButton(
            text = "重新扫描",
            onClick = onRefresh,
            enabled = enabled,
            icon = Icons.Rounded.Refresh,
            containerColor = cs.surfaceContainerHigh,
            contentColor = cs.onSurface,
            height = 36.dp,
            horizontalPadding = 14.dp,
        )
    }
}

@Composable
private fun DirectoryLoadFailedState(
    enabled: Boolean,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 26.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            modifier =
                Modifier
                    .size(68.dp)
                    .clip(CircleShape)
                    .background(extra.rose.copy(alpha = 0.11f))
                    .border(1.dp, extra.rose.copy(alpha = 0.22f), CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                imageVector = Icons.Rounded.SdStorage,
                contentDescription = null,
                tint = extra.rose,
                modifier = Modifier.size(30.dp),
            )
        }
        Spacer(Modifier.height(14.dp))
        Text(
            text = "无法读取目录",
            style = MaterialTheme.typography.titleMedium,
            color = cs.onSurface,
        )
        Spacer(Modifier.height(4.dp))
        Text(
            text = "请确认追踪器连接正常后重试",
            style = MaterialTheme.typography.bodySmall,
            color = cs.onSurfaceVariant,
        )
        Spacer(Modifier.height(12.dp))
        FilesPillButton(
            text = "重试",
            onClick = onRetry,
            enabled = enabled,
            icon = Icons.Rounded.Refresh,
            containerColor = cs.surfaceContainerHigh,
            contentColor = cs.onSurface,
            height = 36.dp,
            horizontalPadding = 16.dp,
        )
    }
}

package moe.mgt.traceveil.ui.files

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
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
import androidx.compose.material.icons.automirrored.rounded.AltRoute
import androidx.compose.material.icons.rounded.AccessTime
import androidx.compose.material.icons.rounded.CloudDone
import androidx.compose.material.icons.rounded.CloudOff
import androidx.compose.material.icons.rounded.CloudSync
import androidx.compose.material.icons.rounded.CloudUpload
import androidx.compose.material.icons.rounded.DeleteOutline
import androidx.compose.material.icons.rounded.Description
import androidx.compose.material.icons.rounded.Inbox
import androidx.compose.material.icons.rounded.IosShare
import androidx.compose.material.icons.rounded.MoreHoriz
import androidx.compose.material.icons.rounded.Timeline
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.MenuDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import moe.mgt.traceveil.core.track.StoredTrackRecord
import moe.mgt.traceveil.core.track.TrackStats
import moe.mgt.traceveil.ui.components.EmptyState
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.components.PrimaryActionButton
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import moe.mgt.traceveil.ui.theme.LocalTraceExtra

/**
 * 「本机离线」 pane: local track library with cloud ingestion batch bar, per-track stats,
 * animated mini map previews, export / share and cache deletion. Mirrors the local branch of
 * iOS `FilesView`.
 */
@Composable
internal fun LocalTracksPane(
    tracks: List<StoredTrackRecord>,
    isSignedIn: Boolean,
    ingestingRecordIds: Set<String>,
    batchIngesting: Boolean,
    gpxExportingId: String?,
    styleChoice: MapStyleChoice,
    onBrowseDevice: () -> Unit,
    onPreviewInExplore: (StoredTrackRecord) -> Unit,
    onIngest: (StoredTrackRecord) -> Unit,
    onIngestAll: () -> Unit,
    onExportGpx: (StoredTrackRecord) -> Unit,
    onExportRaw: (StoredTrackRecord) -> Unit,
    onDeleteRequest: (StoredTrackRecord) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (tracks.isEmpty()) {
        Box(
            modifier = modifier.fillMaxSize(),
            contentAlignment = Alignment.Center,
        ) {
            EmptyState(
                icon = Icons.Rounded.Inbox,
                title = "暂无本机离线轨迹",
                description = "从「设备 Flash」下载轨迹后，会自动解码并生成 GPX 保存在本机（亦可在系统「文件」App 中访问）",
                actionText = "浏览设备 Flash",
                onAction = onBrowseDevice,
                modifier = Modifier.padding(horizontal = 8.dp),
            )
        }
        return
    }
    val pendingCount = remember(tracks) { pendingLocalCount(tracks) }
    val anyIngesting = ingestingRecordIds.isNotEmpty()
    val anyExportingGpx = gpxExportingId != null
    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = FilesListPadding,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (pendingCount > 0) {
            item(key = "cloud_batch_bar", contentType = "batch") {
                CloudBatchBar(
                    pendingCount = pendingCount,
                    isSignedIn = isSignedIn,
                    anyIngesting = anyIngesting,
                    batchIngesting = batchIngesting,
                    onIngestAll = onIngestAll,
                    modifier = Modifier.animateItem(),
                )
            }
        }
        items(
            items = tracks,
            key = { rec -> rec.id.toString() },
            contentType = { "track_card" },
        ) { rec ->
            TrackCard(
                rec = rec,
                isIngesting = ingestingRecordIds.contains(trackCloudRecordId(rec)),
                anyIngesting = anyIngesting,
                isExportingGpx = gpxExportingId == rec.id.toString(),
                exportEnabled = !anyExportingGpx,
                styleChoice = styleChoice,
                onPreviewInExplore = { onPreviewInExplore(rec) },
                onIngest = { onIngest(rec) },
                onExportGpx = { onExportGpx(rec) },
                onExportRaw = { onExportRaw(rec) },
                onDeleteRequest = { onDeleteRequest(rec) },
                modifier = Modifier.animateItem(),
            )
        }
    }
}

@Composable
private fun CloudBatchBar(
    pendingCount: Int,
    isSignedIn: Boolean,
    anyIngesting: Boolean,
    batchIngesting: Boolean,
    onIngestAll: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val tint = if (isSignedIn) extra.sky else cs.onSurfaceVariant
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = filesCardShape(),
        color = cs.surfaceContainerLow,
        border =
            BorderStroke(
                1.dp,
                if (isSignedIn) extra.sky.copy(alpha = 0.30f) else filesCardBorder(),
            ),
    ) {
        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 13.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                modifier =
                    Modifier
                        .size(38.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(tint.copy(alpha = 0.13f)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = if (isSignedIn) Icons.Rounded.CloudUpload else Icons.Rounded.CloudOff,
                    contentDescription = null,
                    tint = tint,
                    modifier = Modifier.size(20.dp),
                )
            }
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    text = if (isSignedIn) "有 $pendingCount 条本地轨迹尚未入库" else "登录云端即可一键入库",
                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
                    color = cs.onSurface,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Spacer(Modifier.height(2.dp))
                Text(
                    text =
                        if (isSignedIn) {
                            "本机 Rust 自动完成 GPSL0 压缩、迷雾合并与行政区匹配"
                        } else {
                            "请前往「工具」页使用 Cloudflare Access 登录"
                        },
                    style = MaterialTheme.typography.bodySmall.copy(fontSize = 11.sp, lineHeight = 15.sp),
                    color = cs.onSurfaceVariant,
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (isSignedIn) {
                Spacer(Modifier.width(8.dp))
                FilesPillButton(
                    text = if (batchIngesting) "入库中" else "全部入库",
                    onClick = onIngestAll,
                    loading = batchIngesting,
                    enabled = !anyIngesting && !batchIngesting,
                    containerColor = cs.secondary,
                    contentColor = cs.onSecondary,
                    height = 36.dp,
                    horizontalPadding = 14.dp,
                )
            }
        }
    }
}

@Composable
private fun TrackCard(
    rec: StoredTrackRecord,
    isIngesting: Boolean,
    anyIngesting: Boolean,
    isExportingGpx: Boolean,
    exportEnabled: Boolean,
    styleChoice: MapStyleChoice,
    onPreviewInExplore: () -> Unit,
    onIngest: () -> Unit,
    onExportGpx: () -> Unit,
    onExportRaw: () -> Unit,
    onDeleteRequest: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    var menuExpanded by remember { mutableStateOf(false) }
    SectionCard(
        modifier = modifier,
        contentPadding = PaddingValues(14.dp),
        containerColor = cs.surfaceContainerLow,
        borderColor = filesCardBorder(),
    ) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            // ---- Title row: monospaced title, badges, metadata, overflow menu ----------------
            Row(modifier = Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
                Column(Modifier.weight(1f)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                    ) {
                        Text(
                            text = rec.displayTitle,
                            style =
                                MaterialTheme.typography.titleSmall.copy(
                                    fontFamily = FontFamily.Monospace,
                                    fontWeight = FontWeight.Bold,
                                    fontSize = 15.sp,
                                    lineHeight = 20.sp,
                                    letterSpacing = (-0.2).sp,
                                ),
                            color = cs.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.MiddleEllipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (rec.isCompressedSource) {
                            FilesTag(text = "GPSL0", color = extra.indigo, fontWeight = FontWeight.Bold)
                        }
                        if (rec.isUploaded) {
                            FilesTag(text = "已入库", color = extra.emerald, icon = Icons.Rounded.CloudDone)
                        }
                    }
                    Spacer(Modifier.height(3.dp))
                    Text(
                        text = trackDownloadedLine(rec),
                        style = MaterialTheme.typography.bodySmall.copy(fontSize = 11.sp, lineHeight = 15.sp),
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Spacer(Modifier.width(4.dp))
                Box {
                    FilesIconButton(
                        icon = Icons.Rounded.MoreHoriz,
                        contentDescription = "轨迹 ${rec.displayTitle} 的更多操作",
                        onClick = { menuExpanded = true },
                        tint = cs.onSurfaceVariant,
                        containerColor = cs.surfaceContainerHigh.copy(alpha = 0.62f),
                        size = 34.dp,
                    )
                    DropdownMenu(
                        expanded = menuExpanded,
                        onDismissRequest = { menuExpanded = false },
                    ) {
                        DropdownMenuItem(
                            text = { Text("导出 / 分享 GPX", style = MaterialTheme.typography.bodyMedium) },
                            leadingIcon = {
                                Icon(Icons.Rounded.IosShare, contentDescription = null, modifier = Modifier.size(19.dp))
                            },
                            onClick = {
                                menuExpanded = false
                                onExportGpx()
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("导出原始文件", style = MaterialTheme.typography.bodyMedium) },
                            leadingIcon = {
                                Icon(Icons.Rounded.Description, contentDescription = null, modifier = Modifier.size(19.dp))
                            },
                            onClick = {
                                menuExpanded = false
                                onExportRaw()
                            },
                        )
                        HorizontalDivider(
                            modifier = Modifier.padding(vertical = 4.dp),
                            color = cs.outlineVariant.copy(alpha = 0.5f),
                        )
                        DropdownMenuItem(
                            text = { Text("删除本机缓存", style = MaterialTheme.typography.bodyMedium) },
                            leadingIcon = {
                                Icon(Icons.Rounded.DeleteOutline, contentDescription = null, modifier = Modifier.size(19.dp))
                            },
                            colors =
                                MenuDefaults.itemColors(
                                    textColor = extra.rose,
                                    leadingIconColor = extra.rose,
                                ),
                            onClick = {
                                menuExpanded = false
                                onDeleteRequest()
                            },
                        )
                    }
                }
            }

            // ---- Mini map preview ------------------------------------------------------------
            if (rec.previewCoords.size >= 2) {
                TrackMiniMapPreview(
                    cacheId = rec.id.toString(),
                    coords = rec.previewCoords,
                    styleChoice = styleChoice,
                    onClick = onPreviewInExplore,
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .height(122.dp),
                )
            }

            // ---- Stats strip -----------------------------------------------------------------
            TrackStatsStrip(stats = rec.stats)

            // ---- Actions: ingest / re-ingest + export GPX ------------------------------------
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                PrimaryActionButton(
                    text =
                        when {
                            isIngesting -> "入库中"
                            rec.isUploaded -> "重新入库"
                            else -> "云端入库"
                        },
                    onClick = onIngest,
                    modifier = Modifier.weight(1f),
                    icon = if (rec.isUploaded) Icons.Rounded.CloudSync else Icons.Rounded.CloudUpload,
                    enabled = !anyIngesting && !isIngesting,
                    loading = isIngesting,
                    containerColor = if (rec.isUploaded) cs.tertiary else cs.secondary,
                    contentColor = if (rec.isUploaded) cs.onTertiary else cs.onSecondary,
                    height = 44,
                )
                GpxExportButton(
                    loading = isExportingGpx,
                    enabled = exportEnabled || isExportingGpx,
                    onClick = onExportGpx,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

@Composable
private fun GpxExportButton(
    loading: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val dimmed = !enabled && !loading
    val active = !dimmed
    val contentColor = if (active) extra.emerald else extra.emerald.copy(alpha = 0.42f)
    Surface(
        onClick = onClick,
        enabled = enabled && !loading,
        modifier = modifier.height(44.dp),
        shape = RoundedCornerShape(18.dp),
        color =
            extra.emerald.copy(
                alpha =
                    if (dimmed) {
                        0.06f
                    } else if (extra.isDark) {
                        0.11f
                    } else {
                        0.08f
                    },
            ),
        contentColor = contentColor,
        border = BorderStroke(1.dp, extra.emerald.copy(alpha = if (active) 0.48f else 0.24f)),
    ) {
        Row(
            modifier =
                Modifier
                    .fillMaxSize()
                    .padding(horizontal = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
        ) {
            if (loading) {
                CircularProgressIndicator(
                    modifier = Modifier.size(15.dp),
                    strokeWidth = 2.dp,
                    color = extra.emerald,
                )
            } else {
                Icon(
                    imageVector = Icons.Rounded.IosShare,
                    contentDescription = null,
                    tint = contentColor,
                    modifier = Modifier.size(16.dp),
                )
            }
            Spacer(Modifier.width(5.dp))
            Text(
                text = "导出 GPX",
                style = MaterialTheme.typography.labelLarge.copy(fontSize = 13.sp),
                color = contentColor,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun TrackStatsStrip(
    stats: TrackStats,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val background = cs.onSurface.copy(alpha = if (extra.isDark) 0.065f else 0.045f)
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(12.dp))
                .background(background)
                .padding(horizontal = 6.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        StatCell(icon = Icons.Rounded.Timeline, text = "${stats.pointCount} 点", modifier = Modifier.weight(1f))
        StatCell(
            icon = Icons.AutoMirrored.Rounded.AltRoute,
            text = Formatters.distance(stats.distanceMeters),
            modifier = Modifier.weight(1f),
        )
        StatCell(
            icon = Icons.Rounded.AccessTime,
            text = Formatters.duration(stats.durationSeconds),
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun StatCell(
    icon: ImageVector,
    text: String,
    modifier: Modifier = Modifier,
) {
    val cs = MaterialTheme.colorScheme
    Row(
        modifier = modifier,
        horizontalArrangement = Arrangement.Center,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = cs.onSurfaceVariant.copy(alpha = 0.8f),
            modifier = Modifier.size(13.dp),
        )
        Spacer(Modifier.width(4.dp))
        Text(
            text = text,
            style =
                MaterialTheme.typography.labelSmall.copy(
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.SemiBold,
                    fontSize = 11.sp,
                    letterSpacing = 0.sp,
                ),
            color = cs.onSurfaceVariant,
            maxLines = 1,
            softWrap = false,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

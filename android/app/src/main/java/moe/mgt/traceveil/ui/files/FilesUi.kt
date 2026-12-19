package moe.mgt.traceveil.ui.files

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import moe.mgt.traceveil.ui.theme.LocalTraceExtra

/**
 * Compact capsule button used on the Files screen (下载、全部入库、返回上级 …).
 * Unlike `PrimaryActionButton` it is not padded to a 52dp block, so it fits inside dense rows.
 */
@Composable
internal fun FilesPillButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    loading: Boolean = false,
    enabled: Boolean = true,
    containerColor: Color = MaterialTheme.colorScheme.secondary,
    contentColor: Color = MaterialTheme.colorScheme.onSecondary,
    height: Dp = 36.dp,
    horizontalPadding: Dp = 12.dp,
) {
    val dimmed = !enabled && !loading
    val bg = if (dimmed) containerColor.copy(alpha = containerColor.alpha * 0.42f) else containerColor
    val fg = if (dimmed) contentColor.copy(alpha = contentColor.alpha * 0.55f) else contentColor
    Box(
        modifier =
            modifier
                .height(height)
                .clip(CircleShape)
                .background(bg)
                .clickable(
                    enabled = enabled && !loading,
                    role = Role.Button,
                    onClick = onClick,
                ).padding(horizontal = horizontalPadding),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
        ) {
            if (loading) {
                CircularProgressIndicator(
                    modifier = Modifier.size(13.dp),
                    strokeWidth = 1.8.dp,
                    color = contentColor,
                    strokeCap = StrokeCap.Round,
                )
                Spacer(Modifier.width(5.dp))
            } else if (icon != null) {
                Icon(icon, contentDescription = null, tint = fg, modifier = Modifier.size(15.dp))
                Spacer(Modifier.width(4.dp))
            }
            Text(
                text = text,
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = fg,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

/** Round tonal icon action used for refresh / overflow / delete affordances. */
@Composable
internal fun FilesIconButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    tint: Color = MaterialTheme.colorScheme.onSurfaceVariant,
    containerColor: Color = MaterialTheme.colorScheme.surfaceContainerHigh.copy(alpha = 0.72f),
    loading: Boolean = false,
    size: Dp = 36.dp,
) {
    val active = enabled && !loading
    Box(
        modifier =
            modifier
                .size(size)
                .clip(CircleShape)
                .background(containerColor)
                .clickable(enabled = active, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (loading) {
            CircularProgressIndicator(
                modifier = Modifier.size(size * 0.46f),
                strokeWidth = 2.dp,
                color = tint,
                strokeCap = StrokeCap.Round,
            )
        } else {
            Icon(
                imageVector = icon,
                contentDescription = contentDescription,
                tint = if (enabled) tint else tint.copy(alpha = tint.alpha * 0.38f),
                modifier = Modifier.size(size * 0.52f),
            )
        }
    }
}

/** Tiny semantic tag for track badges (「GPSL0」 / 「已入库」). */
@Composable
internal fun FilesTag(
    text: String,
    color: Color,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    fontWeight: FontWeight = FontWeight.SemiBold,
) {
    Box(
        modifier =
            modifier
                .clip(CircleShape)
                .background(color.copy(alpha = 0.16f))
                .padding(horizontal = 6.dp, vertical = 2.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center) {
            if (icon != null) {
                Icon(icon, contentDescription = null, tint = color, modifier = Modifier.size(11.dp))
                Spacer(Modifier.width(2.dp))
            }
            Text(
                text = text,
                style =
                    MaterialTheme.typography.labelSmall.copy(
                        fontSize = 10.sp,
                        lineHeight = 12.sp,
                        fontWeight = fontWeight,
                        letterSpacing = 0.2.sp,
                    ),
                color = color,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

/** Border colour shared by the Files cards, slightly softer in dark theme. */
@Composable
internal fun filesCardBorder(): Color {
    val extra = LocalTraceExtra.current
    return MaterialTheme.colorScheme.outlineVariant.copy(alpha = if (extra.isDark) 0.34f else 0.5f)
}

/** Rounded surface used by the Files screen content cards. */
@Composable
internal fun filesCardShape(): RoundedCornerShape = RoundedCornerShape(22.dp)

/** Common outer content padding of the Files lists. */
internal val FilesListPadding =
    androidx.compose.foundation.layout.PaddingValues(
        start = 16.dp,
        end = 16.dp,
        top = 4.dp,
        bottom = 24.dp,
    )

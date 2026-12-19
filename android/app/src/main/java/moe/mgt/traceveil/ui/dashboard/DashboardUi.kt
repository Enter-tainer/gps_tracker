package moe.mgt.traceveil.ui.dashboard

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import moe.mgt.traceveil.core.ble.GpsStateKind
import moe.mgt.traceveil.ui.theme.TraceExtraColors

/** Bright accents tuned to stay legible on the deep-green connected hero in both themes. */
internal object HeroPalette {
    val Emerald = Color(0xFF6BF0C4)
    val Sky = Color(0xFF7AD8FF)
    val Amber = Color(0xFFFFCF66)
    val Indigo = Color(0xFFC2C6FF)
    val Rose = Color(0xFFFF93A6)
}

/** GPS state colours on the hero. Mirrors Theme.swift `gpsStateColor` with hero contrast. */
internal fun gpsStateHeroColor(
    state: GpsStateKind,
    extra: TraceExtraColors,
): Color =
    when (state) {
        GpsStateKind.TRACKING_FIXED -> HeroPalette.Emerald
        GpsStateKind.SEARCHING -> HeroPalette.Sky
        GpsStateKind.AGNSS_PROCESSING -> HeroPalette.Indigo
        GpsStateKind.ANALYZING_STILLNESS -> HeroPalette.Amber
        GpsStateKind.IDLE_OFF -> extra.heroMuted
        GpsStateKind.INITIALIZING -> HeroPalette.Amber
    }

// ---------------------------------------------------------------------------
// Haptics: light / success / error mapped to Compose's HapticFeedbackType
// ---------------------------------------------------------------------------

internal fun HapticFeedback.hapticLight() {
    performHapticFeedback(HapticFeedbackType.TextHandleMove)
}

internal fun HapticFeedback.hapticSuccess() {
    performHapticFeedback(HapticFeedbackType.Confirm)
}

internal fun HapticFeedback.hapticError() {
    performHapticFeedback(HapticFeedbackType.Reject)
}

/** Content colour paired with a bright brand accent (white on light-theme accents, ink on dark-theme ones). */
@Composable
internal fun contentOnEmerald(): Color = MaterialTheme.colorScheme.onPrimary

@Composable
internal fun contentOnIndigo(): Color = MaterialTheme.colorScheme.onTertiary

@Composable
internal fun contentOnSky(): Color = MaterialTheme.colorScheme.onSecondary

@Composable
internal fun contentOnAmber(): Color {
    val extra = moe.mgt.traceveil.ui.theme.LocalTraceExtra.current
    return if (extra.isDark) Color(0xFF3A2500) else Color.White
}

@Composable
internal fun contentOnRose(): Color = MaterialTheme.colorScheme.onError

// ---------------------------------------------------------------------------
// Dashboard buttons
// ---------------------------------------------------------------------------

/**
 * Prominent filled action button with an optional leading icon / busy spinner.
 * Keeps its full accent colour while loading; uses a neutral ghost surface when disabled.
 */
@Composable
internal fun FilledActionButton(
    text: String,
    onClick: () -> Unit,
    containerColor: Color,
    contentColor: Color,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    enabled: Boolean = true,
    loading: Boolean = false,
    height: Dp = 48.dp,
    fontSize: TextUnit = 14.sp,
    shape: Shape = RoundedCornerShape(16.dp),
) {
    val cs = MaterialTheme.colorScheme
    // Keep the full accent while loading (the button is not clickable then); only truly
    // disabled buttons fall back to the neutral ghost surface.
    val accentLook = enabled || loading
    val bg = if (accentLook) containerColor else cs.onSurface.copy(alpha = 0.07f)
    val fg = if (accentLook) contentColor else cs.onSurfaceVariant.copy(alpha = 0.6f)
    CompositionLocalProvider(LocalContentColor provides fg) {
        Row(
            modifier =
                modifier
                    .height(height)
                    .clip(shape)
                    .background(bg)
                    .clickable(enabled = enabled && !loading, role = androidx.compose.ui.semantics.Role.Button, onClick = onClick)
                    .padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.Center,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (loading) {
                CircularProgressIndicator(Modifier.size(16.dp), color = fg, strokeWidth = 2.dp)
                Spacer(Modifier.width(7.dp))
            } else if (icon != null) {
                Icon(icon, contentDescription = null, modifier = Modifier.size(18.dp), tint = fg)
                Spacer(Modifier.width(6.dp))
            }
            Text(
                text = text,
                color = fg,
                fontSize = fontSize,
                fontWeight = FontWeight.SemiBold,
                letterSpacing = 0.1.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/**
 * Tinted outline button. Used for preset chips, secondary actions and compact inline buttons
 * (e.g. copy coordinates / update EPO cache).
 */
@Composable
internal fun TintedOutlineButton(
    text: String,
    onClick: () -> Unit,
    tint: Color,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    enabled: Boolean = true,
    loading: Boolean = false,
    height: Dp = 42.dp,
    fontSize: TextUnit = 13.sp,
    shape: Shape = RoundedCornerShape(12.dp),
    horizontalPadding: Dp = 10.dp,
    iconSize: Dp = 16.dp,
    containerAlpha: Float = 0.08f,
    borderAlpha: Float = 0.36f,
) {
    val cs = MaterialTheme.colorScheme
    val accentLook = enabled || loading
    val fg = if (accentLook) tint else cs.onSurfaceVariant.copy(alpha = 0.55f)
    val bg = if (accentLook) tint.copy(alpha = containerAlpha) else cs.onSurface.copy(alpha = 0.04f)
    val borderColor = if (accentLook) tint.copy(alpha = borderAlpha) else cs.outlineVariant.copy(alpha = 0.4f)
    CompositionLocalProvider(LocalContentColor provides fg) {
        Row(
            modifier =
                modifier
                    .height(height)
                    .clip(shape)
                    .background(bg)
                    .border(1.dp, borderColor, shape)
                    .clickable(enabled = enabled && !loading, role = androidx.compose.ui.semantics.Role.Button, onClick = onClick)
                    .padding(horizontal = horizontalPadding),
            horizontalArrangement = Arrangement.Center,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (loading) {
                CircularProgressIndicator(Modifier.size(14.dp), color = fg, strokeWidth = 2.dp)
                Spacer(Modifier.width(5.dp))
            } else if (icon != null) {
                Icon(icon, contentDescription = null, modifier = Modifier.size(iconSize), tint = fg)
                Spacer(Modifier.width(5.dp))
            }
            Text(
                text = text,
                color = fg,
                fontSize = fontSize,
                fontWeight = FontWeight.SemiBold,
                letterSpacing = 0.1.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** Square bordered icon button used for refresh / stepper / map-like controls. */
@Composable
internal fun SquareIconButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    loading: Boolean = false,
    tint: Color = MaterialTheme.colorScheme.onSurface,
    size: Dp = 48.dp,
    shape: Shape = RoundedCornerShape(16.dp),
    background: Color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.05f),
    borderColor: Color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f),
    iconSize: Dp = 20.dp,
) {
    val cs = MaterialTheme.colorScheme
    val fg = if (enabled) tint else cs.onSurfaceVariant.copy(alpha = 0.4f)
    Box(
        modifier =
            modifier
                .size(size)
                .clip(shape)
                .background(if (enabled) background else cs.onSurface.copy(alpha = 0.025f))
                .border(1.dp, if (enabled) borderColor else cs.outlineVariant.copy(alpha = 0.28f), shape)
                .clickable(enabled = enabled && !loading, role = androidx.compose.ui.semantics.Role.Button, onClick = onClick)
                .semantics { this.contentDescription = contentDescription },
        contentAlignment = Alignment.Center,
    ) {
        if (loading) {
            CircularProgressIndicator(Modifier.size(iconSize), color = tint, strokeWidth = 2.dp)
        } else {
            Icon(icon, contentDescription = null, tint = fg, modifier = Modifier.size(iconSize))
        }
    }
}

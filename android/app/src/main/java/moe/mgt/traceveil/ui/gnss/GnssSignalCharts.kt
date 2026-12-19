package moe.mgt.traceveil.ui.gnss

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import moe.mgt.traceveil.core.ble.GpsStateKind
import moe.mgt.traceveil.core.gnss.Cn0TrendSample
import moe.mgt.traceveil.core.gnss.ConstellationId
import moe.mgt.traceveil.core.gnss.DriftStats
import moe.mgt.traceveil.core.gnss.SatRecord
import moe.mgt.traceveil.core.gnss.SectorSignal
import moe.mgt.traceveil.ui.theme.LocalTraceExtra
import moe.mgt.traceveil.ui.theme.TraceExtraColors
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sin

// MARK: - Semantic colours shared by the GNSS cards and canvases

internal fun cn0Color(
    cn0: Int?,
    extra: TraceExtraColors,
    fallback: Color,
): Color =
    when {
        cn0 == null || cn0 <= 0 -> fallback
        cn0 >= 40 -> extra.emerald
        cn0 >= 30 -> extra.amber
        else -> extra.rose
    }

internal fun gpsStateColor(
    state: GpsStateKind?,
    extra: TraceExtraColors,
    fallback: Color,
): Color =
    when (state) {
        GpsStateKind.TRACKING_FIXED -> extra.emerald
        GpsStateKind.SEARCHING -> extra.sky
        GpsStateKind.AGNSS_PROCESSING -> extra.indigo
        GpsStateKind.ANALYZING_STILLNESS -> extra.amber
        GpsStateKind.IDLE_OFF -> fallback
        GpsStateKind.INITIALIZING -> extra.amber
        null -> fallback
    }

internal fun epeColor(
    epeMeters: Double?,
    extra: TraceExtraColors,
    fallback: Color,
): Color =
    when {
        epeMeters == null -> fallback
        epeMeters <= 5.0 -> extra.emerald
        epeMeters <= 20.0 -> extra.amber
        else -> extra.rose
    }

internal fun constellationColor(constellation: ConstellationId): Color = Color(constellation.colorHex)

// MARK: - Sky plot

/**
 * Polar sky plot: elevation maps to radius (90° at the centre, 0° at the outer
 * ring), azimuth maps clockwise from north. Twelve 30° C/N0 radar sectors sit
 * underneath the concentric elevation rings.
 */
@Composable
internal fun SkyPlotCanvas(
    satellites: List<SatRecord>,
    sectors: List<SectorSignal>,
    showSectors: Boolean,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val neutral = cs.onSurfaceVariant
    val textMeasurer = rememberTextMeasurer()
    val sectorAlpha by animateFloatAsState(
        targetValue = if (showSectors) 1f else 0f,
        label = "sky_sector_radar",
    )
    val plotted =
        remember(satellites) {
            satellites
                .filter { it.elevation != null && it.azimuth != null }
                .sortedBy { sat ->
                    val tracked = (sat.cn0 ?: 0) > 0
                    when {
                        tracked && sat.inUse -> 2
                        tracked -> 1
                        else -> 0
                    }
                }
        }
    val cardinalStyle =
        TextStyle(
            fontFamily = FontFamily.SansSerif,
            fontWeight = FontWeight.Bold,
            fontSize = 12.sp,
        )
    val tickStyle =
        TextStyle(
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.Medium,
            fontSize = 9.sp,
        )
    val prnStyle =
        TextStyle(
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.SemiBold,
            fontSize = 8.5.sp,
        )

    Canvas(modifier = modifier) {
        val side = min(size.width, size.height)
        val radius = side * 0.42f
        val center = Offset(size.width / 2f, size.height / 2f)
        val hair = 1.dp.toPx()
        val innerDash = PathEffect.dashPathEffect(floatArrayOf(4.dp.toPx(), 4.dp.toPx()))
        val satDash = PathEffect.dashPathEffect(floatArrayOf(2.2.dp.toPx(), 1.8.dp.toPx()))

        // Soft radar dish wash.
        drawCircle(
            color = extra.sky.copy(alpha = if (extra.isDark) 0.075f else 0.055f),
            radius = radius * 1.07f,
            center = center,
        )

        // 12 × 30° azimuth sectors, normalised against a 50 dB C/N0 outer radius.
        if (sectorAlpha > 0.001f) {
            for (sector in sectors) {
                val avg = sector.avgCn0 ?: continue
                if (avg <= 0.0) continue
                val normRadius = radius * min(1.0, avg / 50.0).toFloat()
                if (normRadius <= 0f) continue
                val bounds =
                    Rect(
                        center.x - normRadius,
                        center.y - normRadius,
                        center.x + normRadius,
                        center.y + normRadius,
                    )
                val wedge =
                    Path().apply {
                        moveTo(center.x, center.y)
                        arcTo(
                            rect = bounds,
                            startAngleDegrees = (sector.startDeg - 90.0).toFloat(),
                            sweepAngleDegrees = (sector.endDeg - sector.startDeg).toFloat(),
                            forceMoveTo = false,
                        )
                        close()
                    }
                val tint = cn0Color(avg.roundToInt(), extra, neutral)
                drawPath(wedge, color = tint.copy(alpha = 0.15f * sectorAlpha))
            }
        }

        // Elevation rings: outer 0°, dashed 30° and 60°.
        drawCircle(
            color = neutral.copy(alpha = 0.34f),
            radius = radius,
            center = center,
            style = Stroke(width = 1.2.dp.toPx()),
        )
        drawCircle(
            color = neutral.copy(alpha = 0.20f),
            radius = radius * (2f / 3f),
            center = center,
            style = Stroke(width = hair, pathEffect = innerDash),
        )
        drawCircle(
            color = neutral.copy(alpha = 0.20f),
            radius = radius * (1f / 3f),
            center = center,
            style = Stroke(width = hair, pathEffect = innerDash),
        )

        // Cross-hair axes.
        drawLine(
            color = neutral.copy(alpha = 0.16f),
            start = Offset(center.x - radius, center.y),
            end = Offset(center.x + radius, center.y),
            strokeWidth = hair,
        )
        drawLine(
            color = neutral.copy(alpha = 0.16f),
            start = Offset(center.x, center.y - radius),
            end = Offset(center.x, center.y + radius),
            strokeWidth = hair,
        )

        // Small elevation tick labels on the north-west diagonal so they stay clear
        // of satellites near the N axis.
        val diag = Math.toRadians(-135.0)
        drawLabelCentered(
            textMeasurer = textMeasurer,
            text = "30°",
            center =
                Offset(
                    center.x + cos(diag).toFloat() * radius * (2f / 3f),
                    center.y + sin(diag).toFloat() * radius * (2f / 3f),
                ),
            style = tickStyle,
            color = neutral.copy(alpha = 0.68f),
        )
        drawLabelCentered(
            textMeasurer = textMeasurer,
            text = "60°",
            center =
                Offset(
                    center.x + cos(diag).toFloat() * radius * (1f / 3f),
                    center.y + sin(diag).toFloat() * radius * (1f / 3f),
                ),
            style = tickStyle,
            color = neutral.copy(alpha = 0.68f),
        )

        // Cardinal labels; N is highlighted in rose like the iOS sky plot.
        val labelOffset = 15.dp.toPx()
        drawLabelCentered(textMeasurer, "N", Offset(center.x, center.y - radius - labelOffset), cardinalStyle, extra.rose)
        drawLabelCentered(textMeasurer, "S", Offset(center.x, center.y + radius + labelOffset), cardinalStyle, neutral.copy(alpha = 0.82f))
        drawLabelCentered(textMeasurer, "E", Offset(center.x + radius + labelOffset, center.y), cardinalStyle, neutral.copy(alpha = 0.82f))
        drawLabelCentered(textMeasurer, "W", Offset(center.x - radius - labelOffset, center.y), cardinalStyle, neutral.copy(alpha = 0.82f))

        // Constellation-aware satellite glyphs.
        for (sat in plotted) {
            val el = sat.elevation ?: continue
            val az = sat.azimuth ?: continue
            val distance = ((90.0 - el).coerceIn(0.0, 90.0) / 90.0).toFloat() * radius
            val azimuthRad = Math.toRadians(az - 90.0)
            val point =
                Offset(
                    center.x + cos(azimuthRad).toFloat() * distance,
                    center.y + sin(azimuthRad).toFloat() * distance,
                )
            val cn0 = sat.cn0
            val tracked = (cn0 ?: 0) > 0
            val dotRadius =
                (
                    if (tracked) {
                        4.4f + min(3.2f, (cn0 ?: 0) / 16f)
                    } else {
                        4.6f
                    }
                ).dp.toPx()
            val constTint = constellationColor(sat.constellation)
            val strengthTint = cn0Color(cn0, extra, neutral)
            val strokeTint = if (tracked) constTint else constTint.copy(alpha = 0.65f)
            val dash = if (tracked) null else satDash

            if (sat.constellation == ConstellationId.SB) {
                val circleRadius = dotRadius * 0.9f
                if (tracked) {
                    drawCircle(strengthTint.copy(alpha = 0.92f), radius = circleRadius, center = point)
                }
                drawCircle(
                    color = strokeTint,
                    radius = circleRadius,
                    center = point,
                    style =
                        Stroke(
                            width = (if (tracked) 1.3f else 1.2f).dp.toPx(),
                            pathEffect = dash,
                        ),
                )
                val arm = dotRadius * 1.05f
                val crossWidth = (if (tracked) 1.2f else 1.1f).dp.toPx()
                drawLine(strokeTint, Offset(point.x - arm, point.y), Offset(point.x + arm, point.y), crossWidth, StrokeCap.Round, dash)
                drawLine(strokeTint, Offset(point.x, point.y - arm), Offset(point.x, point.y + arm), crossWidth, StrokeCap.Round, dash)
            } else {
                val shape =
                    constellationShapePath(
                        constellation = sat.constellation,
                        center = point,
                        radius = dotRadius,
                        cornerRadius = 1.5.dp.toPx(),
                    )
                if (tracked) {
                    drawPath(shape, color = strengthTint.copy(alpha = 0.92f))
                }
                drawPath(
                    path = shape,
                    color = strokeTint,
                    style =
                        Stroke(
                            width = (if (tracked) 1.4f else 1.3f).dp.toPx(),
                            cap = StrokeCap.Round,
                            join = StrokeJoin.Round,
                            pathEffect = dash,
                        ),
                )
            }

            // Cyan halo around satellites that are actually used in the current fix.
            if (tracked && sat.inUse) {
                drawCircle(
                    color = extra.sky.copy(alpha = 0.92f),
                    radius = dotRadius + 3.2.dp.toPx(),
                    center = point,
                    style = Stroke(width = 1.5.dp.toPx()),
                )
            }

            // Only label strong or in-use satellites, matching the iOS rule.
            if (sat.inUse || (cn0 ?: 0) >= 30) {
                val above = dotRadius + (if (tracked && sat.inUse) 8.5f else 6f).dp.toPx()
                val labelCenter = Offset(point.x, (point.y - above - 5.dp.toPx()).coerceAtLeast(8.dp.toPx()))
                drawLabelCentered(
                    textMeasurer = textMeasurer,
                    text = sat.prn.toString(),
                    center = labelCenter,
                    style = prnStyle,
                    color = cs.onSurface.copy(alpha = 0.85f),
                )
            }
        }
    }
}

/** Small constellation swatch used by filter chips and satellite rows. */
@Composable
internal fun ConstellationGlyph(
    constellation: ConstellationId,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val tint = constellationColor(constellation)
    val solidStroke = (size.value * 0.11f).coerceAtLeast(1.1f).dp
    Canvas(modifier = modifier.size(size)) {
        val center = Offset(this.size.width / 2f, this.size.height / 2f)
        val r = this.size.minDimension * 0.42f
        if (constellation == ConstellationId.SB) {
            drawCircle(
                color = tint,
                radius = r * 0.85f,
                center = center,
                style = Stroke(width = solidStroke.toPx()),
            )
            val arm = r * 1.05f
            drawLine(tint, Offset(center.x - arm, center.y), Offset(center.x + arm, center.y), solidStroke.toPx(), StrokeCap.Round)
            drawLine(tint, Offset(center.x, center.y - arm), Offset(center.x, center.y + arm), solidStroke.toPx(), StrokeCap.Round)
        } else {
            val path =
                constellationShapePath(
                    constellation = constellation,
                    center = center,
                    radius = r,
                    cornerRadius = (size.value * 0.12f).dp.toPx(),
                )
            drawPath(path, color = tint.copy(alpha = 0.22f))
            drawPath(
                path = path,
                color = tint,
                style = Stroke(width = solidStroke.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
    }
}

private fun constellationShapePath(
    constellation: ConstellationId,
    center: Offset,
    radius: Float,
    cornerRadius: Float,
): Path {
    val path = Path()
    when (constellation) {
        ConstellationId.GP -> {
            path.addOval(
                Rect(center.x - radius, center.y - radius, center.x + radius, center.y + radius),
            )
        }

        ConstellationId.GB -> {
            val d = radius * 1.22f
            path.moveTo(center.x, center.y - d)
            path.lineTo(center.x + d, center.y)
            path.lineTo(center.x, center.y + d)
            path.lineTo(center.x - d, center.y)
            path.close()
        }

        ConstellationId.GA -> {
            val half = radius * 1.7f / 2f
            path.addRoundRect(
                RoundRect(
                    rect = Rect(center.x - half, center.y - half, center.x + half, center.y + half),
                    cornerRadius = CornerRadius(cornerRadius, cornerRadius),
                ),
            )
        }

        ConstellationId.GL -> {
            val h = radius * 1.25f
            path.moveTo(center.x, center.y - h)
            path.lineTo(center.x + h * 0.95f, center.y + h * 0.78f)
            path.lineTo(center.x - h * 0.95f, center.y + h * 0.78f)
            path.close()
        }

        ConstellationId.GQ -> {
            val hr = radius * 1.15f
            for (i in 0 until 6) {
                val angle = Math.toRadians(i * 60.0 - 30.0)
                val x = center.x + cos(angle).toFloat() * hr
                val y = center.y + sin(angle).toFloat() * hr
                if (i == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            path.close()
        }

        ConstellationId.SB -> {
            Unit // SBAS is drawn as a circle plus cross.
        }
    }
    return path
}

private fun DrawScope.drawLabelCentered(
    textMeasurer: TextMeasurer,
    text: String,
    center: Offset,
    style: TextStyle,
    color: Color,
) {
    val layout =
        textMeasurer.measure(
            text = AnnotatedString(text),
            style = style.copy(color = color),
        )
    drawText(
        textLayoutResult = layout,
        topLeft = Offset(center.x - layout.size.width / 2f, center.y - layout.size.height / 2f),
    )
}

// MARK: - Static position drift scatter

/**
 * East/north scatter around a fixed or rolling origin with CEP50/CEP95 rings.
 * Points fade in from oldest to newest and the latest sample gets a glow.
 */
@Composable
internal fun DriftScatterCanvas(
    stats: DriftStats,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val neutral = MaterialTheme.colorScheme.onSurfaceVariant
    val textMeasurer = rememberTextMeasurer()
    val axisStyle =
        TextStyle(
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.SemiBold,
            fontSize = 9.sp,
        )
    Canvas(modifier = modifier) {
        val radius = size.minDimension * 0.43f
        val center = Offset(size.width / 2f, size.height / 2f)
        val hair = 1.dp.toPx()
        val innerDash = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx()))

        // Soft plotting well.
        drawCircle(
            color = extra.rose.copy(alpha = if (extra.isDark) 0.07f else 0.045f),
            radius = radius * 1.08f,
            center = center,
        )
        drawCircle(
            color = neutral.copy(alpha = 0.28f),
            radius = radius,
            center = center,
            style = Stroke(width = hair),
        )
        drawCircle(
            color = neutral.copy(alpha = 0.18f),
            radius = radius / 2f,
            center = center,
            style = Stroke(width = hair, pathEffect = innerDash),
        )
        drawLine(
            color = neutral.copy(alpha = 0.16f),
            start = Offset(center.x - radius, center.y),
            end = Offset(center.x + radius, center.y),
            strokeWidth = hair,
        )
        drawLine(
            color = neutral.copy(alpha = 0.16f),
            start = Offset(center.x, center.y - radius),
            end = Offset(center.x, center.y + radius),
            strokeWidth = hair,
        )

        drawLabelCentered(textMeasurer, "N", Offset(center.x, center.y - radius + 7.dp.toPx()), axisStyle, neutral.copy(alpha = 0.62f))
        drawLabelCentered(textMeasurer, "E", Offset(center.x + radius - 7.dp.toPx(), center.y), axisStyle, neutral.copy(alpha = 0.62f))

        if (stats.points.size >= 5) {
            val r95 = (stats.cep95M / stats.scaleM).toFloat().coerceIn(0f, 1f) * radius
            val r50 = (stats.cep50M / stats.scaleM).toFloat().coerceIn(0f, 1f) * radius
            drawCircle(
                color = extra.amber.copy(alpha = 0.82f),
                radius = r95,
                center = center,
                style =
                    Stroke(
                        width = 1.2.dp.toPx(),
                        pathEffect = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 2.dp.toPx())),
                    ),
            )
            drawCircle(
                color = extra.emerald.copy(alpha = 0.92f),
                radius = r50,
                center = center,
                style = Stroke(width = 1.3.dp.toPx()),
            )
        }

        val count = stats.points.size
        for ((index, sample) in stats.points.withIndex()) {
            val dx = (sample.eastM / stats.scaleM).toFloat().coerceIn(-1f, 1f) * radius
            val dy = (sample.northM / stats.scaleM).toFloat().coerceIn(-1f, 1f) * radius
            val point = Offset(center.x + dx, center.y - dy)
            if (index == count - 1) {
                drawCircle(extra.rose.copy(alpha = 0.18f), radius = 8.dp.toPx(), center = point)
                drawCircle(extra.rose, radius = 4.dp.toPx(), center = point)
            } else {
                val alpha = (0.25f + 0.65f * sample.ageRatio.toFloat()).coerceIn(0f, 1f)
                drawCircle(extra.sky.copy(alpha = alpha), radius = 2.2.dp.toPx(), center = point)
            }
        }
    }
}

// MARK: - C/N0 trend area chart

/**
 * 90-second C/N0 trend. The iOS view draws Top4 mean and overall mean; this
 * Compose version also draws the peak trace as requested by the Android spec.
 */
@Composable
internal fun Cn0TrendChart(
    samples: List<Cn0TrendSample>,
    baselineCn0: Double?,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val neutral = cs.onSurfaceVariant
    val textMeasurer = rememberTextMeasurer()
    val data = remember(samples) { samples.takeLast(90) }
    val yTickStyle =
        TextStyle(
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.Medium,
            fontSize = 9.sp,
        )

    Canvas(modifier = modifier) {
        if (data.size < 2) return@Canvas
        val left = 26.dp.toPx()
        val right = 6.dp.toPx()
        val top = 8.dp.toPx()
        val bottom = 8.dp.toPx()
        val plotWidth = (size.width - left - right).coerceAtLeast(1f)
        val plotHeight = (size.height - top - bottom).coerceAtLeast(1f)
        val baseY = top + plotHeight
        val hair = 1.dp.toPx()
        val gridDash = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx()))
        val hairline = neutral.copy(alpha = 0.20f)

        fun yAt(value: Double): Float {
            val clamped = value.coerceIn(0.0, 55.0)
            return top + (1.0 - clamped / 55.0).toFloat() * plotHeight
        }

        fun xAt(index: Int): Float = left + plotWidth * index / (data.size - 1f)

        // Horizontal dB reference lines and left-hand tick labels.
        for (reference in listOf(55, 40, 30)) {
            val y = yAt(reference.toDouble())
            drawLine(
                color = hairline,
                start = Offset(left, y),
                end = Offset(left + plotWidth, y),
                strokeWidth = hair,
                pathEffect = if (reference == 55) null else gridDash,
            )
            val label =
                textMeasurer.measure(
                    AnnotatedString(reference.toString()),
                    style = yTickStyle.copy(color = neutral.copy(alpha = 0.78f)),
                )
            drawText(
                textLayoutResult = label,
                topLeft = Offset(left - 6.dp.toPx() - label.size.width, y - label.size.height / 2f),
            )
        }

        // Saved Top4 baseline as a purple dashed reference line.
        if (baselineCn0 != null && baselineCn0.isFinite()) {
            val y = yAt(baselineCn0)
            drawLine(
                color = extra.indigo.copy(alpha = 0.82f),
                start = Offset(left, y),
                end = Offset(left + plotWidth, y),
                strokeWidth = 1.4.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(5.dp.toPx(), 3.dp.toPx())),
            )
        }

        val area = Path()
        val top4Path = Path()
        val meanPath = Path()
        val maxPath = Path()
        data.forEachIndexed { index, sample ->
            val x = xAt(index)
            val top4Y = yAt(sample.top4MeanCn0)
            val meanY = yAt(sample.meanCn0)
            val maxY = yAt(sample.maxCn0.toDouble())
            if (index == 0) {
                top4Path.moveTo(x, top4Y)
                meanPath.moveTo(x, meanY)
                maxPath.moveTo(x, maxY)
                area.moveTo(x, baseY)
                area.lineTo(x, top4Y)
            } else {
                top4Path.lineTo(x, top4Y)
                meanPath.lineTo(x, meanY)
                maxPath.lineTo(x, maxY)
                area.lineTo(x, top4Y)
            }
        }
        val lastX = xAt(data.lastIndex)
        area.lineTo(lastX, baseY)
        area.close()

        // Soft emerald area under the Top4 curve.
        drawPath(
            path = area,
            brush =
                Brush.verticalGradient(
                    colors = listOf(extra.emerald.copy(alpha = 0.24f), Color.Transparent),
                    startY = top,
                    endY = baseY,
                ),
        )
        drawPath(
            path = maxPath,
            color = extra.amber.copy(alpha = 0.86f),
            style = Stroke(width = 1.4.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
        drawPath(
            path = meanPath,
            color = extra.sky,
            style = Stroke(width = 1.8.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
        drawPath(
            path = top4Path,
            color = extra.emerald,
            style = Stroke(width = 2.4.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )

        // Tiny end markers make the latest sample readable at a glance.
        val last = data.last()
        val top4End = Offset(lastX, yAt(last.top4MeanCn0))
        drawCircle(cs.surfaceContainerLow, radius = 4.2.dp.toPx(), center = top4End)
        drawCircle(extra.emerald, radius = 2.5.dp.toPx(), center = top4End)
        drawCircle(extra.sky, radius = 2.dp.toPx(), center = Offset(lastX, yAt(last.meanCn0)))
        drawCircle(extra.amber, radius = 2.dp.toPx(), center = Offset(lastX, yAt(last.maxCn0.toDouble())))
    }
}

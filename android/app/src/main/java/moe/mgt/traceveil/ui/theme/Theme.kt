package moe.mgt.traceveil.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialExpressiveTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.MotionScheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Brand + semantic accent colours that are not part of the baseline M3 ColorScheme. */
@Immutable
data class TraceExtraColors(
    val isDark: Boolean,
    val emerald: Color,
    val sky: Color,
    val amber: Color,
    val rose: Color,
    val indigo: Color,
    val emeraldSoft: Color,
    val skySoft: Color,
    val amberSoft: Color,
    val roseSoft: Color,
    val indigoSoft: Color,
    val onAmber: Color,
    val mapControl: Color,
    val mapControlBorder: Color,
    val heroGradientStart: Color,
    val heroGradientMid: Color,
    val heroGradientEnd: Color,
    val heroOn: Color,
    val heroMuted: Color,
    val glass: Color,
    val glassBorder: Color,
)

private val LightExtra =
    TraceExtraColors(
        isDark = false,
        emerald = Color(0xFF078A64),
        sky = Color(0xFF007FA8),
        amber = Color(0xFFB45309),
        rose = Color(0xFFC81E43),
        indigo = Color(0xFF4F5BD5),
        emeraldSoft = Color(0xFFD6F7E9),
        skySoft = Color(0xFFD6F0FF),
        amberSoft = Color(0xFFFFEDCC),
        roseSoft = Color(0xFFFFDDE3),
        indigoSoft = Color(0xFFE3E5FF),
        onAmber = Color(0xFF5A2A00),
        mapControl = Color(0xF5FFFFFF),
        mapControlBorder = Color(0x1F0F1F1C),
        heroGradientStart = Color(0xFF063E35),
        heroGradientMid = Color(0xFF075E52),
        heroGradientEnd = Color(0xFF0A7B8C),
        heroOn = Color(0xFFF2FFFA),
        heroMuted = Color(0xFFBFE8DE),
        glass = Color(0xE8FAFFFC),
        glassBorder = Color(0x1F0F1F1C),
    )

private val DarkExtra =
    TraceExtraColors(
        isDark = true,
        emerald = Color(0xFF5BE3B3),
        sky = Color(0xFF72D4FF),
        amber = Color(0xFFFFC14D),
        rose = Color(0xFFFF788D),
        indigo = Color(0xFFB5BBFF),
        emeraldSoft = Color(0xFF0C3B2D),
        skySoft = Color(0xFF0A3346),
        amberSoft = Color(0xFF3E2B08),
        roseSoft = Color(0xFF48131E),
        indigoSoft = Color(0xFF252A63),
        onAmber = Color(0xFFFFD58A),
        mapControl = Color(0xF01A2423),
        mapControlBorder = Color(0x33C6D8D2),
        heroGradientStart = Color(0xFF073B32),
        heroGradientMid = Color(0xFF075C50),
        heroGradientEnd = Color(0xFF0A5F75),
        heroOn = Color(0xFFF2FFFA),
        heroMuted = Color(0xFFAFE3D7),
        glass = Color(0xE8172120),
        glassBorder = Color(0x33C6D8D2),
    )

val LocalTraceExtra = staticCompositionLocalOf { DarkExtra }
val LocalTraceIsDark = staticCompositionLocalOf { true }

private val LightColors: ColorScheme =
    lightColorScheme(
        primary = Color(0xFF006B52),
        onPrimary = Color(0xFFFFFFFF),
        primaryContainer = Color(0xFFA8F5D3),
        onPrimaryContainer = Color(0xFF002116),
        inversePrimary = Color(0xFF66E6B8),
        secondary = Color(0xFF006788),
        onSecondary = Color(0xFFFFFFFF),
        secondaryContainer = Color(0xFFC2EBFF),
        onSecondaryContainer = Color(0xFF001E2B),
        tertiary = Color(0xFF4F5BD5),
        onTertiary = Color(0xFFFFFFFF),
        tertiaryContainer = Color(0xFFE0E0FF),
        onTertiaryContainer = Color(0xFF171F7A),
        error = Color(0xFFBA1A36),
        onError = Color(0xFFFFFFFF),
        errorContainer = Color(0xFFFFDADD),
        onErrorContainer = Color(0xFF40000D),
        background = Color(0xFFF4F9F6),
        onBackground = Color(0xFF151D1A),
        surface = Color(0xFFF9FDFA),
        onSurface = Color(0xFF151D1A),
        surfaceVariant = Color(0xFFDCE5E0),
        onSurfaceVariant = Color(0xFF3D4944),
        surfaceTint = Color(0xFF006B52),
        inverseSurface = Color(0xFF2A322F),
        inverseOnSurface = Color(0xFFEAF2ED),
        outline = Color(0xFF6D7A74),
        outlineVariant = Color(0xFFC0CBC5),
        scrim = Color(0xFF000000),
        surfaceBright = Color(0xFFFAFFFC),
        surfaceDim = Color(0xFFD5DEDA),
        surfaceContainerLowest = Color(0xFFFFFFFF),
        surfaceContainerLow = Color(0xFFEFF6F2),
        surfaceContainer = Color(0xFFE8F0EC),
        surfaceContainerHigh = Color(0xFFE1EAE6),
        surfaceContainerHighest = Color(0xFFDAE4E0),
        primaryFixed = Color(0xFFA8F5D3),
        primaryFixedDim = Color(0xFF66E6B8),
        onPrimaryFixed = Color(0xFF002116),
        onPrimaryFixedVariant = Color(0xFF00513E),
        secondaryFixed = Color(0xFFC2EBFF),
        secondaryFixedDim = Color(0xFF7AD4FA),
        onSecondaryFixed = Color(0xFF001E2B),
        onSecondaryFixedVariant = Color(0xFF004D66),
        tertiaryFixed = Color(0xFFE0E0FF),
        tertiaryFixedDim = Color(0xFFBDC2FF),
        onTertiaryFixed = Color(0xFF101775),
        onTertiaryFixedVariant = Color(0xFF3944AC),
    )

private val DarkColors: ColorScheme =
    darkColorScheme(
        primary = Color(0xFF5BE3B3),
        onPrimary = Color(0xFF00372A),
        primaryContainer = Color(0xFF00513D),
        onPrimaryContainer = Color(0xFFA8F5D3),
        inversePrimary = Color(0xFF006B52),
        secondary = Color(0xFF72D4FF),
        onSecondary = Color(0xFF003548),
        secondaryContainer = Color(0xFF004D66),
        onSecondaryContainer = Color(0xFFC2EBFF),
        tertiary = Color(0xFFBEC3FF),
        onTertiary = Color(0xFF222C89),
        tertiaryContainer = Color(0xFF3944AC),
        onTertiaryContainer = Color(0xFFE0E0FF),
        error = Color(0xFFFFB3B9),
        onError = Color(0xFF680018),
        errorContainer = Color(0xFF93002A),
        onErrorContainer = Color(0xFFFFDADD),
        background = Color(0xFF0A1211),
        onBackground = Color(0xFFDDE5E1),
        surface = Color(0xFF0F1817),
        onSurface = Color(0xFFDDE5E1),
        surfaceVariant = Color(0xFF3D4944),
        onSurfaceVariant = Color(0xFFA9B6AF),
        surfaceTint = Color(0xFF5BE3B3),
        inverseSurface = Color(0xFFDDE5E1),
        inverseOnSurface = Color(0xFF28312E),
        outline = Color(0xFF73817B),
        outlineVariant = Color(0xFF34413C),
        scrim = Color(0xFF000000),
        surfaceBright = Color(0xFF34403D),
        surfaceDim = Color(0xFF0A1211),
        surfaceContainerLowest = Color(0xFF050B0A),
        surfaceContainerLow = Color(0xFF101A18),
        surfaceContainer = Color(0xFF15201E),
        surfaceContainerHigh = Color(0xFF1F2B28),
        surfaceContainerHighest = Color(0xFF2A3733),
        primaryFixed = Color(0xFFA8F5D3),
        primaryFixedDim = Color(0xFF66E6B8),
        onPrimaryFixed = Color(0xFF002116),
        onPrimaryFixedVariant = Color(0xFF00513E),
        secondaryFixed = Color(0xFFC2EBFF),
        secondaryFixedDim = Color(0xFF7AD4FA),
        onSecondaryFixed = Color(0xFF001E2B),
        onSecondaryFixedVariant = Color(0xFF004D66),
        tertiaryFixed = Color(0xFFE0E0FF),
        tertiaryFixedDim = Color(0xFFBDC2FF),
        onTertiaryFixed = Color(0xFF101775),
        onTertiaryFixedVariant = Color(0xFF3944AC),
    )

private val TraceTypography =
    Typography(
        displayLarge =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.Bold,
                fontSize = 54.sp,
                lineHeight = 60.sp,
                letterSpacing = (-1.5).sp,
            ),
        displayMedium =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.Bold,
                fontSize = 44.sp,
                lineHeight = 50.sp,
                letterSpacing = (-1).sp,
            ),
        displaySmall =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.Bold,
                fontSize = 36.sp,
                lineHeight = 42.sp,
                letterSpacing = (-0.5).sp,
            ),
        headlineLarge =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.Bold,
                fontSize = 32.sp,
                lineHeight = 38.sp,
                letterSpacing = (-0.4).sp,
            ),
        headlineMedium =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.Bold,
                fontSize = 26.sp,
                lineHeight = 32.sp,
                letterSpacing = (-0.2).sp,
            ),
        headlineSmall =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.SemiBold,
                fontSize = 22.sp,
                lineHeight = 28.sp,
            ),
        titleLarge =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.SemiBold,
                fontSize = 20.sp,
                lineHeight = 26.sp,
            ),
        titleMedium = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, lineHeight = 22.sp),
        titleSmall = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.SemiBold, fontSize = 14.sp, lineHeight = 20.sp),
        bodyLarge = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Normal, fontSize = 16.sp, lineHeight = 24.sp),
        bodyMedium = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Normal, fontSize = 14.sp, lineHeight = 21.sp),
        bodySmall = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Normal, fontSize = 12.sp, lineHeight = 17.sp),
        labelLarge =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.SemiBold,
                fontSize = 14.sp,
                lineHeight = 20.sp,
                letterSpacing = 0.1.sp,
            ),
        labelMedium =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.SemiBold,
                fontSize = 12.sp,
                lineHeight = 16.sp,
                letterSpacing = 0.2.sp,
            ),
        labelSmall =
            TextStyle(
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.SemiBold,
                fontSize = 11.sp,
                lineHeight = 15.sp,
                letterSpacing = 0.3.sp,
            ),
    )

private val TraceShapes =
    Shapes(
        extraSmall =
            androidx.compose.foundation.shape
                .RoundedCornerShape(8.dp),
        small =
            androidx.compose.foundation.shape
                .RoundedCornerShape(12.dp),
        medium =
            androidx.compose.foundation.shape
                .RoundedCornerShape(18.dp),
        large =
            androidx.compose.foundation.shape
                .RoundedCornerShape(24.dp),
        extraLarge =
            androidx.compose.foundation.shape
                .RoundedCornerShape(32.dp),
    )

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun TraceveilTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    val colors = if (darkTheme) DarkColors else LightColors
    val extra = if (darkTheme) DarkExtra else LightExtra
    CompositionLocalProvider(
        LocalTraceExtra provides extra,
        LocalTraceIsDark provides darkTheme,
        LocalContentColor provides colors.onBackground,
    ) {
        MaterialExpressiveTheme(
            colorScheme = colors,
            motionScheme = MotionScheme.expressive(),
            shapes = TraceShapes,
            typography = TraceTypography,
            content = content,
        )
    }
}

object TraceColor {
    val Emerald = Color(0xFF0FBA82)
    val Sky = Color(0xFF0DA6E8)
    val Amber = Color(0xFFF59E0B)
    val Rose = Color(0xFFF5405E)
    val Indigo = Color(0xFF6366F1)
    val FogDark = Color(0xFF0F172A)
    val FogMidnight = Color(0xFF0A1937)
    val FogPaper = Color(0xFFEEE8DA)
    val MinimalGray = Color(0x14000000)
}

val TraceExtra: TraceExtraColors
    @Composable get() = LocalTraceExtra.current

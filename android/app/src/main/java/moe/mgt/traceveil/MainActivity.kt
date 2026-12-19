package moe.mgt.traceveil

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.BluetoothSearching
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.LocationOn
import androidx.compose.material.icons.rounded.SatelliteAlt
import androidx.compose.material.icons.rounded.Shield
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import moe.mgt.traceveil.ui.TraceveilRoot
import moe.mgt.traceveil.ui.components.PrimaryActionButton
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.components.traceColors
import moe.mgt.traceveil.ui.theme.TraceveilTheme

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            TraceveilTheme {
                val context = LocalContext.current
                val app = context.applicationContext as TraceveilApplication
                var granted by remember { mutableStateOf(hasCorePermissions(this)) }
                var requestedOnce by rememberSaveable { mutableStateOf(false) }
                val lifecycleOwner = LocalLifecycleOwner.current
                DisposableEffect(lifecycleOwner) {
                    val observer =
                        LifecycleEventObserver { _, event ->
                            if (event == Lifecycle.Event.ON_RESUME) granted = hasCorePermissions(this@MainActivity)
                        }
                    lifecycleOwner.lifecycle.addObserver(observer)
                    onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
                }
                val launcher =
                    rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
                        granted = hasCorePermissions(this@MainActivity)
                    }
                if (granted) {
                    TraceveilRoot(app.container)
                } else {
                    PermissionOnboarding(
                        deniedOnce = requestedOnce,
                        onGrant = {
                            requestedOnce = true
                            launcher.launch(runtimePermissions())
                        },
                        onOpenSettings = {
                            val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null))
                            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                            startActivity(intent)
                        },
                    )
                }
            }
        }
    }

    private fun hasCorePermissions(context: Context): Boolean {
        val bluetoothGranted =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_SCAN) == PackageManager.PERMISSION_GRANTED &&
                    ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED
            } else {
                true
            }
        // Android 12+ offers "approximate" location: COARSE alone is a valid grant for the phone
        // location helper and must let the user into the app. FINE and COARSE are always requested
        // together so the precise option is actually offered.
        val fine = ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED
        val coarse =
            ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_COARSE_LOCATION) == PackageManager.PERMISSION_GRANTED
        return bluetoothGranted && (fine || coarse)
    }

    private fun runtimePermissions(): Array<String> =
        buildList {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                add(Manifest.permission.BLUETOOTH_SCAN)
                add(Manifest.permission.BLUETOOTH_CONNECT)
            }
            add(Manifest.permission.ACCESS_FINE_LOCATION)
            add(Manifest.permission.ACCESS_COARSE_LOCATION)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) add(Manifest.permission.POST_NOTIFICATIONS)
        }.toTypedArray()
}

@Composable
private fun PermissionOnboarding(
    deniedOnce: Boolean,
    onGrant: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    Box(
        Modifier.fillMaxSize().background(
            Brush.verticalGradient(
                listOf(
                    if (extra.isDark) Color(0xFF071C1A) else Color(0xFFE9F8F1),
                    cs.background,
                    if (extra.isDark) Color(0xFF071217) else Color(0xFFEAF4FA),
                ),
            ),
        ),
    ) {
        Column(
            Modifier
                .fillMaxSize()
                .statusBarsPadding()
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Spacer(Modifier.height(26.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(26.dp).clip(CircleShape).background(extra.emerald), contentAlignment = Alignment.Center) {
                    Box(
                        Modifier.size(14.dp).clip(CircleShape).background(if (extra.isDark) Color(0xFF071C1A) else Color.White),
                        contentAlignment = Alignment.Center,
                    ) {
                        Box(Modifier.size(5.dp).clip(CircleShape).background(extra.emerald))
                    }
                }
                Spacer(Modifier.width(9.dp))
                Text(
                    "TRACEVEIL",
                    style = MaterialTheme.typography.titleMedium.copy(letterSpacing = 4.sp, fontWeight = FontWeight.Bold),
                    color = extra.emerald,
                )
            }
            Spacer(Modifier.height(26.dp))
            RadarArtwork()
            Spacer(Modifier.height(22.dp))
            Text(
                "发现信号，留下足迹。",
                style = MaterialTheme.typography.headlineLarge.copy(fontSize = 30.sp),
                textAlign = TextAlign.Center,
                color = cs.onBackground,
            )
            Spacer(Modifier.height(10.dp))
            Text(
                "直接通过低功耗蓝牙连接你的 Traceveil GPS 追踪器。\n无需账号，离线查看状态、诊断 GNSS 信号、管理轨迹并同步星历。",
                style = MaterialTheme.typography.bodyLarge,
                color = cs.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
            Spacer(Modifier.height(24.dp))
            SectionCard(
                modifier = Modifier.fillMaxWidth(),
                contentPadding =
                    androidx.compose.foundation.layout
                        .PaddingValues(16.dp),
            ) {
                PermissionRow(Icons.Rounded.BluetoothSearching, "附近设备", "扫描并连接附近的 Traceveil 追踪器", extra.sky)
                Spacer(Modifier.height(12.dp))
                PermissionRow(Icons.Rounded.SatelliteAlt, "位置信息", "读取手机参考位置，辅助 A-GNSS 星历注入", extra.indigo)
                Spacer(Modifier.height(12.dp))
                PermissionRow(Icons.Rounded.Shield, "仅在本机使用", "BLE、云同步凭证与轨迹数据均保存在设备本地", extra.emerald)
            }
            Spacer(Modifier.height(22.dp))
            if (deniedOnce) {
                Text(
                    "权限尚未完整授予。你可以再次授权，或前往系统设置为 Traceveil 开启「附近设备」与「位置信息」。",
                    style = MaterialTheme.typography.bodySmall,
                    color = extra.amber,
                    textAlign = TextAlign.Center,
                )
                Spacer(Modifier.height(10.dp))
            }
            PrimaryActionButton(
                text = if (deniedOnce) "重新授权" else "授予权限并进入 Traceveil",
                onClick = onGrant,
                modifier = Modifier.fillMaxWidth(),
                containerColor = extra.emerald,
                contentColor = if (extra.isDark) Color(0xFF03271D) else Color.White,
                height = 54,
            )
            if (deniedOnce) {
                Spacer(Modifier.height(10.dp))
                Surface(
                    onClick = onOpenSettings,
                    modifier = Modifier.fillMaxWidth().height(48.dp),
                    shape = RoundedCornerShape(16.dp),
                    color = cs.surfaceContainerHigh,
                    border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.6f)),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text("打开系统设置", style = MaterialTheme.typography.labelLarge, color = cs.onSurface)
                    }
                }
            }
            Spacer(Modifier.height(18.dp))
            Text(
                "Traceveil · 本地优先 · Material 3 Expressive",
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant.copy(alpha = 0.8f),
            )
            Spacer(Modifier.height(18.dp))
        }
    }
}

@Composable
private fun PermissionRow(
    icon: ImageVector,
    title: String,
    description: String,
    tint: Color,
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(
            Modifier.size(42.dp).clip(RoundedCornerShape(14.dp)).background(tint.copy(alpha = 0.14f)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(22.dp))
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold))
            Text(description, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun RadarArtwork() {
    val extra = traceColors()
    val transition = rememberInfiniteTransition(label = "permissionRadar")
    val sweep by transition.animateFloat(0f, 360f, infiniteRepeatable(tween(3200, easing = LinearEasing)), label = "sweep")
    val pulse by transition.animateFloat(0.72f, 1.0f, infiniteRepeatable(tween(1600), RepeatMode.Reverse), label = "pulse")
    Box(Modifier.size(190.dp), contentAlignment = Alignment.Center) {
        Canvas(Modifier.fillMaxSize()) {
            val c = Offset(size.width / 2f, size.height / 2f)
            val maxR = size.minDimension / 2f - 4.dp.toPx()
            // Soft halo
            drawCircle(
                brush =
                    Brush.radialGradient(
                        colors = listOf(extra.emerald.copy(alpha = 0.22f), extra.sky.copy(alpha = 0.08f), Color.Transparent),
                        center = c,
                        radius = maxR,
                    ),
                radius = maxR,
                center = c,
            )
            // Concentric rings
            for (i in 1..3) {
                drawCircle(
                    extra.sky.copy(alpha = 0.22f - i * 0.035f),
                    radius = maxR * i / 3f,
                    center = c,
                    style = Stroke(width = 1.2.dp.toPx()),
                )
            }
            // Rotating sweep
            rotate(sweep, pivot = c) {
                drawArc(
                    brush =
                        Brush.sweepGradient(
                            colors = listOf(Color.Transparent, extra.emerald.copy(alpha = 0.05f), extra.emerald.copy(alpha = 0.45f)),
                            center = c,
                        ),
                    startAngle = -70f,
                    sweepAngle = 70f,
                    useCenter = true,
                    topLeft = Offset(c.x - maxR, c.y - maxR),
                    size =
                        androidx.compose.ui.geometry
                            .Size(maxR * 2, maxR * 2),
                )
                drawLine(extra.emerald.copy(alpha = 0.75f), c, Offset(c.x + maxR, c.y), strokeWidth = 2.dp.toPx(), cap = StrokeCap.Round)
            }
            // Crosshair lines
            drawLine(extra.sky.copy(alpha = 0.18f), Offset(c.x - maxR, c.y), Offset(c.x + maxR, c.y), 1.dp.toPx())
            drawLine(extra.sky.copy(alpha = 0.18f), Offset(c.x, c.y - maxR), Offset(c.x, c.y + maxR), 1.dp.toPx())
            // Device dots
            drawCircle(extra.amber, radius = 4.dp.toPx(), center = Offset(c.x + maxR * 0.46f, c.y - maxR * 0.34f))
            drawCircle(
                extra.amber.copy(alpha = 0.25f),
                radius = 8.dp.toPx() * pulse,
                center = Offset(c.x + maxR * 0.46f, c.y - maxR * 0.34f),
            )
            drawCircle(extra.sky, radius = 3.dp.toPx(), center = Offset(c.x - maxR * 0.52f, c.y + maxR * 0.3f))
            // Centre roundel
            drawCircle(extra.emerald.copy(alpha = 0.2f), radius = 24.dp.toPx(), center = c)
            drawCircle(extra.emerald, radius = 14.dp.toPx(), center = c)
            drawCircle(Color.White, radius = 6.dp.toPx(), center = c)
            drawCircle(extra.emerald, radius = 3.dp.toPx(), center = c)
        }
    }
}

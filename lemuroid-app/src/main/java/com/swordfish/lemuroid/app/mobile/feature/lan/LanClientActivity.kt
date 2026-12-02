package com.swordfish.lemuroid.app.mobile.feature.lan

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Build
import android.os.Bundle
import android.view.KeyEvent
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.hapticfeedback.HapticFeedbackType as ComposeHapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import com.swordfish.lemuroid.app.mobile.feature.game.FoldLayoutMode
import com.swordfish.lemuroid.app.mobile.feature.game.FoldPreferences
import com.swordfish.lemuroid.app.mobile.feature.game.ScreenScaleMode
import com.swordfish.lemuroid.app.mobile.feature.game.rememberFoldDisplayState
import com.swordfish.lemuroid.app.mobile.feature.game.shouldUseTopBottomDeck
import com.swordfish.lemuroid.app.mobile.shared.compose.ui.AppTheme
import com.swordfish.lemuroid.lib.library.GameSystem
import com.swordfish.lemuroid.lib.library.SystemID
import com.swordfish.touchinput.radial.LemuroidPadTheme
import com.swordfish.touchinput.radial.LocalLemuroidPadTheme
import com.swordfish.touchinput.radial.settings.TouchControllerSettingsManager
import gg.padkit.PadKit
import gg.padkit.config.HapticFeedbackType
import gg.padkit.inputevents.InputEvent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.InetSocketAddress
import java.net.Socket

class LanClientActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        val hostIp = intent.getStringExtra(EXTRA_HOST_IP) ?: ""
        val tcpPort = intent.getIntExtra(EXTRA_TCP_PORT, LanProtocol.GAME_TCP_PORT)
        val initialTitle = intent.getStringExtra(EXTRA_GAME_TITLE) ?: "局域网联机"
        val initialSystemId = intent.getStringExtra(EXTRA_SYSTEM_ID) ?: SystemID.FBNEO.dbname

        val prefs = getSharedPreferences("fold_lan_client_prefs", Context.MODE_PRIVATE)

        setContent {
            AppTheme {
                LanClientGameScreen(
                    hostIp = hostIp,
                    tcpPort = tcpPort,
                    initialTitle = initialTitle,
                    initialSystemId = initialSystemId,
                    prefs = prefs,
                    onExit = { finish() },
                )
            }
        }
    }

    companion object {
        private const val EXTRA_HOST_IP = "host_ip"
        private const val EXTRA_TCP_PORT = "tcp_port"
        private const val EXTRA_GAME_TITLE = "game_title"
        private const val EXTRA_SYSTEM_ID = "system_id"

        fun launch(
            context: Context,
            hostIp: String,
            tcpPort: Int,
            gameTitle: String,
            systemId: String,
        ) {
            val intent =
                Intent(context, LanClientActivity::class.java).apply {
                    putExtra(EXTRA_HOST_IP, hostIp)
                    putExtra(EXTRA_TCP_PORT, tcpPort)
                    putExtra(EXTRA_GAME_TITLE, gameTitle)
                    putExtra(EXTRA_SYSTEM_ID, systemId)
                }
            context.startActivity(intent)
        }
    }
}

private class LanRemoteClient(
    private val hostIp: String,
    private val tcpPort: Int,
    private val onConnected: (LanHelloMessage) -> Unit,
    private val onFrame: (Bitmap) -> Unit,
    private val onPingMs: (Int) -> Unit,
    private val onError: (String) -> Unit,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val sendChannel = Channel<Pair<Byte, ByteArray>>(capacity = 128)
    private var socket: Socket? = null

    fun start() {
        scope.launch {
            try {
                val s = Socket()
                s.connect(InetSocketAddress(hostIp, tcpPort), 5000)
                s.tcpNoDelay = true
                socket = s

                val out = DataOutputStream(BufferedOutputStream(s.getOutputStream(), 16 * 1024))
                val input = DataInputStream(BufferedInputStream(s.getInputStream(), 64 * 1024))

                val myDeviceName = "${Build.MANUFACTURER} ${Build.MODEL}".trim()
                sendChannel.trySend(LanProtocol.TYPE_CLIENT_INFO to myDeviceName.toByteArray(Charsets.UTF_8))

                // Writer coroutine
                launch {
                    try {
                        for ((type, payload) in sendChannel) {
                            LanProtocol.writePacket(out, type, payload)
                        }
                    } catch (_: Throwable) {
                    }
                }

                // Ping coroutine
                launch {
                    while (isActive && !s.isClosed) {
                        sendChannel.trySend(LanProtocol.TYPE_PING to LanProtocol.encodeLong(System.currentTimeMillis()))
                        delay(2000L)
                    }
                }

                val decodeOpts =
                    BitmapFactory.Options().apply {
                        inPreferredConfig = Bitmap.Config.RGB_565
                    }

                // Reader loop
                while (isActive && !s.isClosed) {
                    val (type, payload) = LanProtocol.readPacket(input)
                    when (type) {
                        LanProtocol.TYPE_HELLO -> {
                            val hello = LanProtocol.decodeHello(payload)
                            withContext(Dispatchers.Main) { onConnected(hello) }
                        }
                        LanProtocol.TYPE_VIDEO_FRAME -> {
                            val bmp = BitmapFactory.decodeByteArray(payload, 0, payload.size, decodeOpts)
                            if (bmp != null) {
                                withContext(Dispatchers.Main) { onFrame(bmp) }
                            }
                        }
                        LanProtocol.TYPE_PONG -> {
                            if (payload.size >= 8) {
                                val sent = LanProtocol.decodeLong(payload)
                                val rtt = (System.currentTimeMillis() - sent).coerceIn(1L, 999L).toInt()
                                withContext(Dispatchers.Main) { onPingMs(rtt) }
                            }
                        }
                        LanProtocol.TYPE_ROOM_CLOSED -> {
                            withContext(Dispatchers.Main) { onError("房主已关闭联机房间") }
                            break
                        }
                    }
                }
            } catch (e: Throwable) {
                withContext(Dispatchers.Main) {
                    onError("连接中断：${e.message ?: "无法连接房主"}")
                }
            } finally {
                stop()
            }
        }
    }

    fun sendKey(
        pressed: Boolean,
        keyCode: Int,
    ) {
        sendChannel.trySend(LanProtocol.TYPE_KEY_EVENT to LanProtocol.encodeKeyEvent(pressed, keyCode))
    }

    fun sendMotion(
        source: Int,
        xAxis: Float,
        yAxis: Float,
    ) {
        sendChannel.trySend(LanProtocol.TYPE_MOTION_EVENT to LanProtocol.encodeMotionEvent(source, xAxis, yAxis))
    }

    fun stop() {
        runCatching { socket?.close() }
        socket = null
        sendChannel.close()
        scope.cancel()
    }
}

@Composable
private fun LanClientGameScreen(
    hostIp: String,
    tcpPort: Int,
    initialTitle: String,
    initialSystemId: String,
    prefs: android.content.SharedPreferences,
    onExit: () -> Unit,
) {
    val foldDisplayState by rememberFoldDisplayState()
    var foldLayoutMode by remember { mutableStateOf(FoldPreferences.loadMode(prefs)) }
    var splitRatio by remember { mutableFloatStateOf(FoldPreferences.loadSplitRatio(prefs)) }
    var scaleMode by remember { mutableStateOf(FoldPreferences.loadScaleMode(prefs)) }

    var connected by remember { mutableStateOf(false) }
    var playerPort by remember { mutableIntStateOf(1) }
    var gameTitle by remember { mutableStateOf(initialTitle) }
    var systemIdStr by remember { mutableStateOf(initialSystemId) }
    var pingMs by remember { mutableIntStateOf(0) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    var currentFrame by remember { mutableStateOf<Bitmap?>(null) }

    var showTurboDialog by remember { mutableStateOf(false) }
    var showEditPadDialog by remember { mutableStateOf(false) }

    var padScale by remember { mutableFloatStateOf(prefs.getFloat("lan_pad_scale", 0.55f)) }
    var padMarginX by remember { mutableFloatStateOf(prefs.getFloat("lan_pad_mx", 0f)) }
    var padMarginY by remember { mutableFloatStateOf(prefs.getFloat("lan_pad_my", 0f)) }

    var turboKeys by remember { mutableStateOf<Set<Int>>(emptySet()) }
    var turboIntervalMs by remember { mutableLongStateOf(42L) }
    val activeTurboJobs = remember { mutableMapOf<Int, Job>() }
    val uiScope = rememberCoroutineScope()

    val client =
        remember(hostIp, tcpPort) {
            LanRemoteClient(
                hostIp = hostIp,
                tcpPort = tcpPort,
                onConnected = { hello ->
                    connected = true
                    playerPort = hello.port
                    gameTitle = hello.gameTitle
                    systemIdStr = hello.systemId
                    errorMessage = null
                },
                onFrame = { bmp -> currentFrame = bmp },
                onPingMs = { rtt -> pingMs = rtt },
                onError = { err -> errorMessage = err },
            )
        }

    DisposableEffect(client) {
        client.start()
        onDispose {
            activeTurboJobs.values.forEach { it.cancel() }
            activeTurboJobs.clear()
            client.stop()
        }
    }

    val gameSystem =
        remember(systemIdStr) {
            runCatching { GameSystem.findById(systemIdStr) }.getOrElse { GameSystem.findById(SystemID.FBNEO.dbname) }
        }
    val controllerConfig =
        remember(gameSystem) {
            gameSystem.systemCoreConfigs.first().controllerConfigs[0]?.firstOrNull()
        }
    val touchGamePads = controllerConfig?.getTouchControllerConfig()
    val isArcade = gameSystem.id == SystemID.FBNEO || gameSystem.id == SystemID.MAME2003PLUS
    val isNes = gameSystem.id == SystemID.NES

    val startTurbo: (Int) -> Unit = { targetCode ->
        if (activeTurboJobs[targetCode]?.isActive != true) {
            activeTurboJobs[targetCode] =
                uiScope.launch {
                    try {
                        while (true) {
                            client.sendKey(true, targetCode)
                            delay(turboIntervalMs)
                            client.sendKey(false, targetCode)
                            delay(turboIntervalMs)
                        }
                    } finally {
                        client.sendKey(false, targetCode)
                    }
                }
        }
    }

    val stopTurbo: (Int) -> Unit = { targetCode ->
        activeTurboJobs.remove(targetCode)?.cancel()
        client.sendKey(false, targetCode)
    }

    val handleVirtualEvents: (List<InputEvent>) -> Unit = { events ->
        events.forEach { ev ->
            when (ev) {
                is InputEvent.Button -> {
                    if (ev.id == KeyEvent.KEYCODE_BUTTON_MODE) {
                        if (ev.pressed) showEditPadDialog = true
                    } else if (isNes && ev.id == KeyEvent.KEYCODE_BUTTON_X) {
                        if (ev.pressed) startTurbo(KeyEvent.KEYCODE_BUTTON_A) else stopTurbo(KeyEvent.KEYCODE_BUTTON_A)
                    } else if (isNes && ev.id == KeyEvent.KEYCODE_BUTTON_Y) {
                        if (ev.pressed) startTurbo(KeyEvent.KEYCODE_BUTTON_B) else stopTurbo(KeyEvent.KEYCODE_BUTTON_B)
                    } else if (turboKeys.contains(ev.id)) {
                        if (ev.pressed) startTurbo(ev.id) else stopTurbo(ev.id)
                    } else {
                        client.sendKey(ev.pressed, ev.id)
                    }
                }
                is InputEvent.DiscreteDirection -> {
                    client.sendMotion(ev.id, ev.direction.x, -ev.direction.y)
                }
                is InputEvent.ContinuousDirection -> {
                    client.sendMotion(ev.id, ev.direction.x, -ev.direction.y)
                }
            }
        }
    }

    val padSettings =
        TouchControllerSettingsManager.Settings(
            scale = padScale,
            rotation = 0f,
            marginX = padMarginX,
            marginY = padMarginY,
        )

    BoxWithConstraints(modifier = Modifier.fillMaxSize().background(Color.Black)) {
        val density = LocalDensity.current
        val widthDp = maxWidth.value
        val heightDp = maxHeight.value
        val useTopBottomDeck = shouldUseTopBottomDeck(foldLayoutMode, foldDisplayState, widthDp, heightDp)
        val contentScale = if (scaleMode == ScreenScaleMode.STRETCH) ContentScale.FillBounds else ContentScale.Fit

        val cycleMode = {
            foldLayoutMode = foldLayoutMode.next()
            FoldPreferences.saveMode(prefs, foldLayoutMode)
        }
        val toggleScale = {
            scaleMode = scaleMode.toggle()
            FoldPreferences.saveScaleMode(prefs, scaleMode)
        }

        CompositionLocalProvider(
            LocalLemuroidPadTheme provides LemuroidPadTheme(solidDeck = useTopBottomDeck),
        ) {
            PadKit(
                modifier = Modifier.fillMaxSize(),
                onInputEvents = handleVirtualEvents,
                hapticFeedbackType = HapticFeedbackType.PRESS,
            ) {
                if (useTopBottomDeck) {
                    val usePhysicalHinge =
                        foldDisplayState.isHalfOpenedHorizontal &&
                            foldDisplayState.hingeTopPx > 120 &&
                            foldDisplayState.hingeBottomPx < constraints.maxHeight - 120
                    val hingeTopDp = with(density) { foldDisplayState.hingeTopPx.toDp() }
                    val hingeGapDp =
                        with(density) {
                            (foldDisplayState.hingeBottomPx - foldDisplayState.hingeTopPx).coerceAtLeast(0).toDp()
                        }

                    Column(modifier = Modifier.fillMaxSize()) {
                        val upperModifier =
                            if (usePhysicalHinge) {
                                Modifier.fillMaxWidth().height(hingeTopDp)
                            } else {
                                Modifier.fillMaxWidth().weight(splitRatio)
                            }

                        // Upper screen: live video stream from host
                        Box(
                            modifier =
                                upperModifier
                                    .background(Color.Black)
                                    .windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Top)),
                            contentAlignment = Alignment.Center,
                        ) {
                            val bmp = currentFrame
                            if (bmp != null) {
                                Image(
                                    bitmap = bmp.asImageBitmap(),
                                    contentDescription = gameTitle,
                                    modifier = Modifier.fillMaxSize(),
                                    contentScale = contentScale,
                                )
                            } else if (errorMessage == null) {
                                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                    CircularProgressIndicator()
                                    Spacer(modifier = Modifier.height(10.dp))
                                    Text(
                                        text = if (connected) "正在接收房主画面..." else "正在连接房主 $hostIp ...",
                                        color = Color.White,
                                        fontSize = 13.sp,
                                    )
                                }
                            }
                        }

                        if (usePhysicalHinge && hingeGapDp > 0.dp) {
                            Spacer(modifier = Modifier.fillMaxWidth().height(hingeGapDp).background(Color.Black))
                        }

                        // Lower screen: handheld controller deck
                        val deckModifier =
                            if (usePhysicalHinge) {
                                Modifier.fillMaxWidth().weight(1f)
                            } else {
                                Modifier.fillMaxWidth().weight(1f - splitRatio)
                            }

                        Box(
                            modifier =
                                deckModifier
                                    .background(
                                        Brush.verticalGradient(
                                            colors = listOf(Color(0xFF171B24), Color(0xFF0D0F15)),
                                        ),
                                    )
                                    .windowInsetsPadding(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom)),
                        ) {
                            Box(
                                modifier =
                                    Modifier
                                        .fillMaxWidth()
                                        .height(1.5.dp)
                                        .background(Color(0xFF334155))
                                        .align(Alignment.TopCenter),
                            )

                            Column(modifier = Modifier.fillMaxSize()) {
                                LanClientUtilityBar(
                                    playerPort = playerPort,
                                    pingMs = pingMs,
                                    scaleMode = scaleMode,
                                    foldMode = foldLayoutMode,
                                    turboCount = turboKeys.size,
                                    onToggleScale = toggleScale,
                                    onOpenTurbo = { showTurboDialog = true },
                                    onCycleMode = cycleMode,
                                    onOpenEditPad = { showEditPadDialog = true },
                                    onExit = onExit,
                                )

                                if (isArcade) {
                                    LanArcadeMacroBar(
                                        intervalMs = turboIntervalMs,
                                        onSendKey = { pressed, code -> client.sendKey(pressed, code) },
                                    )
                                }

                                Row(
                                    modifier =
                                        Modifier
                                            .fillMaxWidth()
                                            .weight(1f)
                                            .padding(horizontal = 6.dp, vertical = 4.dp),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Box(modifier = Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                                        touchGamePads?.leftComposable?.invoke(this@PadKit, Modifier, padSettings)
                                    }
                                    Box(modifier = Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
                                        touchGamePads?.rightComposable?.invoke(this@PadKit, Modifier, padSettings)
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // Fullscreen mode on straight phones (landscape) or user preference
                    Box(modifier = Modifier.fillMaxSize()) {
                        val bmp = currentFrame
                        if (bmp != null) {
                            Image(
                                bitmap = bmp.asImageBitmap(),
                                contentDescription = gameTitle,
                                modifier = Modifier.fillMaxSize(),
                                contentScale = contentScale,
                            )
                        }

                        Row(
                            modifier =
                                Modifier
                                    .fillMaxWidth()
                                    .align(Alignment.BottomCenter)
                                    .padding(horizontal = 8.dp, vertical = 8.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.Bottom,
                        ) {
                            touchGamePads?.leftComposable?.invoke(this@PadKit, Modifier, padSettings)
                            touchGamePads?.rightComposable?.invoke(this@PadKit, Modifier, padSettings)
                        }

                        Row(
                            modifier =
                                Modifier
                                    .align(Alignment.TopCenter)
                                    .windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Top))
                                    .padding(top = 6.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            LanMiniPill("${playerPort + 1}P · ${pingMs}ms", Color(0xFF22C55E)) {}
                            LanMiniPill("分屏", Color(0xFF38BDF8)) { cycleMode() }
                            LanMiniPill(if (scaleMode == ScreenScaleMode.STRETCH) "铺满中" else "拉伸", Color(0xFF10B981)) {
                                toggleScale()
                            }
                            LanMiniPill("连发", Color(0xFF06B6D4)) { showTurboDialog = true }
                            LanMiniPill("退出", Color(0xFFEF4444)) { onExit() }
                        }
                    }
                }
            }
        }

        if (showTurboDialog) {
            LanTurboDialog(
                turboKeys = turboKeys,
                intervalMs = turboIntervalMs,
                isNes = isNes,
                onToggleKey = { code ->
                    val next = turboKeys.toMutableSet()
                    if (!next.add(code)) {
                        next.remove(code)
                        stopTurbo(code)
                    }
                    turboKeys = next
                },
                onClearAll = {
                    activeTurboJobs.keys.toList().forEach { stopTurbo(it) }
                    turboKeys = emptySet()
                },
                onIntervalChange = { turboIntervalMs = it },
                onDismiss = { showTurboDialog = false },
            )
        }

        if (showEditPadDialog) {
            Dialog(onDismissRequest = { showEditPadDialog = false }) {
                Card(modifier = Modifier.fillMaxWidth().wrapContentHeight()) {
                    Column(
                        modifier = Modifier.fillMaxWidth().padding(14.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text("调节手柄与分屏比例", fontWeight = FontWeight.Bold)
                        Text("按键大小", fontSize = 12.sp)
                        Slider(
                            value = padScale,
                            onValueChange = {
                                padScale = it
                                prefs.edit().putFloat("lan_pad_scale", it).apply()
                            },
                        )
                        Text("画面占比", fontSize = 12.sp)
                        Slider(
                            value = splitRatio,
                            valueRange = FoldPreferences.MIN_SPLIT_RATIO..FoldPreferences.MAX_SPLIT_RATIO,
                            onValueChange = {
                                splitRatio = it
                                FoldPreferences.saveSplitRatio(prefs, it)
                            },
                        )
                        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                            TextButton(onClick = { showEditPadDialog = false }) { Text("完成") }
                        }
                    }
                }
            }
        }

        errorMessage?.let { msg ->
            Dialog(onDismissRequest = onExit) {
                Card(modifier = Modifier.fillMaxWidth().wrapContentHeight()) {
                    Column(
                        modifier = Modifier.fillMaxWidth().padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text("联机提示", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
                        Text(msg, style = MaterialTheme.typography.bodyMedium)
                        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                            TextButton(onClick = onExit) { Text("返回大厅") }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LanMiniPill(
    text: String,
    borderColor: Color,
    onClick: () -> Unit,
) {
    Surface(
        modifier = Modifier.clickable(onClick = onClick),
        color = Color(0x99111622),
        shape = RoundedCornerShape(14.dp),
        border = BorderStroke(1.dp, borderColor.copy(alpha = 0.7f)),
    ) {
        Text(
            text = text,
            color = Color.White,
            fontSize = 11.sp,
            modifier = Modifier.padding(horizontal = 9.dp, vertical = 4.dp),
        )
    }
}

@Composable
private fun LanClientUtilityBar(
    playerPort: Int,
    pingMs: Int,
    scaleMode: ScreenScaleMode,
    foldMode: FoldLayoutMode,
    turboCount: Int,
    onToggleScale: () -> Unit,
    onOpenTurbo: () -> Unit,
    onCycleMode: () -> Unit,
    onOpenEditPad: () -> Unit,
    onExit: () -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = 5.dp),
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Surface(
            modifier = Modifier.weight(1.25f).height(30.dp),
            color = Color(0x3322C55E),
            shape = RoundedCornerShape(8.dp),
            border = BorderStroke(1.dp, Color(0xFF22C55E)),
        ) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 4.dp)) {
                Text(
                    text = "${playerPort + 1}P · ${if (pingMs > 0) "${pingMs}ms" else "..."}",
                    color = Color(0xFF86EFAC),
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                )
            }
        }
        LanDeckChip(
            text = if (scaleMode == ScreenScaleMode.STRETCH) "已拉伸" else "拉伸",
            active = scaleMode == ScreenScaleMode.STRETCH,
            activeColor = Color(0xFF10B981),
            modifier = Modifier.weight(1f),
            onClick = onToggleScale,
        )
        LanDeckChip(
            text = if (turboCount > 0) "连($turboCount)" else "连发",
            active = turboCount > 0,
            activeColor = Color(0xFF06B6D4),
            modifier = Modifier.weight(1f),
            onClick = onOpenTurbo,
        )
        LanDeckChip(
            text = foldMode.label,
            active = foldMode == FoldLayoutMode.FORCE_SPLIT,
            activeColor = Color(0xFF0284C7),
            modifier = Modifier.weight(1.1f),
            onClick = onCycleMode,
        )
        LanDeckChip(
            text = "调键",
            modifier = Modifier.weight(0.9f),
            onClick = onOpenEditPad,
        )
        LanDeckChip(
            text = "退出",
            active = true,
            activeColor = Color(0xFFDC2626),
            modifier = Modifier.weight(0.9f),
            onClick = onExit,
        )
    }
}

@Composable
private fun LanDeckChip(
    text: String,
    modifier: Modifier = Modifier,
    active: Boolean = false,
    activeColor: Color = Color(0xFF0284C7),
    onClick: () -> Unit,
) {
    Surface(
        modifier = modifier.height(30.dp).clickable(onClick = onClick),
        color = if (active) activeColor.copy(alpha = 0.28f) else Color(0xFF222836),
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, if (active) activeColor else Color(0xFF334155)),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 3.dp)) {
            Text(
                text = text,
                color = if (active) Color.White else Color(0xFFCBD5E1),
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun LanArcadeMacroBar(
    intervalMs: Long,
    onSendKey: (Boolean, Int) -> Unit,
) {
    val haptic = LocalHapticFeedback.current
    Row(
        modifier = Modifier.fillMaxWidth().padding(start = 6.dp, end = 6.dp, bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        LanMacroHold("投币", listOf(KeyEvent.KEYCODE_BUTTON_SELECT), Color(0xFFCA8A04), Modifier.weight(0.95f), onSendKey)
        LanMacroHold("开始", listOf(KeyEvent.KEYCODE_BUTTON_START), Color(0xFF16A34A), Modifier.weight(0.95f), onSendKey)
        LanMacroHold(
            "A+B 爆气",
            listOf(KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_A),
            Color(0xFFDC2626),
            Modifier.weight(1.35f),
            onSendKey,
        )
        LanMacroHold(
            "B+C 道具",
            listOf(KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_Y),
            Color(0xFF7C3AED),
            Modifier.weight(1.35f),
            onSendKey,
        )
        LanMacroHold(
            "A+B+C",
            listOf(KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_Y),
            Color(0xFFEA580C),
            Modifier.weight(1.1f),
            onSendKey,
        )

        var holdingTurbo by remember { mutableStateOf(false) }
        LaunchedEffect(holdingTurbo, intervalMs) {
            if (!holdingTurbo) {
                onSendKey(false, KeyEvent.KEYCODE_BUTTON_B)
                return@LaunchedEffect
            }
            try {
                while (holdingTurbo) {
                    onSendKey(true, KeyEvent.KEYCODE_BUTTON_B)
                    delay(intervalMs)
                    onSendKey(false, KeyEvent.KEYCODE_BUTTON_B)
                    delay(intervalMs)
                }
            } finally {
                onSendKey(false, KeyEvent.KEYCODE_BUTTON_B)
            }
        }
        Surface(
            modifier =
                Modifier
                    .weight(1.1f)
                    .height(32.dp)
                    .pointerInput(Unit) {
                        awaitEachGesture {
                            awaitFirstDown(requireUnconsumed = false)
                            holdingTurbo = true
                            haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                            waitForUpOrCancellation()
                            holdingTurbo = false
                        }
                    },
            color = if (holdingTurbo) Color(0xFF0891B2) else Color(0x3306B6D4),
            shape = RoundedCornerShape(8.dp),
            border = BorderStroke(1.dp, if (holdingTurbo) Color.White else Color(0xFF22D3EE)),
        ) {
            Box(contentAlignment = Alignment.Center) {
                Text("连发A", color = Color.White, fontSize = 11.sp, fontWeight = FontWeight.SemiBold)
            }
        }
    }
}

@Composable
private fun LanMacroHold(
    label: String,
    keyCodes: List<Int>,
    accentColor: Color,
    modifier: Modifier,
    onSendKey: (Boolean, Int) -> Unit,
) {
    val haptic = LocalHapticFeedback.current
    var pressed by remember { mutableStateOf(false) }
    Surface(
        modifier =
            modifier
                .height(32.dp)
                .pointerInput(keyCodes) {
                    awaitEachGesture {
                        awaitFirstDown(requireUnconsumed = false)
                        pressed = true
                        haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                        keyCodes.forEach { onSendKey(true, it) }
                        waitForUpOrCancellation()
                        pressed = false
                        keyCodes.forEach { onSendKey(false, it) }
                    }
                },
        color = if (pressed) accentColor else accentColor.copy(alpha = 0.22f),
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, if (pressed) Color.White else accentColor.copy(alpha = 0.75f)),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 4.dp)) {
            Text(label, color = Color.White, fontSize = 11.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun LanTurboDialog(
    turboKeys: Set<Int>,
    intervalMs: Long,
    isNes: Boolean,
    onToggleKey: (Int) -> Unit,
    onClearAll: () -> Unit,
    onIntervalChange: (Long) -> Unit,
    onDismiss: () -> Unit,
) {
    val buttons =
        listOf(
            KeyEvent.KEYCODE_BUTTON_A to "A / B(街机)",
            KeyEvent.KEYCODE_BUTTON_B to "B / A(街机)",
            KeyEvent.KEYCODE_BUTTON_X to "X / D",
            KeyEvent.KEYCODE_BUTTON_Y to "Y / C",
            KeyEvent.KEYCODE_BUTTON_L1 to "L1",
            KeyEvent.KEYCODE_BUTTON_R1 to "R1",
        )
    val speeds = listOf(62L to "慢 8/s", 42L to "标准 12/s", 25L to "极速 20/s")

    Dialog(onDismissRequest = onDismiss) {
        Card(modifier = Modifier.fillMaxWidth().wrapContentHeight()) {
            Column(
                modifier = Modifier.fillMaxWidth().padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text("联机手柄连发设置", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
                if (isNes) {
                    Text("FC 手柄「连A」「连B」已默认连发。", style = MaterialTheme.typography.bodySmall)
                }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    buttons.forEach { (code, label) ->
                        FilterChip(
                            selected = turboKeys.contains(code),
                            onClick = { onToggleKey(code) },
                            label = { Text(label) },
                        )
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    speeds.forEach { (ms, label) ->
                        FilterChip(
                            selected = intervalMs == ms,
                            onClick = { onIntervalChange(ms) },
                            label = { Text(label, fontSize = 11.sp) },
                        )
                    }
                }
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                    TextButton(onClick = onClearAll) { Text("全部关闭") }
                    TextButton(onClick = onDismiss) { Text("完成") }
                }
            }
        }
    }
}

package com.swordfish.lemuroid.app.mobile.feature.lan

import android.graphics.Bitmap
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.view.KeyEvent
import android.view.PixelCopy
import com.swordfish.libretrodroid.GLRetroView
import com.swordfish.touchinput.radial.layouts.shared.ComposeTouchLayouts
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import timber.log.Timber
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.ConcurrentHashMap
import kotlin.coroutines.resume
import kotlin.math.roundToInt

data class LanPlayerSlot(
    val port: Int,
    val name: String,
    val remoteIp: String,
)

data class LanHostState(
    val isRunning: Boolean = false,
    val localIps: List<String> = emptyList(),
    val tcpPort: Int = LanProtocol.GAME_TCP_PORT,
    val players: List<LanPlayerSlot> = emptyList(),
    val fps: Int = 0,
    val highQuality: Boolean = false,
    val errorMessage: String? = null,
)

class LanHostServer(
    private val gameTitle: String,
    private val systemId: String,
    private val retroViewProvider: () -> GLRetroView?,
) {
    private val _state = MutableStateFlow(LanHostState())
    val state: StateFlow<LanHostState> = _state.asStateFlow()

    private var serverScope: CoroutineScope? = null
    private var serverSocket: ServerSocket? = null
    private var pixelCopyThread: HandlerThread? = null
    private var pixelCopyHandler: Handler? = null

    private val clientHandlers = ConcurrentHashMap<Int, ClientConnection>()
    private val hostName: String = "${Build.MANUFACTURER} ${Build.MODEL}".trim()

    @Volatile
    private var highQualityMode: Boolean = false

    fun setHighQuality(enabled: Boolean) {
        highQualityMode = enabled
        _state.value = _state.value.copy(highQuality = enabled)
    }

    fun start() {
        if (_state.value.isRunning) return
        stop()

        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        serverScope = scope

        val thread = HandlerThread("LanPixelCopy").apply { start() }
        pixelCopyThread = thread
        pixelCopyHandler = Handler(thread.looper)

        try {
            val socket =
                ServerSocket(LanProtocol.GAME_TCP_PORT).apply {
                    reuseAddress = true
                }
            serverSocket = socket
            val ips = LanProtocol.getLocalLanIpv4Addresses()
            _state.value =
                LanHostState(
                    isRunning = true,
                    localIps = ips,
                    tcpPort = LanProtocol.GAME_TCP_PORT,
                    players = emptyList(),
                    highQuality = highQualityMode,
                    errorMessage = null,
                )

            scope.launch { runUdpBeaconLoop() }
            scope.launch { runTcpAcceptLoop(socket) }
            scope.launch { runFrameCaptureLoop() }
        } catch (e: Throwable) {
            Timber.e(e, "Failed to start LAN host server")
            stop()
            _state.value =
                LanHostState(
                    isRunning = false,
                    errorMessage = "启动联机房间失败: ${e.message}",
                )
        }
    }

    fun stop() {
        clientHandlers.values.forEach { it.close(sendClosedNotice = true) }
        clientHandlers.clear()

        runCatching { serverSocket?.close() }
        serverSocket = null

        serverScope?.cancel()
        serverScope = null

        runCatching { pixelCopyThread?.quitSafely() }
        pixelCopyThread = null
        pixelCopyHandler = null

        _state.value = LanHostState(isRunning = false, highQuality = highQualityMode)
    }

    private suspend fun runUdpBeaconLoop() {
        val udpSocket =
            runCatching {
                DatagramSocket().apply { broadcast = true }
            }.getOrNull() ?: return

        try {
            while (serverScope?.isActive == true) {
                val roomInfo =
                    LanRoomInfo(
                        hostIp = "",
                        tcpPort = LanProtocol.GAME_TCP_PORT,
                        hostName = hostName,
                        gameTitle = gameTitle,
                        systemId = systemId,
                        playerCount = 1 + clientHandlers.size,
                        maxPlayers = LanProtocol.MAX_PLAYERS,
                    )
                val payload = roomInfo.toBeaconJson().toByteArray(Charsets.UTF_8)
                val broadcastAddrs = LanProtocol.getBroadcastAddresses()
                broadcastAddrs.forEach { addr ->
                    runCatching {
                        val packet = DatagramPacket(payload, payload.size, addr, LanProtocol.DISCOVERY_UDP_PORT)
                        udpSocket.send(packet)
                    }
                }
                delay(1200L)
            }
        } finally {
            runCatching { udpSocket.close() }
        }
    }

    private suspend fun runTcpAcceptLoop(server: ServerSocket) {
        while (serverScope?.isActive == true && !server.isClosed) {
            val socket =
                try {
                    server.accept()
                } catch (_: Throwable) {
                    break
                }

            val freePort = findFreePort()
            if (freePort == null) {
                runCatching { socket.close() }
                continue
            }

            runCatching {
                socket.tcpNoDelay = true
                socket.soTimeout = 0
            }

            val remoteIp = socket.inetAddress?.hostAddress ?: "unknown"
            val conn = ClientConnection(port = freePort, socket = socket, remoteIp = remoteIp)
            clientHandlers[freePort] = conn
            refreshPlayersState()
            conn.start(serverScope!!)
        }
    }

    private fun findFreePort(): Int? {
        for (port in 1 until LanProtocol.MAX_PLAYERS) {
            if (!clientHandlers.containsKey(port)) return port
        }
        return null
    }

    private fun refreshPlayersState() {
        val slots =
            clientHandlers.values
                .sortedBy { it.port }
                .map { LanPlayerSlot(it.port, it.deviceName, it.remoteIp) }
        _state.value =
            _state.value.copy(
                localIps = LanProtocol.getLocalLanIpv4Addresses(),
                players = slots,
            )
    }

    private suspend fun runFrameCaptureLoop() {
        var reusableBitmap: Bitmap? = null
        val jpegStream = ByteArrayOutputStream(32 * 1024)
        var framesInWindow = 0
        var lastFpsTimestamp = System.currentTimeMillis()

        try {
            while (serverScope?.isActive == true) {
                if (clientHandlers.isEmpty()) {
                    if (_state.value.fps != 0) {
                        _state.value = _state.value.copy(fps = 0)
                    }
                    delay(200L)
                    continue
                }

                val view = retroViewProvider()
                if (view == null || !view.isAttachedToWindow || view.width < 32 || view.height < 32) {
                    delay(60L)
                    continue
                }

                val targetMaxWidth = if (highQualityMode) 800 else 560
                val jpegQuality = if (highQualityMode) 78 else 66
                val targetFrameMs = if (highQualityMode) 28L else 25L

                val startMs = System.currentTimeMillis()
                val scale = (targetMaxWidth.toFloat() / view.width.toFloat()).coerceAtMost(1f)
                val dstW = (view.width * scale).roundToInt().coerceAtLeast(64)
                val dstH = (view.height * scale).roundToInt().coerceAtLeast(64)

                if (reusableBitmap == null || reusableBitmap.width != dstW || reusableBitmap.height != dstH) {
                    reusableBitmap?.recycle()
                    reusableBitmap = Bitmap.createBitmap(dstW, dstH, Bitmap.Config.RGB_565)
                }

                val copied = captureSurface(view, reusableBitmap)
                if (copied) {
                    jpegStream.reset()
                    reusableBitmap.compress(Bitmap.CompressFormat.JPEG, jpegQuality, jpegStream)
                    val frameBytes = jpegStream.toByteArray()
                    clientHandlers.values.forEach { it.offerFrame(frameBytes) }

                    framesInWindow++
                    val now = System.currentTimeMillis()
                    if (now - lastFpsTimestamp >= 1000L) {
                        val fps = framesInWindow
                        framesInWindow = 0
                        lastFpsTimestamp = now
                        _state.value = _state.value.copy(fps = fps)
                    }
                }

                val elapsed = System.currentTimeMillis() - startMs
                val sleepMs = (targetFrameMs - elapsed).coerceAtLeast(4L)
                delay(sleepMs)
            }
        } finally {
            reusableBitmap?.recycle()
        }
    }

    private suspend fun captureSurface(
        view: GLRetroView,
        dest: Bitmap,
    ): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return false
        val handler = pixelCopyHandler ?: return false
        return suspendCancellableCoroutine { cont ->
            try {
                if (!view.holder.surface.isValid) {
                    if (cont.isActive) cont.resume(false)
                    return@suspendCancellableCoroutine
                }
                PixelCopy.request(
                    view,
                    dest,
                    { result ->
                        if (cont.isActive) {
                            cont.resume(result == PixelCopy.SUCCESS)
                        }
                    },
                    handler,
                )
            } catch (_: Throwable) {
                if (cont.isActive) cont.resume(false)
            }
        }
    }

    private inner class ClientConnection(
        val port: Int,
        val socket: Socket,
        val remoteIp: String,
    ) {
        @Volatile
        var deviceName: String = "${port + 1}P ($remoteIp)"

        private val frameChannel = Channel<ByteArray>(capacity = Channel.CONFLATED)
        private val controlChannel = Channel<Pair<Byte, ByteArray>>(capacity = 32)
        private val pressedKeys = ConcurrentHashMap.newKeySet<Int>()
        private var jobs: List<Job> = emptyList()

        fun offerFrame(jpeg: ByteArray) {
            frameChannel.trySend(jpeg)
        }

        fun start(scope: CoroutineScope) {
            val outStream = DataOutputStream(BufferedOutputStream(socket.getOutputStream(), 32 * 1024))
            val inStream = DataInputStream(BufferedInputStream(socket.getInputStream(), 16 * 1024))

            val writeJob =
                scope.launch {
                    try {
                        val hello = LanProtocol.encodeHello(port, gameTitle, systemId, hostName)
                        LanProtocol.writePacket(outStream, LanProtocol.TYPE_HELLO, hello)

                        while (isActive && !socket.isClosed) {
                            // Drain high-priority control packets first (e.g. PONG)
                            while (true) {
                                val ctrl = controlChannel.tryReceive().getOrNull() ?: break
                                LanProtocol.writePacket(outStream, ctrl.first, ctrl.second)
                            }
                            val frame = frameChannel.receive()
                            LanProtocol.writePacket(outStream, LanProtocol.TYPE_VIDEO_FRAME, frame)
                        }
                    } catch (e: Throwable) {
                        Timber.d("LAN client $port writer ended: ${e.message}")
                    } finally {
                        disconnect()
                    }
                }

            val readJob =
                scope.launch {
                    try {
                        while (isActive && !socket.isClosed) {
                            val (type, payload) = LanProtocol.readPacket(inStream)
                            when (type) {
                                LanProtocol.TYPE_KEY_EVENT -> {
                                    if (payload.size >= 5) {
                                        val (pressed, keyCode) = LanProtocol.decodeKeyEvent(payload)
                                        if (pressed) {
                                            pressedKeys.add(keyCode)
                                        } else {
                                            pressedKeys.remove(keyCode)
                                        }
                                        val action = if (pressed) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
                                        retroViewProvider()?.sendKeyEvent(action, keyCode, port)
                                    }
                                }
                                LanProtocol.TYPE_MOTION_EVENT -> {
                                    if (payload.size >= 12) {
                                        val (source, x, y) = LanProtocol.decodeMotionEvent(payload)
                                        dispatchMotionToRetro(source, x, y, port)
                                    }
                                }
                                LanProtocol.TYPE_PING -> {
                                    controlChannel.trySend(LanProtocol.TYPE_PONG to payload)
                                }
                                LanProtocol.TYPE_CLIENT_INFO -> {
                                    val name = String(payload, Charsets.UTF_8).trim()
                                    if (name.isNotEmpty()) {
                                        deviceName = name
                                        refreshPlayersState()
                                    }
                                }
                            }
                        }
                    } catch (e: Throwable) {
                        Timber.d("LAN client $port reader ended: ${e.message}")
                    } finally {
                        disconnect()
                    }
                }

            jobs = listOf(writeJob, readJob)
        }

        private fun dispatchMotionToRetro(
            source: Int,
            x: Float,
            y: Float,
            targetPort: Int,
        ) {
            val view = retroViewProvider() ?: return
            when (source) {
                ComposeTouchLayouts.MOTION_SOURCE_DPAD -> {
                    view.sendMotionEvent(GLRetroView.MOTION_SOURCE_DPAD, x, y, targetPort)
                }
                ComposeTouchLayouts.MOTION_SOURCE_LEFT_STICK -> {
                    view.sendMotionEvent(GLRetroView.MOTION_SOURCE_ANALOG_LEFT, x, y, targetPort)
                }
                ComposeTouchLayouts.MOTION_SOURCE_RIGHT_STICK,
                ComposeTouchLayouts.MOTION_SOURCE_RIGHT_DPAD,
                -> {
                    view.sendMotionEvent(GLRetroView.MOTION_SOURCE_ANALOG_RIGHT, x, y, targetPort)
                }
                ComposeTouchLayouts.MOTION_SOURCE_DPAD_AND_LEFT_STICK -> {
                    view.sendMotionEvent(GLRetroView.MOTION_SOURCE_ANALOG_LEFT, x, y, targetPort)
                    view.sendMotionEvent(GLRetroView.MOTION_SOURCE_DPAD, x, y, targetPort)
                }
            }
        }

        fun close(sendClosedNotice: Boolean = false) {
            if (sendClosedNotice) {
                runCatching {
                    val out = DataOutputStream(socket.getOutputStream())
                    LanProtocol.writePacket(out, LanProtocol.TYPE_ROOM_CLOSED, ByteArray(0))
                }
            }
            disconnect()
        }

        private fun disconnect() {
            if (clientHandlers.remove(port) != null) {
                // Release all held keys and recenter sticks to prevent stuck inputs
                val view = retroViewProvider()
                pressedKeys.forEach { keyCode ->
                    runCatching { view?.sendKeyEvent(KeyEvent.ACTION_UP, keyCode, port) }
                }
                pressedKeys.clear()
                runCatching {
                    view?.sendMotionEvent(GLRetroView.MOTION_SOURCE_DPAD, 0f, 0f, port)
                    view?.sendMotionEvent(GLRetroView.MOTION_SOURCE_ANALOG_LEFT, 0f, 0f, port)
                    view?.sendMotionEvent(GLRetroView.MOTION_SOURCE_ANALOG_RIGHT, 0f, 0f, port)
                }
                refreshPlayersState()
            }
            frameChannel.close()
            controlChannel.close()
            jobs.forEach { it.cancel() }
            runCatching { socket.close() }
        }
    }
}

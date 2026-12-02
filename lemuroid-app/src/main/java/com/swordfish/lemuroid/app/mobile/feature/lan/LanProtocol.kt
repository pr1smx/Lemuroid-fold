package com.swordfish.lemuroid.app.mobile.feature.lan

import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.Inet4Address
import java.net.InetAddress
import java.net.NetworkInterface

object LanProtocol {
    const val DISCOVERY_UDP_PORT = 45888
    const val GAME_TCP_PORT = 45889
    const val MAX_PLAYERS = 4

    const val TYPE_HELLO: Byte = 1
    const val TYPE_VIDEO_FRAME: Byte = 2
    const val TYPE_KEY_EVENT: Byte = 3
    const val TYPE_MOTION_EVENT: Byte = 4
    const val TYPE_PING: Byte = 5
    const val TYPE_PONG: Byte = 6
    const val TYPE_ROOM_CLOSED: Byte = 7
    const val TYPE_CLIENT_INFO: Byte = 8

    const val MAX_PACKET_BYTES = 2 * 1024 * 1024

    fun writePacket(
        out: DataOutputStream,
        type: Byte,
        payload: ByteArray,
    ) {
        out.writeByte(type.toInt())
        out.writeInt(payload.size)
        if (payload.isNotEmpty()) {
            out.write(payload)
        }
        out.flush()
    }

    fun readPacket(input: DataInputStream): Pair<Byte, ByteArray> {
        val type = input.readByte()
        val length = input.readInt()
        if (length < 0 || length > MAX_PACKET_BYTES) {
            throw IllegalStateException("Invalid LAN packet length: $length")
        }
        val payload = ByteArray(length)
        if (length > 0) {
            input.readFully(payload)
        }
        return type to payload
    }

    fun encodeHello(
        port: Int,
        gameTitle: String,
        systemId: String,
        hostName: String,
    ): ByteArray {
        val json =
            JSONObject().apply {
                put("port", port)
                put("gameTitle", gameTitle)
                put("systemId", systemId)
                put("hostName", hostName)
            }
        return json.toString().toByteArray(Charsets.UTF_8)
    }

    fun decodeHello(bytes: ByteArray): LanHelloMessage {
        val json = JSONObject(String(bytes, Charsets.UTF_8))
        return LanHelloMessage(
            port = json.optInt("port", 1),
            gameTitle = json.optString("gameTitle", "联机游戏"),
            systemId = json.optString("systemId", "fbneo"),
            hostName = json.optString("hostName", "房主"),
        )
    }

    fun encodeKeyEvent(
        pressed: Boolean,
        keyCode: Int,
    ): ByteArray {
        val buf = ByteArray(5)
        buf[0] = if (pressed) 1 else 0
        buf[1] = ((keyCode ushr 24) and 0xFF).toByte()
        buf[2] = ((keyCode ushr 16) and 0xFF).toByte()
        buf[3] = ((keyCode ushr 8) and 0xFF).toByte()
        buf[4] = (keyCode and 0xFF).toByte()
        return buf
    }

    fun decodeKeyEvent(bytes: ByteArray): Pair<Boolean, Int> {
        val pressed = bytes[0].toInt() != 0
        val keyCode =
            ((bytes[1].toInt() and 0xFF) shl 24) or
                ((bytes[2].toInt() and 0xFF) shl 16) or
                ((bytes[3].toInt() and 0xFF) shl 8) or
                (bytes[4].toInt() and 0xFF)
        return pressed to keyCode
    }

    fun encodeMotionEvent(
        source: Int,
        xAxis: Float,
        yAxis: Float,
    ): ByteArray {
        val buf = ByteArray(12)
        putInt(buf, 0, source)
        putInt(buf, 4, java.lang.Float.floatToRawIntBits(xAxis))
        putInt(buf, 8, java.lang.Float.floatToRawIntBits(yAxis))
        return buf
    }

    fun decodeMotionEvent(bytes: ByteArray): Triple<Int, Float, Float> {
        val source = getInt(bytes, 0)
        val xAxis = java.lang.Float.intBitsToFloat(getInt(bytes, 4))
        val yAxis = java.lang.Float.intBitsToFloat(getInt(bytes, 8))
        return Triple(source, xAxis, yAxis)
    }

    fun encodeLong(value: Long): ByteArray {
        val buf = ByteArray(8)
        for (i in 0 until 8) {
            buf[i] = ((value ushr ((7 - i) * 8)) and 0xFF).toByte()
        }
        return buf
    }

    fun decodeLong(bytes: ByteArray): Long {
        var result = 0L
        for (i in 0 until 8) {
            result = (result shl 8) or (bytes[i].toLong() and 0xFFL)
        }
        return result
    }

    private fun putInt(
        buf: ByteArray,
        offset: Int,
        v: Int,
    ) {
        buf[offset] = ((v ushr 24) and 0xFF).toByte()
        buf[offset + 1] = ((v ushr 16) and 0xFF).toByte()
        buf[offset + 2] = ((v ushr 8) and 0xFF).toByte()
        buf[offset + 3] = (v and 0xFF).toByte()
    }

    private fun getInt(
        buf: ByteArray,
        offset: Int,
    ): Int {
        return ((buf[offset].toInt() and 0xFF) shl 24) or
            ((buf[offset + 1].toInt() and 0xFF) shl 16) or
            ((buf[offset + 2].toInt() and 0xFF) shl 8) or
            (buf[offset + 3].toInt() and 0xFF)
    }

    fun getLocalLanIpv4Addresses(): List<String> {
        val preferred = mutableListOf<String>()
        val fallback = mutableListOf<String>()
        runCatching {
            val interfaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching
            while (interfaces.hasMoreElements()) {
                val iface = interfaces.nextElement()
                if (!iface.isUp || iface.isLoopback) continue
                val name = iface.name.lowercase()
                val addrs = iface.inetAddresses
                while (addrs.hasMoreElements()) {
                    val addr = addrs.nextElement()
                    if (addr is Inet4Address && !addr.isLoopbackAddress) {
                        val ip = addr.hostAddress ?: continue
                        if (name.startsWith("wlan") || name.startsWith("ap") || name.startsWith("swlan")) {
                            preferred.add(ip)
                        } else if (ip.startsWith("192.168.") || ip.startsWith("10.") || ip.startsWith("172.")) {
                            fallback.add(ip)
                        }
                    }
                }
            }
        }
        return (preferred + fallback).distinct()
    }

    fun getBroadcastAddresses(): List<InetAddress> {
        val result = linkedSetOf<InetAddress>()
        runCatching {
            val interfaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching
            while (interfaces.hasMoreElements()) {
                val iface = interfaces.nextElement()
                if (!iface.isUp || iface.isLoopback) continue
                iface.interfaceAddresses.forEach { ifAddr ->
                    val broadcast = ifAddr.broadcast
                    if (broadcast is Inet4Address) {
                        result.add(broadcast)
                    }
                }
            }
        }
        runCatching { result.add(InetAddress.getByName("255.255.255.255")) }
        return result.toList()
    }
}

data class LanHelloMessage(
    val port: Int,
    val gameTitle: String,
    val systemId: String,
    val hostName: String,
)

data class LanRoomInfo(
    val hostIp: String,
    val tcpPort: Int,
    val hostName: String,
    val gameTitle: String,
    val systemId: String,
    val playerCount: Int,
    val maxPlayers: Int,
    val lastSeenMs: Long = System.currentTimeMillis(),
) {
    fun toBeaconJson(): String {
        return JSONObject().apply {
            put("magic", "FOLDRETRO_LAN_V1")
            put("tcpPort", tcpPort)
            put("hostName", hostName)
            put("gameTitle", gameTitle)
            put("systemId", systemId)
            put("playerCount", playerCount)
            put("maxPlayers", maxPlayers)
        }.toString()
    }

    companion object {
        fun fromBeaconJson(
            raw: String,
            senderIp: String,
        ): LanRoomInfo? {
            return runCatching {
                val json = JSONObject(raw)
                if (json.optString("magic") != "FOLDRETRO_LAN_V1") return null
                LanRoomInfo(
                    hostIp = senderIp,
                    tcpPort = json.optInt("tcpPort", LanProtocol.GAME_TCP_PORT),
                    hostName = json.optString("hostName", "房主"),
                    gameTitle = json.optString("gameTitle", "联机游戏"),
                    systemId = json.optString("systemId", "fbneo"),
                    playerCount = json.optInt("playerCount", 1),
                    maxPlayers = json.optInt("maxPlayers", LanProtocol.MAX_PLAYERS),
                )
            }.getOrNull()
        }
    }
}

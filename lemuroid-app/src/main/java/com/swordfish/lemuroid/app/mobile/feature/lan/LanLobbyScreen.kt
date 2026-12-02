package com.swordfish.lemuroid.app.mobile.feature.lan

import android.content.Context
import android.net.wifi.WifiManager
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress

@Composable
fun LanLobbyScreen(modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val roomsMap = remember { mutableStateMapOf<String, LanRoomInfo>() }
    val prefs = remember { context.getSharedPreferences("fold_lan_prefs", Context.MODE_PRIVATE) }
    var manualIp by remember { mutableStateOf(prefs.getString("last_host_ip", "") ?: "") }
    val myIps = remember { LanProtocol.getLocalLanIpv4Addresses() }

    // Acquire Wi-Fi multicast lock while browsing LAN rooms so OPPO/Xiaomi phones receive UDP broadcasts
    DisposableEffect(Unit) {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        val lock =
            runCatching {
                wifi?.createMulticastLock("fold_lan_discovery")?.apply {
                    setReferenceCounted(false)
                    acquire()
                }
            }.getOrNull()
        onDispose {
            runCatching { if (lock?.isHeld == true) lock.release() }
        }
    }

    LaunchedEffect(Unit) {
        // Prune stale rooms every 2 seconds
        launch {
            while (isActive) {
                delay(2000L)
                val now = System.currentTimeMillis()
                val expired = roomsMap.entries.filter { now - it.value.lastSeenMs > 5000L }.map { it.key }
                expired.forEach { roomsMap.remove(it) }
            }
        }

        // Listen for UDP room broadcasts
        withContext(Dispatchers.IO) {
            val socket =
                runCatching {
                    DatagramSocket(null).apply {
                        reuseAddress = true
                        broadcast = true
                        bind(InetSocketAddress(LanProtocol.DISCOVERY_UDP_PORT))
                        soTimeout = 1000
                    }
                }.getOrNull() ?: return@withContext

            val buffer = ByteArray(2048)
            try {
                while (isActive) {
                    val packet = DatagramPacket(buffer, buffer.size)
                    try {
                        socket.receive(packet)
                        val senderIp = packet.address?.hostAddress ?: continue
                        val raw = String(packet.data, packet.offset, packet.length, Charsets.UTF_8)
                        val info = LanRoomInfo.fromBeaconJson(raw, senderIp) ?: continue
                        withContext(Dispatchers.Main) {
                            roomsMap[senderIp] = info.copy(lastSeenMs = System.currentTimeMillis())
                        }
                    } catch (_: Throwable) {
                        // Receive timeout, continue loop
                    }
                }
            } finally {
                runCatching { socket.close() }
            }
        }
    }

    val roomList = roomsMap.values.sortedByDescending { it.lastSeenMs }

    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item(key = "lan_intro_card") {
            ElevatedCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = "局域网远程同乐（免拷游戏 · 0秒开黑）",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        text = "1. 房主先打开任意游戏（如三国战纪、恐龙快打、魂斗罗），点击游戏底部「联机」开启房间。\n" +
                            "2. 好友连同一 Wi-Fi 或房主热点，在下方自动搜到房间点「加入」即可当 2P/3P/4P，无需下载 ROM！",
                        style = MaterialTheme.typography.bodySmall,
                    )
                    if (myIps.isNotEmpty()) {
                        Text(
                            text = "本机局域网 IP：${myIps.joinToString(" / ")}",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.primary,
                        )
                    }
                }
            }
        }

        item(key = "lan_manual_ip_card") {
            ElevatedCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = "手动输入房主 IP 直连（备用）",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        OutlinedTextField(
                            value = manualIp,
                            onValueChange = { manualIp = it.trim() },
                            modifier = Modifier.weight(1f),
                            placeholder = { Text("例如 192.168.1.88") },
                            singleLine = true,
                            shape = RoundedCornerShape(10.dp),
                        )
                        Button(
                            enabled = manualIp.isNotBlank(),
                            onClick = {
                                prefs.edit().putString("last_host_ip", manualIp).apply()
                                LanClientActivity.launch(
                                    context = context,
                                    hostIp = manualIp,
                                    tcpPort = LanProtocol.GAME_TCP_PORT,
                                    gameTitle = "连接中...",
                                    systemId = "fbneo",
                                )
                            },
                        ) {
                            Text("直连")
                        }
                    }
                }
            }
        }

        item(key = "lan_rooms_header") {
            Text(
                text =
                    if (roomList.isEmpty()) {
                        "正在自动搜索同一局域网下的房间..."
                    } else {
                        "发现 ${roomList.size} 个局域网房间（点击直接加入）"
                    },
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier.padding(top = 4.dp),
            )
        }

        if (roomList.isEmpty()) {
            item(key = "lan_empty_hint") {
                ElevatedCard(modifier = Modifier.fillMaxWidth()) {
                    Column(
                        modifier = Modifier.fillMaxWidth().padding(20.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Text(
                            text = "暂未发现附近房间",
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = FontWeight.Medium,
                        )
                        Spacer(modifier = Modifier.height(6.dp))
                        Text(
                            text = "请确认房主已在游戏内开启「联机」，且两台手机连接同一个 Wi-Fi 或手机热点；若路由器拦截广播，可直接输入房主 IP 直连。",
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
            }
        } else {
            items(roomList, key = { it.hostIp }) { room ->
                ElevatedCard(
                    modifier = Modifier.fillMaxWidth(),
                    onClick = {
                        prefs.edit().putString("last_host_ip", room.hostIp).apply()
                        LanClientActivity.launch(
                            context = context,
                            hostIp = room.hostIp,
                            tcpPort = room.tcpPort,
                            gameTitle = room.gameTitle,
                            systemId = room.systemId,
                        )
                    },
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(14.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Text(
                                text = room.gameTitle,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.Bold,
                            )
                            Text(
                                text = "房主：${room.hostName}  ·  ${room.hostIp}",
                                fontSize = 12.sp,
                            )
                            Text(
                                text = "平台：${room.systemId.uppercase()}  ·  当前人数：${room.playerCount}/${room.maxPlayers}",
                                fontSize = 12.sp,
                                color = MaterialTheme.colorScheme.primary,
                            )
                        }
                        Button(
                            onClick = {
                                prefs.edit().putString("last_host_ip", room.hostIp).apply()
                                LanClientActivity.launch(
                                    context = context,
                                    hostIp = room.hostIp,
                                    tcpPort = room.tcpPort,
                                    gameTitle = room.gameTitle,
                                    systemId = room.systemId,
                                )
                            },
                        ) {
                            Text("加入")
                        }
                    }
                }
            }
        }
    }
}

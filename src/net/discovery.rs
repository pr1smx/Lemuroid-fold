use crate::net::protocol::{
    DISCOVERY_MAGIC, DISCOVERY_MULTICAST_V4, DISCOVERY_QUERY_MAGIC, PROTOCOL_VERSION, RoomBeacon,
};
use anyhow::Result;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone)]
pub struct DiscoveredRoom {
    pub beacon: RoomBeacon,
    pub host_ip: IpAddr,
    pub last_seen: Instant,
}

#[derive(Debug, Clone)]
pub struct LocalIpv4Interface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub netmask: Ipv4Addr,
    pub broadcast: Ipv4Addr,
}

/// Enumerates all non-loopback, non-link-local IPv4 interfaces on this machine.
pub fn local_ipv4_interfaces() -> Vec<LocalIpv4Interface> {
    let mut out = Vec::new();
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return out;
    };
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = iface.addr {
            let ip = v4.ip;
            let oct = ip.octets();
            // Skip APIPA link-local 169.254.x.x
            if oct[0] == 169 && oct[1] == 254 {
                continue;
            }
            let mask_u32 = u32::from(v4.netmask);
            let ip_u32 = u32::from(ip);
            let bcast = v4
                .broadcast
                .unwrap_or_else(|| Ipv4Addr::from(ip_u32 | !mask_u32));
            out.push(LocalIpv4Interface {
                name: iface.name,
                ip,
                netmask: v4.netmask,
                broadcast: bcast,
            });
        }
    }
    out
}

/// Returns human-friendly local LAN IPv4 addresses (prioritizing common LAN subnets 192.168/10/172).
pub fn local_lan_ip_strings() -> Vec<String> {
    let mut ifaces = local_ipv4_interfaces();
    ifaces.sort_by_key(|i| {
        let o = i.ip.octets();
        let prio = if o[0] == 192 && o[1] == 168 {
            0
        } else if o[0] == 10 {
            1
        } else if o[0] == 172 && (16..=31).contains(&o[1]) {
            2
        } else {
            3
        };
        (prio, i.ip)
    });
    ifaces.into_iter().map(|i| i.ip.to_string()).collect()
}

fn bind_reusable_udp(bind_ip: Ipv4Addr, port: u16) -> Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = socket.set_reuse_port(true);
    socket.set_broadcast(true)?;
    let addr = SocketAddr::new(IpAddr::V4(bind_ip), port);
    socket.bind(&addr.into())?;
    socket.set_nonblocking(true)?;
    let std_sock: StdUdpSocket = socket.into();
    Ok(UdpSocket::from_std(std_sock)?)
}

fn encode_beacon_packet(beacon: &RoomBeacon) -> Option<Vec<u8>> {
    let payload = bincode::serialize(beacon).ok()?;
    let mut pkt = Vec::with_capacity(DISCOVERY_MAGIC.len() + payload.len());
    pkt.extend_from_slice(DISCOVERY_MAGIC);
    pkt.extend_from_slice(&payload);
    Some(pkt)
}

fn decode_beacon_packet(buf: &[u8]) -> Option<RoomBeacon> {
    if buf.len() <= DISCOVERY_MAGIC.len() || &buf[..DISCOVERY_MAGIC.len()] != DISCOVERY_MAGIC {
        return None;
    }
    let beacon = bincode::deserialize::<RoomBeacon>(&buf[DISCOVERY_MAGIC.len()..]).ok()?;
    if beacon.protocol_version == PROTOCOL_VERSION {
        Some(beacon)
    } else {
        None
    }
}

pub struct DiscoveryClient {
    scan_tx: mpsc::UnboundedSender<()>,
    stop_tx: watch::Sender<bool>,
}

impl DiscoveryClient {
    /// Triggers an immediate active scan (directed broadcasts + multicast + /24 unicast sweep).
    pub fn trigger_scan(&self) {
        let _ = self.scan_tx.send(());
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for DiscoveryClient {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts passive listener (UDP broadcast + multicast) AND active scanner (/24 unicast + probe).
/// Also answers incoming `DISCOVERY_QUERY_MAGIC` if this machine is currently hosting a room!
pub fn spawn_discovery_service(
    runtime: &tokio::runtime::Handle,
    discovery_port: u16,
    rooms: Arc<Mutex<HashMap<u64, DiscoveredRoom>>>,
    hosted_beacon: Arc<Mutex<Option<RoomBeacon>>>,
) -> DiscoveryClient {
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let (scan_tx, mut scan_rx) = mpsc::unbounded_channel::<()>();

    runtime.spawn(async move {
        let sock = match bind_reusable_udp(Ipv4Addr::UNSPECIFIED, discovery_port) {
            Ok(s) => Arc::new(s),
            Err(e) => {
                tracing::warn!("局域网发现监听端口 {} 绑定失败: {}", discovery_port, e);
                return;
            }
        };

        // Join IPv4 multicast group on all active NICs (plus UNSPECIFIED)
        let mcast = Ipv4Addr::from(DISCOVERY_MULTICAST_V4);
        let _ = sock.join_multicast_v4(mcast, Ipv4Addr::UNSPECIFIED);
        let _ = sock.set_multicast_loop_v4(true);
        for iface in local_ipv4_interfaces() {
            let _ = sock.join_multicast_v4(mcast, iface.ip);
        }

        tracing::info!(
            "局域网发现服务已启动 UDP :{} (本机 IP: {:?})",
            discovery_port,
            local_lan_ip_strings()
        );

        // Kick off an automatic active scan shortly after startup
        let _ = send_active_discovery_probes(&sock, discovery_port).await;

        let mut buf = [0u8; 4096];
        let mut cleanup = tokio::time::interval(Duration::from_secs(1));
        let mut periodic_probe = tokio::time::interval(Duration::from_secs(6));
        let mut host_bcast = tokio::time::interval(Duration::from_millis(850));

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = cleanup.tick() => {
                    if let Ok(mut map) = rooms.lock() {
                        let now = Instant::now();
                        map.retain(|_, r| now.duration_since(r.last_seen) < Duration::from_secs(6));
                    }
                }
                _ = host_bcast.tick() => {
                    let beacon_opt = hosted_beacon.lock().ok().and_then(|g| g.clone());
                    if let Some(beacon) = beacon_opt {
                        if let Some(pkt) = encode_beacon_packet(&beacon) {
                            broadcast_on_all_nics(&sock, &pkt, discovery_port).await;
                        }
                    }
                }
                _ = periodic_probe.tick() => {
                    // Only actively probe when not hosting (or always, cheap 8-byte probe)
                    let is_hosting = hosted_beacon.lock().ok().and_then(|g| g.as_ref().map(|_| ())).is_some();
                    if !is_hosting {
                        let _ = send_quick_broadcast_probe(&sock, discovery_port).await;
                    }
                }
                Some(()) = scan_rx.recv() => {
                    tracing::info!("正在主动扫描局域网全部活跃网段 (广播 + 组播 + /24 单播探测)...");
                    let _ = send_active_discovery_probes(&sock, discovery_port).await;
                }
                recv = sock.recv_from(&mut buf) => {
                    if let Ok((n, src)) = recv {
                        // 1. Incoming room announcement
                        if let Some(beacon) = decode_beacon_packet(&buf[..n]) {
                            if let Ok(mut map) = rooms.lock() {
                                map.insert(beacon.room_id, DiscoveredRoom {
                                    beacon,
                                    host_ip: src.ip(),
                                    last_seen: Instant::now(),
                                });
                            }
                            continue;
                        }
                        // 2. Incoming active discovery query -> if we are hosting, reply directly via unicast!
                        if n >= DISCOVERY_QUERY_MAGIC.len() && &buf[..DISCOVERY_QUERY_MAGIC.len()] == DISCOVERY_QUERY_MAGIC {
                            let beacon_opt = hosted_beacon.lock().ok().and_then(|g| g.clone());
                            if let Some(beacon) = beacon_opt {
                                if let Some(pkt) = encode_beacon_packet(&beacon) {
                                    let _ = sock.send_to(&pkt, src).await;
                                }
                            }
                        }
                    }
                }
            }
        }
    });

    DiscoveryClient { scan_tx, stop_tx }
}

/// Sends a packet via:
/// 1) Each physical NIC's directed subnet broadcast (binding source IP per NIC to beat Windows virtual NIC routing!)
/// 2) Global 255.255.255.255 broadcast
/// 3) Multicast 239.255.45.68
/// 4) Localhost 127.0.0.1 (for same-PC dual-instance testing)
async fn broadcast_on_all_nics(default_sock: &UdpSocket, pkt: &[u8], port: u16) {
    let mcast_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::from(DISCOVERY_MULTICAST_V4)), port);
    let global_bcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), port);
    let local_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

    let _ = default_sock.send_to(pkt, global_bcast).await;
    let _ = default_sock.send_to(pkt, mcast_addr).await;
    let _ = default_sock.send_to(pkt, local_addr).await;

    for iface in local_ipv4_interfaces() {
        if let Ok(nic_sock) = bind_reusable_udp(iface.ip, 0) {
            let dir_bcast = SocketAddr::new(IpAddr::V4(iface.broadcast), port);
            let _ = nic_sock.send_to(pkt, dir_bcast).await;
            let _ = nic_sock.send_to(pkt, global_bcast).await;
            let _ = nic_sock.send_to(pkt, mcast_addr).await;
        }
    }
}

async fn send_quick_broadcast_probe(default_sock: &UdpSocket, port: u16) -> Result<()> {
    broadcast_on_all_nics(default_sock, DISCOVERY_QUERY_MAGIC, port).await;
    Ok(())
}

/// Full active LAN discovery: broadcasts + multicast + fast /24 unicast sweep on every private LAN NIC.
/// Even if a Wi-Fi router drops all broadcast/multicast packets, unicast probes reach the host directly!
async fn send_active_discovery_probes(default_sock: &UdpSocket, port: u16) -> Result<()> {
    // 1. Send directed broadcast + multicast queries from the listening socket so unicast replies land directly back on it!
    let mcast_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::from(DISCOVERY_MULTICAST_V4)), port);
    let global_bcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), port);
    let local_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

    let _ = default_sock.send_to(DISCOVERY_QUERY_MAGIC, global_bcast).await;
    let _ = default_sock.send_to(DISCOVERY_QUERY_MAGIC, mcast_addr).await;
    let _ = default_sock.send_to(DISCOVERY_QUERY_MAGIC, local_addr).await;

    let ifaces = local_ipv4_interfaces();
    for iface in &ifaces {
        let dir_bcast = SocketAddr::new(IpAddr::V4(iface.broadcast), port);
        let _ = default_sock.send_to(DISCOVERY_QUERY_MAGIC, dir_bcast).await;

        // Sweep the /24 subnet via direct unicast (only on standard private LAN subnets)
        let o = iface.ip.octets();
        let is_private_lan = o[0] == 192 && o[1] == 168
            || o[0] == 10
            || (o[0] == 172 && (16..=31).contains(&o[1]));
        if !is_private_lan {
            continue;
        }
        for last_octet in 1u8..=254u8 {
            if last_octet == o[3] {
                continue;
            }
            let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(o[0], o[1], o[2], last_octet)), port);
            let _ = default_sock.send_to(DISCOVERY_QUERY_MAGIC, target).await;
            if last_octet % 32 == 0 {
                tokio::task::yield_now().await;
            }
        }
    }
    Ok(())
}

/// Legacy helper kept for host standalone broadcaster when using an independent socket/port.
pub fn spawn_discovery_broadcaster(
    runtime: &tokio::runtime::Handle,
    discovery_port: u16,
    beacon_state: Arc<Mutex<RoomBeacon>>,
) -> watch::Sender<bool> {
    let (stop_tx, mut stop_rx) = watch::channel(false);

    runtime.spawn(async move {
        // Bind on discovery_port with SO_REUSEADDR so we ALSO hear direct unicast DISCOVERY_QUERY_MAGIC from clients!
        let sock = match bind_reusable_udp(Ipv4Addr::UNSPECIFIED, discovery_port)
            .or_else(|_| bind_reusable_udp(Ipv4Addr::UNSPECIFIED, 0))
        {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("局域网广播套接字创建失败: {}", e);
                return;
            }
        };
        let mcast = Ipv4Addr::from(DISCOVERY_MULTICAST_V4);
        let _ = sock.join_multicast_v4(mcast, Ipv4Addr::UNSPECIFIED);
        for iface in local_ipv4_interfaces() {
            let _ = sock.join_multicast_v4(mcast, iface.ip);
        }

        let mut ticker = tokio::time::interval(Duration::from_millis(800));
        let mut buf = [0u8; 512];

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let beacon_opt = beacon_state.lock().ok().map(|b| b.clone());
                    if let Some(beacon) = beacon_opt {
                        if let Some(pkt) = encode_beacon_packet(&beacon) {
                            broadcast_on_all_nics(&sock, &pkt, discovery_port).await;
                        }
                    }
                }
                recv = sock.recv_from(&mut buf) => {
                    if let Ok((n, src)) = recv {
                        if n >= DISCOVERY_QUERY_MAGIC.len() && &buf[..DISCOVERY_QUERY_MAGIC.len()] == DISCOVERY_QUERY_MAGIC {
                            let beacon_opt = beacon_state.lock().ok().map(|b| b.clone());
                            if let Some(beacon) = beacon_opt {
                                if let Some(pkt) = encode_beacon_packet(&beacon) {
                                    let _ = sock.send_to(&pkt, src).await;
                                }
                            }
                        }
                    }
                }
            }
        }
    });

    stop_tx
}

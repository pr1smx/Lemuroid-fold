use crate::cheat::CheatEntry;
use crate::libretro::core::MAX_PLAYERS;
use crate::net::discovery;
use crate::net::protocol::*;
use crate::net::rom_sync::HostedFileEntry;
use anyhow::Result;
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Notify, mpsc, watch};

const FILE_CHUNK_SIZE: usize = 256 * 1024;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_CLIENT_MEDIA_QUEUE: usize = 4;
const MAX_RESCUED_AUDIO_SAMPLES: usize = 4800;

struct ClientMediaInner {
    frames: VecDeque<HostToClient>,
    rescued_audio_sr: u32,
    rescued_audio_pcm: Vec<i16>,
}

/// Congestion-safe per-client media queue:
/// - Keyframes ALWAYS clear stale pending frames and are NEVER dropped.
/// - Audio from any dropped/superseded frames is rescued and attached to the next frame.
/// - Tracks exact pending count in `global_backlog` so the Host encoder applies smooth backpressure.
struct ClientMediaQueue {
    inner: Mutex<ClientMediaInner>,
    notify: Notify,
    global_backlog: Arc<AtomicUsize>,
}

impl ClientMediaQueue {
    fn new(global_backlog: Arc<AtomicUsize>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ClientMediaInner {
                frames: VecDeque::with_capacity(MAX_CLIENT_MEDIA_QUEUE + 1),
                rescued_audio_sr: 44100,
                rescued_audio_pcm: Vec::new(),
            }),
            notify: Notify::new(),
            global_backlog,
        })
    }

    fn rescue_audio_locked(inner: &mut ClientMediaInner, sr: u32, pcm: &[i16]) {
        if pcm.is_empty() {
            return;
        }
        if sr != inner.rescued_audio_sr && !inner.rescued_audio_pcm.is_empty() {
            inner.rescued_audio_pcm.clear();
        }
        inner.rescued_audio_sr = sr;
        inner.rescued_audio_pcm.extend_from_slice(pcm);
        if inner.rescued_audio_pcm.len() > MAX_RESCUED_AUDIO_SAMPLES {
            let drop_n = inner.rescued_audio_pcm.len() - MAX_RESCUED_AUDIO_SAMPLES;
            inner.rescued_audio_pcm.drain(..drop_n);
        }
    }

    fn attach_rescued_audio(inner: &mut ClientMediaInner, msg: &mut HostToClient) {
        if inner.rescued_audio_pcm.is_empty() {
            return;
        }
        if let HostToClient::StreamMedia {
            audio_sample_rate,
            audio_pcm,
            ..
        } = msg
        {
            if *audio_sample_rate == inner.rescued_audio_sr || audio_pcm.is_empty() {
                let mut combined = std::mem::take(&mut inner.rescued_audio_pcm);
                combined.extend_from_slice(audio_pcm);
                if combined.len() > MAX_RESCUED_AUDIO_SAMPLES {
                    let drop_n = combined.len() - MAX_RESCUED_AUDIO_SAMPLES;
                    combined.drain(..drop_n);
                }
                *audio_sample_rate = inner.rescued_audio_sr;
                *audio_pcm = combined;
            } else {
                inner.rescued_audio_pcm.clear();
            }
        }
    }

    fn push_keyframe(&self, mut msg: HostToClient) {
        let mut inner = self.inner.lock().unwrap();
        let cleared = inner.frames.len();
        while let Some(old) = inner.frames.pop_front() {
            if let HostToClient::StreamMedia {
                audio_sample_rate,
                audio_pcm,
                ..
            } = old
            {
                Self::rescue_audio_locked(&mut inner, audio_sample_rate, &audio_pcm);
            }
        }
        if cleared > 0 {
            self.global_backlog.fetch_sub(cleared, Ordering::Relaxed);
        }
        Self::attach_rescued_audio(&mut inner, &mut msg);
        inner.frames.push_back(msg);
        self.global_backlog.fetch_add(1, Ordering::Relaxed);
        drop(inner);
        self.notify.notify_one();
    }

    /// Returns `true` if accepted, or `false` if congested (drops stale deltas & rescues audio).
    fn push_delta(&self, mut msg: HostToClient) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.frames.len() >= MAX_CLIENT_MEDIA_QUEUE {
            let cleared = inner.frames.len();
            while let Some(old) = inner.frames.pop_front() {
                if let HostToClient::StreamMedia {
                    audio_sample_rate,
                    audio_pcm,
                    ..
                } = old
                {
                    Self::rescue_audio_locked(&mut inner, audio_sample_rate, &audio_pcm);
                }
            }
            if cleared > 0 {
                self.global_backlog.fetch_sub(cleared, Ordering::Relaxed);
            }
            if let HostToClient::StreamMedia {
                audio_sample_rate,
                audio_pcm,
                ..
            } = msg
            {
                Self::rescue_audio_locked(&mut inner, audio_sample_rate, &audio_pcm);
            }
            return false;
        }
        Self::attach_rescued_audio(&mut inner, &mut msg);
        inner.frames.push_back(msg);
        self.global_backlog.fetch_add(1, Ordering::Relaxed);
        drop(inner);
        self.notify.notify_one();
        true
    }

    fn rescue_audio(&self, sr: u32, pcm: &[i16]) {
        if pcm.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        Self::rescue_audio_locked(&mut inner, sr, pcm);
    }

    fn pop(&self) -> Option<HostToClient> {
        let mut inner = self.inner.lock().unwrap();
        let item = inner.frames.pop_front();
        if item.is_some() {
            self.global_backlog.fetch_sub(1, Ordering::Relaxed);
        }
        item
    }

    fn clear_all(&self) {
        let mut inner = self.inner.lock().unwrap();
        let cleared = inner.frames.len();
        inner.frames.clear();
        inner.rescued_audio_pcm.clear();
        if cleared > 0 {
            self.global_backlog.fetch_sub(cleared, Ordering::Relaxed);
        }
    }

    async fn notified(&self) {
        self.notify.notified().await;
    }
}

impl Drop for ClientMediaQueue {
    fn drop(&mut self) {
        self.clear_all();
    }
}

#[derive(Debug)]
pub enum HostEvent {
    ClientConnected {
        client_id: u32,
        nickname: String,
    },
    ClientRequestJoinSnapshot {
        client_id: u32,
        nickname: String,
        desired_seat: Option<u8>,
    },
    ClientRequestResync {
        client_id: u32,
    },
    ClientSeatChanged {
        client_id: u32,
        old_seat: Option<u8>,
        new_seat: Option<u8>,
    },
    ClientInputs {
        seat: usize,
        inputs: Vec<(u64, u16)>,
    },
    StreamClientInput {
        seat: usize,
        mask: u16,
    },
    StreamClientNeedsKeyframe,
    StreamCodecCounts {
        lz4_clients: usize,
        h264_clients: usize,
    },
    ClientDisconnected {
        client_id: u32,
        nickname: String,
        freed_seat: Option<u8>,
        reason: String,
    },
    PlayersChanged(Vec<PlayerInfo>),
    Error(String),
}

#[derive(Debug)]
pub enum HostCommand {
    SendJoinSnapshot {
        client_id: u32,
        assigned_seat: Option<u8>,
        frame: u64,
        compressed_state: Vec<u8>,
        state_crc32: u32,
        cheats: Vec<CheatEntry>,
    },
    SendResyncSnapshot {
        client_id: u32,
        frame: u64,
        compressed_state: Vec<u8>,
        state_crc32: u32,
    },
    BroadcastFrameBundle {
        latest_frame: u64,
        frames: Vec<(u64, [u16; MAX_PLAYERS])>,
        state_check: Option<(u64, u32)>,
    },
    BroadcastStreamMedia {
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        video_lz4: Vec<u8>,
        audio_sample_rate: u32,
        audio_pcm: Vec<i16>,
    },
    BroadcastStreamH264 {
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        nal_bytes: Vec<u8>,
    },
    BroadcastStreamAudio {
        frame: u64,
        sample_rate: u32,
        pcm: Vec<i16>,
    },
    BroadcastCheats {
        apply_at_frame: u64,
        cheats: Vec<CheatEntry>,
    },
    ChangeGame {
        core_id: String,
        game_title: String,
        primary_rom_rel_path: String,
        max_players: u8,
        hosted_files: Vec<HostedFileEntry>,
    },
    SetHostSeat(Option<u8>),
    Shutdown(String),
}

struct ConnectedClient {
    client_id: u32,
    nickname: String,
    seat: Option<u8>,
    ping_ms: u32,
    udp_addr: SocketAddr,
    udp_confirmed: bool,
    tcp_tx: mpsc::UnboundedSender<HostToClient>,
    media_q: Arc<ClientMediaQueue>,
    stream_codec: StreamCodec,
    joined: bool,
    need_keyframe: bool,
    last_active: Instant,
}

struct SharedRoomState {
    room_name: String,
    host_name: String,
    host_seat: Option<u8>,
    core_id: String,
    game_title: String,
    primary_rom_rel_path: String,
    max_players: u8,
    input_delay: u8,
    max_rollback: u8,
    udp_port: u16,
    netplay_mode: NetplayMode,
    host_supports_h264: bool,
    media_backlog: Arc<AtomicUsize>,
    last_kf_request: Instant,
    files: HashMap<String, HostedFileEntry>,
    file_specs: Vec<RequiredFileSpec>,
    clients: HashMap<u32, ConnectedClient>,
    next_client_id: u32,
}

impl SharedRoomState {
    fn player_list(&self) -> Vec<PlayerInfo> {
        let mut list = vec![PlayerInfo {
            client_id: 0,
            nickname: self.host_name.clone(),
            seat: self.host_seat,
            ping_ms: 0,
            is_host: true,
        }];
        let mut clients: Vec<&ConnectedClient> = self.clients.values().collect();
        clients.sort_by_key(|c| c.client_id);
        for c in clients {
            list.push(PlayerInfo {
                client_id: c.client_id,
                nickname: c.nickname.clone(),
                seat: c.seat,
                ping_ms: c.ping_ms,
                is_host: false,
            });
        }
        list
    }

    fn seat_taken(&self, seat: u8, ignore_client: Option<u32>) -> bool {
        if self.host_seat == Some(seat) && ignore_client != Some(0) {
            return true;
        }
        self.clients.values().any(|c| {
            c.seat == Some(seat) && Some(c.client_id) != ignore_client
        })
    }

    fn allocate_seat(&self, desired: Option<u8>, client_id: u32) -> Option<u8> {
        let max_p = self.max_players.min(MAX_PLAYERS as u8);
        if let Some(d) = desired {
            if d < max_p && !self.seat_taken(d, Some(client_id)) {
                return Some(d);
            }
        }
        for s in 0..max_p {
            if !self.seat_taken(s, Some(client_id)) {
                return Some(s);
            }
        }
        None // Full -> Spectator
    }

    fn broadcast_tcp(&self, msg: HostToClient) {
        for c in self.clients.values() {
            let _ = c.tcp_tx.send(msg.clone());
        }
    }

    fn codec_counts(&self) -> (usize, usize) {
        let mut lz4 = 0usize;
        let mut h264 = 0usize;
        for c in self.clients.values() {
            if !c.joined {
                continue;
            }
            match c.stream_codec {
                StreamCodec::Rgb565Lz4 => lz4 += 1,
                StreamCodec::H264 => h264 += 1,
            }
        }
        (lz4, h264)
    }
}

pub struct HostHandle {
    pub cmd_tx: mpsc::UnboundedSender<HostCommand>,
    pub event_rx: std::sync::mpsc::Receiver<HostEvent>,
    pub control_port: u16,
    pub udp_port: u16,
    /// Lock-free count of unsent StreamMedia frames across connected clients (for encoder backpressure)
    pub media_backlog: Arc<AtomicUsize>,
    stop_tx: watch::Sender<bool>,
    discovery_stop: Option<watch::Sender<bool>>,
    shared_hosted_beacon: Option<Arc<Mutex<Option<RoomBeacon>>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl HostHandle {
    pub fn stop(&self, reason: &str) {
        let _ = self.cmd_tx.send(HostCommand::Shutdown(reason.to_string()));
        if !self.tasks.is_empty() {
            std::thread::sleep(Duration::from_millis(35));
        }
        let _ = self.stop_tx.send(true);
        if let Some(ref s) = self.discovery_stop {
            let _ = s.send(true);
        }
        if let Some(ref slot) = self.shared_hosted_beacon {
            if let Ok(mut g) = slot.lock() {
                *g = None;
            }
        }
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl Drop for HostHandle {
    fn drop(&mut self) {
        self.stop("主机已关闭房间");
    }
}

#[derive(Clone)]
pub struct HostStartParams {
    pub room_name: String,
    pub host_name: String,
    pub discovery_port: u16,
    pub control_port: u16,
    pub udp_port: u16,
    pub core_id: String,
    pub game_title: String,
    pub primary_rom_rel_path: String,
    pub max_players: u8,
    pub input_delay: u8,
    pub max_rollback: u8,
    pub netplay_mode: NetplayMode,
    pub host_supports_h264: bool,
    pub hosted_files: Vec<HostedFileEntry>,
    pub shared_hosted_beacon: Option<Arc<Mutex<Option<RoomBeacon>>>>,
}

fn bind_host_udp(port: u16) -> Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
    sock.bind(&addr.into())?;
    sock.set_nonblocking(true)?;
    let std_sock: StdUdpSocket = sock.into();
    Ok(UdpSocket::from_std(std_sock)?)
}

pub fn start_host(
    runtime: &tokio::runtime::Handle,
    params: HostStartParams,
) -> Result<HostHandle> {
    let room_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;

    let (tcp_listener, actual_control_port) = runtime.block_on(async {
        let mut bound = None;
        if params.control_port != 0 {
            // Retry briefly so the previous room's listener finishes closing and we stay on the firewalled port!
            for _ in 0..16 {
                if let Ok(l) = TcpListener::bind(("0.0.0.0", params.control_port)).await {
                    bound = Some(l);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let listener = match bound {
            Some(l) => l,
            None => TcpListener::bind(("0.0.0.0", 0)).await?,
        };
        let port = listener.local_addr()?.port();
        Ok::<_, anyhow::Error>((listener, port))
    })?;

    let (udp_sock, actual_udp_port) = runtime.block_on(async {
        let mut bound = None;
        if params.udp_port != 0 {
            for _ in 0..10 {
                if let Ok(s) = bind_host_udp(params.udp_port) {
                    bound = Some(s);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        }
        let s = match bound {
            Some(s) => s,
            None => bind_host_udp(0)?,
        };
        let port = s.local_addr()?.port();
        Ok::<_, anyhow::Error>((Arc::new(s), port))
    })?;

    let mut files_map = HashMap::new();
    let mut file_specs = Vec::new();
    for entry in params.hosted_files {
        file_specs.push(entry.spec.clone());
        files_map.insert(entry.spec.file_id.clone(), entry);
    }

    let media_backlog = Arc::new(AtomicUsize::new(0));
    let shared = Arc::new(Mutex::new(SharedRoomState {
        room_name: params.room_name.clone(),
        host_name: params.host_name.clone(),
        host_seat: Some(0), // Host starts on 1P
        core_id: params.core_id.clone(),
        game_title: params.game_title.clone(),
        primary_rom_rel_path: params.primary_rom_rel_path.clone(),
        max_players: params.max_players,
        input_delay: params.input_delay,
        max_rollback: params.max_rollback,
        udp_port: actual_udp_port,
        netplay_mode: params.netplay_mode,
        host_supports_h264: params.host_supports_h264,
        media_backlog: Arc::clone(&media_backlog),
        last_kf_request: Instant::now() - Duration::from_secs(1),
        files: files_map,
        file_specs,
        clients: HashMap::new(),
        next_client_id: 1,
    }));

    let initial_beacon = RoomBeacon {
        protocol_version: PROTOCOL_VERSION,
        room_id,
        room_name: params.room_name,
        host_name: params.host_name,
        control_port: actual_control_port,
        udp_port: actual_udp_port,
        core_id: params.core_id,
        game_title: params.game_title,
        game_rel_path: params.primary_rom_rel_path,
        player_count: 1,
        max_players: params.max_players,
        current_frame: 0,
        netplay_mode: params.netplay_mode,
    };

    let beacon = Arc::new(Mutex::new(initial_beacon.clone()));
    let shared_slot = params.shared_hosted_beacon.clone();

    let discovery_stop = if let Some(ref slot) = shared_slot {
        if let Ok(mut g) = slot.lock() {
            *g = Some(initial_beacon);
        }
        None
    } else {
        Some(discovery::spawn_discovery_broadcaster(
            runtime,
            params.discovery_port,
            Arc::clone(&beacon),
        ))
    };

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<HostCommand>();
    let (event_tx, event_rx) = std::sync::mpsc::channel::<HostEvent>();
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let mut tasks = Vec::new();

    // 1. UDP Receive Loop (Client inputs)
    {
        let udp_rx_sock = Arc::clone(&udp_sock);
        let shared_udp = Arc::clone(&shared);
        let event_tx_udp = event_tx.clone();
        let mut stop_rx_udp = stop_rx.clone();
        tasks.push(runtime.spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = stop_rx_udp.changed() => {
                        if *stop_rx_udp.borrow() { break; }
                    }
                    recv = udp_rx_sock.recv_from(&mut buf) => {
                        if let Ok((n, src)) = recv {
                            match bincode::deserialize::<UdpNetplayPacket>(&buf[..n]) {
                                Ok(UdpNetplayPacket::ClientInput { client_id, seat, inputs, .. }) => {
                                    let valid_seat = {
                                        let mut st = shared_udp.lock().unwrap();
                                        if let Some(c) = st.clients.get_mut(&client_id) {
                                            c.last_active = Instant::now();
                                            c.udp_addr = src;
                                            c.udp_confirmed = true;
                                            if c.seat == Some(seat) { Some(seat as usize) } else { None }
                                        } else {
                                            None
                                        }
                                    };
                                    if let Some(seat_idx) = valid_seat {
                                        let _ = event_tx_udp.send(HostEvent::ClientInputs {
                                            seat: seat_idx,
                                            inputs,
                                        });
                                    }
                                }
                                Ok(UdpNetplayPacket::StreamInput { client_id, seat, mask }) => {
                                    let valid_seat = {
                                        let mut st = shared_udp.lock().unwrap();
                                        if let Some(c) = st.clients.get_mut(&client_id) {
                                            c.last_active = Instant::now();
                                            c.udp_addr = src;
                                            c.udp_confirmed = true;
                                            if c.seat == Some(seat) { Some(seat as usize) } else { None }
                                        } else {
                                            None
                                        }
                                    };
                                    if let Some(seat_idx) = valid_seat {
                                        let _ = event_tx_udp.send(HostEvent::StreamClientInput {
                                            seat: seat_idx,
                                            mask,
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }));
    }

    // 2. TCP Accept Loop + Command Handler + Heartbeat Reaper
    {
        let shared_main = Arc::clone(&shared);
        let beacon_main = Arc::clone(&beacon);
        let shared_slot_main = shared_slot.clone();
        let udp_tx_sock = Arc::clone(&udp_sock);
        let event_tx_main = event_tx.clone();
        let rt_handle = runtime.clone();
        let sync_slot = move |b: &RoomBeacon| {
            if let Some(ref slot) = shared_slot_main {
                if let Ok(mut g) = slot.lock() {
                    *g = Some(b.clone());
                }
            }
        };
        let shared_slot_for_tcp = shared_slot.clone();
        tasks.push(runtime.spawn(async move {
            let mut reaper = tokio::time::interval(Duration::from_secs(2));
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() { break; }
                    }
                    _ = reaper.tick() => {
                        let timed_out: Vec<(u32, String, Option<u8>)> = {
                            let mut st = shared_main.lock().unwrap();
                            let now = Instant::now();
                            let dead_ids: Vec<u32> = st.clients.iter()
                                .filter(|(_, c)| now.duration_since(c.last_active) > CLIENT_TIMEOUT)
                                .map(|(&id, _)| id)
                                .collect();
                            let mut out = Vec::new();
                            for id in dead_ids {
                                if let Some(c) = st.clients.remove(&id) {
                                    out.push((id, c.nickname, c.seat));
                                }
                            }
                            if !out.is_empty() {
                                let players = st.player_list();
                                let (lz4_c, h264_c) = st.codec_counts();
                                st.broadcast_tcp(HostToClient::PlayersUpdated { players: players.clone() });
                                if let Ok(mut b) = beacon_main.lock() {
                                    b.player_count = players.len() as u8;
                                    sync_slot(&b);
                                }
                                let _ = event_tx_main.send(HostEvent::PlayersChanged(players));
                                let _ = event_tx_main.send(HostEvent::StreamCodecCounts {
                                    lz4_clients: lz4_c,
                                    h264_clients: h264_c,
                                });
                            }
                            out
                        };
                        for (id, nick, seat) in timed_out {
                            let _ = event_tx_main.send(HostEvent::ClientDisconnected {
                                client_id: id,
                                nickname: nick,
                                freed_seat: seat,
                                reason: "连接超时".into(),
                            });
                        }
                    }
                    accept_res = tcp_listener.accept() => {
                        if let Ok((stream, peer_addr)) = accept_res {
                            let _ = stream.set_nodelay(true);
                            // Keep kernel TCP send buffer compact (~64KB) so Wi-Fi bursts never
                            // accumulate 400-500ms of stale video frames inside the OS socket buffer!
                            let sock_ref = SockRef::from(&stream);
                            let _ = sock_ref.set_send_buffer_size(64 * 1024);
                            let sh = Arc::clone(&shared_main);
                            let bc = Arc::clone(&beacon_main);
                            let sl = shared_slot_for_tcp.clone();
                            let ev = event_tx_main.clone();
                            rt_handle.spawn(handle_client_tcp(stream, peer_addr, sh, bc, sl, ev));
                        }
                    }
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            HostCommand::SendJoinSnapshot { client_id, assigned_seat, frame, compressed_state, state_crc32, cheats } => {
                                let (seat, players, target_tx, is_stream, codec_counts) = {
                                    let mut st = shared_main.lock().unwrap();
                                    let seat = st.allocate_seat(assigned_seat, client_id);
                                    let is_stream = st.netplay_mode == NetplayMode::Stream;
                                    if let Some(c) = st.clients.get_mut(&client_id) {
                                        c.seat = seat;
                                        c.joined = true;
                                        c.need_keyframe = true;
                                    }
                                    let players = st.player_list();
                                    let counts = st.codec_counts();
                                    let target_tx = st.clients.get(&client_id).map(|c| c.tcp_tx.clone());
                                    if let Ok(mut b) = beacon_main.lock() {
                                        b.player_count = players.len() as u8;
                                        sync_slot(&b);
                                    }
                                    st.broadcast_tcp(HostToClient::PlayersUpdated { players: players.clone() });
                                    (seat, players, target_tx, is_stream, counts)
                                };
                                let _ = event_tx_main.send(HostEvent::PlayersChanged(players.clone()));
                                if is_stream {
                                    let _ = event_tx_main.send(HostEvent::StreamCodecCounts {
                                        lz4_clients: codec_counts.0,
                                        h264_clients: codec_counts.1,
                                    });
                                }
                                if let Some(tx) = target_tx {
                                    let _ = tx.send(HostToClient::JoinSnapshot {
                                        assigned_seat: seat,
                                        frame,
                                        compressed_state,
                                        state_crc32,
                                        cheats,
                                        players,
                                    });
                                }
                                if is_stream {
                                    let _ = event_tx_main.send(HostEvent::StreamClientNeedsKeyframe);
                                }
                            }
                            HostCommand::SendResyncSnapshot { client_id, frame, compressed_state, state_crc32 } => {
                                let tx = shared_main.lock().unwrap().clients.get(&client_id).map(|c| c.tcp_tx.clone());
                                if let Some(tx) = tx {
                                    let _ = tx.send(HostToClient::ResyncSnapshot {
                                        frame,
                                        compressed_state,
                                        state_crc32,
                                    });
                                }
                            }
                            HostCommand::BroadcastFrameBundle { latest_frame, frames, state_check } => {
                                if let Ok(mut b) = beacon_main.lock() {
                                    b.current_frame = latest_frame;
                                    sync_slot(&b);
                                }
                                let (udp_addrs, tcp_txs): (Vec<SocketAddr>, Vec<mpsc::UnboundedSender<HostToClient>>) = {
                                    let st = shared_main.lock().unwrap();
                                    let u = st.clients.values().map(|c| c.udp_addr).collect();
                                    // Always send tiny (~60B) frame bundles over TCP_NODELAY too so Android Wi-Fi
                                    // UDP bursts/drops NEVER starve the client or cause permanent desync!
                                    let t = st.clients.values().map(|c| c.tcp_tx.clone()).collect();
                                    (u, t)
                                };
                                if !udp_addrs.is_empty() {
                                    let pkt = UdpNetplayPacket::HostFrameBundle {
                                        latest_frame,
                                        frames: frames.clone(),
                                        state_check,
                                    };
                                    if let Ok(bytes) = bincode::serialize(&pkt) {
                                        for addr in udp_addrs {
                                            let _ = udp_tx_sock.send_to(&bytes, addr).await;
                                        }
                                    }
                                }
                                if !tcp_txs.is_empty() {
                                    let tcp_msg = HostToClient::FrameBundle {
                                        latest_frame,
                                        frames,
                                        state_check,
                                    };
                                    for tx in tcp_txs {
                                        let _ = tx.send(tcp_msg.clone());
                                    }
                                }
                            }
                            HostCommand::BroadcastStreamMedia {
                                frame,
                                width,
                                height,
                                aspect_ratio,
                                is_keyframe,
                                video_lz4,
                                audio_sample_rate,
                                audio_pcm,
                            } => {
                                if let Ok(mut b) = beacon_main.lock() {
                                    b.current_frame = frame;
                                    sync_slot(&b);
                                }
                                let msg = HostToClient::StreamMedia {
                                    frame,
                                    width,
                                    height,
                                    aspect_ratio,
                                    is_keyframe,
                                    video_lz4,
                                    audio_sample_rate,
                                    audio_pcm,
                                };
                                let mut need_kf_signal = false;
                                {
                                    let mut st = shared_main.lock().unwrap();
                                    for c in st.clients.values_mut() {
                                        if !c.joined || c.stream_codec != StreamCodec::Rgb565Lz4 {
                                            continue;
                                        }
                                        if is_keyframe {
                                            c.media_q.push_keyframe(msg.clone());
                                            c.need_keyframe = false;
                                        } else if c.need_keyframe {
                                            if let HostToClient::StreamMedia {
                                                audio_sample_rate: sr,
                                                audio_pcm: ref pcm,
                                                ..
                                            } = msg
                                            {
                                                c.media_q.rescue_audio(sr, pcm);
                                            }
                                            need_kf_signal = true;
                                        } else if !c.media_q.push_delta(msg.clone()) {
                                            c.need_keyframe = true;
                                            need_kf_signal = true;
                                        }
                                    }
                                    if need_kf_signal {
                                        // Throttle keyframe requests to prevent keyframe storms during Wi-Fi spikes
                                        if st.last_kf_request.elapsed() >= Duration::from_millis(200) {
                                            st.last_kf_request = Instant::now();
                                        } else {
                                            need_kf_signal = false;
                                        }
                                    }
                                }
                                if need_kf_signal {
                                    let _ = event_tx_main.send(HostEvent::StreamClientNeedsKeyframe);
                                }
                            }
                            HostCommand::BroadcastStreamH264 {
                                frame,
                                width,
                                height,
                                aspect_ratio,
                                is_keyframe,
                                nal_bytes,
                            } => {
                                if nal_bytes.is_empty() {
                                    continue;
                                }
                                if let Ok(mut b) = beacon_main.lock() {
                                    b.current_frame = frame;
                                    sync_slot(&b);
                                }
                                let (udp_targets, tcp_targets): (Vec<SocketAddr>, Vec<Arc<ClientMediaQueue>>) = {
                                    let mut st = shared_main.lock().unwrap();
                                    let mut u = Vec::new();
                                    let mut t = Vec::new();
                                    for c in st.clients.values_mut() {
                                        if !c.joined || c.stream_codec != StreamCodec::H264 {
                                            continue;
                                        }
                                        if is_keyframe {
                                            c.need_keyframe = false;
                                        }
                                        if c.udp_confirmed {
                                            u.push(c.udp_addr);
                                        } else {
                                            t.push(Arc::clone(&c.media_q));
                                        }
                                    }
                                    (u, t)
                                };
                                if !udp_targets.is_empty() {
                                    let total_chunks = ((nal_bytes.len() + H264_UDP_CHUNK_BYTES - 1)
                                        / H264_UDP_CHUNK_BYTES)
                                        .max(1) as u16;
                                    for (idx, slice) in nal_bytes.chunks(H264_UDP_CHUNK_BYTES).enumerate() {
                                        let pkt = UdpNetplayPacket::StreamH264Chunk {
                                            frame,
                                            width,
                                            height,
                                            aspect_ratio,
                                            is_keyframe,
                                            chunk_idx: idx as u16,
                                            chunk_count: total_chunks,
                                            data: slice.to_vec(),
                                        };
                                        if let Ok(bytes) = bincode::serialize(&pkt) {
                                            for &addr in &udp_targets {
                                                let _ = udp_tx_sock.send_to(&bytes, addr).await;
                                            }
                                        }
                                    }
                                }
                                if !tcp_targets.is_empty() {
                                    let msg = HostToClient::StreamH264 {
                                        frame,
                                        width,
                                        height,
                                        aspect_ratio,
                                        is_keyframe,
                                        nal_bytes,
                                    };
                                    for q in tcp_targets {
                                        if is_keyframe {
                                            q.push_keyframe(msg.clone());
                                        } else {
                                            let _ = q.push_delta(msg.clone());
                                        }
                                    }
                                }
                            }
                            HostCommand::BroadcastStreamAudio {
                                frame,
                                sample_rate,
                                pcm,
                            } => {
                                if pcm.is_empty() {
                                    continue;
                                }
                                let (udp_targets, tcp_targets): (
                                    Vec<SocketAddr>,
                                    Vec<mpsc::UnboundedSender<HostToClient>>,
                                ) = {
                                    let st = shared_main.lock().unwrap();
                                    let mut u = Vec::new();
                                    let mut t = Vec::new();
                                    for c in st.clients.values() {
                                        if !c.joined || c.stream_codec != StreamCodec::H264 {
                                            continue;
                                        }
                                        if c.udp_confirmed {
                                            u.push(c.udp_addr);
                                        } else {
                                            t.push(c.tcp_tx.clone());
                                        }
                                    }
                                    (u, t)
                                };
                                if !udp_targets.is_empty() {
                                    // Split stereo PCM into MTU-safe <= 600 i16 samples (~1200 bytes)
                                    for chunk in pcm.chunks(600) {
                                        let pkt = UdpNetplayPacket::StreamAudio {
                                            frame,
                                            sample_rate,
                                            pcm: chunk.to_vec(),
                                        };
                                        if let Ok(bytes) = bincode::serialize(&pkt) {
                                            for &addr in &udp_targets {
                                                let _ = udp_tx_sock.send_to(&bytes, addr).await;
                                            }
                                        }
                                    }
                                }
                                if !tcp_targets.is_empty() {
                                    let msg = HostToClient::StreamAudio { sample_rate, pcm };
                                    for tx in tcp_targets {
                                        let _ = tx.send(msg.clone());
                                    }
                                }
                            }
                            HostCommand::BroadcastCheats { apply_at_frame, cheats } => {
                                let st = shared_main.lock().unwrap();
                                st.broadcast_tcp(HostToClient::CheatsUpdated { apply_at_frame, cheats });
                            }
                            HostCommand::ChangeGame { core_id, game_title, primary_rom_rel_path, max_players, hosted_files } => {
                                let mut files_map = HashMap::new();
                                let mut file_specs = Vec::new();
                                for entry in hosted_files {
                                    file_specs.push(entry.spec.clone());
                                    files_map.insert(entry.spec.file_id.clone(), entry);
                                }
                                {
                                    let mut st = shared_main.lock().unwrap();
                                    st.core_id = core_id.clone();
                                    st.game_title = game_title.clone();
                                    st.primary_rom_rel_path = primary_rom_rel_path.clone();
                                    st.max_players = max_players;
                                    st.files = files_map;
                                    st.file_specs = file_specs.clone();
                                    let mode = st.netplay_mode;
                                    let outgoing_files = if mode == NetplayMode::Stream {
                                        for c in st.clients.values_mut() {
                                            c.need_keyframe = true;
                                        }
                                        Vec::new()
                                    } else {
                                        file_specs
                                    };
                                    st.broadcast_tcp(HostToClient::GameChanged {
                                        core_id: core_id.clone(),
                                        game_title: game_title.clone(),
                                        primary_rom_rel_path: primary_rom_rel_path.clone(),
                                        netplay_mode: mode,
                                        files: outgoing_files,
                                    });
                                }
                                if let Ok(mut b) = beacon_main.lock() {
                                    b.core_id = core_id;
                                    b.game_title = game_title;
                                    b.game_rel_path = primary_rom_rel_path;
                                    b.max_players = max_players;
                                    b.current_frame = 0;
                                    sync_slot(&b);
                                }
                            }
                            HostCommand::SetHostSeat(new_seat) => {
                                let players = {
                                    let mut st = shared_main.lock().unwrap();
                                    let valid = match new_seat {
                                        None => true,
                                        Some(s) => s < st.max_players && !st.seat_taken(s, Some(0)),
                                    };
                                    if valid {
                                        st.host_seat = new_seat;
                                    }
                                    let p = st.player_list();
                                    st.broadcast_tcp(HostToClient::PlayersUpdated { players: p.clone() });
                                    p
                                };
                                let _ = event_tx_main.send(HostEvent::PlayersChanged(players));
                            }
                            HostCommand::Shutdown(reason) => {
                                let st = shared_main.lock().unwrap();
                                st.broadcast_tcp(HostToClient::HostClosing { reason });
                                break;
                            }
                        }
                    }
                }
            }
        }));
    }

    Ok(HostHandle {
        cmd_tx,
        event_rx,
        control_port: actual_control_port,
        udp_port: actual_udp_port,
        media_backlog,
        stop_tx,
        discovery_stop,
        shared_hosted_beacon: shared_slot,
        tasks,
    })
}

async fn handle_client_tcp(
    stream: TcpStream,
    peer_addr: SocketAddr,
    shared: Arc<Mutex<SharedRoomState>>,
    beacon: Arc<Mutex<RoomBeacon>>,
    shared_slot: Option<Arc<Mutex<Option<RoomBeacon>>>>,
    event_tx: std::sync::mpsc::Sender<HostEvent>,
) {
    let (mut reader, mut writer) = stream.into_split();

    // 1. Expect Hello
    let hello = match tokio::time::timeout(Duration::from_secs(5), read_framed::<_, ClientToHost>(&mut reader)).await {
        Ok(Ok(ClientToHost::Hello { protocol_version, nickname, installed_cores, udp_port, supports_h264 })) => {
            (protocol_version, nickname, installed_cores, udp_port, supports_h264)
        }
        _ => return,
    };
    let (proto_ver, nickname, installed_cores, client_udp_port, client_supports_h264) = hello;

    if proto_ver != PROTOCOL_VERSION {
        let _ = write_framed(&mut writer, &HostToClient::Reject {
            reason: format!("协议版本不兼容 (客户端={}, 主机={})", proto_ver, PROTOCOL_VERSION),
        }).await;
        return;
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<HostToClient>();
    let media_q = {
        let st = shared.lock().unwrap();
        ClientMediaQueue::new(Arc::clone(&st.media_backlog))
    };
    let join_res: Result<u32, String> = {
        let mut st = shared.lock().unwrap();
        let require_core = st.netplay_mode == NetplayMode::Rollback;
        if require_core && !installed_cores.iter().any(|c| c == &st.core_id) {
            Err(format!("客户端缺少所需核心: {}_libretro", st.core_id))
        } else {
            let id = st.next_client_id;
            st.next_client_id += 1;
            let udp_addr = SocketAddr::new(peer_addr.ip(), client_udp_port);
            let negotiated_codec =
                if st.netplay_mode == NetplayMode::Stream && st.host_supports_h264 && client_supports_h264 {
                    StreamCodec::H264
                } else {
                    StreamCodec::Rgb565Lz4
                };
            st.clients.insert(id, ConnectedClient {
                client_id: id,
                nickname: nickname.clone(),
                seat: None,
                ping_ms: 0,
                udp_addr,
                udp_confirmed: false,
                tcp_tx: tx.clone(),
                media_q: Arc::clone(&media_q),
                stream_codec: negotiated_codec,
                joined: false,
                need_keyframe: true,
                last_active: Instant::now(),
            });
            let welcome_files = if st.netplay_mode == NetplayMode::Stream {
                Vec::new()
            } else {
                st.file_specs.clone()
            };
            let welcome = HostToClient::Welcome {
                client_id: id,
                room_name: st.room_name.clone(),
                host_name: st.host_name.clone(),
                core_id: st.core_id.clone(),
                game_title: st.game_title.clone(),
                primary_rom_rel_path: st.primary_rom_rel_path.clone(),
                max_players: st.max_players,
                input_delay: st.input_delay,
                max_rollback: st.max_rollback,
                udp_port: st.udp_port,
                netplay_mode: st.netplay_mode,
                stream_codec: negotiated_codec,
                files: welcome_files,
                players: st.player_list(),
            };
            let _ = tx.send(welcome);
            if let Ok(mut b) = beacon.lock() {
                b.player_count = st.player_list().len() as u8;
                if let Some(ref slot) = shared_slot {
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(b.clone());
                    }
                }
            }
            Ok(id)
        }
    };
    let client_id = match join_res {
        Ok(id) => id,
        Err(reason) => {
            let _ = write_framed(&mut writer, &HostToClient::Reject { reason }).await;
            return;
        }
    };

    let _ = event_tx.send(HostEvent::ClientConnected {
        client_id,
        nickname: nickname.clone(),
    });

    // Spawn prioritized writer task: control messages ALWAYS preempt media frames,
    // and Keyframes always replace stale queued deltas!
    let media_q_writer = Arc::clone(&media_q);
    let writer_task = tokio::spawn(async move {
        loop {
            while let Ok(msg) = rx.try_recv() {
                if write_framed(&mut writer, &msg).await.is_err() {
                    return;
                }
            }
            if let Some(msg) = media_q_writer.pop() {
                if write_framed(&mut writer, &msg).await.is_err() {
                    return;
                }
                continue;
            }
            tokio::select! {
                biased;
                ctl = rx.recv() => {
                    match ctl {
                        Some(msg) => {
                            if write_framed(&mut writer, &msg).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = media_q_writer.notified() => {}
            }
        }
    });

    let mut leave_reason = "连接已断开".to_string();

    loop {
        match read_framed::<_, ClientToHost>(&mut reader).await {
            Ok(msg) => {
                {
                    let mut st = shared.lock().unwrap();
                    if let Some(c) = st.clients.get_mut(&client_id) {
                        c.last_active = Instant::now();
                    }
                }
                match msg {
                    ClientToHost::RequestFile { file_id, offset } => {
                        let local_path = {
                            let st = shared.lock().unwrap();
                            st.files.get(&file_id).map(|e| e.local_path.clone())
                        };
                        if let Some(path) = local_path {
                            let tx_file = tx.clone();
                            let sh_file = Arc::clone(&shared);
                            tokio::spawn(async move {
                                if let Ok(mut f) = File::open(&path).await {
                                    let _ = f.seek(std::io::SeekFrom::Start(offset)).await;
                                    let mut cur_off = offset;
                                    let mut buf = vec![0u8; FILE_CHUNK_SIZE];
                                    loop {
                                        if let Ok(mut st) = sh_file.lock() {
                                            if let Some(c) = st.clients.get_mut(&client_id) {
                                                c.last_active = Instant::now();
                                            }
                                        }
                                        match f.read(&mut buf).await {
                                            Ok(0) => {
                                                let _ = tx_file.send(HostToClient::FileChunk {
                                                    file_id: file_id.clone(),
                                                    offset: cur_off,
                                                    data: Vec::new(),
                                                    eof: true,
                                                });
                                                break;
                                            }
                                            Ok(n) => {
                                                let chunk = buf[..n].to_vec();
                                                if tx_file.send(HostToClient::FileChunk {
                                                    file_id: file_id.clone(),
                                                    offset: cur_off,
                                                    data: chunk,
                                                    eof: false,
                                                }).is_err() {
                                                    break;
                                                }
                                                cur_off += n as u64;
                                            }
                                            Err(_) => break,
                                        }
                                    }
                                }
                            });
                        }
                    }
                    ClientToHost::ReadyToJoin { desired_seat } => {
                        let _ = event_tx.send(HostEvent::ClientRequestJoinSnapshot {
                            client_id,
                            nickname: nickname.clone(),
                            desired_seat,
                        });
                    }
                    ClientToHost::RequestSeatChange { seat } => {
                        let change = {
                            let mut st = shared.lock().unwrap();
                            let valid = match seat {
                                None => true,
                                Some(s) => s < st.max_players && !st.seat_taken(s, Some(client_id)),
                            };
                            if valid {
                                let old = st.clients.get(&client_id).and_then(|c| c.seat);
                                if let Some(c) = st.clients.get_mut(&client_id) {
                                    c.seat = seat;
                                }
                                let players = st.player_list();
                                st.broadcast_tcp(HostToClient::PlayersUpdated { players: players.clone() });
                                Some((old, seat, players))
                            } else {
                                None
                            }
                        };
                        if let Some((old_seat, new_seat, players)) = change {
                            let _ = event_tx.send(HostEvent::ClientSeatChanged {
                                client_id,
                                old_seat,
                                new_seat,
                            });
                            let _ = event_tx.send(HostEvent::PlayersChanged(players));
                        }
                    }
                    ClientToHost::RequestResync { .. } => {
                        let is_stream = {
                            let mut st = shared.lock().unwrap();
                            if st.netplay_mode == NetplayMode::Stream {
                                if let Some(c) = st.clients.get_mut(&client_id) {
                                    c.need_keyframe = true;
                                }
                                true
                            } else {
                                false
                            }
                        };
                        if is_stream {
                            let _ = event_tx.send(HostEvent::StreamClientNeedsKeyframe);
                        } else {
                            let _ = event_tx.send(HostEvent::ClientRequestResync { client_id });
                        }
                    }
                    ClientToHost::InputFrame { seat, inputs, .. } => {
                        let valid_seat = {
                            let st = shared.lock().unwrap();
                            st.clients
                                .get(&client_id)
                                .and_then(|c| if c.seat == Some(seat) { Some(seat as usize) } else { None })
                        };
                        if let Some(seat_idx) = valid_seat {
                            let _ = event_tx.send(HostEvent::ClientInputs {
                                seat: seat_idx,
                                inputs,
                            });
                        }
                    }
                    ClientToHost::StreamInput { seat, mask } => {
                        let valid_seat = {
                            let st = shared.lock().unwrap();
                            st.clients
                                .get(&client_id)
                                .and_then(|c| if c.seat == Some(seat) { Some(seat as usize) } else { None })
                        };
                        if let Some(seat_idx) = valid_seat {
                            let _ = event_tx.send(HostEvent::StreamClientInput {
                                seat: seat_idx,
                                mask,
                            });
                        }
                    }
                    ClientToHost::Ping { seq, client_time_ms } => {
                        let _ = tx.send(HostToClient::Pong { seq, client_time_ms });
                    }
                    ClientToHost::Leave { reason } => {
                        leave_reason = reason;
                        break;
                    }
                    ClientToHost::Hello { .. } => {}
                }
            }
            Err(_) => break,
        }
    }

    writer_task.abort();
    media_q.clear_all();

    // Cleanup on disconnect
    let (client_opt, players, codec_counts) = {
        let mut st = shared.lock().unwrap();
        let c = st.clients.remove(&client_id);
        let players = st.player_list();
        let counts = st.codec_counts();
        st.broadcast_tcp(HostToClient::PlayersUpdated { players: players.clone() });
        if let Ok(mut b) = beacon.lock() {
            b.player_count = players.len() as u8;
            if let Some(ref slot) = shared_slot {
                if let Ok(mut g) = slot.lock() {
                    *g = Some(b.clone());
                }
            }
        }
        (c, players, counts)
    };
    if let Some(c) = client_opt {
        let _ = event_tx.send(HostEvent::PlayersChanged(players));
        let _ = event_tx.send(HostEvent::StreamCodecCounts {
            lz4_clients: codec_counts.0,
            h264_clients: codec_counts.1,
        });
        let _ = event_tx.send(HostEvent::ClientDisconnected {
            client_id,
            nickname: c.nickname,
            freed_seat: c.seat,
            reason: leave_reason,
        });
    }
}

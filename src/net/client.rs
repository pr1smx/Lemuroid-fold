use crate::cheat::CheatEntry;
use crate::config::RuntimePaths;
use crate::libretro::core::MAX_PLAYERS;
use crate::net::protocol::*;
use crate::net::rom_sync::{file_matches_locally, safe_resolve_target, sha256_file};
use anyhow::{Result, anyhow};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub current_file: String,
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

#[derive(Debug)]
pub enum ClientEvent {
    StatusText(String),
    DownloadProgress(DownloadProgress),
    ReadyToPlay {
        client_id: u32,
        room_name: String,
        host_name: String,
        core_id: String,
        game_title: String,
        local_rom_path: PathBuf,
        assigned_seat: Option<u8>,
        max_players: u8,
        input_delay: u8,
        max_rollback: u8,
        netplay_mode: NetplayMode,
        stream_codec: StreamCodec,
        frame: u64,
        raw_state: Vec<u8>,
        cheats: Vec<CheatEntry>,
        players: Vec<PlayerInfo>,
    },
    StreamMedia {
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        video_lz4: Vec<u8>,
        audio_sample_rate: u32,
        audio_pcm: Vec<i16>,
    },
    StreamH264 {
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        nal_bytes: Vec<u8>,
    },
    StreamAudio {
        sample_rate: u32,
        pcm: Vec<i16>,
    },
    HostFrameBundle {
        latest_frame: u64,
        frames: Vec<(u64, [u16; MAX_PLAYERS])>,
        state_check: Option<(u64, u32)>,
    },
    ResyncSnapshot {
        frame: u64,
        raw_state: Vec<u8>,
    },
    CheatsUpdated {
        apply_at_frame: u64,
        cheats: Vec<CheatEntry>,
    },
    PlayersUpdated(Vec<PlayerInfo>),
    PingUpdated(u32),
    GameChanging {
        core_id: String,
        game_title: String,
        netplay_mode: NetplayMode,
    },
    Disconnected(String),
}

#[derive(Debug)]
pub enum ClientCommand {
    SendInput {
        client_id: u32,
        seat: u8,
        latest_frame: u64,
        inputs: Vec<(u64, u16)>,
    },
    SendStreamInput {
        client_id: u32,
        seat: u8,
        mask: u16,
    },
    RequestSeatChange(Option<u8>),
    RequestResync(u64),
    Leave(String),
}

pub struct ClientHandle {
    pub cmd_tx: mpsc::UnboundedSender<ClientCommand>,
    pub event_rx: std::sync::mpsc::Receiver<ClientEvent>,
    stop_tx: watch::Sender<bool>,
}

impl ClientHandle {
    pub fn leave(&self, reason: &str) {
        let _ = self.cmd_tx.send(ClientCommand::Leave(reason.to_string()));
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for ClientHandle {
    fn drop(&mut self) {
        self.leave("客户端已退出");
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[allow(clippy::too_many_arguments)]
pub fn connect_to_host(
    runtime: &tokio::runtime::Handle,
    host_ip: IpAddr,
    control_port: u16,
    nickname: String,
    installed_cores: Vec<String>,
    paths: RuntimePaths,
    auto_follow_game: bool,
    supports_h264: bool,
) -> ClientHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<ClientCommand>();
    let (event_tx, event_rx) = std::sync::mpsc::channel::<ClientEvent>();
    let (stop_tx, stop_rx) = watch::channel(false);

    runtime.spawn(async move {
        if let Err(e) = client_loop(
            host_ip,
            control_port,
            nickname,
            installed_cores,
            paths,
            auto_follow_game,
            supports_h264,
            cmd_rx,
            event_tx.clone(),
            stop_rx,
        )
        .await
        {
            let _ = event_tx.send(ClientEvent::Disconnected(e.to_string()));
        }
    });

    ClientHandle {
        cmd_tx,
        event_rx,
        stop_tx,
    }
}

struct PendingH264Frame {
    width: u16,
    height: u16,
    aspect_ratio: f32,
    is_keyframe: bool,
    chunk_count: usize,
    received: usize,
    chunks: Vec<Option<Vec<u8>>>,
}

struct H264UdpReassembler {
    pending: BTreeMap<u64, PendingH264Frame>,
    last_emitted_frame: u64,
}

impl H264UdpReassembler {
    fn new() -> Self {
        Self {
            pending: BTreeMap::new(),
            last_emitted_frame: 0,
        }
    }

    /// Inserts a UDP H.264 chunk. Returns `(Option<completed_event>, skipped_incomplete_frame)`.
    fn ingest(
        &mut self,
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        chunk_idx: u16,
        chunk_count: u16,
        data: Vec<u8>,
    ) -> (Option<ClientEvent>, bool) {
        let count = chunk_count as usize;
        let idx = chunk_idx as usize;
        if count == 0 || count > 256 || idx >= count || frame <= self.last_emitted_frame {
            return (None, false);
        }

        // Fast path for single-chunk frames (most P-frames at 6Mbps are 1-10 chunks)
        if count == 1 {
            let skipped = self.drop_older_than(frame);
            self.last_emitted_frame = frame;
            return (
                Some(ClientEvent::StreamH264 {
                    frame,
                    width,
                    height,
                    aspect_ratio,
                    is_keyframe,
                    nal_bytes: data,
                }),
                skipped && !is_keyframe,
            );
        }

        let entry = self.pending.entry(frame).or_insert_with(|| PendingH264Frame {
            width,
            height,
            aspect_ratio,
            is_keyframe,
            chunk_count: count,
            received: 0,
            chunks: vec![None; count],
        });
        if entry.chunk_count != count {
            return (None, false);
        }
        if entry.chunks[idx].is_none() {
            entry.chunks[idx] = Some(data);
            entry.received += 1;
        }

        if entry.received == entry.chunk_count {
            let done = self.pending.remove(&frame).unwrap();
            let skipped = self.drop_older_than(frame);
            self.last_emitted_frame = frame;
            let total_len: usize = done
                .chunks
                .iter()
                .map(|c| c.as_ref().map(|v| v.len()).unwrap_or(0))
                .sum();
            let mut nal = Vec::with_capacity(total_len);
            for part in done.chunks.into_iter().flatten() {
                nal.extend_from_slice(&part);
            }
            return (
                Some(ClientEvent::StreamH264 {
                    frame,
                    width: done.width,
                    height: done.height,
                    aspect_ratio: done.aspect_ratio,
                    is_keyframe: done.is_keyframe,
                    nal_bytes: nal,
                }),
                skipped && !done.is_keyframe,
            );
        }

        // Keep at most 4 in-flight frames so memory stays tiny
        let mut dropped_old = false;
        while self.pending.len() > 4 {
            if let Some((&oldest, _)) = self.pending.iter().next() {
                self.pending.remove(&oldest);
                dropped_old = true;
            }
        }
        (None, dropped_old)
    }

    fn drop_older_than(&mut self, frame: u64) -> bool {
        let stale: Vec<u64> = self
            .pending
            .keys()
            .copied()
            .take_while(|&k| k < frame)
            .collect();
        let any = !stale.is_empty();
        for k in stale {
            self.pending.remove(&k);
        }
        any
    }

    fn accept_tcp_frame(&mut self, frame: u64) -> bool {
        if frame <= self.last_emitted_frame {
            return false;
        }
        self.drop_older_than(frame);
        self.pending.remove(&frame);
        self.last_emitted_frame = frame;
        true
    }
}

struct ActiveDownload {
    spec: RequiredFileSpec,
    part_path: PathBuf,
    final_path: PathBuf,
    file: File,
    written: u64,
}

#[allow(clippy::too_many_arguments)]
async fn client_loop(
    host_ip: IpAddr,
    control_port: u16,
    nickname: String,
    installed_cores: Vec<String>,
    paths: RuntimePaths,
    auto_follow_game: bool,
    supports_h264: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<ClientCommand>,
    event_tx: std::sync::mpsc::Sender<ClientEvent>,
    mut stop_rx: watch::Receiver<bool>,
) -> Result<()> {
    let _ = event_tx.send(ClientEvent::StatusText(format!(
        "正在连接主机 {}:{} ...",
        host_ip, control_port
    )));

    let udp_sock = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).await?;
    let local_udp_port = udp_sock.local_addr()?.port();

    let tcp_addr = SocketAddr::new(host_ip, control_port);
    let stream = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(tcp_addr))
        .await
        .map_err(|_| anyhow!("连接主机超时 ({}) — 请确认主机仍在房间内且防火墙已放行 TCP :{}", tcp_addr, control_port))??;
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();

    write_framed(
        &mut writer,
        &ClientToHost::Hello {
            protocol_version: PROTOCOL_VERSION,
            nickname,
            installed_cores: installed_cores.clone(),
            udp_port: local_udp_port,
            supports_h264,
        },
    )
    .await?;

    // Expect Welcome or Reject
    let welcome = match tokio::time::timeout(
        Duration::from_secs(12),
        read_framed::<_, HostToClient>(&mut reader),
    )
    .await
    {
        Ok(Ok(HostToClient::Welcome {
            client_id,
            room_name,
            host_name,
            core_id,
            game_title,
            primary_rom_rel_path,
            max_players,
            input_delay,
            max_rollback,
            udp_port,
            netplay_mode,
            stream_codec,
            files,
            players,
        })) => (
            client_id,
            room_name,
            host_name,
            core_id,
            game_title,
            primary_rom_rel_path,
            max_players,
            input_delay,
            max_rollback,
            udp_port,
            netplay_mode,
            stream_codec,
            files,
            players,
        ),
        Ok(Ok(HostToClient::Reject { reason })) => {
            return Err(anyhow!("主机拒绝加入: {}", reason));
        }
        Ok(Ok(_)) => return Err(anyhow!("收到意外握手响应")),
        Ok(Err(e)) => return Err(anyhow!("握手通信失败: {}", e)),
        Err(_) => return Err(anyhow!("等待主机握手响应超时")),
    };

    let (
        client_id,
        room_name,
        host_name,
        mut core_id,
        mut game_title,
        mut primary_rom_rel_path,
        max_players,
        input_delay,
        max_rollback,
        host_udp_port,
        mut netplay_mode,
        stream_codec,
        initial_files,
        _initial_players,
    ) = welcome;

    let host_udp_addr = SocketAddr::new(host_ip, host_udp_port);

    // Immediately punch/confirm our UDP endpoint with Host so zero-HOL-blocking UDP video+audio starts instantly!
    if netplay_mode == NetplayMode::Stream {
        let hello_udp = UdpNetplayPacket::StreamInput {
            client_id,
            seat: 255, // non-gameplay probe to register UDP SocketAddr on Host
            mask: 0,
        };
        if let Ok(bytes) = bincode::serialize(&hello_udp) {
            let _ = udp_sock.send_to(&bytes, host_udp_addr).await;
        }
    }

    // Determine missing files asynchronously in spawn_blocking so large ROM SHA-256 checks never stall heartbeats
    async fn prepare_sync_async(
        files: Vec<RequiredFileSpec>,
        paths: RuntimePaths,
        event_tx: std::sync::mpsc::Sender<ClientEvent>,
    ) -> Result<(Vec<RequiredFileSpec>, u64)> {
        let _ = event_tx.send(ClientEvent::StatusText("正在校验本地游戏与 BIOS 文件...".into()));
        tokio::task::spawn_blocking(move || {
            let mut missing = Vec::new();
            let mut total = 0u64;
            for f in &files {
                if !file_matches_locally(&paths, f)? {
                    total += f.size_bytes;
                    missing.push(f.clone());
                }
            }
            Ok((missing, total))
        })
        .await
        .map_err(|e| anyhow!("校验本地文件失败: {}", e))?
    }

    let (mut pending_files, mut total_bytes_to_fetch) = if netplay_mode == NetplayMode::Stream {
        (Vec::new(), 0u64)
    } else {
        prepare_sync_async(initial_files, paths.clone(), event_tx.clone()).await?
    };
    let mut fetched_bytes_done: u64 = 0;
    let mut files_done: usize = 0;
    let mut files_total: usize = pending_files.len();
    let mut active_dl: HashMap<String, ActiveDownload> = HashMap::new();

    if pending_files.is_empty() {
        let ready_msg = if netplay_mode == NetplayMode::Stream {
            "⚡ 极速串流模式 · 正在接入主机实时画面..."
        } else {
            "本地游戏已就绪，正在同步房间画面..."
        };
        let _ = event_tx.send(ClientEvent::StatusText(ready_msg.into()));
        write_framed(&mut writer, &ClientToHost::ReadyToJoin { desired_seat: None }).await?;
    } else {
        let first = pending_files.remove(0);
        start_file_download(&first, &paths, &mut writer, &mut active_dl).await?;
        let _ = event_tx.send(ClientEvent::DownloadProgress(DownloadProgress {
            current_file: first.rel_path.clone(),
            files_done: 0,
            files_total,
            bytes_done: 0,
            bytes_total: total_bytes_to_fetch.max(1),
        }));
    }

    // Spawn a dedicated cancel-safe TCP reader task so `read_framed` is NEVER aborted mid-frame
    // by another branch in `tokio::select!` (e.g. UDP packets or ping timer)!
    let (tcp_in_tx, mut tcp_in_rx) = mpsc::unbounded_channel::<Result<HostToClient, String>>();
    let reader_task = tokio::spawn(async move {
        loop {
            match read_framed::<_, HostToClient>(&mut reader).await {
                Ok(msg) => {
                    if tcp_in_tx.send(Ok(msg)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tcp_in_tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });

    let mut ping_seq: u32 = 0;
    let mut ping_interval = tokio::time::interval(Duration::from_millis(1500));
    let mut last_host_activity = Instant::now();
    let mut udp_rx_confirmed = false;
    let mut udp_buf = [0u8; 8192];
    let mut h264_reasm = H264UdpReassembler::new();
    let mut last_idr_req = Instant::now() - Duration::from_secs(1);

    let loop_result: Result<()> = loop {
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    let _ = write_framed(&mut writer, &ClientToHost::Leave { reason: "主动退出".into() }).await;
                    break Ok(());
                }
            }
            _ = ping_interval.tick() => {
                if last_host_activity.elapsed() > Duration::from_secs(20) && active_dl.is_empty() {
                    break Err(anyhow!("与主机的连接已超时断开"));
                }
                ping_seq = ping_seq.wrapping_add(1);
                if write_framed(&mut writer, &ClientToHost::Ping { seq: ping_seq, client_time_ms: now_ms() }).await.is_err() {
                    break Err(anyhow!("主机连接已断开"));
                }
            }
            udp_res = udp_sock.recv_from(&mut udp_buf) => {
                if let Ok((n, _src)) = udp_res {
                    last_host_activity = Instant::now();
                    match bincode::deserialize::<UdpNetplayPacket>(&udp_buf[..n]) {
                        Ok(UdpNetplayPacket::HostFrameBundle { latest_frame, frames, state_check }) => {
                            udp_rx_confirmed = true;
                            let _ = event_tx.send(ClientEvent::HostFrameBundle {
                                latest_frame,
                                frames,
                                state_check,
                            });
                        }
                        Ok(UdpNetplayPacket::StreamH264Chunk {
                            frame,
                            width,
                            height,
                            aspect_ratio,
                            is_keyframe,
                            chunk_idx,
                            chunk_count,
                            data,
                        }) => {
                            udp_rx_confirmed = true;
                            let (ev_opt, need_idr) = h264_reasm.ingest(
                                frame,
                                width,
                                height,
                                aspect_ratio,
                                is_keyframe,
                                chunk_idx,
                                chunk_count,
                                data,
                            );
                            if let Some(ev) = ev_opt {
                                let _ = event_tx.send(ev);
                            }
                            if need_idr && last_idr_req.elapsed() > Duration::from_millis(300) {
                                last_idr_req = Instant::now();
                                let _ = write_framed(&mut writer, &ClientToHost::RequestResync { frame: 0 }).await;
                            }
                        }
                        Ok(UdpNetplayPacket::StreamAudio { sample_rate, pcm, .. }) => {
                            udp_rx_confirmed = true;
                            if !pcm.is_empty() {
                                let _ = event_tx.send(ClientEvent::StreamAudio { sample_rate, pcm });
                            }
                        }
                        _ => {}
                    }
                }
            }
            tcp_opt = tcp_in_rx.recv() => {
                let msg = match tcp_opt {
                    Some(Ok(m)) => m,
                    Some(Err(e)) => break Err(anyhow!("与主机连接中断: {}", e)),
                    None => break Err(anyhow!("主机已断开连接")),
                };
                last_host_activity = Instant::now();
                match msg {
                    HostToClient::FileChunk { file_id, data, eof, .. } => {
                        let mut finished_spec: Option<RequiredFileSpec> = None;
                        if let Some(dl) = active_dl.get_mut(&file_id) {
                            if !data.is_empty() {
                                if let Err(e) = dl.file.write_all(&data).await {
                                    break Err(e.into());
                                }
                                dl.written += data.len() as u64;
                                fetched_bytes_done += data.len() as u64;
                            }
                            let _ = event_tx.send(ClientEvent::DownloadProgress(DownloadProgress {
                                current_file: dl.spec.rel_path.clone(),
                                files_done,
                                files_total,
                                bytes_done: fetched_bytes_done,
                                bytes_total: total_bytes_to_fetch.max(1),
                            }));
                            if eof {
                                if let Err(e) = dl.file.flush().await {
                                    break Err(e.into());
                                }
                                finished_spec = Some(dl.spec.clone());
                            }
                        }
                        if let Some(spec) = finished_spec {
                            if let Some(dl) = active_dl.remove(&file_id) {
                                drop(dl.file);
                                let part_for_hash = dl.part_path.clone();
                                let actual = match tokio::task::spawn_blocking(move || sha256_file(&part_for_hash)).await {
                                    Ok(Ok(h)) => h,
                                    Ok(Err(e)) => break Err(e),
                                    Err(e) => break Err(anyhow!("校验下载文件失败: {}", e)),
                                };
                                if !actual.eq_ignore_ascii_case(&spec.sha256) {
                                    let _ = std::fs::remove_file(&dl.part_path);
                                    break Err(anyhow!("文件校验失败: {}", spec.rel_path));
                                }
                                if let Some(parent) = dl.final_path.parent() {
                                    if let Err(e) = std::fs::create_dir_all(parent) {
                                        break Err(e.into());
                                    }
                                }
                                if dl.final_path.exists() {
                                    let _ = std::fs::remove_file(&dl.final_path);
                                }
                                if let Err(e) = std::fs::rename(&dl.part_path, &dl.final_path) {
                                    break Err(e.into());
                                }
                                files_done += 1;
                            }

                            if let Some(next_spec) = pending_files.first().cloned() {
                                pending_files.remove(0);
                                if let Err(e) = start_file_download(&next_spec, &paths, &mut writer, &mut active_dl).await {
                                    break Err(e);
                                }
                            } else {
                                let _ = event_tx.send(ClientEvent::StatusText("游戏同步完成，正在载入战场...".into()));
                                if let Err(e) = write_framed(&mut writer, &ClientToHost::ReadyToJoin { desired_seat: None }).await {
                                    break Err(e);
                                }
                            }
                        }
                    }
                    HostToClient::JoinSnapshot { assigned_seat, frame, compressed_state, cheats, players: new_players, .. } => {
                        let raw_state = if compressed_state.is_empty() {
                            Vec::new()
                        } else {
                            match decompress_state(&compressed_state) {
                                Ok(s) => s,
                                Err(e) => break Err(e),
                            }
                        };
                        let local_rom_path = if netplay_mode == NetplayMode::Stream {
                            PathBuf::new()
                        } else {
                            match safe_resolve_target(&paths, FileTargetDir::Roms, &primary_rom_rel_path) {
                                Ok(p) => p,
                                Err(e) => break Err(e),
                            }
                        };
                        let _ = event_tx.send(ClientEvent::ReadyToPlay {
                            client_id,
                            room_name: room_name.clone(),
                            host_name: host_name.clone(),
                            core_id: core_id.clone(),
                            game_title: game_title.clone(),
                            local_rom_path,
                            assigned_seat,
                            max_players,
                            input_delay,
                            max_rollback,
                            netplay_mode,
                            stream_codec,
                            frame,
                            raw_state,
                            cheats,
                            players: new_players,
                        });
                    }
                    HostToClient::StreamMedia {
                        frame,
                        width,
                        height,
                        aspect_ratio,
                        is_keyframe,
                        video_lz4,
                        audio_sample_rate,
                        audio_pcm,
                    } => {
                        let _ = event_tx.send(ClientEvent::StreamMedia {
                            frame,
                            width,
                            height,
                            aspect_ratio,
                            is_keyframe,
                            video_lz4,
                            audio_sample_rate,
                            audio_pcm,
                        });
                    }
                    HostToClient::StreamH264 {
                        frame,
                        width,
                        height,
                        aspect_ratio,
                        is_keyframe,
                        nal_bytes,
                    } => {
                        if h264_reasm.accept_tcp_frame(frame) {
                            let _ = event_tx.send(ClientEvent::StreamH264 {
                                frame,
                                width,
                                height,
                                aspect_ratio,
                                is_keyframe,
                                nal_bytes,
                            });
                        }
                    }
                    HostToClient::StreamAudio { sample_rate, pcm } => {
                        if !pcm.is_empty() {
                            let _ = event_tx.send(ClientEvent::StreamAudio { sample_rate, pcm });
                        }
                    }
                    HostToClient::ResyncSnapshot { frame, compressed_state, .. } => {
                        if let Ok(raw_state) = decompress_state(&compressed_state) {
                            let _ = event_tx.send(ClientEvent::ResyncSnapshot { frame, raw_state });
                        }
                    }
                    HostToClient::FrameBundle { latest_frame, frames, state_check } => {
                        let _ = event_tx.send(ClientEvent::HostFrameBundle {
                            latest_frame,
                            frames,
                            state_check,
                        });
                    }
                    HostToClient::PlayersUpdated { players: new_players } => {
                        let _ = event_tx.send(ClientEvent::PlayersUpdated(new_players));
                    }
                    HostToClient::CheatsUpdated { apply_at_frame, cheats } => {
                        let _ = event_tx.send(ClientEvent::CheatsUpdated { apply_at_frame, cheats });
                    }
                    HostToClient::GameChanged { core_id: new_core, game_title: new_title, primary_rom_rel_path: new_rel, netplay_mode: new_mode, files } => {
                        if !auto_follow_game {
                            break Err(anyhow!("主机已切换游戏 ({})", new_title));
                        }
                        if new_mode == NetplayMode::Rollback && !installed_cores.iter().any(|c| c == &new_core) {
                            break Err(anyhow!("主机切换到了你未安装的核心: {}", new_core));
                        }
                        netplay_mode = new_mode;
                        core_id = new_core.clone();
                        game_title = new_title.clone();
                        primary_rom_rel_path = new_rel;
                        let _ = event_tx.send(ClientEvent::GameChanging {
                            core_id: new_core,
                            game_title: new_title,
                            netplay_mode: new_mode,
                        });
                        active_dl.clear();
                        let (missing, total) = if new_mode == NetplayMode::Stream {
                            (Vec::new(), 0u64)
                        } else {
                            match prepare_sync_async(files, paths.clone(), event_tx.clone()).await {
                                Ok(v) => v,
                                Err(e) => break Err(e),
                            }
                        };
                        pending_files = missing;
                        total_bytes_to_fetch = total;
                        fetched_bytes_done = 0;
                        files_done = 0;
                        files_total = pending_files.len();
                        if pending_files.is_empty() {
                            if let Err(e) = write_framed(&mut writer, &ClientToHost::ReadyToJoin { desired_seat: None }).await {
                                break Err(e);
                            }
                        } else {
                            let first = pending_files.remove(0);
                            if let Err(e) = start_file_download(&first, &paths, &mut writer, &mut active_dl).await {
                                break Err(e);
                            }
                        }
                    }
                    HostToClient::HostClosing { reason } => {
                        break Err(anyhow!("主机关闭了游戏: {}", reason));
                    }
                    HostToClient::Pong { client_time_ms, .. } => {
                        let rtt = now_ms().saturating_sub(client_time_ms) as u32;
                        let _ = event_tx.send(ClientEvent::PingUpdated(rtt));
                    }
                    HostToClient::Welcome { .. } | HostToClient::Reject { .. } => {}
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    ClientCommand::SendInput { client_id, seat, latest_frame, inputs } => {
                        let pkt = UdpNetplayPacket::ClientInput {
                            client_id,
                            seat,
                            latest_frame,
                            inputs: inputs.clone(),
                        };
                        if let Ok(bytes) = bincode::serialize(&pkt) {
                            let _ = udp_sock.send_to(&bytes, host_udp_addr).await;
                        }
                        // Always mirror tiny input frames over TCP_NODELAY so mobile Wi-Fi UDP packet drops
                        // NEVER cause missing button presses or host/client state divergence!
                        let _ = write_framed(
                            &mut writer,
                            &ClientToHost::InputFrame {
                                seat,
                                latest_frame,
                                inputs,
                            },
                        )
                        .await;
                        let _ = udp_rx_confirmed;
                    }
                    ClientCommand::SendStreamInput { client_id, seat, mask } => {
                        let pkt = UdpNetplayPacket::StreamInput {
                            client_id,
                            seat,
                            mask,
                        };
                        if let Ok(bytes) = bincode::serialize(&pkt) {
                            let _ = udp_sock.send_to(&bytes, host_udp_addr).await;
                        }
                        let _ = write_framed(
                            &mut writer,
                            &ClientToHost::StreamInput { seat, mask },
                        )
                        .await;
                    }
                    ClientCommand::RequestSeatChange(seat) => {
                        let _ = write_framed(&mut writer, &ClientToHost::RequestSeatChange { seat }).await;
                    }
                    ClientCommand::RequestResync(frame) => {
                        let _ = write_framed(&mut writer, &ClientToHost::RequestResync { frame }).await;
                    }
                    ClientCommand::Leave(reason) => {
                        let _ = write_framed(&mut writer, &ClientToHost::Leave { reason }).await;
                        break Ok(());
                    }
                }
            }
        }
    };

    reader_task.abort();
    loop_result
}

async fn start_file_download(
    spec: &RequiredFileSpec,
    paths: &RuntimePaths,
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    active_dl: &mut HashMap<String, ActiveDownload>,
) -> Result<()> {
    let final_path = safe_resolve_target(paths, spec.target_dir, &spec.rel_path)?;
    if let Some(parent) = final_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let part_path = final_path.with_extension("lanretro.part");
    let file = File::create(&part_path).await?;
    active_dl.insert(
        spec.file_id.clone(),
        ActiveDownload {
            spec: spec.clone(),
            part_path,
            final_path,
            file,
            written: 0,
        },
    );
    write_framed(
        writer,
        &ClientToHost::RequestFile {
            file_id: spec.file_id.clone(),
            offset: 0,
        },
    )
    .await?;
    Ok(())
}

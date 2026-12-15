pub mod audio;
#[path = "../../../src/cheat/mod.rs"]
pub mod cheat;
pub mod config;
pub mod libretro;
pub mod net;

use crate::audio::{AudioProducer, AudioRing};
use crate::cheat::{CheatEntry, CheatManager};
use crate::config::{
    AndroidAppConfig, DEFAULT_CONTROL_PORT, DEFAULT_DISCOVERY_PORT, DEFAULT_NETPLAY_UDP_PORT,
    GameNameDisplayMode, RuntimePaths,
};
use crate::libretro::catalog::{self, DiscoveredGame, InstalledCore};
use crate::libretro::core::{LibretroCore, MAX_PLAYERS};
use crate::net::client::{self, ClientCommand, ClientEvent, ClientHandle, DownloadProgress};
use crate::net::discovery::{self, DiscoveredRoom, DiscoveryClient};
use crate::net::host::{self, HostCommand, HostEvent, HostHandle, HostStartParams};
use crate::net::protocol::{NetplayMode, PlayerInfo, RoomBeacon, StreamCodec, compress_state};
use crate::net::rollback::RollbackEngine;
use crate::net::rom_sync;
use crate::net::stream::{StreamDecoder, StreamEncoder};
use jni::JNIEnv;
use jni::objects::{JByteArray, JClass, JIntArray, JShortArray, JString};
use jni::sys::{jboolean, jbyteArray, jfloat, jint, jlong, jstring};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

struct RawStreamFrame {
    frame: u64,
    width: usize,
    height: usize,
    aspect_ratio: f32,
    argb: Vec<i32>,
    audio_sample_rate: u32,
    audio_pcm: Vec<i16>,
}

struct StreamMailbox {
    pending: Option<RawStreamFrame>,
    force_keyframe: bool,
    shutdown: bool,
}

/// Non-blocking single-slot background video/audio encoder thread for Stream Host.
/// Emulation never stalls waiting on LZ4 compression; latest frame always wins.
struct StreamEncodeWorker {
    state: Arc<(Mutex<StreamMailbox>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StreamEncodeWorker {
    fn start(
        cmd_tx: tokio::sync::mpsc::UnboundedSender<HostCommand>,
        media_backlog: Arc<AtomicUsize>,
    ) -> Self {
        let state = Arc::new((
            Mutex::new(StreamMailbox {
                pending: None,
                force_keyframe: true,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        let thread = std::thread::Builder::new()
            .name("lanretro-stream-enc".into())
            .spawn(move || {
                let mut encoder = StreamEncoder::new();
                let (lock, cvar) = &*worker_state;
                loop {
                    let (job, force_kf) = {
                        let mut guard = lock.lock().unwrap();
                        loop {
                            if guard.shutdown {
                                break;
                            }
                            if guard.pending.is_none() {
                                guard = cvar.wait(guard).unwrap();
                                continue;
                            }
                            // Smooth backpressure: keep at most 1 unsent frame queued ahead of the TCP
                            // writer so Wi-Fi bursts never pile up 500ms of stale frames!
                            if !guard.force_keyframe && media_backlog.load(Ordering::Relaxed) >= 1 {
                                let (g, _) = cvar
                                    .wait_timeout(guard, Duration::from_millis(5))
                                    .unwrap();
                                guard = g;
                                continue;
                            }
                            break;
                        }
                        if guard.shutdown {
                            break;
                        }
                        let kf = guard.force_keyframe;
                        guard.force_keyframe = false;
                        (guard.pending.take(), kf)
                    };
                    if let Some(raw) = job {
                        if let Some(encoded) =
                            encoder.encode_argb(raw.width, raw.height, &raw.argb, force_kf)
                        {
                            let _ = cmd_tx.send(HostCommand::BroadcastStreamMedia {
                                frame: raw.frame,
                                width: encoded.width,
                                height: encoded.height,
                                aspect_ratio: raw.aspect_ratio,
                                is_keyframe: encoded.is_keyframe,
                                video_lz4: encoded.data_lz4,
                                audio_sample_rate: raw.audio_sample_rate,
                                audio_pcm: raw.audio_pcm,
                            });
                        }
                    }
                }
            })
            .ok();
        Self { state, thread }
    }

    fn request_keyframe(&self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut guard) = lock.lock() {
            guard.force_keyframe = true;
            cvar.notify_one();
        }
    }

    fn submit(
        &self,
        frame: u64,
        width: usize,
        height: usize,
        aspect_ratio: f32,
        argb: &[i32],
        audio_sample_rate: u32,
        audio_pcm: Vec<i16>,
    ) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut guard) = lock.lock() {
            let mut merged_audio = if let Some(prev) = guard.pending.take() {
                if prev.audio_sample_rate == audio_sample_rate
                    && prev.audio_pcm.len() + audio_pcm.len() <= 9600
                {
                    let mut a = prev.audio_pcm;
                    a.extend_from_slice(&audio_pcm);
                    a
                } else {
                    audio_pcm
                }
            } else {
                audio_pcm
            };
            if merged_audio.len() > 9600 {
                let drop_n = merged_audio.len() - 9600;
                merged_audio.drain(..drop_n);
            }
            guard.pending = Some(RawStreamFrame {
                frame,
                width,
                height,
                aspect_ratio,
                argb: argb.to_vec(),
                audio_sample_rate,
                audio_pcm: merged_audio,
            });
            cvar.notify_one();
        }
    }
}

impl Drop for StreamEncodeWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut guard) = lock.lock() {
            guard.shutdown = true;
            guard.pending = None;
            cvar.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct IncomingH264Unit {
    frame: u64,
    width: u16,
    height: u16,
    is_keyframe: bool,
    nal_bytes: Vec<u8>,
}

enum SessionMode {
    Solo,
    Host {
        handle: HostHandle,
        netplay_mode: NetplayMode,
        rollback: RollbackEngine,
        stream_inputs: [u16; MAX_PLAYERS],
        stream_local_seat: Option<usize>,
        stream_has_clients: bool,
        stream_lz4_clients: usize,
        stream_h264_clients: usize,
        h264_needs_idr: bool,
        stream_frame: u64,
        stream_worker: Option<StreamEncodeWorker>,
        players: Vec<PlayerInfo>,
        room_name: String,
    },
    Client {
        handle: ClientHandle,
        client_id: u32,
        rollback: RollbackEngine,
        players: Vec<PlayerInfo>,
        room_name: String,
        ping_ms: u32,
        pending_cheats: BTreeMap<u64, Vec<CheatEntry>>,
        last_resync_req: Instant,
        last_resync_visual: Instant,
    },
}

struct ActiveStreamClient {
    handle: ClientHandle,
    client_id: u32,
    room_name: String,
    title: String,
    core_id: String,
    max_players: u8,
    local_seat: Option<usize>,
    players: Vec<PlayerInfo>,
    ping_ms: u32,
    stream_codec: StreamCodec,
    decoder: StreamDecoder,
    pending_h264: VecDeque<IncomingH264Unit>,
    audio_producer: AudioProducer,
    frame_width: usize,
    frame_height: usize,
    aspect_ratio: f32,
    argb: Vec<i32>,
    frame_seq: u64,
    last_sent_mask: u16,
    last_input_sent: Instant,
    turbo_hold_frames: [u32; 16],
    last_turbo_tick: Instant,
    fps_window_start: Instant,
    fps_window_frames: u32,
    measured_fps: f32,
    bitrate_bytes_window: usize,
    measured_kbps: u32,
    last_keyframe_req: Instant,
}

struct ActiveGame {
    core: LibretroCore,
    title: String,
    rom_path: PathBuf,
    core_id: String,
    max_players: u8,
    cheats: CheatManager,
    mode: SessionMode,
    frame_accumulator: f64,
    last_tick: Instant,
    fps_window_start: Instant,
    fps_window_frames: u32,
    measured_fps: f32,
    turbo_hold_frames: [u32; 16],
}

struct ConnectingState {
    handle: ClientHandle,
    room_label: String,
    status_text: String,
    progress: Option<DownloadProgress>,
}

enum AppScreen {
    Lobby,
    Connecting(ConnectingState),
    Playing(Box<ActiveGame>),
    PlayingStream(Box<ActiveStreamClient>),
}

struct Engine {
    rt: tokio::runtime::Runtime,
    paths: RuntimePaths,
    config: AndroidAppConfig,
    installed_cores: Vec<InstalledCore>,
    local_games: Vec<DiscoveredGame>,
    discovered_rooms: Arc<Mutex<HashMap<u64, DiscoveredRoom>>>,
    hosted_beacon: Arc<Mutex<Option<RoomBeacon>>>,
    discovery_client: DiscoveryClient,
    local_ips: Vec<String>,
    h264_supported: bool,
    screen: AppScreen,
    toasts: Vec<String>,
}

static ENGINE: OnceLock<Mutex<Option<Engine>>> = OnceLock::new();
static AUDIO_RING: OnceLock<Mutex<Option<AudioRing>>> = OnceLock::new();

fn engine_lock() -> &'static Mutex<Option<Engine>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

fn audio_lock() -> &'static Mutex<Option<AudioRing>> {
    AUDIO_RING.get_or_init(|| Mutex::new(None))
}

impl Engine {
    fn new(native_lib_dir: PathBuf, data_dir: PathBuf, default_nick: &str) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("tokio runtime");

        let paths = RuntimePaths::new(native_lib_dir, data_dir);
        let config = paths.load_config(default_nick);
        let installed_cores = catalog::scan_installed_cores(&paths.cores);
        let active_roms = config.effective_roms_dir(&paths);
        let local_games = catalog::scan_roms(&active_roms, &paths.system, &installed_cores);
        let discovered_rooms = Arc::new(Mutex::new(HashMap::new()));
        let hosted_beacon = Arc::new(Mutex::new(None));
        let discovery_client = discovery::spawn_discovery_service(
            rt.handle(),
            DEFAULT_DISCOVERY_PORT,
            Arc::clone(&discovered_rooms),
            Arc::clone(&hosted_beacon),
        );
        let local_ips = discovery::local_lan_ip_strings();

        Self {
            rt,
            paths,
            config,
            installed_cores,
            local_games,
            discovered_rooms,
            hosted_beacon,
            discovery_client,
            local_ips,
            h264_supported: false,
            screen: AppScreen::Lobby,
            toasts: Vec::new(),
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toasts.push(msg.into());
        if self.toasts.len() > 8 {
            self.toasts.remove(0);
        }
    }

    fn active_roms_dir(&self) -> PathBuf {
        self.config.effective_roms_dir(&self.paths)
    }

    fn effective_paths(&self) -> RuntimePaths {
        let mut p = self.paths.clone();
        p.roms = self.active_roms_dir();
        p
    }

    fn refresh_games(&mut self) {
        self.installed_cores = catalog::scan_installed_cores(&self.paths.cores);
        let roms_dir = self.active_roms_dir();
        self.local_games = catalog::scan_roms(&roms_dir, &self.paths.system, &self.installed_cores);
        self.local_ips = discovery::local_lan_ip_strings();
    }

    fn leave_current_game(&mut self, reason: &str) {
        match std::mem::replace(&mut self.screen, AppScreen::Lobby) {
            AppScreen::Lobby => {}
            AppScreen::Connecting(c) => c.handle.leave(reason),
            AppScreen::Playing(g) => {
                match &g.mode {
                    SessionMode::Host { handle, .. } => handle.stop(reason),
                    SessionMode::Client { handle, .. } => handle.leave(reason),
                    SessionMode::Solo => {}
                }
                drop(g);
            }
            AppScreen::PlayingStream(s) => {
                s.handle.leave(reason);
                drop(s);
            }
        }
        *audio_lock().lock().unwrap() = None;
    }

    fn core_max_players(&self, core_id: &str) -> u8 {
        self.installed_cores
            .iter()
            .find(|c| c.id == core_id)
            .map(|c| c.max_players)
            .unwrap_or(4)
    }

    fn resolve_title(&self, rom_path: &Path) -> String {
        if let Some(g) = self.local_games.iter().find(|g| g.path == rom_path) {
            return g.display_name(self.config.name_display_mode);
        }
        let stem = rom_path.file_stem().and_then(|s| s.to_str()).unwrap_or("Game");
        match (
            self.config.name_display_mode,
            crate::libretro::names::lookup_builtin_arcade_name(&stem.to_lowercase()),
        ) {
            (GameNameDisplayMode::FileNameOnly, _) | (_, None) => stem.to_string(),
            (GameNameDisplayMode::GameNameOnly, Some(n)) => n,
            (GameNameDisplayMode::Both, Some(n)) => format!("{} [{}]", n, stem),
        }
    }

    fn resolve_ps1_core_and_warn(&mut self, requested_core_id: String) -> Option<String> {
        if !matches!(requested_core_id.as_str(), "pcsx_rearmed" | "mednafen_psx") {
            return Some(requested_core_id);
        }
        if catalog::has_ps1_bios(&self.paths.system) {
            return Some(requested_core_id);
        }
        if requested_core_id == "mednafen_psx" {
            if catalog::core_library_path(&self.paths.cores, "pcsx_rearmed").exists() {
                self.toast("⚠ 未检测到 PS1 BIOS (scph5501.bin)，Beetle PSX 无法启动，已自动改用 PCSX ReARMed 内置 HLE 启动");
                return Some("pcsx_rearmed".to_string());
            }
            self.toast("⚠ Beetle PSX 缺少 PS1 BIOS！请在「⚙ 设置 → 导入 BIOS」导入 scph5501.bin");
            return None;
        }
        self.toast("ℹ 未检测到 PS1 BIOS，正用内置 HLE 启动（读盘约 5~15 秒请稍候；在设置导入 scph5501.bin 兼容更佳）");
        Some(requested_core_id)
    }

    fn start_local_game(&mut self, rom_path: PathBuf, core_id: String, host_lan: bool, room_name_override: Option<String>) {
        self.leave_current_game("切换游戏");
        let Some(core_id) = self.resolve_ps1_core_and_warn(core_id) else {
            return;
        };
        let core_path = catalog::core_library_path(&self.paths.cores, &core_id);
        let title = self.resolve_title(&rom_path);
        let max_players = self.core_max_players(&core_id);
        let (ring, audio_prod) = AudioRing::create();

        let mut core = match LibretroCore::load(
            &core_id,
            &core_path,
            &rom_path,
            &self.paths.system,
            &self.paths.saves,
            &self.config.nickname,
            Some(audio_prod),
        ) {
            Ok(c) => c,
            Err(e) => {
                self.toast(format!("启动失败: {}", e));
                return;
            }
        };
        if let Some(msg) = core.take_core_message() {
            let lower = msg.to_lowercase();
            if !lower.contains("no playstation bios") {
                self.toast(format!("核心提示: {}", msg));
            }
        }
        *audio_lock().lock().unwrap() = Some(ring);

        let mut cheats = CheatManager::default();
        if cheats.try_autoload_for_rom(&self.paths.cheats, &rom_path) {
            core.apply_cheats(&cheats.to_libretro_list());
        }

        let eff_paths = self.effective_paths();
        let mode = if host_lan {
            let room_name = room_name_override
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| self.config.room_name.clone());
            self.config.room_name = room_name.clone();
            let netplay_mode = self.config.netplay_mode;
            let files_res = if netplay_mode == NetplayMode::Stream {
                let rel = eff_paths.relative_rom_path(&rom_path).unwrap_or_default();
                Ok((rel, Vec::new()))
            } else {
                rom_sync::collect_required_files(&rom_path, &core_id, &eff_paths)
            };
            match files_res {
                Ok((primary_rel, hosted_files)) => {
                    let eff_delay = 2;
                    let params = HostStartParams {
                        room_name: room_name.clone(),
                        host_name: self.config.nickname.clone(),
                        discovery_port: DEFAULT_DISCOVERY_PORT,
                        control_port: DEFAULT_CONTROL_PORT,
                        udp_port: DEFAULT_NETPLAY_UDP_PORT,
                        core_id: core_id.clone(),
                        game_title: title.clone(),
                        primary_rom_rel_path: primary_rel,
                        max_players,
                        input_delay: eff_delay,
                        max_rollback: 12,
                        netplay_mode,
                        host_supports_h264: self.h264_supported,
                        hosted_files,
                        shared_hosted_beacon: Some(Arc::clone(&self.hosted_beacon)),
                    };
                    match host::start_host(self.rt.handle(), params) {
                        Ok(handle) => {
                            let port = handle.control_port;
                            let mode_label = netplay_mode.label();
                            self.toast(format!(
                                "房间已创建 [{}] (TCP :{})，好友可直接加入！",
                                mode_label, port
                            ));
                            let players = vec![PlayerInfo {
                                client_id: 0,
                                nickname: self.config.nickname.clone(),
                                seat: Some(0),
                                ping_ms: 0,
                                is_host: true,
                            }];
                            let stream_worker = if netplay_mode == NetplayMode::Stream {
                                Some(StreamEncodeWorker::start(
                                    handle.cmd_tx.clone(),
                                    Arc::clone(&handle.media_backlog),
                                ))
                            } else {
                                None
                            };
                            SessionMode::Host {
                                handle,
                                netplay_mode,
                                rollback: RollbackEngine::new(true, eff_delay, 12, Some(0)),
                                stream_inputs: [0; MAX_PLAYERS],
                                stream_local_seat: Some(0),
                                stream_has_clients: false,
                                stream_lz4_clients: 0,
                                stream_h264_clients: 0,
                                h264_needs_idr: true,
                                stream_frame: 0,
                                stream_worker,
                                players,
                                room_name,
                            }
                        }
                        Err(e) => {
                            self.toast(format!("开房失败，转为单人模式: {}", e));
                            SessionMode::Solo
                        }
                    }
                }
                Err(e) => {
                    self.toast(format!("扫描 ROM 依赖失败: {}", e));
                    SessionMode::Solo
                }
            }
        } else {
            self.toast(format!("单人启动: {}", title));
            SessionMode::Solo
        };

        let rel = eff_paths.relative_rom_path(&rom_path).unwrap_or_default();
        self.config.record_recent_play(&rom_path, rel, title.clone(), core_id.clone());
        let _ = self.paths.save_config(&self.config);

        self.screen = AppScreen::Playing(Box::new(ActiveGame {
            core,
            title,
            rom_path,
            core_id,
            max_players,
            cheats,
            mode,
            frame_accumulator: 0.0,
            last_tick: Instant::now(),
            fps_window_start: Instant::now(),
            fps_window_frames: 0,
            measured_fps: 60.0,
            turbo_hold_frames: [0; 16],
        }));
    }

    fn join_room(&mut self, ip: IpAddr, port: u16, room_label: String) {
        self.leave_current_game("加入其他房间");
        let installed_ids: Vec<String> = self.installed_cores.iter().map(|c| c.id.clone()).collect();
        let handle = client::connect_to_host(
            self.rt.handle(),
            ip,
            port,
            self.config.nickname.clone(),
            installed_ids,
            self.effective_paths(),
            true,
            self.h264_supported,
        );
        self.screen = AppScreen::Connecting(ConnectingState {
            handle,
            room_label,
            status_text: format!("正在连接 {}:{} ...", ip, port),
            progress: None,
        });
    }

    fn poll_connecting(&mut self) {
        let mut transition: Option<AppScreen> = None;
        let mut disconnect_msg: Option<String> = None;

        if let AppScreen::Connecting(ref mut conn) = self.screen {
            let mut events = Vec::new();
            while let Ok(ev) = conn.handle.event_rx.try_recv() {
                events.push(ev);
            }
            for ev in events {
                match ev {
                    ClientEvent::StatusText(s) => conn.status_text = s,
                    ClientEvent::DownloadProgress(p) => conn.progress = Some(p),
                    ClientEvent::Disconnected(msg) => {
                        disconnect_msg = Some(msg);
                        break;
                    }
                    ClientEvent::ReadyToPlay {
                        client_id,
                        room_name,
                        core_id,
                        game_title,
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
                        players,
                        ..
                    } => {
                        let taken = std::mem::replace(&mut self.screen, AppScreen::Lobby);
                        let handle = match taken {
                            AppScreen::Connecting(c) => c.handle,
                            _ => unreachable!(),
                        };
                        if netplay_mode == NetplayMode::Stream {
                            let (ring, audio_producer) = AudioRing::create();
                            *audio_lock().lock().unwrap() = Some(ring);
                            let seat_str = assigned_seat
                                .map(|s| format!("{}P", s + 1))
                                .unwrap_or_else(|| "观战".into());
                            self.toast(format!(
                                "⚡ 已极速接入「{}」({}) — 座位 {} [{}]",
                                room_name,
                                game_title,
                                seat_str,
                                stream_codec.label()
                            ));
                            transition = Some(AppScreen::PlayingStream(Box::new(
                                ActiveStreamClient {
                                    handle,
                                    client_id,
                                    room_name,
                                    title: game_title,
                                    core_id,
                                    max_players,
                                    local_seat: assigned_seat.map(|s| s as usize),
                                    players,
                                    ping_ms: 0,
                                    stream_codec,
                                    decoder: StreamDecoder::new(),
                                    pending_h264: VecDeque::with_capacity(6),
                                    audio_producer,
                                    frame_width: 0,
                                    frame_height: 0,
                                    aspect_ratio: 4.0 / 3.0,
                                    argb: Vec::new(),
                                    frame_seq: 0,
                                    last_sent_mask: 0,
                                    last_input_sent: Instant::now() - Duration::from_secs(1),
                                    turbo_hold_frames: [0; 16],
                                    last_turbo_tick: Instant::now(),
                                    fps_window_start: Instant::now(),
                                    fps_window_frames: 0,
                                    measured_fps: 0.0,
                                    bitrate_bytes_window: 0,
                                    measured_kbps: 0,
                                    last_keyframe_req: Instant::now() - Duration::from_secs(1),
                                },
                            )));
                            break;
                        }
                        self.refresh_games();
                        let core_path = catalog::core_library_path(&self.paths.cores, &core_id);
                        let (ring, audio_prod) = AudioRing::create();
                        match LibretroCore::load(
                            &core_id,
                            &core_path,
                            &local_rom_path,
                            &self.paths.system,
                            &self.paths.saves,
                            &self.config.nickname,
                            Some(audio_prod),
                        ) {
                            Ok(mut core) => {
                                *audio_lock().lock().unwrap() = Some(ring);
                                if !raw_state.is_empty() {
                                    if let Err(e) = core.unserialize_state(&raw_state) {
                                        self.toast(format!("⚠ 初始快照同步失败: {}", e));
                                    }
                                }
                                let mut cheat_mgr = CheatManager::default();
                                cheat_mgr.entries = cheats;
                                core.apply_cheats(&cheat_mgr.to_libretro_list());

                                let mut rollback = RollbackEngine::new(
                                    false,
                                    input_delay,
                                    max_rollback,
                                    assigned_seat.map(|s| s as usize),
                                );
                                rollback.reset_to_snapshot(frame, assigned_seat.map(|s| s as usize));
                                rollback.active_player_count = players.iter().filter(|p| p.seat.is_some()).count().max(1);

                                let eff_paths = self.effective_paths();
                                let rel = eff_paths.relative_rom_path(&local_rom_path).unwrap_or_default();
                                self.config.record_recent_play(&local_rom_path, rel, game_title.clone(), core_id.clone());
                                let _ = self.paths.save_config(&self.config);

                                let seat_str = assigned_seat.map(|s| format!("{}P", s + 1)).unwrap_or_else(|| "观战".into());
                                self.toast(format!("已加入「{}」({}) — 座位 {}，按投币+开始即可出战！", room_name, game_title, seat_str));

                                transition = Some(AppScreen::Playing(Box::new(ActiveGame {
                                    core,
                                    title: game_title,
                                    rom_path: local_rom_path,
                                    core_id,
                                    max_players,
                                    cheats: cheat_mgr,
                                    mode: SessionMode::Client {
                                        handle,
                                        client_id,
                                        rollback,
                                        players,
                                        room_name,
                                        ping_ms: 0,
                                        pending_cheats: BTreeMap::new(),
                                        last_resync_req: Instant::now() - Duration::from_secs(10),
                                        last_resync_visual: Instant::now() - Duration::from_secs(10),
                                    },
                                    frame_accumulator: 0.0,
                                    last_tick: Instant::now(),
                                    fps_window_start: Instant::now(),
                                    fps_window_frames: 0,
                                    measured_fps: 60.0,
                                    turbo_hold_frames: [0; 16],
                                })));
                            }
                            Err(e) => {
                                handle.leave("客户端加载游戏失败");
                                disconnect_msg = Some(format!("加载同步后的游戏失败: {}", e));
                            }
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
        if let Some(next) = transition {
            self.screen = next;
        } else if let Some(msg) = disconnect_msg {
            self.screen = AppScreen::Lobby;
            self.toast(msg);
        }
    }

    fn step_playing(&mut self, raw_input: u16, turbo_mask: u16, turbo_interval_ms: u16) -> u64 {
        let mut disconnect_reason: Option<String> = None;
        let mut client_game_changing: Option<String> = None;
        let mut new_toasts: Vec<String> = Vec::new();
        let mut frame_seq = 0u64;

        if let AppScreen::PlayingStream(ref mut stream) = self.screen {
            let mut decoded_latest_dim: Option<(usize, usize)> = None;
            while let Ok(ev) = stream.handle.event_rx.try_recv() {
                match ev {
                    ClientEvent::StreamMedia {
                        width,
                        height,
                        aspect_ratio,
                        is_keyframe,
                        video_lz4,
                        audio_sample_rate,
                        audio_pcm,
                        ..
                    } => {
                        stream.bitrate_bytes_window += video_lz4.len() + audio_pcm.len() * 2;
                        if !audio_pcm.is_empty() {
                            if (8000..=192000).contains(&audio_sample_rate) {
                                stream.audio_producer.set_source_sample_rate(audio_sample_rate as f64);
                            }
                            stream.audio_producer.push_i16_stereo(&audio_pcm);
                        }
                        match stream.decoder.decode_frame(
                            width,
                            height,
                            is_keyframe,
                            &video_lz4,
                        ) {
                            Ok(true) => {
                                decoded_latest_dim = Some((width as usize, height as usize));
                                if aspect_ratio > 0.3 {
                                    stream.aspect_ratio = aspect_ratio;
                                }
                                stream.fps_window_frames += 1;
                            }
                            Ok(false) => {
                                if stream.last_keyframe_req.elapsed() > Duration::from_millis(500) {
                                    stream.last_keyframe_req = Instant::now();
                                    let _ = stream.handle.cmd_tx.send(ClientCommand::RequestResync(0));
                                }
                            }
                            Err(_) => {
                                stream.decoder.reset();
                                if stream.last_keyframe_req.elapsed() > Duration::from_millis(500) {
                                    stream.last_keyframe_req = Instant::now();
                                    let _ = stream.handle.cmd_tx.send(ClientCommand::RequestResync(0));
                                }
                            }
                        }
                    }
                    ClientEvent::StreamH264 {
                        frame,
                        width,
                        height,
                        aspect_ratio,
                        is_keyframe,
                        nal_bytes,
                    } => {
                        stream.bitrate_bytes_window += nal_bytes.len();
                        stream.frame_width = width as usize;
                        stream.frame_height = height as usize;
                        if aspect_ratio > 0.3 {
                            stream.aspect_ratio = aspect_ratio;
                        }
                        stream.fps_window_frames += 1;
                        if is_keyframe {
                            stream.pending_h264.clear();
                        } else if stream.pending_h264.len() >= 4 {
                            stream.pending_h264.pop_front();
                        }
                        stream.pending_h264.push_back(IncomingH264Unit {
                            frame,
                            width,
                            height,
                            is_keyframe,
                            nal_bytes,
                        });
                        stream.frame_seq = stream.frame_seq.wrapping_add(1);
                    }
                    ClientEvent::StreamAudio { sample_rate, pcm } => {
                        stream.bitrate_bytes_window += pcm.len() * 2;
                        if !pcm.is_empty() {
                            if (8000..=192000).contains(&sample_rate) {
                                stream.audio_producer.set_source_sample_rate(sample_rate as f64);
                            }
                            stream.audio_producer.push_i16_stereo(&pcm);
                        }
                    }
                    ClientEvent::PlayersUpdated(new_players) => {
                        for p in &new_players {
                            if p.client_id == stream.client_id {
                                stream.local_seat = p.seat.map(|s| s as usize);
                            }
                        }
                        stream.players = new_players;
                    }
                    ClientEvent::PingUpdated(rtt) => stream.ping_ms = rtt,
                    ClientEvent::GameChanging { game_title, .. } => {
                        client_game_changing = Some(game_title);
                        break;
                    }
                    ClientEvent::Disconnected(reason) => {
                        disconnect_reason = Some(reason);
                        break;
                    }
                    _ => {}
                }
            }
            // Convert RGB565 -> ARGB only ONCE for the latest decoded frame in this burst!
            if let Some((w, h)) = decoded_latest_dim {
                stream.decoder.write_argb(&mut stream.argb);
                stream.frame_width = w;
                stream.frame_height = h;
                stream.frame_seq = stream.frame_seq.wrapping_add(1);
            }

            // Advance hold-to-turbo at a steady 60Hz cadence (independent of high-frequency poll rate)
            let period = (((turbo_interval_ms.clamp(33, 350) as f64) * 60.0 / 1000.0).round() as u32).max(2);
            let on_frames = (period / 2).max(1);
            let advance_turbo = stream.last_turbo_tick.elapsed() >= Duration::from_micros(16_667);
            if advance_turbo {
                stream.last_turbo_tick = Instant::now();
            }
            let mut local_mask = raw_input;
            let face_combo_bits: u16 = (1 << 0) | (1 << 8) | (1 << 1) | (1 << 9);
            let combo_pressed = (raw_input & face_combo_bits).count_ones() >= 2;
            if turbo_mask != 0 {
                for bit in 0..16u32 {
                    let f = 1u16 << bit;
                    if (turbo_mask & f) == 0 {
                        stream.turbo_hold_frames[bit as usize] = 0;
                        continue;
                    }
                    if (raw_input & f) != 0 {
                        if combo_pressed && (f & face_combo_bits) != 0 {
                            stream.turbo_hold_frames[bit as usize] = 0;
                        } else {
                            let held = stream.turbo_hold_frames[bit as usize];
                            if (held % period) >= on_frames {
                                local_mask &= !f;
                            }
                            if advance_turbo {
                                stream.turbo_hold_frames[bit as usize] = held.wrapping_add(1);
                            }
                        }
                    } else {
                        stream.turbo_hold_frames[bit as usize] = 0;
                    }
                }
            }

            // Send raw 2-byte controller bitmask immediately on state change, plus 60ms keepalive
            if let Some(seat) = stream.local_seat {
                if local_mask != stream.last_sent_mask
                    || stream.last_input_sent.elapsed() >= Duration::from_millis(60)
                {
                    stream.last_sent_mask = local_mask;
                    stream.last_input_sent = Instant::now();
                    let _ = stream.handle.cmd_tx.send(ClientCommand::SendStreamInput {
                        client_id: stream.client_id,
                        seat: seat as u8,
                        mask: local_mask,
                    });
                }
            }

            let el = stream.fps_window_start.elapsed().as_secs_f32();
            if el >= 0.5 {
                stream.measured_fps = stream.fps_window_frames as f32 / el;
                stream.measured_kbps = ((stream.bitrate_bytes_window as f32 * 8.0 / 1000.0) / el) as u32;
                stream.fps_window_frames = 0;
                stream.bitrate_bytes_window = 0;
                stream.fps_window_start = Instant::now();
            }
            frame_seq = stream.frame_seq;
        } else if let AppScreen::Playing(ref mut game) = self.screen {
            match &mut game.mode {
                SessionMode::Solo => {}
                SessionMode::Host {
                    handle,
                    netplay_mode,
                    rollback,
                    stream_inputs,
                    stream_local_seat,
                    stream_has_clients,
                    stream_lz4_clients,
                    stream_h264_clients,
                    h264_needs_idr,
                    stream_frame,
                    stream_worker,
                    players,
                    ..
                } => {
                    while let Ok(ev) = handle.event_rx.try_recv() {
                        match ev {
                            HostEvent::ClientConnected { nickname, .. } => {
                                if *netplay_mode == NetplayMode::Stream {
                                    new_toasts.push(format!("⚡ {} 正在接入极速串流...", nickname));
                                } else {
                                    new_toasts.push(format!("{} 正在同步游戏文件...", nickname));
                                }
                            }
                            HostEvent::ClientRequestJoinSnapshot { client_id, nickname, desired_seat } => {
                                if *netplay_mode == NetplayMode::Stream {
                                    let _ = handle.cmd_tx.send(HostCommand::SendJoinSnapshot {
                                        client_id,
                                        assigned_seat: desired_seat,
                                        frame: *stream_frame,
                                        compressed_state: Vec::new(),
                                        state_crc32: 0,
                                        cheats: game.cheats.entries.clone(),
                                    });
                                    if let Some(w) = stream_worker.as_ref() {
                                        w.request_keyframe();
                                    }
                                    *h264_needs_idr = true;
                                    new_toasts.push(format!("⚡ {} 已加入极速串流！", nickname));
                                } else {
                                    let (compressed, crc) = match game.core.serialize_state() {
                                        Ok(raw) => (compress_state(&raw).unwrap_or_default(), crc32fast::hash(&raw)),
                                        Err(_) => (Vec::new(), 0),
                                    };
                                    let _ = handle.cmd_tx.send(HostCommand::SendJoinSnapshot {
                                        client_id,
                                        assigned_seat: desired_seat,
                                        frame: rollback.current_frame,
                                        compressed_state: compressed,
                                        state_crc32: crc,
                                        cheats: game.cheats.entries.clone(),
                                    });
                                    new_toasts.push(format!("{} 已加入战场！", nickname));
                                }
                            }
                            HostEvent::ClientRequestResync { client_id } => {
                                if *netplay_mode == NetplayMode::Stream {
                                    if let Some(w) = stream_worker.as_ref() {
                                        w.request_keyframe();
                                    }
                                    *h264_needs_idr = true;
                                } else if let Ok(raw) = game.core.serialize_state() {
                                    let crc = crc32fast::hash(&raw);
                                    if let Ok(comp) = compress_state(&raw) {
                                        let _ = handle.cmd_tx.send(HostCommand::SendResyncSnapshot {
                                            client_id,
                                            frame: rollback.current_frame,
                                            compressed_state: comp,
                                            state_crc32: crc,
                                        });
                                    }
                                }
                            }
                            HostEvent::ClientSeatChanged { old_seat, .. } => {
                                if let Some(s) = old_seat {
                                    rollback.clear_seat(s as usize);
                                    if (s as usize) < MAX_PLAYERS {
                                        stream_inputs[s as usize] = 0;
                                    }
                                }
                            }
                            HostEvent::ClientInputs { seat, inputs } => {
                                rollback.ingest_client_inputs(seat, &inputs);
                            }
                            HostEvent::StreamClientInput { seat, mask } => {
                                if seat < MAX_PLAYERS {
                                    stream_inputs[seat] = mask;
                                }
                            }
                            HostEvent::StreamClientNeedsKeyframe => {
                                if let Some(w) = stream_worker.as_ref() {
                                    w.request_keyframe();
                                }
                                *h264_needs_idr = true;
                            }
                            HostEvent::StreamCodecCounts {
                                lz4_clients,
                                h264_clients,
                            } => {
                                *stream_lz4_clients = lz4_clients;
                                *stream_h264_clients = h264_clients;
                                if h264_clients > 0 {
                                    *h264_needs_idr = true;
                                }
                            }
                            HostEvent::ClientDisconnected { nickname, freed_seat, reason, .. } => {
                                if let Some(s) = freed_seat {
                                    rollback.clear_seat(s as usize);
                                    if (s as usize) < MAX_PLAYERS {
                                        stream_inputs[s as usize] = 0;
                                    }
                                }
                                new_toasts.push(format!("{} 已离开 ({})", nickname, reason));
                            }
                            HostEvent::PlayersChanged(new_players) => {
                                let mut occ = [false; MAX_PLAYERS];
                                for p in &new_players {
                                    if let Some(s) = p.seat {
                                        if (s as usize) < MAX_PLAYERS { occ[s as usize] = true; }
                                    }
                                    if p.is_host {
                                        rollback.local_seat = p.seat.map(|s| s as usize);
                                        *stream_local_seat = p.seat.map(|s| s as usize);
                                    }
                                }
                                for s in 0..MAX_PLAYERS {
                                    if !occ[s] {
                                        stream_inputs[s] = 0;
                                    }
                                }
                                let has_remote = new_players.iter().any(|p| !p.is_host);
                                rollback.has_remote_players = has_remote;
                                *stream_has_clients = has_remote;
                                if *netplay_mode == NetplayMode::Stream {
                                    game.core.set_stream_audio_capture(has_remote);
                                }
                                rollback.active_player_count = new_players.iter().filter(|p| p.seat.is_some()).count().max(1);
                                rollback.set_occupied_seats(occ);
                                *players = new_players;
                            }
                            HostEvent::Error(e) => new_toasts.push(e),
                        }
                    }
                }
                SessionMode::Client {
                    handle, client_id, rollback, players, ping_ms, pending_cheats, last_resync_req, last_resync_visual, ..
                } => {
                    while let Ok(ev) = handle.event_rx.try_recv() {
                        match ev {
                            ClientEvent::HostFrameBundle { latest_frame, frames, state_check } => {
                                let desync = rollback.ingest_host_bundle(latest_frame, &frames, state_check);
                                let far_drift = latest_frame > rollback.current_frame + 12
                                    || rollback.current_frame > latest_frame + 12;
                                if (desync.is_some() || far_drift) && last_resync_req.elapsed() > Duration::from_millis(1200) {
                                    *last_resync_req = Instant::now();
                                    *last_resync_visual = Instant::now();
                                    let _ = handle.cmd_tx.send(ClientCommand::RequestResync(desync.unwrap_or(rollback.current_frame)));
                                }
                            }
                            ClientEvent::ResyncSnapshot { frame, raw_state } => {
                                if !raw_state.is_empty() {
                                    match game.core.unserialize_state(&raw_state) {
                                        Ok(()) => {
                                            rollback.reset_to_snapshot(frame, rollback.local_seat);
                                            *last_resync_visual = Instant::now();
                                        }
                                        Err(e) => {
                                            new_toasts.push(format!("⚠ 重同步快照失败: {}", e));
                                        }
                                    }
                                }
                            }
                            ClientEvent::CheatsUpdated { apply_at_frame, cheats } => {
                                pending_cheats.insert(apply_at_frame, cheats);
                                new_toasts.push("主机已更新金手指".into());
                            }
                            ClientEvent::PlayersUpdated(new_players) => {
                                for p in &new_players {
                                    if p.client_id == *client_id {
                                        rollback.local_seat = p.seat.map(|s| s as usize);
                                    }
                                }
                                rollback.active_player_count = new_players.iter().filter(|p| p.seat.is_some()).count().max(1);
                                *players = new_players;
                            }
                            ClientEvent::PingUpdated(rtt) => *ping_ms = rtt,
                            ClientEvent::GameChanging { game_title, .. } => {
                                client_game_changing = Some(game_title);
                                break;
                            }
                            ClientEvent::Disconnected(reason) => {
                                disconnect_reason = Some(reason);
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            let now = Instant::now();
            let dt = now.duration_since(game.last_tick).as_secs_f64().min(0.1);
            game.last_tick = now;

            let target_fps = game.core.fps();
            let frame_time = 1.0 / target_fps;

            // Only lock to display tick in Solo (or Host with zero remote players).
            // In active LAN netplay, BOTH Host and Client MUST advance at exact core `target_fps`
            // (e.g. 59.1856 Hz Neo Geo, 59.17 Hz PGM, 60.0 Hz CPS/PS1) so a 120Hz foldable Host
            // NEVER runs faster than a 60Hz Client!
            let is_solo_like = match &game.mode {
                SessionMode::Solo => true,
                SessionMode::Host { netplay_mode, rollback, .. } => {
                    *netplay_mode == NetplayMode::Stream || !rollback.has_remote_players
                }
                SessionMode::Client { .. } => false,
            };
            let smooth_60 = is_solo_like
                && (57.0..=62.5).contains(&target_fps)
                && (0.0145..=0.0195).contains(&dt)
                && game.frame_accumulator < frame_time * 1.5;

            // Smooth PLL micro-pacing for Client: gently speeds up / slows down by 3-7% instead
            // of harsh 0-step freezes or 3-step CPU spikes!
            let (eff_frame_time, max_steps) = match &game.mode {
                SessionMode::Client { rollback, .. } => {
                    let drift = rollback.client_frame_drift();
                    if drift >= 4 {
                        (frame_time * 1.15, 0)
                    } else if drift == 3 {
                        (frame_time * 1.12, 1)
                    } else if drift == 2 {
                        (frame_time * 1.06, 1)
                    } else if drift == 1 {
                        (frame_time * 1.025, 1)
                    } else if drift == 0 {
                        (frame_time, 1)
                    } else if drift == -1 {
                        (frame_time * 0.975, 1)
                    } else if drift == -2 {
                        (frame_time * 0.93, 2)
                    } else if drift >= -6 {
                        (frame_time * 0.86, 2)
                    } else {
                        (frame_time * 0.80, 3)
                    }
                }
                _ => (frame_time, 2),
            };

            if smooth_60 {
                game.frame_accumulator = eff_frame_time;
            } else {
                game.frame_accumulator += dt;
            }

            let period = (((turbo_interval_ms.clamp(33, 350) as f64) * target_fps / 1000.0).round() as u32).max(2);
            let on_frames = (period / 2).max(1);

            let mut steps = 0;
            while game.frame_accumulator >= eff_frame_time && steps < max_steps {
                game.frame_accumulator -= eff_frame_time;
                steps += 1;

                // Apply frame-accurate hold-to-turbo, while preserving simultaneous multi-button
                // combos (e.g. A+B arcade special move!) so turbo off-frames never break A+B!
                let mut local_mask = raw_input;
                let face_combo_bits: u16 = (1 << 0) | (1 << 8) | (1 << 1) | (1 << 9); // B(A), A(B), Y(C), X(D)
                let combo_pressed = (raw_input & face_combo_bits).count_ones() >= 2;
                if turbo_mask != 0 {
                    for bit in 0..16u32 {
                        let f = 1u16 << bit;
                        if (turbo_mask & f) == 0 {
                            game.turbo_hold_frames[bit as usize] = 0;
                            continue;
                        }
                        if (raw_input & f) != 0 {
                            if combo_pressed && (f & face_combo_bits) != 0 {
                                // Hold combo buttons solidly ON so A+B / C+D special moves trigger 100% reliably
                                game.turbo_hold_frames[bit as usize] = 0;
                            } else {
                                let held = game.turbo_hold_frames[bit as usize];
                                if (held % period) >= on_frames {
                                    local_mask &= !f;
                                }
                                game.turbo_hold_frames[bit as usize] = held.wrapping_add(1);
                            }
                        } else {
                            game.turbo_hold_frames[bit as usize] = 0;
                        }
                    }
                }

                match &mut game.mode {
                    SessionMode::Solo => {
                        game.core.run_frame([local_mask, 0, 0, 0], false);
                    }
                    SessionMode::Host {
                        handle,
                        netplay_mode,
                        rollback,
                        stream_inputs,
                        stream_local_seat,
                        stream_has_clients,
                        stream_lz4_clients,
                        stream_h264_clients,
                        stream_frame,
                        stream_worker,
                        ..
                    } => {
                        if *netplay_mode == NetplayMode::Stream {
                            let mut inputs = *stream_inputs;
                            if let Some(s) = *stream_local_seat {
                                if s < MAX_PLAYERS {
                                    inputs[s] = local_mask;
                                }
                            }
                            game.core.run_frame(inputs, false);
                            *stream_frame = stream_frame.wrapping_add(1);
                            if *stream_has_clients {
                                let (sr, pcm) = game.core.take_captured_audio();
                                // Send UDP audio directly to any hardware H.264 clients
                                if *stream_h264_clients > 0 && !pcm.is_empty() {
                                    let _ = handle.cmd_tx.send(HostCommand::BroadcastStreamAudio {
                                        frame: *stream_frame,
                                        sample_rate: sr,
                                        pcm: if *stream_lz4_clients > 0 { pcm.clone() } else { pcm.clone() },
                                    });
                                }
                                // Only run CPU LZ4 encoder when RGB565+LZ4 clients (e.g. PC/Mac/fallback) are present!
                                if *stream_lz4_clients > 0 {
                                    if let (Some(worker), Some(fb)) = (stream_worker.as_ref(), game.core.frame_buffer()) {
                                        if fb.width > 0 && fb.height > 0 {
                                            worker.submit(
                                                *stream_frame,
                                                fb.width,
                                                fb.height,
                                                game.core.aspect_ratio(),
                                                &fb.argb,
                                                sr,
                                                pcm,
                                            );
                                        }
                                    }
                                }
                            }
                        } else {
                            rollback.record_local_input(local_mask);
                            let outcome = rollback.step_frame(&mut game.core);
                            if rollback.has_remote_players {
                                let sc = outcome.state_crc.map(|c| (outcome.frame, c));
                                let (lf, frames, sc) = rollback.build_host_bundle(sc);
                                let _ = handle.cmd_tx.send(HostCommand::BroadcastFrameBundle {
                                    latest_frame: lf,
                                    frames,
                                    state_check: sc,
                                });
                            }
                        }
                    }
                    SessionMode::Client { handle, client_id, rollback, pending_cheats, last_resync_req, last_resync_visual, .. } => {
                        let cur = rollback.current_frame;
                        let due: Vec<u64> = pending_cheats.range(..=cur).map(|(&f, _)| f).collect();
                        for f in due {
                            if let Some(ch) = pending_cheats.remove(&f) {
                                game.cheats.entries = ch;
                                game.core.apply_cheats(&game.cheats.to_libretro_list());
                            }
                        }
                        if let Some(seat) = rollback.local_seat {
                            if let Some((lf, win)) = rollback.record_local_input(local_mask) {
                                let _ = handle.cmd_tx.send(ClientCommand::SendInput {
                                    client_id: *client_id,
                                    seat: seat as u8,
                                    latest_frame: lf,
                                    inputs: win,
                                });
                            }
                        }
                        let outcome = rollback.step_frame(&mut game.core);
                        if let Some(df) = outcome.detected_desync_frame {
                            if last_resync_req.elapsed() > Duration::from_millis(1200) {
                                *last_resync_req = Instant::now();
                                *last_resync_visual = Instant::now();
                                let _ = handle.cmd_tx.send(ClientCommand::RequestResync(df));
                            }
                        }
                    }
                }
                game.fps_window_frames += 1;
            }
            if game.frame_accumulator > frame_time * 3.0 {
                game.frame_accumulator = 0.0;
            }
            let el = game.fps_window_start.elapsed().as_secs_f32();
            if el >= 0.5 {
                game.measured_fps = game.fps_window_frames as f32 / el;
                game.fps_window_frames = 0;
                game.fps_window_start = Instant::now();
            }
            if let Some(fb) = game.core.frame_buffer() {
                frame_seq = fb.frame_seq;
            }
        }

        for t in new_toasts {
            self.toast(t);
        }
        if let Some(new_title) = client_game_changing {
            let taken = std::mem::replace(&mut self.screen, AppScreen::Lobby);
            match taken {
                AppScreen::Playing(game) => {
                    if let SessionMode::Client { handle, room_name, .. } = game.mode {
                        drop(game.core);
                        *audio_lock().lock().unwrap() = None;
                        self.screen = AppScreen::Connecting(ConnectingState {
                            handle,
                            room_label: room_name,
                            status_text: format!("主机已切换游戏至「{}」，正在拉取...", new_title),
                            progress: None,
                        });
                    }
                }
                AppScreen::PlayingStream(s) => {
                    let handle = s.handle;
                    let room_name = s.room_name;
                    *audio_lock().lock().unwrap() = None;
                    self.screen = AppScreen::Connecting(ConnectingState {
                        handle,
                        room_label: room_name,
                        status_text: format!("主机已切换游戏至「{}」，正在接入...", new_title),
                        progress: None,
                    });
                }
                _ => {}
            }
        } else if let Some(reason) = disconnect_reason {
            self.leave_current_game("主机断开");
            self.toast(reason);
        }
        frame_seq
    }

    fn status_json(&mut self) -> String {
        if matches!(self.screen, AppScreen::Connecting(_)) {
            self.poll_connecting();
        }
        #[derive(Serialize)]
        struct RoomDto {
            room_name: String,
            host_name: String,
            host_ip: String,
            control_port: u16,
            core_id: String,
            game_title: String,
            player_count: u8,
            max_players: u8,
            netplay_mode: String,
        }
        #[derive(Serialize)]
        struct GameDto {
            title: String,
            file_stem: String,
            path: String,
            rel_path: String,
            subdir: String,
            folder_path: String,
            core_id: String,
            size_mb: f32,
            favorite: bool,
        }
        #[derive(Serialize)]
        struct CoreDto {
            id: String,
            name: String,
            category: String,
        }
        #[derive(Serialize)]
        struct ProgressDto {
            file: String,
            done: usize,
            total: usize,
            bytes_done: u64,
            bytes_total: u64,
        }
        #[derive(Serialize)]
        struct StatusDto {
            mode: String,
            nickname: String,
            room_name: String,
            display_mode: u8,
            netplay_mode: String,
            local_ips: Vec<String>,
            roms_dir: String,
            custom_rom_dir: String,
            ps1_bios_present: bool,
            rooms: Vec<RoomDto>,
            games: Vec<GameDto>,
            cores: Vec<CoreDto>,
            favorites: Vec<crate::config::GameRecord>,
            recent_games: Vec<crate::config::GameRecord>,
            connect_room: String,
            connect_status: String,
            progress: Option<ProgressDto>,
            game_title: String,
            core_id: String,
            is_host: bool,
            is_client: bool,
            is_stream_client: bool,
            assigned_seat: i32,
            max_players: u8,
            fps: f32,
            ping_ms: u32,
            aspect_ratio: f32,
            frame_width: usize,
            frame_height: usize,
            hud_text: String,
            hud_short: String,
            hud_detail: String,
            resyncing: bool,
            players: Vec<PlayerInfo>,
            cheats: Vec<CheatEntry>,
            toasts: Vec<String>,
        }

        let is_playing = matches!(
            self.screen,
            AppScreen::Playing(_) | AppScreen::PlayingStream(_)
        );

        // While playing, skip serializing the entire game library / cores / rooms every 350ms
        // so we don't block the render thread on ENGINE mutex or trigger Android UI GC spikes!
        let rooms: Vec<RoomDto> = if is_playing {
            Vec::new()
        } else {
            self.discovered_rooms
                .lock()
                .map(|m| {
                    let mut list: Vec<RoomDto> = m
                        .values()
                        .map(|r| RoomDto {
                            room_name: r.beacon.room_name.clone(),
                            host_name: r.beacon.host_name.clone(),
                            host_ip: r.host_ip.to_string(),
                            control_port: r.beacon.control_port,
                            core_id: r.beacon.core_id.clone(),
                            game_title: r.beacon.game_title.clone(),
                            player_count: r.beacon.player_count,
                            max_players: r.beacon.max_players,
                            netplay_mode: r.beacon.netplay_mode.as_str().to_string(),
                        })
                        .collect();
                    list.sort_by(|a, b| a.room_name.cmp(&b.room_name));
                    list
                })
                .unwrap_or_default()
        };

        let dm = self.config.name_display_mode;
        let games: Vec<GameDto> = if is_playing {
            Vec::new()
        } else {
            self.local_games
                .iter()
                .map(|g| GameDto {
                    title: g.display_name(dm),
                    file_stem: g.title.clone(),
                    path: g.path.to_string_lossy().to_string(),
                    rel_path: g.rel_path.clone(),
                    subdir: g.subdir.clone(),
                    folder_path: g.folder_path.clone(),
                    core_id: g.recommended_core.clone(),
                    size_mb: (g.size_bytes as f32) / 1048576.0,
                    favorite: self.config.is_favorite(&g.path, &g.rel_path),
                })
                .collect()
        };

        let cores: Vec<CoreDto> = if is_playing {
            Vec::new()
        } else {
            self.installed_cores
                .iter()
                .map(|c| CoreDto {
                    id: c.id.clone(),
                    name: c.display_name.clone(),
                    category: c.category.label().to_string(),
                })
                .collect()
        };

        let toasts = std::mem::take(&mut self.toasts);

        let mut dto = StatusDto {
            mode: "lobby".into(),
            nickname: self.config.nickname.clone(),
            room_name: self.config.room_name.clone(),
            display_mode: match dm {
                GameNameDisplayMode::Both => 0,
                GameNameDisplayMode::GameNameOnly => 1,
                GameNameDisplayMode::FileNameOnly => 2,
            },
            netplay_mode: self.config.netplay_mode.as_str().to_string(),
            local_ips: self.local_ips.clone(),
            roms_dir: if is_playing { String::new() } else { self.active_roms_dir().to_string_lossy().to_string() },
            custom_rom_dir: if is_playing { String::new() } else { self.config.custom_rom_dir.clone().unwrap_or_default() },
            ps1_bios_present: if is_playing { false } else { catalog::has_ps1_bios(&self.paths.system) },
            rooms,
            games,
            cores,
            favorites: if is_playing { Vec::new() } else { self.config.favorites.clone() },
            recent_games: if is_playing { Vec::new() } else { self.config.recent_games.clone() },
            connect_room: String::new(),
            connect_status: String::new(),
            progress: None,
            game_title: String::new(),
            core_id: String::new(),
            is_host: false,
            is_client: false,
            is_stream_client: false,
            assigned_seat: 0,
            max_players: 4,
            fps: 60.0,
            ping_ms: 0,
            aspect_ratio: 4.0 / 3.0,
            frame_width: 0,
            frame_height: 0,
            hud_text: String::new(),
            hud_short: String::new(),
            hud_detail: String::new(),
            resyncing: false,
            players: Vec::new(),
            cheats: Vec::new(),
            toasts,
        };

        match &self.screen {
            AppScreen::Lobby => {}
            AppScreen::Connecting(c) => {
                dto.mode = "connecting".into();
                dto.connect_room = c.room_label.clone();
                dto.connect_status = c.status_text.clone();
                dto.progress = c.progress.as_ref().map(|p| ProgressDto {
                    file: p.current_file.clone(),
                    done: p.files_done,
                    total: p.files_total,
                    bytes_done: p.bytes_done,
                    bytes_total: p.bytes_total,
                });
            }
            AppScreen::Playing(g) => {
                dto.mode = "playing".into();
                dto.game_title = g.title.clone();
                dto.core_id = g.core_id.clone();
                dto.max_players = g.max_players;
                dto.fps = g.measured_fps;
                dto.aspect_ratio = g.core.aspect_ratio();
                dto.cheats = g.cheats.entries.clone();
                if let Some(fb) = g.core.frame_buffer() {
                    dto.frame_width = fb.width;
                    dto.frame_height = fb.height;
                }
                match &g.mode {
                    SessionMode::Solo => {
                        dto.assigned_seat = 0;
                        dto.hud_short = "1P".into();
                        dto.hud_text = format!("单人 | {} | {:.0} FPS", g.title, g.measured_fps);
                        dto.hud_detail = format!(
                            "单人模式 · 1P\n游戏: {}\n帧率: {:.0} FPS   核心: {}",
                            g.title, g.measured_fps, g.core_id
                        );
                    }
                    SessionMode::Host {
                        netplay_mode,
                        rollback,
                        stream_local_seat,
                        stream_h264_clients,
                        players,
                        ..
                    } => {
                        dto.is_host = true;
                        let seat_opt = if *netplay_mode == NetplayMode::Stream {
                            *stream_local_seat
                        } else {
                            rollback.local_seat
                        };
                        dto.assigned_seat = seat_opt.map(|s| s as i32).unwrap_or(-1);
                        dto.players = players.clone();
                        let s = seat_opt.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观战".into());
                        let tag = if *netplay_mode == NetplayMode::Stream {
                            if *stream_h264_clients > 0 { "⚡H264" } else { "⚡串流" }
                        } else {
                            "回滚"
                        };
                        dto.hud_short = format!("{}·{}", s, tag);
                        dto.hud_text = format!("主机 {} [{}] | {} ({}/{}人) | {:.0} FPS", s, tag, g.title, players.len(), g.max_players, g.measured_fps);
                        let p_list: Vec<String> = players
                            .iter()
                            .map(|p| {
                                let ps = p.seat.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观".into());
                                if p.is_host {
                                    format!("{} {}", ps, p.nickname)
                                } else {
                                    format!("{} {}({}ms)", ps, p.nickname, p.ping_ms)
                                }
                            })
                            .collect();
                        let extra = if *netplay_mode == NetplayMode::Stream {
                            if *stream_h264_clients > 0 {
                                "模式: ⚡H.264硬编UDP".to_string()
                            } else {
                                "模式: ⚡极速串流".to_string()
                            }
                        } else {
                            format!("回滚: {}", rollback.rollback_count)
                        };
                        dto.hud_detail = format!(
                            "主机 {} · {}/{}人 · {}\n游戏: {}\n模拟: {:.0} FPS   核心: {}\n玩家: {}",
                            s,
                            players.len(),
                            g.max_players,
                            extra,
                            g.title,
                            g.measured_fps,
                            g.core_id,
                            p_list.join(" / ")
                        );
                    }
                    SessionMode::Client { rollback, players, ping_ms, last_resync_visual, .. } => {
                        dto.is_client = true;
                        dto.assigned_seat = rollback.local_seat.map(|s| s as i32).unwrap_or(-1);
                        dto.players = players.clone();
                        dto.ping_ms = *ping_ms;
                        dto.resyncing = last_resync_visual.elapsed() < Duration::from_millis(1500);
                        let s = rollback.local_seat.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观战".into());
                        dto.hud_short = format!("{} · {}ms", s, ping_ms);
                        dto.hud_text = format!("联机 {} | {} ({}人) | {:.0} FPS | {}ms", s, g.title, players.len(), g.measured_fps, ping_ms);
                        let p_list: Vec<String> = players
                            .iter()
                            .map(|p| {
                                let ps = p.seat.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观".into());
                                format!("{} {}", ps, p.nickname)
                            })
                            .collect();
                        dto.hud_detail = format!(
                            "分机 {} · {}人 · 延迟 {}ms\n游戏: {}\n模拟: {:.0} FPS   核心: {}   回滚: {}\n玩家: {}",
                            s,
                            players.len(),
                            ping_ms,
                            g.title,
                            g.measured_fps,
                            g.core_id,
                            rollback.rollback_count,
                            p_list.join(" / ")
                        );
                    }
                }
            }
            AppScreen::PlayingStream(st) => {
                dto.mode = "playing".into();
                dto.game_title = st.title.clone();
                dto.core_id = st.core_id.clone();
                dto.max_players = st.max_players;
                dto.is_client = true;
                dto.is_stream_client = true;
                dto.assigned_seat = st.local_seat.map(|s| s as i32).unwrap_or(-1);
                dto.players = st.players.clone();
                dto.fps = st.measured_fps;
                dto.ping_ms = st.ping_ms;
                dto.aspect_ratio = st.aspect_ratio;
                dto.frame_width = st.frame_width;
                dto.frame_height = st.frame_height;
                let s = st.local_seat.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观战".into());
                dto.hud_short = format!("⚡{} · {}ms", s, st.ping_ms);
                dto.hud_text = format!(
                    "⚡串流 {} | {} ({}人) | {:.0} FPS | {}ms",
                    s, st.title, st.players.len(), st.measured_fps, st.ping_ms
                );
                let p_list: Vec<String> = st
                    .players
                    .iter()
                    .map(|p| {
                        let ps = p.seat.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观".into());
                        format!("{} {}", ps, p.nickname)
                    })
                    .collect();
                dto.hud_detail = format!(
                    "⚡{} {} · {}人 · 延迟 {}ms\n游戏: {}\n接收: {:.0} FPS   码率: {} kbps\n玩家: {}",
                    st.stream_codec.label(),
                    s,
                    st.players.len(),
                    st.ping_ms,
                    st.title,
                    st.measured_fps,
                    st.measured_kbps,
                    p_list.join(" / ")
                );
            }
        }

        serde_json::to_string(&dto).unwrap_or_else(|_| "{}".into())
    }
}

fn jstr(env: &mut JNIEnv, s: JString) -> String {
    env.get_string(&s).map(|v| v.into()).unwrap_or_default()
}

fn to_jstr(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|j| j.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeInit(
    mut env: JNIEnv,
    _cls: JClass,
    native_lib_dir: JString,
    data_dir: JString,
    default_nick: JString,
) {
    let lib_dir = PathBuf::from(jstr(&mut env, native_lib_dir));
    let data = PathBuf::from(jstr(&mut env, data_dir));
    let nick = jstr(&mut env, default_nick);
    let mut guard = engine_lock().lock().unwrap();
    if guard.is_none() {
        *guard = Some(Engine::new(lib_dir, data, &nick));
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeGetStatusJson(
    mut env: JNIEnv,
    _cls: JClass,
) -> jstring {
    let json = if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            eng.status_json()
        } else {
            "{}".into()
        }
    } else {
        "{}".into()
    };
    to_jstr(&mut env, &json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeTriggerScan(
    _env: JNIEnv,
    _cls: JClass,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            eng.local_ips = discovery::local_lan_ip_strings();
            eng.discovery_client.trigger_scan();
            eng.toast("正在扫描局域网全部网段...");
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeRefreshGames(
    _env: JNIEnv,
    _cls: JClass,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            eng.refresh_games();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeSetNickname(
    mut env: JNIEnv,
    _cls: JClass,
    nick: JString,
) {
    let n = jstr(&mut env, nick);
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            if !n.trim().is_empty() {
                eng.config.nickname = n.trim().to_string();
                let _ = eng.paths.save_config(&eng.config);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeSetNetplayMode(
    _env: JNIEnv,
    _cls: JClass,
    mode: jint,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            eng.config.netplay_mode = if mode == 1 {
                NetplayMode::Rollback
            } else {
                NetplayMode::Stream
            };
            let _ = eng.paths.save_config(&eng.config);
            eng.toast(format!("已切换默认联机模式: {}", eng.config.netplay_mode.label()));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeSetH264Capable(
    _env: JNIEnv,
    _cls: JClass,
    supported: jboolean,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            eng.h264_supported = supported != 0;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeIsStreamClient(
    _env: JNIEnv,
    _cls: JClass,
) -> jboolean {
    if let Ok(guard) = engine_lock().lock() {
        if let Some(ref eng) = *guard {
            if matches!(eng.screen, AppScreen::PlayingStream(_)) {
                return 1;
            }
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeIsH264StreamClient(
    _env: JNIEnv,
    _cls: JClass,
) -> jboolean {
    if let Ok(guard) = engine_lock().lock() {
        if let Some(ref eng) = *guard {
            if let AppScreen::PlayingStream(ref st) = eng.screen {
                if st.stream_codec == StreamCodec::H264 {
                    return 1;
                }
            }
        }
    }
    0
}

/// Returns Host H.264 encode flags: bit 0 = has active H.264 clients, bit 1 = force IDR keyframe (clears flag).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeGetHostH264Flags(
    _env: JNIEnv,
    _cls: JClass,
) -> jint {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            if let AppScreen::Playing(ref mut g) = eng.screen {
                if let SessionMode::Host {
                    netplay_mode,
                    stream_h264_clients,
                    h264_needs_idr,
                    ..
                } = &mut g.mode
                {
                    if *netplay_mode == NetplayMode::Stream && *stream_h264_clients > 0 {
                        let mut flags = 1;
                        if *h264_needs_idr {
                            flags |= 2;
                            *h264_needs_idr = false;
                        }
                        return flags;
                    }
                }
            }
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativePushH264Encoded(
    env: JNIEnv,
    _cls: JClass,
    frame: jlong,
    width: jint,
    height: jint,
    aspect: jfloat,
    is_keyframe: jboolean,
    nal_bytes: JByteArray,
) {
    let Ok(bytes) = env.convert_byte_array(nal_bytes) else { return; };
    if bytes.is_empty() {
        return;
    }
    if let Ok(guard) = engine_lock().lock() {
        if let Some(ref eng) = *guard {
            if let AppScreen::Playing(ref g) = eng.screen {
                if let SessionMode::Host { handle, .. } = &g.mode {
                    let _ = handle.cmd_tx.send(HostCommand::BroadcastStreamH264 {
                        frame: frame.max(1) as u64,
                        width: width.clamp(16, 4096) as u16,
                        height: height.clamp(16, 4096) as u16,
                        aspect_ratio: aspect,
                        is_keyframe: is_keyframe != 0,
                        nal_bytes: bytes,
                    });
                }
            }
        }
    }
}

/// Pops the next reassembled H.264 NAL unit for the client hardware decoder.
/// Writes `[width, height, is_keyframe, frame_low31]` into `outMeta`. Returns `null` if queue is empty.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativePopH264Unit(
    env: JNIEnv,
    _cls: JClass,
    out_meta: JIntArray,
) -> jbyteArray {
    let unit = {
        let Ok(mut guard) = engine_lock().lock() else { return std::ptr::null_mut(); };
        let Some(ref mut eng) = *guard else { return std::ptr::null_mut(); };
        let AppScreen::PlayingStream(ref mut st) = eng.screen else { return std::ptr::null_mut(); };
        st.pending_h264.pop_front()
    };
    let Some(u) = unit else {
        return std::ptr::null_mut();
    };
    let meta = [
        u.width as jint,
        u.height as jint,
        if u.is_keyframe { 1 } else { 0 },
        (u.frame & 0x7FFF_FFFF) as jint,
    ];
    let _ = env.set_int_array_region(&out_meta, 0, &meta);
    match env.byte_array_from_slice(&u.nal_bytes) {
        Ok(arr) => arr.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeRequestH264Idr(
    _env: JNIEnv,
    _cls: JClass,
) {
    if let Ok(guard) = engine_lock().lock() {
        if let Some(ref eng) = *guard {
            if let AppScreen::PlayingStream(ref st) = eng.screen {
                let _ = st.handle.cmd_tx.send(ClientCommand::RequestResync(0));
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeSetDisplayMode(
    _env: JNIEnv,
    _cls: JClass,
    mode: jint,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            eng.config.name_display_mode = match mode {
                1 => GameNameDisplayMode::GameNameOnly,
                2 => GameNameDisplayMode::FileNameOnly,
                _ => GameNameDisplayMode::Both,
            };
            let _ = eng.paths.save_config(&eng.config);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeSetCustomRomDir(
    mut env: JNIEnv,
    _cls: JClass,
    dir_path: JString,
) {
    let raw = jstr(&mut env, dir_path);
    let trimmed = raw.trim();
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            if trimmed.is_empty() {
                eng.config.custom_rom_dir = None;
                let _ = eng.paths.save_config(&eng.config);
                eng.refresh_games();
                eng.toast("已恢复默认 ROM 目录 (runtime/roms)");
            } else {
                let p = PathBuf::from(trimmed);
                if p.is_dir() {
                    eng.config.custom_rom_dir = Some(trimmed.to_string());
                    let _ = eng.paths.save_config(&eng.config);
                    eng.refresh_games();
                    let cnt = eng.local_games.len();
                    eng.toast(format!("已设定自定义 ROM 目录，共扫描到 {} 个游戏", cnt));
                } else {
                    eng.toast(format!("目录不可访问或不存在: {}", trimmed));
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeToggleFavorite(
    mut env: JNIEnv,
    _cls: JClass,
    rom_path: JString,
    core_id: JString,
) {
    let p = PathBuf::from(jstr(&mut env, rom_path));
    let cid = jstr(&mut env, core_id);
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            let eff = eng.effective_paths();
            let rel = eff.relative_rom_path(&p).unwrap_or_default();
            let title = eng.resolve_title(&p);
            let now_fav = eng.config.toggle_favorite(&p, rel, title.clone(), cid);
            let _ = eng.paths.save_config(&eng.config);
            eng.toast(if now_fav { format!("⭐ 已收藏: {}", title) } else { format!("已取消收藏: {}", title) });
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeStartLocalGame(
    mut env: JNIEnv,
    _cls: JClass,
    rom_path: JString,
    core_id: JString,
    host_lan: jboolean,
    room_name: JString,
) {
    let p = PathBuf::from(jstr(&mut env, rom_path));
    let cid = jstr(&mut env, core_id);
    let rname = jstr(&mut env, room_name);
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            let eff_core = if cid.trim().is_empty() {
                let roms_dir = eng.active_roms_dir();
                catalog::recommend_core_for_path(&p, &roms_dir, &eng.installed_cores)
            } else {
                cid
            };
            eng.start_local_game(p, eff_core, host_lan != 0, if rname.is_empty() { None } else { Some(rname) });
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeJoinRoom(
    mut env: JNIEnv,
    _cls: JClass,
    host_ip: JString,
    port: jint,
    room_label: JString,
) {
    let ip_s = jstr(&mut env, host_ip);
    let label = jstr(&mut env, room_label);
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            match ip_s.trim().parse::<IpAddr>() {
                Ok(ip) => eng.join_room(ip, port.clamp(1, 65535) as u16, label),
                Err(_) => eng.toast("请输入正确的 IPv4 地址"),
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeLeaveGame(
    _env: JNIEnv,
    _cls: JClass,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            eng.leave_current_game("主动退出");
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeGetTargetFrameTimeNs(
    _env: JNIEnv,
    _cls: JClass,
) -> jlong {
    if let Ok(guard) = engine_lock().lock() {
        if let Some(ref eng) = *guard {
            if let AppScreen::Playing(ref g) = eng.screen {
                let fps = g.core.fps().clamp(24.0, 120.0);
                return (1_000_000_000.0 / fps).round() as jlong;
            }
        }
    }
    16_666_667
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeStepFrame(
    _env: JNIEnv,
    _cls: JClass,
    input_mask: jint,
    turbo_mask: jint,
    turbo_interval_ms: jint,
) -> jlong {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            return eng.step_playing(
                (input_mask & 0xFFFF) as u16,
                (turbo_mask & 0xFFFF) as u16,
                turbo_interval_ms.clamp(33, 350) as u16,
            ) as jlong;
        }
    }
    0
}

/// Copies the current ARGB_8888 frame into `dst`. Returns `(width << 16) | height` or 0.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeCopyFrameArgb(
    env: JNIEnv,
    _cls: JClass,
    dst: JIntArray,
) -> jint {
    let Ok(guard) = engine_lock().lock() else { return 0; };
    let Some(ref eng) = *guard else { return 0; };
    let (width, height, slice): (usize, usize, &[i32]) = match &eng.screen {
        AppScreen::Playing(g) => {
            let Some(fb) = g.core.frame_buffer() else { return 0; };
            (fb.width, fb.height, &fb.argb)
        }
        AppScreen::PlayingStream(st) => (st.frame_width, st.frame_height, &st.argb),
        _ => return 0,
    };
    if width == 0 || height == 0 {
        return 0;
    }
    let needed = width * height;
    if slice.len() < needed {
        return 0;
    }
    let Ok(dst_len) = env.get_array_length(&dst) else { return 0; };
    if (dst_len as usize) < needed {
        return -((needed as jint).max(1));
    }
    if env.set_int_array_region(&dst, 0, &slice[..needed]).is_err() {
        return 0;
    }
    (((width as u32) << 16) | (height as u32 & 0xFFFF)) as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativePullAudio(
    env: JNIEnv,
    _cls: JClass,
    dst: JShortArray,
) -> jint {
    let Ok(len) = env.get_array_length(&dst) else { return 0; };
    let n_max = (len as usize).min(4096);
    let mut tmp = vec![0i16; n_max];
    let pulled = if let Ok(mut g) = audio_lock().lock() {
        if let Some(ref mut ring) = *g {
            ring.pull(&mut tmp)
        } else {
            0
        }
    } else {
        0
    };
    if pulled > 0 {
        let _ = env.set_short_array_region(&dst, 0, &tmp[..pulled]);
    }
    pulled as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeRequestSeat(
    _env: JNIEnv,
    _cls: JClass,
    seat: jint,
) {
    let target = if seat < 0 || seat >= MAX_PLAYERS as jint { None } else { Some(seat as u8) };
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            match &mut eng.screen {
                AppScreen::Playing(g) => match &g.mode {
                    SessionMode::Host { handle, .. } => {
                        let _ = handle.cmd_tx.send(HostCommand::SetHostSeat(target));
                    }
                    SessionMode::Client { handle, .. } => {
                        let _ = handle.cmd_tx.send(ClientCommand::RequestSeatChange(target));
                    }
                    SessionMode::Solo => {}
                },
                AppScreen::PlayingStream(st) => {
                    let _ = st.handle.cmd_tx.send(ClientCommand::RequestSeatChange(target));
                }
                _ => {}
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeResetGame(
    _env: JNIEnv,
    _cls: JClass,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            if let AppScreen::Playing(ref mut g) = eng.screen {
                if !matches!(g.mode, SessionMode::Client { .. }) {
                    g.core.reset();
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeRequestResync(
    _env: JNIEnv,
    _cls: JClass,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            match &eng.screen {
                AppScreen::Playing(g) => {
                    if let SessionMode::Client { handle, rollback, .. } = &g.mode {
                        let _ = handle.cmd_tx.send(ClientCommand::RequestResync(rollback.current_frame));
                    }
                }
                AppScreen::PlayingStream(st) => {
                    let _ = st.handle.cmd_tx.send(ClientCommand::RequestResync(0));
                }
                _ => {}
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeAddCheat(
    mut env: JNIEnv,
    _cls: JClass,
    desc: JString,
    code: JString,
) {
    let d = jstr(&mut env, desc);
    let c = jstr(&mut env, code);
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            if let AppScreen::Playing(ref mut g) = eng.screen {
                if !matches!(g.mode, SessionMode::Client { .. }) {
                    g.cheats.add_cheat(d, c, true);
                    sync_cheats(g);
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_lanretro_app_NativeBridge_nativeToggleCheat(
    _env: JNIEnv,
    _cls: JClass,
    index: jint,
    enabled: jboolean,
) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(ref mut eng) = *guard {
            if let AppScreen::Playing(ref mut g) = eng.screen {
                if !matches!(g.mode, SessionMode::Client { .. }) {
                    if let Some(entry) = g.cheats.entries.get_mut(index as usize) {
                        entry.enabled = enabled != 0;
                        sync_cheats(g);
                    }
                }
            }
        }
    }
}

fn sync_cheats(g: &mut ActiveGame) {
    g.core.apply_cheats(&g.cheats.to_libretro_list());
    if let SessionMode::Host { handle, rollback, .. } = &g.mode {
        let _ = handle.cmd_tx.send(HostCommand::BroadcastCheats {
            apply_at_frame: rollback.current_frame,
            cheats: g.cheats.entries.clone(),
        });
    }
}

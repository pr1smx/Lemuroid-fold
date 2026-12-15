use crate::audio::player::{AudioPlayer, AudioProducer};
use crate::cheat::{CheatEntry, CheatManager};
use crate::config::{AppConfig, GameNameDisplayMode, GameRecord, RuntimePaths};
use crate::input::InputManager;
use crate::input::keymap::{
    ALL_BINDABLE_KEYS, KeyBindings, PadButton, recommended_turbo_interval_ms,
};
use crate::libretro::catalog::{self, DiscoveredGame, InstalledCore};
use crate::libretro::core::{LibretroCore, MAX_PLAYERS};
use crate::log_panel;
use crate::net::client::{self, ClientCommand, ClientEvent, ClientHandle, DownloadProgress};
use crate::net::discovery::{self, DiscoveredRoom, DiscoveryClient};
use crate::net::host::{self, HostCommand, HostEvent, HostHandle, HostStartParams};
use crate::net::protocol::{NetplayMode, PlayerInfo, RoomBeacon, compress_state};
use crate::net::rollback::RollbackEngine;
use crate::net::rom_sync;
use crate::net::stream::{StreamDecoder, StreamEncoder};
use crate::video::fonts;
use egui::{Color32, ColorImage, Key, RichText, TextureHandle, TextureOptions, Vec2};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct RawDesktopStreamFrame {
    frame: u64,
    width: usize,
    height: usize,
    aspect_ratio: f32,
    rgba: Vec<u8>,
    audio_sample_rate: u32,
    audio_pcm: Vec<i16>,
}

struct DesktopStreamMailbox {
    pending: Option<RawDesktopStreamFrame>,
    force_keyframe: bool,
    shutdown: bool,
}

struct DesktopStreamEncodeWorker {
    state: Arc<(Mutex<DesktopStreamMailbox>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DesktopStreamEncodeWorker {
    fn start(
        cmd_tx: tokio::sync::mpsc::UnboundedSender<HostCommand>,
        media_backlog: Arc<AtomicUsize>,
    ) -> Self {
        let state = Arc::new((
            Mutex::new(DesktopStreamMailbox {
                pending: None,
                force_keyframe: true,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        let thread = std::thread::Builder::new()
            .name("lanretro-desktop-stream-enc".into())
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
                            encoder.encode_rgba(raw.width, raw.height, &raw.rgba, force_kf)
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
        pixels: &[Color32],
        audio_sample_rate: u32,
        audio_pcm: Vec<i16>,
    ) {
        let mut rgba = Vec::with_capacity(pixels.len() * 4);
        for c in pixels {
            rgba.extend_from_slice(&c.to_array());
        }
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
            guard.pending = Some(RawDesktopStreamFrame {
                frame,
                width,
                height,
                aspect_ratio,
                rgba,
                audio_sample_rate,
                audio_pcm: merged_audio,
            });
            cvar.notify_one();
        }
    }
}

impl Drop for DesktopStreamEncodeWorker {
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

const TAB_FAVORITES: &str = "__favorites__";
const TAB_RECENT: &str = "__recent__";

#[derive(Debug, Clone)]
struct SelectedLaunchTarget {
    rom_path: PathBuf,
    rel_path: String,
    file_stem: String,
    display_title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LobbyTab {
    LanRooms,
    LocalGames,
    Keymap,
    CoresAndSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PauseTab {
    General,
    Players,
    Cheats,
    Keymap,
    SwitchGame,
}

struct Toast {
    text: String,
    is_error: bool,
    expires_at: Instant,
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
        stream_frame: u64,
        stream_worker: Option<DesktopStreamEncodeWorker>,
        players: Vec<PlayerInfo>,
        room_name: String,
    },
    Client {
        handle: ClientHandle,
        client_id: u32,
        rollback: RollbackEngine,
        players: Vec<PlayerInfo>,
        room_name: String,
        host_name: String,
        ping_ms: u32,
        pending_cheats: BTreeMap<u64, Vec<CheatEntry>>,
        last_resync_req: Instant,
    },
}

struct ActiveStreamClient {
    handle: ClientHandle,
    _audio: Option<AudioPlayer>,
    audio_producer: Option<AudioProducer>,
    client_id: u32,
    room_name: String,
    host_name: String,
    title: String,
    core_id: String,
    max_players: u8,
    local_seat: Option<usize>,
    players: Vec<PlayerInfo>,
    ping_ms: u32,
    decoder: StreamDecoder,
    rgba_buf: Vec<u8>,
    aspect_ratio: f32,
    texture: Option<TextureHandle>,
    pause_menu_open: bool,
    pause_tab: PauseTab,
    show_hud: bool,
    hud_expanded: bool,
    last_sent_mask: u16,
    last_input_sent: Instant,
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
    _audio: Option<AudioPlayer>,
    title: String,
    rom_path: PathBuf,
    core_id: String,
    max_players: u8,
    cheats: CheatManager,
    mode: SessionMode,
    frame_accumulator: f64,
    last_tick: Instant,
    last_uploaded_seq: u64,
    texture: Option<TextureHandle>,
    pause_menu_open: bool,
    pause_tab: PauseTab,
    new_cheat_desc: String,
    new_cheat_code: String,
    show_hud: bool,
    hud_expanded: bool,
    fps_window_start: Instant,
    fps_window_frames: u32,
    measured_fps: f32,
    last_core_ms: f32,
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

pub struct LanRetroApp {
    rt: tokio::runtime::Runtime,
    paths: RuntimePaths,
    config: AppConfig,
    input: InputManager,
    installed_cores: Vec<InstalledCore>,
    local_games: Vec<DiscoveredGame>,
    discovered_rooms: Arc<Mutex<HashMap<u64, DiscoveredRoom>>>,
    hosted_beacon: Arc<Mutex<Option<RoomBeacon>>>,
    discovery_client: DiscoveryClient,
    local_ips: Vec<String>,

    screen: AppScreen,
    lobby_tab: LobbyTab,
    game_search: String,
    selected_subdir: String,
    selected_target: Option<SelectedLaunchTarget>,
    override_core_id: String,
    folder_expand_override: Option<bool>,
    switch_game_search: String,
    switch_game_subdir: String,

    // Keymap editor state
    keymap_edit_scope: Option<String>, // None = Global, Some(core_id) = Per-core
    capturing_button: Option<PadButton>,

    // Window state
    is_fullscreen: bool,
    show_console: bool,
    console_auto_scroll: bool,
    toasts: Vec<Toast>,
}

impl LanRetroApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        fonts::install_cjk_fonts(&cc.egui_ctx);
        configure_visuals(&cc.egui_ctx);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("Failed to create tokio runtime");

        let paths = RuntimePaths::discover();
        let config = paths.load_config();
        let installed_cores = catalog::scan_installed_cores(&paths.cores);
        let active_roms_dir = config.effective_roms_dir(&paths);
        let local_games = catalog::scan_roms(&active_roms_dir, &paths.system, &installed_cores);

        let discovered_rooms = Arc::new(Mutex::new(HashMap::new()));
        let hosted_beacon = Arc::new(Mutex::new(None));
        let discovery_client = discovery::spawn_discovery_service(
            rt.handle(),
            config.discovery_port,
            Arc::clone(&discovered_rooms),
            Arc::clone(&hosted_beacon),
        );
        let local_ips = discovery::local_lan_ip_strings();

        let default_core = installed_cores
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| "fbneo".to_string());

        Self {
            rt,
            paths,
            config,
            input: InputManager::new(),
            installed_cores,
            local_games,
            discovered_rooms,
            hosted_beacon,
            discovery_client,
            local_ips,
            screen: AppScreen::Lobby,
            lobby_tab: LobbyTab::LanRooms,
            game_search: String::new(),
            selected_subdir: "全部".to_string(),
            selected_target: None,
            override_core_id: default_core,
            folder_expand_override: None,
            switch_game_search: String::new(),
            switch_game_subdir: "全部".to_string(),
            keymap_edit_scope: None,
            capturing_button: None,
            is_fullscreen: false,
            show_console: false,
            console_auto_scroll: true,
            toasts: Vec::new(),
        }
    }

    fn push_toast(&mut self, text: impl Into<String>, is_error: bool) {
        let s = text.into();
        if is_error {
            tracing::warn!("{}", s);
        } else {
            tracing::info!("{}", s);
        }
        self.toasts.push(Toast {
            text: s,
            is_error,
            expires_at: Instant::now() + Duration::from_secs(4),
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    fn save_config(&mut self) {
        if let Err(e) = self.paths.save_config(&self.config) {
            self.push_toast(format!("保存配置失败: {}", e), true);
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

    fn refresh_library(&mut self) {
        self.installed_cores = catalog::scan_installed_cores(&self.paths.cores);
        let roms_dir = self.active_roms_dir();
        self.local_games = catalog::scan_roms(&roms_dir, &self.paths.system, &self.installed_cores);
        self.selected_target = None;
        if self.selected_subdir != TAB_FAVORITES && self.selected_subdir != TAB_RECENT {
            self.selected_subdir = "全部".to_string();
        }
    }

    fn rel_path_for_rom(&self, rom_path: &Path) -> String {
        let roms_dir = self.active_roms_dir();
        rom_path
            .strip_prefix(&roms_dir)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    }

    fn record_game_played(&mut self, rom_path: &Path, title: &str, core_id: &str) {
        let rel = self.rel_path_for_rom(rom_path);
        self.config
            .record_recent_play(rom_path, rel, title.to_string(), core_id.to_string());
        self.save_config();
    }

    fn resolve_title_for_rom(&self, rom_path: &Path) -> String {
        if let Some(g) = self.local_games.iter().find(|g| g.path == rom_path) {
            return g.display_name(self.config.name_display_mode);
        }
        let stem = rom_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Game");
        match (
            self.config.name_display_mode,
            crate::libretro::names::lookup_builtin_arcade_name(&stem.to_lowercase()),
        ) {
            (GameNameDisplayMode::FileNameOnly, _) | (_, None) => stem.to_string(),
            (GameNameDisplayMode::GameNameOnly, Some(n)) => n,
            (GameNameDisplayMode::Both, Some(n)) => format!("{} [{}]", n, stem),
        }
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.is_fullscreen = !self.is_fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.is_fullscreen));
    }

    fn core_path(&self, core_id: &str) -> PathBuf {
        catalog::core_library_path(&self.paths.cores, core_id)
    }

    fn core_max_players(&self, core_id: &str) -> u8 {
        self.installed_cores
            .iter()
            .find(|c| c.id == core_id)
            .map(|c| c.max_players)
            .unwrap_or(4)
    }

    fn resolve_ps1_core_and_warn(&mut self, requested_core_id: String) -> Option<String> {
        if !matches!(requested_core_id.as_str(), "pcsx_rearmed" | "mednafen_psx") {
            return Some(requested_core_id);
        }
        if catalog::has_ps1_bios(&self.paths.system) {
            return Some(requested_core_id);
        }
        if requested_core_id == "mednafen_psx" {
            if self.core_path("pcsx_rearmed").exists() {
                self.push_toast(
                    "未检测到 PS1 BIOS (scph5501.bin)，Beetle PSX 无法启动，已自动改用 PCSX ReARMed 内置 HLE 启动（放入 scph5500/5501/5502.bin 到 runtime/system/ 可获完美兼容）",
                    true,
                );
                return Some("pcsx_rearmed".to_string());
            }
            self.push_toast(
                "Beetle PSX 缺少 PS1 BIOS！请将 scph5500.bin / scph5501.bin / scph5502.bin 放入 runtime/system/ 目录",
                true,
            );
            return None;
        }
        self.push_toast(
            "未检测到 PS1 BIOS，正以内置 HLE 模式启动（PS1 读盘需 5~15 秒请稍候；将 scph5501.bin 放入 runtime/system/ 兼容性更佳）",
            false,
        );
        Some(requested_core_id)
    }

    fn launch_local_game(&mut self, rom_path: PathBuf, core_id: String, host_lan: bool) {
        // Ensure previous game is cleanly dropped before loading a new Libretro core
        self.leave_current_game("切换游戏");

        let Some(core_id) = self.resolve_ps1_core_and_warn(core_id) else {
            return;
        };

        let core_path = self.core_path(&core_id);
        let title = self.resolve_title_for_rom(&rom_path);
        let max_players = self.core_max_players(&core_id);

        let (audio, audio_prod) = match AudioPlayer::start(self.config.volume) {
            Ok((p, prod)) => (Some(p), Some(prod)),
            Err(e) => {
                self.push_toast(format!("音频初始化失败(静音运行): {}", e), true);
                (None, None)
            }
        };

        let mut core = match LibretroCore::load(
            &core_id,
            &core_path,
            &rom_path,
            &self.paths.system,
            &self.paths.saves,
            &self.config.nickname,
            audio_prod,
        ) {
            Ok(c) => c,
            Err(e) => {
                self.push_toast(format!("启动游戏失败: {}", e), true);
                return;
            }
        };
        if let Some(msg) = core.take_core_message() {
            let lower = msg.to_lowercase();
            if !lower.contains("no playstation bios") {
                self.push_toast(format!("核心提示: {}", msg), lower.contains("missing") || lower.contains("error"));
            }
        }

        let mut cheats = CheatManager::default();
        if cheats.try_autoload_for_rom(&self.paths.cheats, &rom_path) {
            core.apply_cheats(&cheats.to_libretro_list());
        }

        let mode = if host_lan {
            let eff_paths = self.effective_paths();
            let netplay_mode = self.config.netplay_mode;
            let files_res = if netplay_mode == NetplayMode::Stream {
                let rel = eff_paths.relative_rom_path(&rom_path).unwrap_or_default();
                Ok((rel, Vec::new()))
            } else {
                rom_sync::collect_required_files(&rom_path, &core_id, &eff_paths)
            };
            match files_res {
                Ok((primary_rel, hosted_files)) => {
                    let room_name = if self.config.room_name.trim().is_empty() {
                        format!("{} 的房间", self.config.nickname)
                    } else {
                        self.config.room_name.clone()
                    };
                    let eff_delay = if matches!(core_id.as_str(), "pcsx_rearmed" | "mednafen_psx") {
                        self.config.input_delay_frames.max(2)
                    } else {
                        self.config.input_delay_frames
                    };
                    let params = HostStartParams {
                        room_name: room_name.clone(),
                        host_name: self.config.nickname.clone(),
                        discovery_port: self.config.discovery_port,
                        control_port: self.config.control_port,
                        udp_port: self.config.netplay_udp_port,
                        core_id: core_id.clone(),
                        game_title: title.clone(),
                        primary_rom_rel_path: primary_rel,
                        max_players,
                        input_delay: eff_delay,
                        max_rollback: self.config.max_rollback_frames,
                        netplay_mode,
                        host_supports_h264: false,
                        hosted_files,
                        shared_hosted_beacon: Some(Arc::clone(&self.hosted_beacon)),
                    };
                    match host::start_host(self.rt.handle(), params) {
                        Ok(handle) => {
                            let port = handle.control_port;
                            let players = vec![PlayerInfo {
                                client_id: 0,
                                nickname: self.config.nickname.clone(),
                                seat: Some(0),
                                ping_ms: 0,
                                is_host: true,
                            }];
                            let stream_worker = if netplay_mode == NetplayMode::Stream {
                                Some(DesktopStreamEncodeWorker::start(
                                    handle.cmd_tx.clone(),
                                    Arc::clone(&handle.media_backlog),
                                ))
                            } else {
                                None
                            };
                            self.push_toast(
                                format!(
                                    "局域网房间已创建 [{}] (TCP :{})，好友可直接发现加入！",
                                    netplay_mode.label(),
                                    port
                                ),
                                false,
                            );
                            SessionMode::Host {
                                handle,
                                netplay_mode,
                                rollback: RollbackEngine::new(
                                    true,
                                    eff_delay,
                                    self.config.max_rollback_frames,
                                    Some(0),
                                ),
                                stream_inputs: [0; MAX_PLAYERS],
                                stream_local_seat: Some(0),
                                stream_has_clients: false,
                                stream_frame: 0,
                                stream_worker,
                                players,
                                room_name,
                            }
                        }
                        Err(e) => {
                            self.push_toast(format!("开启局域网房间失败，转为单人模式: {}", e), true);
                            SessionMode::Solo
                        }
                    }
                }
                Err(e) => {
                    self.push_toast(format!("扫描 ROM 依赖失败，转为单人模式: {}", e), true);
                    SessionMode::Solo
                }
            }
        } else {
            self.push_toast(format!("单人模式启动: {}", title), false);
            SessionMode::Solo
        };

        self.record_game_played(&rom_path, &title, &core_id);

        self.screen = AppScreen::Playing(Box::new(ActiveGame {
            core,
            _audio: audio,
            title,
            rom_path,
            core_id,
            max_players,
            cheats,
            mode,
            frame_accumulator: 0.0,
            last_tick: Instant::now(),
            last_uploaded_seq: 0,
            texture: None,
            pause_menu_open: false,
            pause_tab: PauseTab::General,
            new_cheat_desc: String::new(),
            new_cheat_code: String::new(),
            show_hud: true,
            hud_expanded: false,
            fps_window_start: Instant::now(),
            fps_window_frames: 0,
            measured_fps: 60.0,
            last_core_ms: 0.0,
        }));
    }

    /// Host hot-switches to another game while keeping connected clients in the room.
    fn host_switch_game(&mut self, new_rom_path: PathBuf, new_core_id: String) {
        let existing_host = match std::mem::replace(&mut self.screen, AppScreen::Lobby) {
            AppScreen::Playing(game) => match game.mode {
                SessionMode::Host {
                    handle,
                    netplay_mode,
                    stream_worker,
                    players,
                    room_name,
                    ..
                } => Some((handle, netplay_mode, stream_worker, players, room_name)),
                _ => None,
            },
            other => {
                self.screen = other;
                return;
            }
        };

        let Some((handle, netplay_mode, stream_worker, players, room_name)) = existing_host else {
            self.launch_local_game(new_rom_path, new_core_id, false);
            return;
        };

        let Some(new_core_id) = self.resolve_ps1_core_and_warn(new_core_id) else {
            handle.stop("缺少 PS1 BIOS");
            return;
        };

        let core_path = self.core_path(&new_core_id);
        let title = self.resolve_title_for_rom(&new_rom_path);
        let max_players = self.core_max_players(&new_core_id);

        let (audio, audio_prod) = match AudioPlayer::start(self.config.volume) {
            Ok((p, prod)) => (Some(p), Some(prod)),
            Err(_) => (None, None),
        };

        let mut core = match LibretroCore::load(
            &new_core_id,
            &core_path,
            &new_rom_path,
            &self.paths.system,
            &self.paths.saves,
            &self.config.nickname,
            audio_prod,
        ) {
            Ok(c) => c,
            Err(e) => {
                handle.stop("主机切换游戏失败");
                self.push_toast(format!("切换游戏失败: {}", e), true);
                return;
            }
        };

        let mut cheats = CheatManager::default();
        if cheats.try_autoload_for_rom(&self.paths.cheats, &new_rom_path) {
            core.apply_cheats(&cheats.to_libretro_list());
        }

        let eff_paths = self.effective_paths();
        let files_res = if netplay_mode == NetplayMode::Stream {
            let rel = eff_paths.relative_rom_path(&new_rom_path).unwrap_or_default();
            Ok((rel, Vec::new()))
        } else {
            rom_sync::collect_required_files(&new_rom_path, &new_core_id, &eff_paths)
        };
        match files_res {
            Ok((primary_rel, hosted_files)) => {
                let _ = handle.cmd_tx.send(HostCommand::ChangeGame {
                    core_id: new_core_id.clone(),
                    game_title: title.clone(),
                    primary_rom_rel_path: primary_rel,
                    max_players,
                    hosted_files,
                });
            }
            Err(e) => {
                self.push_toast(format!("同步新游戏文件列表失败: {}", e), true);
            }
        }

        let host_seat = players
            .iter()
            .find(|p| p.is_host)
            .and_then(|p| p.seat)
            .map(|s| s as usize);
        let has_remote = players.iter().any(|p| !p.is_host);
        if netplay_mode == NetplayMode::Stream {
            core.set_stream_audio_capture(has_remote);
            if let Some(w) = stream_worker.as_ref() {
                w.request_keyframe();
            }
        }

        self.record_game_played(&new_rom_path, &title, &new_core_id);

        self.push_toast(format!("已热切换游戏: {}，已通知房间玩家自动同步", title), false);
        self.screen = AppScreen::Playing(Box::new(ActiveGame {
            core,
            _audio: audio,
            title,
            rom_path: new_rom_path,
            core_id: new_core_id,
            max_players,
            cheats,
            mode: SessionMode::Host {
                handle,
                netplay_mode,
                rollback: RollbackEngine::new(
                    true,
                    self.config.input_delay_frames,
                    self.config.max_rollback_frames,
                    host_seat,
                ),
                stream_inputs: [0; MAX_PLAYERS],
                stream_local_seat: host_seat,
                stream_has_clients: has_remote,
                stream_frame: 0,
                stream_worker,
                players,
                room_name,
            },
            frame_accumulator: 0.0,
            last_tick: Instant::now(),
            last_uploaded_seq: 0,
            texture: None,
            pause_menu_open: false,
            pause_tab: PauseTab::General,
            new_cheat_desc: String::new(),
            new_cheat_code: String::new(),
            show_hud: true,
            hud_expanded: false,
            fps_window_start: Instant::now(),
            fps_window_frames: 0,
            measured_fps: 60.0,
            last_core_ms: 0.0,
        }));
    }

    fn join_lan_room(&mut self, host_ip: IpAddr, control_port: u16, room_label: String) {
        self.leave_current_game("加入其他房间");
        let installed_ids: Vec<String> = self.installed_cores.iter().map(|c| c.id.clone()).collect();
        let handle = client::connect_to_host(
            self.rt.handle(),
            host_ip,
            control_port,
            self.config.nickname.clone(),
            installed_ids,
            self.effective_paths(),
            self.config.auto_follow_host_game,
            false,
        );
        self.screen = AppScreen::Connecting(ConnectingState {
            handle,
            room_label,
            status_text: format!("正在连接 {}:{} ...", host_ip, control_port),
            progress: None,
        });
    }

    fn leave_current_game(&mut self, reason: &str) {
        match std::mem::replace(&mut self.screen, AppScreen::Lobby) {
            AppScreen::Lobby => {}
            AppScreen::Connecting(conn) => {
                conn.handle.leave(reason);
            }
            AppScreen::Playing(game) => {
                match &game.mode {
                    SessionMode::Host { handle, .. } => handle.stop(reason),
                    SessionMode::Client { handle, .. } => handle.leave(reason),
                    SessionMode::Solo => {}
                }
                drop(game); // Explicitly drops LibretroCore + AudioPlayer
            }
            AppScreen::PlayingStream(stream) => {
                stream.handle.leave(reason);
                drop(stream);
            }
        }
        self.capturing_button = None;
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
                        host_name,
                        core_id,
                        game_title,
                        local_rom_path,
                        assigned_seat,
                        max_players,
                        input_delay,
                        max_rollback,
                        netplay_mode,
                        stream_codec: _,
                        frame,
                        raw_state,
                        cheats,
                        players,
                    } => {
                        // Extract ClientHandle by replacing screen temporarily
                        let taken = std::mem::replace(&mut self.screen, AppScreen::Lobby);
                        let handle = match taken {
                            AppScreen::Connecting(c) => c.handle,
                            _ => unreachable!(),
                        };

                        if netplay_mode == NetplayMode::Stream {
                            let (audio, audio_producer) = match AudioPlayer::start(self.config.volume) {
                                Ok((p, prod)) => (Some(p), Some(prod)),
                                Err(_) => (None, None),
                            };
                            let seat_str = assigned_seat
                                .map(|s| format!("{}P", s + 1))
                                .unwrap_or_else(|| "观战".into());
                            self.push_toast(
                                format!(
                                    "⚡ 已极速接入串流房间「{}」({} | 座位: {}) — 零回滚零不同步！",
                                    room_name, game_title, seat_str
                                ),
                                false,
                            );
                            transition = Some(AppScreen::PlayingStream(Box::new(
                                ActiveStreamClient {
                                    handle,
                                    _audio: audio,
                                    audio_producer,
                                    client_id,
                                    room_name,
                                    host_name,
                                    title: game_title,
                                    core_id,
                                    max_players,
                                    local_seat: assigned_seat.map(|s| s as usize),
                                    players,
                                    ping_ms: 0,
                                    decoder: StreamDecoder::new(),
                                    rgba_buf: Vec::new(),
                                    aspect_ratio: 4.0 / 3.0,
                                    texture: None,
                                    pause_menu_open: false,
                                    pause_tab: PauseTab::General,
                                    show_hud: true,
                                    hud_expanded: false,
                                    last_sent_mask: 0,
                                    last_input_sent: Instant::now() - Duration::from_secs(1),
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

                        // Refresh local games list because we may have just downloaded a new ROM!
                        let roms_dir = self.active_roms_dir();
                        self.local_games = catalog::scan_roms(&roms_dir, &self.paths.system, &self.installed_cores);

                        let core_path = catalog::core_library_path(&self.paths.cores, &core_id);
                        let (audio, audio_prod) = match AudioPlayer::start(self.config.volume) {
                            Ok((p, prod)) => (Some(p), Some(prod)),
                            Err(_) => (None, None),
                        };

                        match LibretroCore::load(
                            &core_id,
                            &core_path,
                            &local_rom_path,
                            &self.paths.system,
                            &self.paths.saves,
                            &self.config.nickname,
                            audio_prod,
                        ) {
                            Ok(mut core) => {
                                if !raw_state.is_empty() {
                                    if let Err(e) = core.unserialize_state(&raw_state) {
                                        tracing::warn!("热加入快照加载失败: {}", e);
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

                                self.record_game_played(&local_rom_path, &game_title, &core_id);

                                let seat_str = assigned_seat
                                    .map(|s| format!("{}P", s + 1))
                                    .unwrap_or_else(|| "观战".into());
                                self.push_toast(
                                    format!(
                                        "已加入房间「{}」({} | 座位: {}) — 街机请按 1 投币、2 开始加入战斗！",
                                        room_name, game_title, seat_str
                                    ),
                                    false,
                                );

                                transition = Some(AppScreen::Playing(Box::new(ActiveGame {
                                    core,
                                    _audio: audio,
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
                                        host_name,
                                        ping_ms: 0,
                                        pending_cheats: BTreeMap::new(),
                                        last_resync_req: Instant::now() - Duration::from_secs(10),
                                    },
                                    frame_accumulator: 0.0,
                                    last_tick: Instant::now(),
                                    last_uploaded_seq: 0,
                                    texture: None,
                                    pause_menu_open: false,
                                    pause_tab: PauseTab::General,
                                    new_cheat_desc: String::new(),
                                    new_cheat_code: String::new(),
                                    show_hud: true,
                                    hud_expanded: false,
                                    fps_window_start: Instant::now(),
                                    fps_window_frames: 0,
                                    measured_fps: 60.0,
                                    last_core_ms: 0.0,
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
            self.push_toast(msg, true);
        }
    }

    fn step_active_game(&mut self, ctx: &egui::Context) {
        let mut disconnect_reason: Option<String> = None;
        let mut client_game_changing: Option<(String, String)> = None;
        let mut toasts_to_add: Vec<(String, bool)> = Vec::new();

        if let AppScreen::Playing(ref mut game) = self.screen {
            if let Some(core_msg) = game.core.take_core_message() {
                toasts_to_add.push((core_msg, false));
            }

            // 1. Drain network events
            match &mut game.mode {
                SessionMode::Solo => {}
                SessionMode::Host {
                    handle,
                    netplay_mode,
                    rollback,
                    stream_inputs,
                    stream_local_seat,
                    stream_has_clients,
                    stream_frame,
                    stream_worker,
                    players,
                    ..
                } => {
                    while let Ok(ev) = handle.event_rx.try_recv() {
                        match ev {
                            HostEvent::ClientConnected { nickname, .. } => {
                                if *netplay_mode == NetplayMode::Stream {
                                    toasts_to_add.push((format!("⚡ {} 正在接入极速串流...", nickname), false));
                                } else {
                                    toasts_to_add.push((format!("{} 正在同步游戏文件...", nickname), false));
                                }
                            }
                            HostEvent::ClientRequestJoinSnapshot {
                                client_id,
                                nickname,
                                desired_seat,
                            } => {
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
                                    toasts_to_add.push((format!("⚡ {} 已加入极速串流！", nickname), false));
                                } else {
                                    let (compressed, crc) = match game.core.serialize_state() {
                                        Ok(raw) => {
                                            let crc = crc32fast::hash(&raw);
                                            let comp = compress_state(&raw).unwrap_or_default();
                                            (comp, crc)
                                        }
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
                                    toasts_to_add.push((format!("{} 已加入战场！", nickname), false));
                                }
                            }
                            HostEvent::ClientRequestResync { client_id } => {
                                if *netplay_mode == NetplayMode::Stream {
                                    if let Some(w) = stream_worker.as_ref() {
                                        w.request_keyframe();
                                    }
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
                            }
                            HostEvent::StreamCodecCounts { .. } => {}
                            HostEvent::ClientDisconnected {
                                nickname,
                                freed_seat,
                                reason,
                                ..
                            } => {
                                if let Some(s) = freed_seat {
                                    rollback.clear_seat(s as usize);
                                    if (s as usize) < MAX_PLAYERS {
                                        stream_inputs[s as usize] = 0;
                                    }
                                }
                                toasts_to_add.push((
                                    format!("{} 已离开 ({})，座位已自动释放", nickname, reason),
                                    false,
                                ));
                            }
                            HostEvent::PlayersChanged(new_players) => {
                                let mut occ = [false; MAX_PLAYERS];
                                for p in &new_players {
                                    if let Some(s) = p.seat {
                                        if (s as usize) < MAX_PLAYERS {
                                            occ[s as usize] = true;
                                        }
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
                            HostEvent::Error(e) => toasts_to_add.push((e, true)),
                        }
                    }
                }
                SessionMode::Client {
                    handle,
                    client_id,
                    rollback,
                    players,
                    ping_ms,
                    pending_cheats,
                    last_resync_req,
                    ..
                } => {
                    while let Ok(ev) = handle.event_rx.try_recv() {
                        match ev {
                            ClientEvent::HostFrameBundle {
                                latest_frame,
                                frames,
                                state_check,
                            } => {
                                let desync = rollback.ingest_host_bundle(latest_frame, &frames, state_check);
                                // If client fell significantly behind OR got ahead of host (e.g. host reset),
                                // immediately snap-sync to host's live frame so screens & controls lock together!
                                let far_drift = latest_frame > rollback.current_frame + 12
                                    || rollback.current_frame > latest_frame + 12;
                                if desync.is_some() || far_drift {
                                    if last_resync_req.elapsed() > Duration::from_millis(1200) {
                                        *last_resync_req = Instant::now();
                                        let req_f = desync.unwrap_or(rollback.current_frame);
                                        let _ = handle
                                            .cmd_tx
                                            .send(ClientCommand::RequestResync(req_f));
                                        if desync.is_some() {
                                            toasts_to_add
                                                .push(("检测到画面微小偏差，正在自动校准同步...".into(), false));
                                        }
                                    }
                                }
                            }
                            ClientEvent::ResyncSnapshot { frame, raw_state } => {
                                if !raw_state.is_empty() && game.core.unserialize_state(&raw_state).is_ok() {
                                    rollback.reset_to_snapshot(frame, rollback.local_seat);
                                    toasts_to_add.push(("画面状态已与主机同步校准".into(), false));
                                }
                            }
                            ClientEvent::CheatsUpdated {
                                apply_at_frame,
                                cheats,
                            } => {
                                pending_cheats.insert(apply_at_frame, cheats);
                                toasts_to_add.push(("主机已更新金手指设置".into(), false));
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
                            ClientEvent::PingUpdated(rtt) => {
                                *ping_ms = rtt;
                            }
                            ClientEvent::GameChanging {
                                core_id,
                                game_title,
                                ..
                            } => {
                                client_game_changing = Some((core_id, game_title));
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

            // 2. Advance emulation at exact core FPS
            let now = Instant::now();
            let dt = now.duration_since(game.last_tick).as_secs_f64().min(0.1);
            game.last_tick = now;

            // In Solo mode, opening ESC pause menu pauses emulation; in Netplay, game keeps running smoothly!
            let is_paused = matches!(game.mode, SessionMode::Solo) && game.pause_menu_open;
            if !is_paused {
                let target_fps = game.core.fps();
                let frame_time = 1.0 / target_fps;

                // Smooth 60Hz VSync lock in Solo (or Host with no remote players); in active netplay,
                // keep exact core FPS on Host and smooth PLL micro-pacing on Client so 60Hz/120Hz
                // displays stay 100% locked together without stutter bursts!
                let is_solo_like = match &game.mode {
                    SessionMode::Solo => true,
                    SessionMode::Host {
                        netplay_mode,
                        rollback,
                        ..
                    } => *netplay_mode == NetplayMode::Stream || !rollback.has_remote_players,
                    SessionMode::Client { .. } => false,
                };
                let is_standard_60hz_tick = is_solo_like
                    && (57.0..=62.5).contains(&target_fps)
                    && (0.0145..=0.0195).contains(&dt)
                    && game.frame_accumulator < frame_time * 1.5;

                // Sample local input (suppressed while typing or capturing keybind in pause menu)
                let bindings = self.config.keymaps.bindings_for(Some(&game.core_id)).clone();
                let raw_local_mask = if game.pause_menu_open {
                    self.input.reset_turbo();
                    0
                } else {
                    self.input.sample_local(ctx, &bindings)
                };

                let (eff_frame_time, max_steps_this_tick) = match &game.mode {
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

                if is_standard_60hz_tick {
                    game.frame_accumulator = eff_frame_time;
                } else {
                    game.frame_accumulator += dt;
                }

                let mut steps = 0;
                while game.frame_accumulator >= eff_frame_time && steps < max_steps_this_tick {
                    game.frame_accumulator -= eff_frame_time;
                    steps += 1;

                    let local_mask = self.input.apply_turbo(
                        raw_local_mask,
                        &bindings,
                        Some(&game.core_id),
                        target_fps,
                    );

                    let step_t0 = Instant::now();
                    match &mut game.mode {
                        SessionMode::Solo => {
                            let mut inputs = [0u16; MAX_PLAYERS];
                            inputs[0] = local_mask;
                            // Couch co-op: 2nd connected gamepad controls P2 in Solo mode!
                            inputs[1] = self.input.sample_gamepad_mask(1);
                            game.core.run_frame(inputs, false);
                        }
                        SessionMode::Host {
                            handle,
                            netplay_mode,
                            rollback,
                            stream_inputs,
                            stream_local_seat,
                            stream_has_clients,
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
                                    if let (Some(worker), Some(fb)) =
                                        (stream_worker.as_ref(), game.core.frame_buffer())
                                    {
                                        if fb.width > 0 && fb.height > 0 {
                                            worker.submit(
                                                *stream_frame,
                                                fb.width,
                                                fb.height,
                                                game.core.aspect_ratio(),
                                                &fb.pixels,
                                                sr,
                                                pcm,
                                            );
                                        }
                                    }
                                }
                            } else {
                                rollback.record_local_input(local_mask);
                                let outcome = rollback.step_frame(&mut game.core);
                                if rollback.has_remote_players {
                                    let state_check = outcome.state_crc.map(|c| (outcome.frame, c));
                                    let (latest_frame, frames, sc) =
                                        rollback.build_host_bundle(state_check);
                                    let _ = handle.cmd_tx.send(HostCommand::BroadcastFrameBundle {
                                        latest_frame,
                                        frames,
                                        state_check: sc,
                                    });
                                }
                            }
                        }
                        SessionMode::Client {
                            handle,
                            client_id,
                            rollback,
                            pending_cheats,
                            last_resync_req,
                            ..
                        } => {
                            // Apply scheduled cheat updates on exact frame boundary
                            let cur = rollback.current_frame;
                            let due_frames: Vec<u64> =
                                pending_cheats.range(..=cur).map(|(&f, _)| f).collect();
                            for f in due_frames {
                                if let Some(new_cheats) = pending_cheats.remove(&f) {
                                    game.cheats.entries = new_cheats;
                                    game.core.apply_cheats(&game.cheats.to_libretro_list());
                                }
                            }

                            if let Some(seat) = rollback.local_seat {
                                if let Some((latest_frame, window)) = rollback.record_local_input(local_mask) {
                                    let _ = handle.cmd_tx.send(ClientCommand::SendInput {
                                        client_id: *client_id,
                                        seat: seat as u8,
                                        latest_frame,
                                        inputs: window,
                                    });
                                }
                            }
                            let outcome = rollback.step_frame(&mut game.core);
                            if let Some(df) = outcome.detected_desync_frame {
                                if last_resync_req.elapsed() > Duration::from_millis(1200) {
                                    *last_resync_req = Instant::now();
                                    let _ = handle.cmd_tx.send(ClientCommand::RequestResync(df));
                                    toasts_to_add.push(("检测到画面偏差，已自动校准同步".into(), false));
                                }
                            }
                        }
                    }
                    let step_ms = step_t0.elapsed().as_secs_f32() * 1000.0;
                    game.last_core_ms = game.last_core_ms * 0.85 + step_ms * 0.15;
                    game.fps_window_frames += 1;
                }
                if game.frame_accumulator > frame_time * 3.0 {
                    game.frame_accumulator = 0.0;
                }

                let elapsed_fps = game.fps_window_start.elapsed().as_secs_f32();
                if elapsed_fps >= 0.5 {
                    game.measured_fps = game.fps_window_frames as f32 / elapsed_fps;
                    game.fps_window_frames = 0;
                    game.fps_window_start = Instant::now();
                }
            }

            // 3. Upload latest video frame to egui texture (zero alpha-premultiplication overhead)
            if let Some(fb) = game.core.frame_buffer() {
                if fb.width > 0 && fb.height > 0 && fb.frame_seq != game.last_uploaded_seq {
                    let img = ColorImage {
                        size: [fb.width, fb.height],
                        pixels: fb.pixels.clone(),
                    };
                    let tex_opts = if self.config.pixel_sharp {
                        TextureOptions::NEAREST
                    } else {
                        TextureOptions::LINEAR
                    };
                    match &mut game.texture {
                        Some(handle) => handle.set(img, tex_opts),
                        None => {
                            game.texture = Some(ctx.load_texture("libretro_fb", img, tex_opts));
                        }
                    }
                    game.last_uploaded_seq = fb.frame_seq;
                }
            }
        }

        for (t, err) in toasts_to_add {
            self.push_toast(t, err);
        }

        if let Some((_new_core, new_title)) = client_game_changing {
            // Transition client smoothly into Connecting state while keeping the same TCP connection alive!
            let taken = std::mem::replace(&mut self.screen, AppScreen::Lobby);
            if let AppScreen::Playing(game) = taken {
                let title_copy = new_title.clone();
                if let SessionMode::Client {
                    handle, room_name, ..
                } = game.mode
                {
                    drop(game.core);
                    self.screen = AppScreen::Connecting(ConnectingState {
                        handle,
                        room_label: room_name,
                        status_text: format!("主机已切换游戏至「{}」，正在自动拉取...", title_copy),
                        progress: None,
                    });
                }
            }
        } else if let Some(reason) = disconnect_reason {
            self.leave_current_game("主机断开");
            self.push_toast(reason, true);
        }
    }

    fn step_stream_client(&mut self, ctx: &egui::Context) {
        let mut disconnect_reason: Option<String> = None;
        let mut client_game_changing: Option<String> = None;

        if let AppScreen::PlayingStream(ref mut st) = self.screen {
            let mut decoded_dim: Option<(usize, usize)> = None;
            while let Ok(ev) = st.handle.event_rx.try_recv() {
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
                        st.bitrate_bytes_window += video_lz4.len() + audio_pcm.len() * 2;
                        if !audio_pcm.is_empty() {
                            if let Some(ref mut prod) = st.audio_producer {
                                if (8000..=192000).contains(&audio_sample_rate) {
                                    prod.set_source_sample_rate(audio_sample_rate as f64);
                                }
                                prod.push_i16_stereo(&audio_pcm);
                            }
                        }
                        match st.decoder.decode_frame(
                            width,
                            height,
                            is_keyframe,
                            &video_lz4,
                        ) {
                            Ok(true) => {
                                if aspect_ratio > 0.3 {
                                    st.aspect_ratio = aspect_ratio;
                                }
                                decoded_dim = Some((width as usize, height as usize));
                                st.fps_window_frames += 1;
                            }
                            Ok(false) => {
                                if st.last_keyframe_req.elapsed() > Duration::from_millis(500) {
                                    st.last_keyframe_req = Instant::now();
                                    let _ = st.handle.cmd_tx.send(ClientCommand::RequestResync(0));
                                }
                            }
                            Err(_) => {
                                st.decoder.reset();
                                if st.last_keyframe_req.elapsed() > Duration::from_millis(500) {
                                    st.last_keyframe_req = Instant::now();
                                    let _ = st.handle.cmd_tx.send(ClientCommand::RequestResync(0));
                                }
                            }
                        }
                    }
                    ClientEvent::PlayersUpdated(new_players) => {
                        for p in &new_players {
                            if p.client_id == st.client_id {
                                st.local_seat = p.seat.map(|s| s as usize);
                            }
                        }
                        st.players = new_players;
                    }
                    ClientEvent::PingUpdated(rtt) => st.ping_ms = rtt,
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

            if let Some((w, h)) = decoded_dim {
                st.decoder.write_rgba(&mut st.rgba_buf);
                if st.rgba_buf.len() >= w * h * 4 {
                    let img = ColorImage::from_rgba_unmultiplied([w, h], &st.rgba_buf[..w * h * 4]);
                    let tex_opts = if self.config.pixel_sharp {
                        TextureOptions::NEAREST
                    } else {
                        TextureOptions::LINEAR
                    };
                    match &mut st.texture {
                        Some(handle) => handle.set(img, tex_opts),
                        None => {
                            st.texture = Some(ctx.load_texture("stream_fb", img, tex_opts));
                        }
                    }
                }
            }

            let bindings = self.config.keymaps.bindings_for(Some(&st.core_id)).clone();
            let raw_mask = if st.pause_menu_open {
                self.input.reset_turbo();
                0
            } else {
                self.input.sample_local(ctx, &bindings)
            };
            let local_mask = if st.last_turbo_tick.elapsed() >= Duration::from_micros(16_667) {
                st.last_turbo_tick = Instant::now();
                self.input
                    .apply_turbo(raw_mask, &bindings, Some(&st.core_id), 60.0)
            } else if raw_mask == 0 {
                self.input.reset_turbo();
                0
            } else {
                raw_mask
            };

            if let Some(seat) = st.local_seat {
                if local_mask != st.last_sent_mask
                    || st.last_input_sent.elapsed() >= Duration::from_millis(60)
                {
                    st.last_sent_mask = local_mask;
                    st.last_input_sent = Instant::now();
                    let _ = st.handle.cmd_tx.send(ClientCommand::SendStreamInput {
                        client_id: st.client_id,
                        seat: seat as u8,
                        mask: local_mask,
                    });
                }
            }

            let el = st.fps_window_start.elapsed().as_secs_f32();
            if el >= 0.5 {
                st.measured_fps = st.fps_window_frames as f32 / el;
                st.measured_kbps = ((st.bitrate_bytes_window as f32 * 8.0 / 1000.0) / el) as u32;
                st.fps_window_frames = 0;
                st.bitrate_bytes_window = 0;
                st.fps_window_start = Instant::now();
            }
        }

        if let Some(new_title) = client_game_changing {
            let taken = std::mem::replace(&mut self.screen, AppScreen::Lobby);
            if let AppScreen::PlayingStream(st) = taken {
                self.screen = AppScreen::Connecting(ConnectingState {
                    handle: st.handle,
                    room_label: st.room_name,
                    status_text: format!("主机已切换游戏至「{}」，正在接入串流...", new_title),
                    progress: None,
                });
            }
        } else if let Some(reason) = disconnect_reason {
            self.leave_current_game("主机断开");
            self.push_toast(reason, true);
        }
    }
}

impl eframe::App for LanRetroApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Global shortcuts: F11 or Alt+Enter toggles fullscreen; ESC toggles pause menu in game
        let mut toggle_fs = false;
        let mut toggle_pause = false;
        ctx.input(|i| {
            if i.key_pressed(Key::F11) || (i.modifiers.alt && i.key_pressed(Key::Enter)) {
                toggle_fs = true;
            }
            if i.key_pressed(Key::Escape) && self.capturing_button.is_none() {
                toggle_pause = true;
            }
        });
        if toggle_fs {
            self.toggle_fullscreen(ctx);
        }
        if toggle_pause {
            match self.screen {
                AppScreen::Playing(ref mut game) => {
                    game.pause_menu_open = !game.pause_menu_open;
                }
                AppScreen::PlayingStream(ref mut st) => {
                    st.pause_menu_open = !st.pause_menu_open;
                }
                _ => {}
            }
        }

        // Capture keybind if waiting for a key press
        if let Some(target_btn) = self.capturing_button {
            let mut captured: Option<Key> = None;
            let mut cancelled = false;
            ctx.input(|i| {
                if i.key_pressed(Key::Escape) {
                    cancelled = true;
                } else {
                    for &k in ALL_BINDABLE_KEYS {
                        if i.key_pressed(k) {
                            captured = Some(k);
                            break;
                        }
                    }
                }
            });
            if cancelled {
                self.capturing_button = None;
            } else if let Some(k) = captured {
                let scope = self.keymap_edit_scope.as_deref();
                self.config.keymaps.bindings_for_mut(scope).set_key(target_btn, k);
                self.capturing_button = None;
                self.save_config();
            }
        }

        // Tick active states
        match self.screen {
            AppScreen::Lobby => {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            AppScreen::Connecting(_) => {
                self.poll_connecting();
                ctx.request_repaint_after(Duration::from_millis(33));
            }
            AppScreen::Playing(_) => {
                self.step_active_game(ctx);
                ctx.request_repaint();
            }
            AppScreen::PlayingStream(_) => {
                self.step_stream_client(ctx);
                ctx.request_repaint();
            }
        }

        // Prune expired toasts
        let now = Instant::now();
        self.toasts.retain(|t| t.expires_at > now);

        // Render embedded console drawer first so CentralPanel resizes cleanly above it
        log_panel::render_embedded_console(ctx, &mut self.show_console, &mut self.console_auto_scroll);

        // Render screen
        match self.screen {
            AppScreen::Lobby => self.render_lobby(ctx),
            AppScreen::Connecting(_) => self.render_connecting(ctx),
            AppScreen::Playing(_) => self.render_playing(ctx),
            AppScreen::PlayingStream(_) => self.render_playing_stream(ctx),
        }

        self.render_toasts(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.leave_current_game("程序退出");
        let _ = self.paths.save_config(&self.config);
    }
}

// ============================================================================
// UI Rendering Helpers
// ============================================================================
impl LanRetroApp {
    fn render_lobby(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_nav").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("LANRETRO")
                        .size(20.0)
                        .strong()
                        .color(Color32::from_rgb(90, 200, 255)),
                );
                ui.label(RichText::new("局域网全平台街机对战").weak());
                ui.separator();

                ui.selectable_value(&mut self.lobby_tab, LobbyTab::LanRooms, "🌐 局域网大厅");
                ui.selectable_value(&mut self.lobby_tab, LobbyTab::LocalGames, "🎮 本地游戏 / 开房");
                ui.selectable_value(&mut self.lobby_tab, LobbyTab::Keymap, "⌨ 按键设置");
                ui.selectable_value(&mut self.lobby_tab, LobbyTab::CoresAndSettings, "⚙ 核心与设置");

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(if self.is_fullscreen { "退出全屏" } else { "全屏 (F11)" })
                        .clicked()
                    {
                        self.toggle_fullscreen(ctx);
                    }
                    let console_label = if self.show_console {
                        "🖥 隐藏日志"
                    } else {
                        "🖥 控制台日志"
                    };
                    if ui.selectable_label(self.show_console, console_label).clicked() {
                        self.show_console = !self.show_console;
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.config.nickname)
                            .desired_width(110.0)
                            .hint_text("玩家昵称"),
                    );
                    ui.label("昵称:");
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| match self.lobby_tab {
            LobbyTab::LanRooms => self.ui_lan_rooms(ui),
            LobbyTab::LocalGames => self.ui_local_games(ui),
            LobbyTab::Keymap => self.ui_keymap_panel(ui, None),
            LobbyTab::CoresAndSettings => self.ui_cores_and_settings(ui),
        });
    }

    fn ui_lan_rooms(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("局域网发现的房间");
            let scan_btn = egui::Button::new(
                RichText::new("🔍 立即扫描局域网").strong().color(Color32::WHITE),
            )
            .fill(Color32::from_rgb(45, 125, 210));
            if ui.add(scan_btn).clicked() {
                self.local_ips = discovery::local_lan_ip_strings();
                self.discovery_client.trigger_scan();
                self.push_toast("正在向全部局域网网段发送广播、组播与单播探测...", false);
            }
            let ip_text = if self.local_ips.is_empty() {
                "未检测到局域网 IP".to_string()
            } else {
                self.local_ips.join(" / ")
            };
            ui.label(
                RichText::new(format!(
                    "本机 IP: {}  (发现端口 UDP :{})",
                    ip_text, self.config.discovery_port
                ))
                .color(Color32::from_rgb(130, 215, 255)),
            );
        });
        ui.add_space(6.0);

        // Quick manual connect bar
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("手动直连 IP:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.config.last_direct_ip)
                        .desired_width(160.0)
                        .hint_text("例如 192.168.1.100"),
                );
                ui.label("端口:");
                let mut port_str = self.config.control_port.to_string();
                if ui
                    .add(egui::TextEdit::singleline(&mut port_str).desired_width(65.0))
                    .changed()
                {
                    if let Ok(p) = port_str.parse::<u16>() {
                        self.config.control_port = p;
                    }
                }
                if ui.button("🚀 直连加入").clicked() {
                    let ip_text = self.config.last_direct_ip.trim().to_string();
                    match ip_text.parse::<IpAddr>() {
                        Ok(ip) => {
                            let port = self.config.control_port;
                            self.save_config();
                            self.join_lan_room(ip, port, format!("{}:{}", ip, port));
                        }
                        Err(_) => self.push_toast("请输入有效的 IPv4 地址，例如 192.168.1.10", true),
                    }
                }
            });
        });

        ui.add_space(10.0);

        let rooms: Vec<DiscoveredRoom> = self
            .discovered_rooms
            .lock()
            .map(|m| {
                let mut list: Vec<DiscoveredRoom> = m.values().cloned().collect();
                list.sort_by(|a, b| a.beacon.room_name.cmp(&b.beacon.room_name));
                list
            })
            .unwrap_or_default();

        if rooms.is_empty() {
            ui.add_space(36.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("暂未发现局域网游戏房间").size(18.0).weak());
                ui.add_space(8.0);
                ui.label("1. 主机切到「本地游戏 / 开房」启动任意游戏后，点上方「🔍 立即扫描局域网」即可快速发现（支持穿透禁广播路由器）。");
                ui.label(
                    RichText::new("2. 如果两台电脑确认在同一 Wi-Fi/网线仍扫不到，通常是 Windows 防火墙拦截了入站包：请右键管理员运行目录内的 allow_firewall.bat，或直接输入上方主机 IP 直连。")
                        .weak()
                        .small(),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("🔍 立即扫描局域网").clicked() {
                        self.local_ips = discovery::local_lan_ip_strings();
                        self.discovery_client.trigger_scan();
                        self.push_toast("已触发全网段主动扫描...", false);
                    }
                    if ui.button("去「本地游戏 / 开房」创建房间 →").clicked() {
                        self.lobby_tab = LobbyTab::LocalGames;
                    }
                });
            });
            return;
        }

        let mut join_req: Option<(IpAddr, u16, String)> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for r in &rooms {
                let b = &r.beacon;
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&b.room_name)
                                        .size(17.0)
                                        .strong()
                                        .color(Color32::WHITE),
                                );
                                ui.label(
                                    RichText::new(format!("  [{} / {} 人]", b.player_count, b.max_players))
                                        .color(Color32::from_rgb(120, 230, 140)),
                                );
                                let (mode_txt, mode_col) = match b.netplay_mode {
                                    NetplayMode::Stream => ("⚡ 极速串流", Color32::from_rgb(90, 225, 255)),
                                    NetplayMode::Rollback => ("🔄 回滚同步", Color32::from_rgb(255, 195, 90)),
                                };
                                ui.label(RichText::new(format!("  {}", mode_txt)).color(mode_col));
                            });
                            ui.label(format!(
                                "游戏: {}   |   核心: {}   |   主机: {} ({}:{})",
                                b.game_title, b.core_id, b.host_name, r.host_ip, b.control_port
                            ));
                        });

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let btn = egui::Button::new(
                                RichText::new("一键加入游戏").size(15.0).strong(),
                            )
                            .fill(Color32::from_rgb(35, 125, 210));
                            if ui.add_sized([130.0, 38.0], btn).clicked() {
                                join_req = Some((r.host_ip, b.control_port, b.room_name.clone()));
                            }
                        });
                    });
                });
                ui.add_space(6.0);
            }
        });

        if let Some((ip, port, name)) = join_req {
            self.join_lan_room(ip, port, name);
        }
    }

    fn ui_local_games(&mut self, ui: &mut egui::Ui) {
        let cur_roms_dir = self.active_roms_dir();

        // 0. Active ROM directory selector bar
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("游戏目录:").strong());
                let dir_str = cur_roms_dir.display().to_string();
                ui.add(
                    egui::Label::new(
                        RichText::new(&dir_str).color(Color32::from_rgb(130, 215, 255)),
                    )
                    .truncate(),
                )
                .on_hover_text(&dir_str);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.config.custom_rom_dir.is_some()
                        && ui.button("↩ 恢复默认").on_hover_text("切回程序旁边的 runtime\\roms").clicked()
                    {
                        self.config.custom_rom_dir = None;
                        self.save_config();
                        self.refresh_library();
                        self.push_toast(
                            format!("已切回默认目录，共扫描到 {} 款游戏", self.local_games.len()),
                            false,
                        );
                    }
                    if ui.button("📂 打开目录").clicked() {
                        open_folder(&cur_roms_dir);
                    }
                    if ui.button("🔄 刷新游戏").clicked() {
                        self.refresh_library();
                        self.push_toast(
                            format!(
                                "扫描完成: {} 个核心, {} 款游戏",
                                self.installed_cores.len(),
                                self.local_games.len()
                            ),
                            false,
                        );
                    }
                    let pick_btn = egui::Button::new(
                        RichText::new("📁 选择游戏目录").strong().color(Color32::WHITE),
                    )
                    .fill(Color32::from_rgb(45, 115, 195));
                    if ui.add(pick_btn).clicked() {
                        if let Some(folder) = rfd::FileDialog::new()
                            .set_title("选择存放游戏 ROM 的文件夹（支持按子文件夹自动分类）")
                            .set_directory(&cur_roms_dir)
                            .pick_folder()
                        {
                            self.config.custom_rom_dir = Some(folder.to_string_lossy().to_string());
                            self.save_config();
                            self.refresh_library();
                            self.push_toast(
                                format!(
                                    "已切换目录至 {}，扫描到 {} 款游戏",
                                    folder.display(),
                                    self.local_games.len()
                                ),
                                false,
                            );
                        }
                    }
                });
            });
        });
        ui.add_space(4.0);

        // 1. Search, name display mode toggle & single-file launch bar
        let mut display_mode_changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("搜索:");
            ui.add(
                egui::TextEdit::singleline(&mut self.game_search)
                    .desired_width(210.0)
                    .hint_text("搜中文游戏名或英文文件名..."),
            );
            if !self.game_search.is_empty() && ui.small_button("✕").clicked() {
                self.game_search.clear();
            }

            ui.separator();
            ui.label("名称显示:");
            for mode in [
                GameNameDisplayMode::Both,
                GameNameDisplayMode::GameNameOnly,
                GameNameDisplayMode::FileNameOnly,
            ] {
                if ui
                    .selectable_value(&mut self.config.name_display_mode, mode, mode.label())
                    .changed()
                {
                    display_mode_changed = true;
                }
            }

            ui.separator();
            if ui.button("➕ 选择单个外部游戏文件直接开房").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("选择游戏 ROM（街机 zip / FC / SFC / GBA / MD / PS1 等）")
                    .pick_file()
                {
                    let rec = catalog::recommend_core_for_path(
                        &path,
                        &cur_roms_dir,
                        &self.installed_cores,
                    );
                    self.launch_local_game(path, rec, true);
                    return;
                }
            }
        });
        if display_mode_changed {
            self.save_config();
        }
        ui.add_space(6.0);

        // 2. Category folder tabs bar (top-level ROM folders with counts)
        let mut subdir_counts: BTreeMap<String, usize> = BTreeMap::new();
        for g in &self.local_games {
            *subdir_counts.entry(g.subdir.clone()).or_insert(0) += 1;
        }
        // Keep a nice priority order: arcade, nes, snes, md, gba, gb, pce, psx, then others
        let preferred_order = ["arcade", "nes", "snes", "md", "gba", "gb", "pce", "psx"];
        let mut ordered_subdirs: Vec<(String, usize)> = Vec::new();
        for key in preferred_order {
            if let Some(cnt) = subdir_counts.remove(key) {
                ordered_subdirs.push((key.to_string(), cnt));
            }
        }
        for (k, cnt) in subdir_counts {
            ordered_subdirs.push((k, cnt));
        }

        ui.horizontal_wrapped(|ui| {
            let fav_label = format!("⭐ 收藏游戏 ({})", self.config.favorites.len());
            if ui
                .selectable_label(
                    self.selected_subdir == TAB_FAVORITES,
                    RichText::new(fav_label).color(Color32::from_rgb(255, 215, 90)),
                )
                .clicked()
            {
                self.selected_subdir = TAB_FAVORITES.to_string();
            }

            let rec_label = format!("🕒 历史游戏 ({})", self.config.recent_games.len());
            if ui
                .selectable_label(
                    self.selected_subdir == TAB_RECENT,
                    RichText::new(rec_label).color(Color32::from_rgb(130, 225, 175)),
                )
                .clicked()
            {
                self.selected_subdir = TAB_RECENT.to_string();
            }

            ui.separator();

            let all_label = format!("📚 全部 ({})", self.local_games.len());
            if ui
                .selectable_label(self.selected_subdir == "全部", all_label)
                .clicked()
            {
                self.selected_subdir = "全部".to_string();
            }
            for (sub, cnt) in &ordered_subdirs {
                let label = format!("{} ({})", catalog::friendly_subdir_label(sub), cnt);
                if ui
                    .selectable_label(self.selected_subdir == *sub, label)
                    .clicked()
                {
                    self.selected_subdir = sub.clone();
                }
            }
        });
        ui.add_space(6.0);

        let search_lower = self.game_search.to_lowercase();
        let display_mode = self.config.name_display_mode;
        let is_fav_tab = self.selected_subdir == TAB_FAVORITES;
        let is_recent_tab = self.selected_subdir == TAB_RECENT;
        let mut grouped: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut total_filtered = 0usize;
        if !is_fav_tab && !is_recent_tab {
            for (i, g) in self.local_games.iter().enumerate() {
                if self.selected_subdir != "全部" && g.subdir != self.selected_subdir {
                    continue;
                }
                if !g.matches_search(&search_lower) {
                    continue;
                }
                grouped.entry(g.folder_path.clone()).or_default().push(i);
                total_filtered += 1;
            }
        }

        let expand_cmd = self.folder_expand_override.take();
        let multiple_groups = grouped.len() > 1;
        let selected_subdir_copy = self.selected_subdir.clone();

        // Use a dedicated clipped right panel + remaining central area so text can NEVER overlap!
        let mut launch_req: Option<(PathBuf, String, bool)> = None;
        let mut fav_toggle_req: Option<(PathBuf, String, String, String)> = None;
        let mut clear_recent_req = false;

        egui::SidePanel::right("local_game_launch_panel")
            .resizable(true)
            .default_width(370.0)
            .min_width(310.0)
            .max_width(520.0)
            .show_inside(ui, |ui| {
                ui.add_space(2.0);
                ui.heading("启动与开房设置");
                ui.separator();

                if let Some(target) = self.selected_target.clone() {
                    let is_fav = self.config.is_favorite(&target.rom_path, &target.rel_path);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&target.display_title).size(17.0).strong(),
                            )
                            .wrap(),
                        );
                    });
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "文件: {}  |  路径: {}",
                                target.file_stem,
                                if target.rel_path.is_empty() {
                                    target.rom_path.to_string_lossy().to_string()
                                } else {
                                    target.rel_path.clone()
                                }
                            ))
                            .weak()
                            .small(),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    let fav_btn_text = if is_fav {
                        RichText::new("★ 已收藏（点击取消）").color(Color32::from_rgb(255, 215, 80))
                    } else {
                        RichText::new("☆ 收藏此游戏")
                    };
                    if ui.button(fav_btn_text).clicked() {
                        fav_toggle_req = Some((
                            target.rom_path.clone(),
                            target.rel_path.clone(),
                            target.display_title.clone(),
                            self.override_core_id.clone(),
                        ));
                    }

                    ui.add_space(10.0);

                    ui.label("运行核心:");
                    let selected_label = self
                        .installed_cores
                        .iter()
                        .find(|c| c.id == self.override_core_id)
                        .map(|c| c.display_name.clone())
                        .unwrap_or_else(|| self.override_core_id.clone());
                    egui::ComboBox::from_id_salt("core_picker")
                        .width((ui.available_width() - 8.0).max(200.0))
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for c in &self.installed_cores {
                                ui.selectable_value(
                                    &mut self.override_core_id,
                                    c.id.clone(),
                                    format!("[{}] {}", c.category.label(), c.display_name),
                                );
                            }
                        });

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label("房间名称:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.room_name)
                                .desired_width((ui.available_width() - 8.0).max(120.0)),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("联机模式:");
                        ui.selectable_value(
                            &mut self.config.netplay_mode,
                            NetplayMode::Stream,
                            "⚡ 极速串流(推荐)",
                        );
                        ui.selectable_value(
                            &mut self.config.netplay_mode,
                            NetplayMode::Rollback,
                            "🔄 回滚同步",
                        );
                    });
                    if self.config.netplay_mode == NetplayMode::Rollback {
                        ui.horizontal(|ui| {
                            ui.label("输入延迟帧:");
                            ui.add(egui::Slider::new(&mut self.config.input_delay_frames, 0..=6));
                        });
                    }

                    ui.add_space(14.0);
                    let btn_w = (ui.available_width() - 8.0).max(200.0);
                    let host_btn = egui::Button::new(
                        RichText::new("🌐 创建局域网房间并进入游戏")
                            .size(15.0)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(Color32::from_rgb(35, 140, 85));
                    if ui.add_sized([btn_w, 42.0], host_btn).clicked() {
                        self.save_config();
                        launch_req = Some((target.rom_path.clone(), self.override_core_id.clone(), true));
                    }

                    ui.add_space(8.0);
                    if ui
                        .add_sized([btn_w, 34.0], egui::Button::new("🎮 单人离线游玩"))
                        .clicked()
                    {
                        launch_req = Some((target.rom_path.clone(), self.override_core_id.clone(), false));
                    }

                    ui.add_space(14.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "提示：创建房间后，局域网分机点「一键加入」即可自动同步当前游戏 ROM 和所需 BIOS 并直接进 2P 开打。",
                            )
                            .weak()
                            .small(),
                        )
                        .wrap(),
                    );
                } else {
                    ui.add_space(18.0);
                    ui.add(
                        egui::Label::new("请在左侧列表选择一款游戏（支持 ⭐ 收藏 / 🕒 历史 / 按文件夹浏览），或点顶部「选择单个外部游戏文件直接开房」。")
                            .wrap(),
                    );
                    ui.add_space(12.0);
                    ui.label(RichText::new("默认快捷按键：").strong());
                    ui.label("• 方向：W / S / A / D");
                    ui.label("• 投币(加钱) / Select：1");
                    ui.label("• 开始 / Start：2");
                    ui.label("• 街机 A / B / C / D：J / K / U / I");
                    ui.label("• 5/6 键 (L/R)：O / L");
                    ui.label("• 游戏菜单：ESC   |   全屏：F11");
                }
            });

        // Left: strictly clipped list (Favorites / Recent / Categorized Folder Tree)
        egui::CentralPanel::default()
            .frame(egui::Frame::group(ui.style()))
            .show_inside(ui, |ui| {
                if is_fav_tab || is_recent_tab {
                    let records: Vec<GameRecord> = if is_fav_tab {
                        self.config.favorites.clone()
                    } else {
                        self.config.recent_games.clone()
                    };
                    let filtered_records: Vec<GameRecord> = records
                        .into_iter()
                        .filter(|r| {
                            search_lower.is_empty()
                                || r.title.to_lowercase().contains(&search_lower)
                                || r.rel_path.to_lowercase().contains(&search_lower)
                                || r.rom_path.to_lowercase().contains(&search_lower)
                        })
                        .collect();

                    ui.horizontal(|ui| {
                        let title_txt = if is_fav_tab {
                            format!("⭐ 收藏游戏: {} 款", filtered_records.len())
                        } else {
                            format!("🕒 历史游玩记录: {} 款（按最近游玩排序）", filtered_records.len())
                        };
                        ui.label(RichText::new(title_txt).weak());
                        if is_recent_tab && !self.config.recent_games.is_empty() {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("🗑 清空历史").clicked() {
                                    clear_recent_req = true;
                                }
                            });
                        }
                    });
                    ui.separator();

                    if filtered_records.is_empty() {
                        ui.add_space(36.0);
                        ui.vertical_centered(|ui| {
                            if is_fav_tab {
                                ui.label("还没有收藏任何游戏");
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("在游戏列表左侧点一下 ☆ 星星按钮，或在游戏内按 ESC 即可一键收藏！")
                                        .weak(),
                                );
                            } else {
                                ui.label("暂无游玩历史记录");
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("运行任意单人或联机游戏后，会自动记录到这里方便下次一键接着玩。")
                                        .weak(),
                                );
                            }
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt(if is_fav_tab { "fav_games_scroll" } else { "recent_games_scroll" })
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                for rec in &filtered_records {
                                    let existing = rec.resolve_existing_path(&cur_roms_dir);
                                    let resolved_path = existing
                                        .clone()
                                        .unwrap_or_else(|| PathBuf::from(&rec.rom_path));
                                    let file_stem = resolved_path
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or(&rec.title)
                                        .to_string();

                                    // If this record matches a scanned local game, respect live display_mode
                                    let live_title = self
                                        .local_games
                                        .iter()
                                        .find(|g| rec.matches_game(&g.path, &g.rel_path))
                                        .map(|g| g.display_name(display_mode))
                                        .unwrap_or_else(|| rec.title.clone());

                                    let is_fav = self.config.is_favorite(&resolved_path, &rec.rel_path);
                                    let selected = self
                                        .selected_target
                                        .as_ref()
                                        .is_some_and(|t| t.rom_path == resolved_path);

                                    ui.horizontal(|ui| {
                                        let star_txt = if is_fav {
                                            RichText::new("★").color(Color32::from_rgb(255, 210, 60))
                                        } else {
                                            RichText::new("☆").weak()
                                        };
                                        if ui
                                            .small_button(star_txt)
                                            .on_hover_text(if is_fav { "取消收藏" } else { "加入收藏" })
                                            .clicked()
                                        {
                                            fav_toggle_req = Some((
                                                resolved_path.clone(),
                                                rec.rel_path.clone(),
                                                live_title.clone(),
                                                rec.core_id.clone(),
                                            ));
                                        }

                                        let suffix = if existing.is_none() {
                                            " [文件未找到]".to_string()
                                        } else if is_recent_tab && rec.play_count > 0 {
                                            format!("  [{}]  (玩过 {} 次)", rec.core_id, rec.play_count)
                                        } else {
                                            format!("  [{}]", rec.core_id)
                                        };
                                        let row_label = format!("{}{}", live_title, suffix);
                                        let hover = format!(
                                            "游戏: {}\n核心: {}\n路径: {}",
                                            live_title,
                                            rec.core_id,
                                            resolved_path.display()
                                        );
                                        let resp = ui
                                            .selectable_label(selected, &row_label)
                                            .on_hover_text(hover);
                                        if resp.clicked() {
                                            if existing.is_some() {
                                                self.selected_target = Some(SelectedLaunchTarget {
                                                    rom_path: resolved_path,
                                                    rel_path: rec.rel_path.clone(),
                                                    file_stem,
                                                    display_title: live_title,
                                                });
                                                self.override_core_id = rec.core_id.clone();
                                            } else {
                                                self.push_toast(
                                                    format!("未找到游戏文件: {}", rec.rom_path),
                                                    true,
                                                );
                                            }
                                        }
                                    });
                                }
                            });
                    }
                } else {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "游戏列表: {} 款 / {} 个文件夹",
                                total_filtered,
                                grouped.len()
                            ))
                            .weak(),
                        );
                        if multiple_groups {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("全部收起").clicked() {
                                    self.folder_expand_override = Some(false);
                                }
                                if ui.small_button("全部展开").clicked() {
                                    self.folder_expand_override = Some(true);
                                }
                            });
                        }
                    });
                    ui.separator();

                    if total_filtered == 0 {
                        ui.add_space(30.0);
                        ui.vertical_centered(|ui| {
                            ui.label("暂无匹配的游戏 ROM");
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!(
                                    "点上方「📁 选择游戏目录」选择你存放游戏的文件夹，或把游戏放入 {} 后点「🔄 刷新游戏」！",
                                    cur_roms_dir.display()
                                ))
                                .weak(),
                            );
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("local_games_tree_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);

                                for (folder, indices) in &grouped {
                                    let render_game_row = |ui: &mut egui::Ui,
                                                           g: &DiscoveredGame,
                                                           selected_target: &mut Option<SelectedLaunchTarget>,
                                                           override_core_id: &mut String,
                                                           config: &AppConfig,
                                                           fav_toggle_req: &mut Option<(PathBuf, String, String, String)>| {
                                        let is_fav = config.is_favorite(&g.path, &g.rel_path);
                                        let selected = selected_target
                                            .as_ref()
                                            .is_some_and(|t| t.rom_path == g.path);
                                        let size_mb = g.size_bytes as f64 / (1024.0 * 1024.0);
                                        let disp = g.display_name(display_mode);
                                        let label = format!(
                                            "{}  ({:.2} MB)  [{}]",
                                            disp, size_mb, g.recommended_core
                                        );
                                        let hover = format!(
                                            "游戏名: {}\n文件名: {}\n路径: {}",
                                            g.game_name.as_deref().unwrap_or(&g.title),
                                            g.title,
                                            g.rel_path
                                        );
                                        ui.horizontal(|ui| {
                                            let star_txt = if is_fav {
                                                RichText::new("★").color(Color32::from_rgb(255, 210, 60))
                                            } else {
                                                RichText::new("☆").weak()
                                            };
                                            if ui
                                                .small_button(star_txt)
                                                .on_hover_text(if is_fav { "取消收藏" } else { "加入收藏" })
                                                .clicked()
                                            {
                                                *fav_toggle_req = Some((
                                                    g.path.clone(),
                                                    g.rel_path.clone(),
                                                    disp.clone(),
                                                    g.recommended_core.clone(),
                                                ));
                                            }
                                            let resp = ui
                                                .selectable_label(selected, &label)
                                                .on_hover_text(hover);
                                            if resp.clicked() {
                                                *selected_target = Some(SelectedLaunchTarget {
                                                    rom_path: g.path.clone(),
                                                    rel_path: g.rel_path.clone(),
                                                    file_stem: g.title.clone(),
                                                    display_title: disp,
                                                });
                                                *override_core_id = g.recommended_core.clone();
                                            }
                                        });
                                    };

                                    if !multiple_groups {
                                        for &idx in indices {
                                            let g = &self.local_games[idx];
                                            render_game_row(
                                                ui,
                                                g,
                                                &mut self.selected_target,
                                                &mut self.override_core_id,
                                                &self.config,
                                                &mut fav_toggle_req,
                                            );
                                        }
                                    } else {
                                        let display_folder = if selected_subdir_copy != "全部" {
                                            folder
                                                .strip_prefix(&format!("{}/", selected_subdir_copy))
                                                .unwrap_or(folder)
                                        } else {
                                            folder.as_str()
                                        };
                                        let header_text =
                                            format!("📁 {}  ({})", display_folder, indices.len());
                                        let default_open =
                                            !search_lower.is_empty() || grouped.len() <= 3;
                                        let mut header = egui::CollapsingHeader::new(
                                            RichText::new(header_text)
                                                .strong()
                                                .color(Color32::from_rgb(115, 200, 255)),
                                        )
                                        .id_salt(format!("folder_grp_{}", folder))
                                        .default_open(default_open);
                                        if let Some(force_open) = expand_cmd {
                                            header = header.open(Some(force_open));
                                        } else if !search_lower.is_empty() {
                                            header = header.open(Some(true));
                                        }
                                        let hdr_resp = header.show(ui, |ui| {
                                            ui.style_mut().wrap_mode =
                                                Some(egui::TextWrapMode::Truncate);
                                            for &idx in indices {
                                                let g = &self.local_games[idx];
                                                render_game_row(
                                                    ui,
                                                    g,
                                                    &mut self.selected_target,
                                                    &mut self.override_core_id,
                                                    &self.config,
                                                    &mut fav_toggle_req,
                                                );
                                            }
                                        });
                                        hdr_resp.header_response.on_hover_text(folder);
                                    }
                                }
                            });
                    }
                }
            });

        if clear_recent_req {
            self.config.recent_games.clear();
            self.save_config();
            self.push_toast("已清空历史游玩记录", false);
        }
        if let Some((rom_path, rel_path, title, core_id)) = fav_toggle_req {
            let now_fav = self
                .config
                .toggle_favorite(&rom_path, rel_path, title.clone(), core_id);
            self.save_config();
            self.push_toast(
                if now_fav {
                    format!("⭐ 已收藏: {}", title)
                } else {
                    format!("已取消收藏: {}", title)
                },
                false,
            );
        }
        if let Some((path, core_id, host_lan)) = launch_req {
            self.launch_local_game(path, core_id, host_lan);
        }
    }

    fn ui_keymap_panel(&mut self, ui: &mut egui::Ui, active_core_hint: Option<&str>) {
        ui.horizontal(|ui| {
            ui.heading("按键自定义");
            ui.separator();
            ui.label("编辑范围:");

            let scope_text = match &self.keymap_edit_scope {
                None => "全局默认键位".to_string(),
                Some(id) => format!("核心独立覆盖: {}", id),
            };
            egui::ComboBox::from_id_salt("keymap_scope")
                .selected_text(scope_text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.keymap_edit_scope, None, "全局默认键位");
                    if let Some(cur) = active_core_hint {
                        ui.selectable_value(
                            &mut self.keymap_edit_scope,
                            Some(cur.to_string()),
                            format!("当前核心 ({})", cur),
                        );
                    }
                    for c in &self.installed_cores {
                        ui.selectable_value(
                            &mut self.keymap_edit_scope,
                            Some(c.id.clone()),
                            format!("{} ({})", c.id, c.category.label()),
                        );
                    }
                });

            if ui.button("恢复默认 (WASD / JKUI / 1投币 / 2开始)").clicked() {
                let scope = self.keymap_edit_scope.clone();
                match scope {
                    None => self.config.keymaps.default_bindings = KeyBindings::default(),
                    Some(id) => {
                        self.config.keymaps.per_core.remove(&id);
                    }
                }
                self.save_config();
                self.push_toast("已恢复默认键位", false);
            }
        });

        ui.add_space(8.0);
        if let Some(btn) = self.capturing_button {
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgb(55, 45, 15))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "⌨ 请按下要绑定到【{}】的键盘按键... (按 ESC 取消)",
                            btn.label()
                        ))
                        .size(15.0)
                        .color(Color32::YELLOW),
                    );
                });
            ui.add_space(6.0);
        }

        let current_bindings = self
            .config
            .keymaps
            .bindings_for(self.keymap_edit_scope.as_deref())
            .clone();

        // Turbo / Rapid-Fire timing settings bar
        let core_for_preview = self
            .keymap_edit_scope
            .as_deref()
            .or(active_core_hint);
        let (rec_ms, rec_desc) = recommended_turbo_interval_ms(core_for_preview);
        let mut turbo_auto = current_bindings.turbo_auto_platform;
        let mut turbo_ms = current_bindings.turbo_interval_ms;
        let mut turbo_cfg_changed = false;

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("⚡ 按住连击 (Turbo) 节奏:").strong().color(Color32::from_rgb(255, 200, 90)));
                if ui
                    .checkbox(&mut turbo_auto, "自动适配多平台 (推荐)")
                    .on_hover_text("根据不同游戏平台自动调节连击间隔：FC更快，街机/PS1更稳不吞键")
                    .changed()
                {
                    turbo_cfg_changed = true;
                }
                if turbo_auto {
                    ui.label(
                        RichText::new(format!("当前: {} ({}ms)", rec_desc, rec_ms))
                            .color(Color32::from_rgb(120, 230, 140)),
                    );
                } else {
                    ui.label("间隔(ms):");
                    if ui
                        .add(egui::Slider::new(&mut turbo_ms, 33..=350).suffix("ms"))
                        .changed()
                    {
                        turbo_cfg_changed = true;
                    }
                    if ui.small_button("超快(50ms)").clicked() {
                        turbo_ms = 50;
                        turbo_cfg_changed = true;
                    }
                    if ui.small_button("标准(100ms)").clicked() {
                        turbo_ms = 100;
                        turbo_cfg_changed = true;
                    }
                    if ui.small_button("柔和(160ms)").clicked() {
                        turbo_ms = 160;
                        turbo_cfg_changed = true;
                    }
                }
            });
            let (period, on_f) = current_bindings.effective_turbo_frames(core_for_preview, 60.0);
            let hz = 60.0 / period as f64;
            ui.label(
                RichText::new(format!(
                    "勾选下方任意按键的「连发」即可按住自动连打  |  实际节奏: 约 {:.1} 次/秒（按 {} 帧 / 松 {} 帧）",
                    hz,
                    on_f,
                    period.saturating_sub(on_f)
                ))
                .weak()
                .small(),
            );
        });
        if turbo_cfg_changed {
            let scope = self.keymap_edit_scope.as_deref();
            let b = self.config.keymaps.bindings_for_mut(scope);
            b.turbo_auto_platform = turbo_auto;
            b.turbo_interval_ms = turbo_ms;
            self.save_config();
        }
        ui.add_space(6.0);

        let mut turbo_toggles: Vec<(PadButton, bool)> = Vec::new();

        egui::ScrollArea::vertical().max_height(350.0).show(ui, |ui| {
            egui::Grid::new("keymap_grid")
                .num_columns(4)
                .striped(true)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("功能按钮").strong());
                    ui.label(RichText::new("当前按键").strong());
                    ui.label(RichText::new("连发 (按住)").strong());
                    ui.label(RichText::new("操作").strong());
                    ui.end_row();

                    for &btn in PadButton::ALL {
                        ui.label(btn.label());
                        let is_cap = self.capturing_button == Some(btn);
                        let key_str = if is_cap {
                            "等待按键...".to_string()
                        } else {
                            current_bindings.display_key(btn)
                        };
                        ui.label(
                            RichText::new(key_str)
                                .strong()
                                .color(if is_cap { Color32::YELLOW } else { Color32::from_rgb(110, 215, 255) }),
                        );
                        let mut is_turbo = current_bindings.is_turbo(btn);
                        let turbo_label = if is_turbo { "⚡ 连发" } else { "连发" };
                        if ui
                            .checkbox(&mut is_turbo, turbo_label)
                            .on_hover_text("勾选后按住该按键即可自动连续点击（键盘和手柄均生效）")
                            .changed()
                        {
                            turbo_toggles.push((btn, is_turbo));
                        }
                        ui.horizontal(|ui| {
                            if ui.button("改键").clicked() {
                                self.capturing_button = Some(btn);
                            }
                            if ui.button("清除").clicked() {
                                let scope = self.keymap_edit_scope.as_deref();
                                self.config.keymaps.bindings_for_mut(scope).clear_key(btn);
                                self.save_config();
                            }
                        });
                        ui.end_row();
                    }
                });
        });

        if !turbo_toggles.is_empty() {
            let scope = self.keymap_edit_scope.as_deref();
            let b = self.config.keymaps.bindings_for_mut(scope);
            for (btn, enabled) in turbo_toggles {
                b.set_turbo(btn, enabled);
            }
            self.save_config();
        }

        ui.add_space(10.0);
        let pads = self.input.connected_gamepads();
        if pads.is_empty() {
            ui.label(RichText::new("游戏手柄：未检测到已连接手柄（插入 Xbox/PS/街机摇杆即插即用）").weak());
        } else {
            ui.label(
                RichText::new(format!("已连接手柄 ({}): {}", pads.len(), pads.join(" | ")))
                    .color(Color32::from_rgb(120, 230, 140)),
            );
        }
    }

    fn ui_cores_and_settings(&mut self, ui: &mut egui::Ui) {
        egui::SidePanel::right("global_settings_panel")
            .resizable(true)
            .default_width(420.0)
            .min_width(320.0)
            .show_inside(ui, |ui| {
                ui.heading("全局与联机设置");
                ui.separator();
                let mut changed = false;
                changed |= ui
                    .checkbox(&mut self.config.keep_aspect_ratio, "保持游戏原始宽高比 (推荐)")
                    .changed();
                changed |= ui
                    .checkbox(&mut self.config.pixel_sharp, "像素锐利渲染 (Nearest，关闭则柔和滤波)")
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut self.config.auto_follow_host_game,
                        "客户端自动跟随主机热切换游戏",
                    )
                    .changed();
                ui.horizontal(|ui| {
                    ui.label("默认联机模式:");
                    changed |= ui
                        .selectable_value(
                            &mut self.config.netplay_mode,
                            NetplayMode::Stream,
                            "⚡ 极速串流 (推荐)",
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut self.config.netplay_mode,
                            NetplayMode::Rollback,
                            "🔄 回滚同步",
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("音量:");
                    changed |= ui.add(egui::Slider::new(&mut self.config.volume, 0.0..=1.0)).changed();
                });
                ui.horizontal(|ui| {
                    ui.label("最大回滚帧数:");
                    changed |= ui
                        .add(egui::Slider::new(&mut self.config.max_rollback_frames, 2..=15))
                        .changed();
                });
                ui.separator();
                ui.add(egui::Label::new(format!("数据根目录: {}", self.paths.root.display())).wrap());
                ui.add(egui::Label::new(format!("BIOS 目录: {}", self.paths.system.display())).wrap());
                ui.add(egui::Label::new(format!("金手指目录: {}", self.paths.cheats.display())).wrap());
                ui.horizontal(|ui| {
                    if ui.button("打开 BIOS 目录").clicked() {
                        open_folder(&self.paths.system);
                    }
                    if ui.button("打开金手指目录").clicked() {
                        open_folder(&self.paths.cheats);
                    }
                });
                if changed {
                    self.save_config();
                }
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::group(ui.style()))
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(format!("已打包的核心 ({})", self.installed_cores.len()));
                    if ui.button("打开 cores 目录").clicked() {
                        open_folder(&self.paths.cores);
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        for c in &self.installed_cores {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("[{}]", c.category.label()))
                                        .color(Color32::from_rgb(100, 200, 255)),
                                );
                                ui.label(RichText::new(&c.display_name).strong());
                                ui.label(RichText::new(format!("({}P)", c.max_players)).weak());
                            });
                        }
                    });
            });
    }

    fn render_connecting(&mut self, ctx: &egui::Context) {
        let mut cancel = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.centered_and_justified(|ui| {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_min_width(440.0);
                    if let AppScreen::Connecting(ref conn) = self.screen {
                        ui.heading(format!("正在加入房间: {}", conn.room_label));
                        ui.add_space(10.0);
                        ui.label(RichText::new(&conn.status_text).size(15.0));
                        ui.add_space(10.0);

                        if let Some(ref p) = conn.progress {
                            let frac = (p.bytes_done as f32 / p.bytes_total.max(1) as f32).clamp(0.0, 1.0);
                            ui.add(
                                egui::ProgressBar::new(frac)
                                    .show_percentage()
                                    .text(format!(
                                        "正在拉取 ({}/{}): {}  ({:.2} / {:.2} MB)",
                                        p.files_done + 1,
                                        p.files_total.max(1),
                                        p.current_file,
                                        p.bytes_done as f64 / 1048576.0,
                                        p.bytes_total as f64 / 1048576.0
                                    )),
                            );
                            ui.add_space(8.0);
                        } else {
                            ui.spinner();
                        }

                        ui.add_space(12.0);
                        if ui.button("取消并返回大厅").clicked() {
                            cancel = true;
                        }
                    }
                });
            });
        });
        if cancel {
            self.leave_current_game("取消连接");
        }
    }

    fn render_playing(&mut self, ctx: &egui::Context) {
        let mut want_leave = false;
        let mut want_toggle_fs = false;
        let mut want_toggle_playing_fav = false;
        let mut switch_game_req: Option<(PathBuf, String)> = None;
        let mut open_cht_dialog = false;
        let mut save_cht_dialog = false;

        // Render full-bleed game viewport
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::BLACK))
            .show(ctx, |ui| {
                if let AppScreen::Playing(ref game) = self.screen {
                    let avail = ui.available_size();
                    if let Some(ref tex) = game.texture {
                        let aspect = if self.config.keep_aspect_ratio {
                            game.core.aspect_ratio().clamp(0.4, 3.0)
                        } else {
                            (avail.x / avail.y.max(1.0)).max(0.1)
                        };
                        let mut draw_w = avail.x;
                        let mut draw_h = draw_w / aspect;
                        if draw_h > avail.y {
                            draw_h = avail.y;
                            draw_w = draw_h * aspect;
                        }
                        let pos = ui.min_rect().center() - Vec2::new(draw_w * 0.5, draw_h * 0.5);
                        let rect = egui::Rect::from_min_size(pos, Vec2::new(draw_w, draw_h));
                        ui.painter().image(
                            tex.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        ui.centered_and_justified(|ui| {
                            ui.label(RichText::new("正在初始化游戏画面...").color(Color32::GRAY));
                        });
                    }
                }
            });

        // Compact corner netplay HUD pill (click to expand full translucent card, click again to collapse)
        if let AppScreen::Playing(ref mut game) = self.screen {
            if game.show_hud && !game.pause_menu_open {
                let (short_label, dot_color, detail_lines) = match &game.mode {
                    SessionMode::Solo => (
                        "1P".to_string(),
                        Color32::from_rgb(0, 210, 190),
                        vec![
                            format!("单人模式 · 1P"),
                            format!("游戏: {}", game.title),
                            format!(
                                "帧率: {:.0} FPS ({:.1}ms)   核心: {}",
                                game.measured_fps, game.last_core_ms, game.core_id
                            ),
                            "快捷键: ESC 菜单 · F11 全屏 · 点击收回".to_string(),
                        ],
                    ),
                    SessionMode::Host {
                        netplay_mode,
                        rollback,
                        stream_local_seat,
                        players,
                        ..
                    } => {
                        let seat_opt = if *netplay_mode == NetplayMode::Stream {
                            *stream_local_seat
                        } else {
                            rollback.local_seat
                        };
                        let seat = seat_opt
                            .map(|s| format!("{}P", s + 1))
                            .unwrap_or_else(|| "观战".into());
                        let tag = if *netplay_mode == NetplayMode::Stream {
                            "⚡串流"
                        } else {
                            "回滚"
                        };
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
                        (
                            format!("{}·{}", seat, tag),
                            Color32::from_rgb(80, 225, 145),
                            vec![
                                format!(
                                    "主机 {} · {}/{}人 · {}",
                                    seat,
                                    players.len(),
                                    game.max_players,
                                    netplay_mode.label()
                                ),
                                format!("游戏: {}", game.title),
                                format!(
                                    "帧率: {:.0} FPS ({:.1}ms)   核心: {}",
                                    game.measured_fps, game.last_core_ms, game.core_id
                                ),
                                format!("玩家: {}", p_list.join(" / ")),
                                "ESC 菜单 · F11 全屏 · 点击收回".to_string(),
                            ],
                        )
                    }
                    SessionMode::Client {
                        rollback,
                        ping_ms,
                        players,
                        ..
                    } => {
                        let seat = rollback
                            .local_seat
                            .map(|s| format!("{}P", s + 1))
                            .unwrap_or_else(|| "观战".into());
                        let dot = if *ping_ms < 30 {
                            Color32::from_rgb(80, 225, 145)
                        } else if *ping_ms < 80 {
                            Color32::from_rgb(255, 195, 70)
                        } else {
                            Color32::from_rgb(245, 95, 115)
                        };
                        let p_list: Vec<String> = players
                            .iter()
                            .map(|p| {
                                let ps = p.seat.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观".into());
                                format!("{} {}", ps, p.nickname)
                            })
                            .collect();
                        (
                            format!("{} · {}ms", seat, ping_ms),
                            dot,
                            vec![
                                format!("分机 {} · {}人 · 延迟 {}ms", seat, players.len(), ping_ms),
                                format!("游戏: {}", game.title),
                                format!(
                                    "帧率: {:.0} FPS ({:.1}ms)   核心: {}   回滚: {}",
                                    game.measured_fps, game.last_core_ms, game.core_id, rollback.rollback_count
                                ),
                                format!("玩家: {}", p_list.join(" / ")),
                                "ESC 菜单 · F11 全屏 · 点击收回".to_string(),
                            ],
                        )
                    }
                };

                let expanded = game.hud_expanded;
                let mut toggle_clicked = false;
                egui::Area::new(egui::Id::new("netplay_hud"))
                    .fixed_pos(egui::pos2(10.0, 8.0))
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        let frame = if expanded {
                            egui::Frame::NONE
                                .fill(Color32::from_rgba_unmultiplied(12, 16, 28, 195))
                                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(108, 92, 231, 170)))
                                .corner_radius(8.0)
                                .inner_margin(egui::Margin::symmetric(10, 8))
                        } else {
                            egui::Frame::NONE
                                .fill(Color32::from_rgba_unmultiplied(12, 16, 28, 145))
                                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 45)))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(8, 4))
                        };
                        let resp = frame.show(ui, |ui| {
                            if !expanded {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    ui.label(RichText::new("●").size(10.0).color(dot_color));
                                    ui.label(
                                        RichText::new(short_label)
                                            .size(12.0)
                                            .strong()
                                            .color(Color32::from_rgb(235, 242, 255)),
                                    );
                                });
                            } else {
                                ui.set_max_width(360.0);
                                for (idx, line) in detail_lines.iter().enumerate() {
                                    let (sz, col) = if idx == 0 {
                                        (13.0, dot_color)
                                    } else if idx + 1 == detail_lines.len() {
                                        (11.0, Color32::from_rgb(155, 168, 200))
                                    } else {
                                        (12.0, Color32::from_rgb(225, 234, 255))
                                    };
                                    let mut rt = RichText::new(line).size(sz).color(col);
                                    if idx == 0 {
                                        rt = rt.strong();
                                    }
                                    ui.label(rt);
                                }
                            }
                        });
                        let click_resp = ui.interact(
                            resp.response.rect,
                            egui::Id::new("netplay_hud_toggle"),
                            egui::Sense::click(),
                        );
                        if click_resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if click_resp.clicked() {
                            toggle_clicked = true;
                        }
                    });
                if toggle_clicked {
                    game.hud_expanded = !game.hud_expanded;
                }
            }
        }

        // In-game ESC Overlay Menu
        let pause_open = matches!(&self.screen, AppScreen::Playing(g) if g.pause_menu_open);
        if pause_open {
            let mut keymap_active = false;
            let mut active_core_id_copy = String::new();

            egui::Window::new("游戏菜单 (按 ESC 返回游戏)")
                .collapsible(false)
                .resizable(true)
                .default_width(740.0)
                .default_height(500.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if let AppScreen::Playing(ref mut game) = self.screen {
                        active_core_id_copy = game.core_id.clone();
                        let is_host = matches!(game.mode, SessionMode::Host { .. });
                        let is_solo = matches!(game.mode, SessionMode::Solo);

                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut game.pause_tab, PauseTab::General, "⚡ 常规");
                            if !is_solo {
                                ui.selectable_value(&mut game.pause_tab, PauseTab::Players, "👥 玩家/座位");
                            }
                            ui.selectable_value(&mut game.pause_tab, PauseTab::Cheats, "💎 金手指");
                            ui.selectable_value(&mut game.pause_tab, PauseTab::Keymap, "⌨ 改键");
                            if is_host {
                                ui.selectable_value(&mut game.pause_tab, PauseTab::SwitchGame, "🔄 热换游戏");
                            }
                        });
                        ui.separator();

                        match game.pause_tab {
                            PauseTab::General => {
                                ui.label(
                                    RichText::new(format!("{}  [{}]", game.title, game.core.core_name))
                                        .size(16.0)
                                        .strong(),
                                );
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if ui.button("▶ 继续游戏 (ESC)").clicked() {
                                        game.pause_menu_open = false;
                                    }
                                    if ui.button("🖥 切换全屏 (F11)").clicked() {
                                        want_toggle_fs = true;
                                    }
                                    if ui
                                        .button(if self.show_console { "📋 隐藏内置日志" } else { "📋 查看内置日志" })
                                        .clicked()
                                    {
                                        self.show_console = !self.show_console;
                                    }
                                    let playing_is_fav = self.config.is_favorite(&game.rom_path, "");
                                    let fav_lbl = if playing_is_fav {
                                        RichText::new("★ 已收藏").color(Color32::from_rgb(255, 210, 60))
                                    } else {
                                        RichText::new("☆ 收藏游戏")
                                    };
                                    if ui.button(fav_lbl).clicked() {
                                        want_toggle_playing_fav = true;
                                    }
                                    if is_solo || is_host {
                                        if ui.button("🔄 重置游戏 (Reset)").clicked() {
                                            game.core.reset();
                                        }
                                    }
                                });
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.label("音量:");
                                    if ui.add(egui::Slider::new(&mut self.config.volume, 0.0..=1.0)).changed() {
                                        if let Some(ref audio) = game._audio {
                                            audio.set_volume(self.config.volume);
                                        }
                                    }
                                });
                                ui.checkbox(&mut self.config.keep_aspect_ratio, "保持原始宽高比");
                                ui.checkbox(&mut self.config.pixel_sharp, "像素锐利 (Nearest)");
                                ui.checkbox(&mut game.show_hud, "显示左上角状态条");

                                ui.add_space(18.0);
                                ui.separator();
                                let exit_label = match game.mode {
                                    SessionMode::Host { .. } => "🚪 关闭房间并退出到大厅",
                                    SessionMode::Client { .. } => "🚪 离开房间并返回大厅",
                                    SessionMode::Solo => "🚪 退出游戏返回大厅",
                                };
                                let exit_btn = egui::Button::new(RichText::new(exit_label).color(Color32::WHITE))
                                    .fill(Color32::from_rgb(175, 50, 50));
                                if ui.add_sized([220.0, 34.0], exit_btn).clicked() {
                                    want_leave = true;
                                }
                            }
                            PauseTab::Players => {
                                let max_p = game.max_players.min(MAX_PLAYERS as u8);
                                match &mut game.mode {
                                    SessionMode::Host {
                                        handle,
                                        players,
                                        room_name,
                                        ..
                                    } => {
                                        let ips = if self.local_ips.is_empty() {
                                            "127.0.0.1".to_string()
                                        } else {
                                            self.local_ips.join(" / ")
                                        };
                                        ui.label(format!(
                                            "房间: {}  |  主机 IP: {}  |  端口 TCP:{} / UDP:{}",
                                            room_name, ips, handle.control_port, handle.udp_port
                                        ));
                                        ui.separator();
                                        for p in players.iter() {
                                            let seat_str = p
                                                .seat
                                                .map(|s| format!("{}P", s + 1))
                                                .unwrap_or_else(|| "观战".into());
                                            ui.label(format!(
                                                "• {} {}  —  座位: {}  ({}ms)",
                                                p.nickname,
                                                if p.is_host { "[主机]" } else { "" },
                                                seat_str,
                                                p.ping_ms
                                            ));
                                        }
                                        ui.add_space(10.0);
                                        ui.horizontal(|ui| {
                                            ui.label("切换主机座位:");
                                            for s in 0..max_p {
                                                if ui.button(format!("{}P", s + 1)).clicked() {
                                                    let _ = handle.cmd_tx.send(HostCommand::SetHostSeat(Some(s)));
                                                }
                                            }
                                            if ui.button("观战").clicked() {
                                                let _ = handle.cmd_tx.send(HostCommand::SetHostSeat(None));
                                            }
                                        });
                                    }
                                    SessionMode::Client {
                                        handle,
                                        players,
                                        room_name,
                                        ping_ms,
                                        rollback,
                                        ..
                                    } => {
                                        ui.label(format!(
                                            "已加入房间: {}  |  延迟: {}ms  |  回滚: {}",
                                            room_name, ping_ms, rollback.rollback_count
                                        ));
                                        ui.separator();
                                        for p in players.iter() {
                                            let seat_str = p
                                                .seat
                                                .map(|s| format!("{}P", s + 1))
                                                .unwrap_or_else(|| "观战".into());
                                            ui.label(format!(
                                                "• {} {}  —  座位: {}",
                                                p.nickname,
                                                if p.is_host { "[主机]" } else { "" },
                                                seat_str
                                            ));
                                        }
                                        ui.add_space(10.0);
                                        ui.horizontal(|ui| {
                                            ui.label("切换我的座位:");
                                            for s in 0..max_p {
                                                if ui.button(format!("{}P", s + 1)).clicked() {
                                                    let _ = handle.cmd_tx.send(ClientCommand::RequestSeatChange(Some(s)));
                                                }
                                            }
                                            if ui.button("观战").clicked() {
                                                let _ = handle.cmd_tx.send(ClientCommand::RequestSeatChange(None));
                                            }
                                        });
                                        ui.add_space(8.0);
                                        if ui.button("🔄 手动向主机请求画面同步校准").clicked() {
                                            let _ = handle.cmd_tx.send(ClientCommand::RequestResync(rollback.current_frame));
                                        }
                                    }
                                    SessionMode::Solo => {}
                                }
                            }
                            PauseTab::Cheats => {
                                let editable = is_solo || is_host;
                                if !editable {
                                    ui.label(
                                        RichText::new("当前为客户端模式：金手指由主机统一控制并同步，防止联机分叉。")
                                            .color(Color32::YELLOW),
                                    );
                                } else {
                                    ui.horizontal(|ui| {
                                        if ui.button("📂 导入 .cht 金手指文件").clicked() {
                                            open_cht_dialog = true;
                                        }
                                        if ui.button("💾 导出保存 .cht").clicked() {
                                            save_cht_dialog = true;
                                        }
                                    });
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut game.new_cheat_desc)
                                                .desired_width(140.0)
                                                .hint_text("名称(如 无限血)"),
                                        );
                                        ui.add(
                                            egui::TextEdit::singleline(&mut game.new_cheat_code)
                                                .desired_width(220.0)
                                                .hint_text("金手指码 (如 00FF01:99)"),
                                        );
                                        if ui.button("➕ 添加并启用").clicked() {
                                            let d = std::mem::take(&mut game.new_cheat_desc);
                                            let c = std::mem::take(&mut game.new_cheat_code);
                                            game.cheats.add_cheat(d, c, true);
                                            sync_cheats_to_core_and_net(game);
                                        }
                                    });
                                }

                                ui.separator();
                                let mut cheat_changed = false;
                                let mut remove_idx: Option<usize> = None;
                                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                    if game.cheats.entries.is_empty() {
                                        ui.label(RichText::new("暂无金手指条目，可导入 .cht 文件或手动添加。").weak());
                                    }
                                    for (idx, entry) in game.cheats.entries.iter_mut().enumerate() {
                                        ui.horizontal(|ui| {
                                            ui.add_enabled_ui(editable, |ui| {
                                                if ui.checkbox(&mut entry.enabled, &entry.desc).changed() {
                                                    cheat_changed = true;
                                                }
                                            });
                                            ui.label(RichText::new(&entry.code).monospace().weak());
                                            if editable && ui.small_button("删除").clicked() {
                                                remove_idx = Some(idx);
                                            }
                                        });
                                    }
                                });
                                if let Some(idx) = remove_idx {
                                    game.cheats.remove_cheat(idx);
                                    cheat_changed = true;
                                }
                                if cheat_changed && editable {
                                    sync_cheats_to_core_and_net(game);
                                }
                            }
                            PauseTab::Keymap => {
                                keymap_active = true;
                            }
                            PauseTab::SwitchGame => {
                                ui.label("选择新游戏后，主机将直接切换并通知房间内客户端自动拉取同步：");
                                ui.horizontal(|ui| {
                                    ui.label("搜索:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.switch_game_search)
                                            .desired_width(170.0)
                                            .hint_text("过滤游戏名..."),
                                    );
                                    let mut subs = vec!["全部".to_string()];
                                    for g in &self.local_games {
                                        if !subs.contains(&g.subdir) {
                                            subs.push(g.subdir.clone());
                                        }
                                    }
                                    egui::ComboBox::from_id_salt("switch_subdir")
                                        .selected_text(&self.switch_game_subdir)
                                        .show_ui(ui, |ui| {
                                            for s in &subs {
                                                ui.selectable_value(&mut self.switch_game_subdir, s.clone(), s);
                                            }
                                        });
                                });
                                ui.separator();
                                let q = self.switch_game_search.to_lowercase();
                                let sw_mode = self.config.name_display_mode;
                                let mut grouped_sw: BTreeMap<String, Vec<usize>> = BTreeMap::new();
                                for (i, g) in self.local_games.iter().enumerate() {
                                    if self.switch_game_subdir != "全部" && g.subdir != self.switch_game_subdir {
                                        continue;
                                    }
                                    if !g.matches_search(&q) {
                                        continue;
                                    }
                                    grouped_sw.entry(g.folder_path.clone()).or_default().push(i);
                                }
                                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                                    for (folder, indices) in &grouped_sw {
                                        egui::CollapsingHeader::new(format!("📁 {} ({})", folder, indices.len()))
                                            .id_salt(format!("sw_grp_{}", folder))
                                            .default_open(!q.is_empty() || grouped_sw.len() <= 2)
                                            .show(ui, |ui| {
                                                for &i in indices {
                                                    let g = &self.local_games[i];
                                                    ui.horizontal(|ui| {
                                                        ui.label(g.display_name(sw_mode));
                                                        if ui.small_button("切换").clicked() {
                                                            switch_game_req = Some((
                                                                g.path.clone(),
                                                                g.recommended_core.clone(),
                                                            ));
                                                        }
                                                    });
                                                }
                                            });
                                    }
                                });
                            }
                        }
                    }

                    if keymap_active {
                        self.ui_keymap_panel(ui, Some(&active_core_id_copy));
                    }
                });
        }

        if open_cht_dialog {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("RetroArch Cheat", &["cht", "txt"])
                .pick_file()
            {
                let toast_res = if let AppScreen::Playing(ref mut game) = self.screen {
                    match game.cheats.load_cht_file(&path) {
                        Ok(()) => {
                            sync_cheats_to_core_and_net(game);
                            Some((format!("已导入 {} 条金手指", game.cheats.entries.len()), false))
                        }
                        Err(e) => Some((format!("导入金手指失败: {}", e), true)),
                    }
                } else {
                    None
                };
                if let Some((msg, is_err)) = toast_res {
                    self.push_toast(msg, is_err);
                }
            }
        }
        if save_cht_dialog {
            let save_info = if let AppScreen::Playing(ref game) = self.screen {
                let default_name = format!("{}.cht", game.title);
                rfd::FileDialog::new()
                    .set_directory(&self.paths.cheats)
                    .set_file_name(&default_name)
                    .save_file()
                    .map(|path| match game.cheats.save_cht_file(&path) {
                        Ok(()) => (format!("金手指已保存: {}", path.display()), false),
                        Err(e) => (format!("保存金手指失败: {}", e), true),
                    })
            } else {
                None
            };
            if let Some((msg, is_err)) = save_info {
                self.push_toast(msg, is_err);
            }
        }
        if want_toggle_playing_fav {
            let info = if let AppScreen::Playing(ref game) = self.screen {
                Some((game.rom_path.clone(), game.title.clone(), game.core_id.clone()))
            } else {
                None
            };
            if let Some((rom_path, title, core_id)) = info {
                let rel = self.rel_path_for_rom(&rom_path);
                let now_fav = self
                    .config
                    .toggle_favorite(&rom_path, rel, title.clone(), core_id);
                self.save_config();
                self.push_toast(
                    if now_fav {
                        format!("⭐ 已收藏: {}", title)
                    } else {
                        format!("已取消收藏: {}", title)
                    },
                    false,
                );
            }
        }
        if want_toggle_fs {
            self.toggle_fullscreen(ctx);
        }
        if let Some((rom_path, core_id)) = switch_game_req {
            self.host_switch_game(rom_path, core_id);
        } else if want_leave {
            self.leave_current_game("主动退出");
        }
    }

    fn render_playing_stream(&mut self, ctx: &egui::Context) {
        let mut want_leave = false;
        let mut want_toggle_fs = false;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::BLACK))
            .show(ctx, |ui| {
                if let AppScreen::PlayingStream(ref st) = self.screen {
                    let avail = ui.available_size();
                    if let Some(ref tex) = st.texture {
                        let aspect = if self.config.keep_aspect_ratio {
                            st.aspect_ratio.clamp(0.4, 3.0)
                        } else {
                            (avail.x / avail.y.max(1.0)).max(0.1)
                        };
                        let mut draw_w = avail.x;
                        let mut draw_h = draw_w / aspect;
                        if draw_h > avail.y {
                            draw_h = avail.y;
                            draw_w = draw_h * aspect;
                        }
                        let pos = ui.min_rect().center() - Vec2::new(draw_w * 0.5, draw_h * 0.5);
                        let rect = egui::Rect::from_min_size(pos, Vec2::new(draw_w, draw_h));
                        ui.painter().image(
                            tex.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new("⚡ 极速串流已连接，正在等待主机首帧画面...")
                                    .color(Color32::from_rgb(120, 225, 255)),
                            );
                        });
                    }
                }
            });

        if let AppScreen::PlayingStream(ref mut st) = self.screen {
            if st.show_hud && !st.pause_menu_open {
                let seat = st
                    .local_seat
                    .map(|s| format!("{}P", s + 1))
                    .unwrap_or_else(|| "观战".into());
                let dot_color = if st.ping_ms < 30 {
                    Color32::from_rgb(80, 225, 145)
                } else if st.ping_ms < 80 {
                    Color32::from_rgb(255, 195, 70)
                } else {
                    Color32::from_rgb(245, 95, 115)
                };
                let p_list: Vec<String> = st
                    .players
                    .iter()
                    .map(|p| {
                        let ps = p.seat.map(|x| format!("{}P", x + 1)).unwrap_or_else(|| "观".into());
                        format!("{} {}", ps, p.nickname)
                    })
                    .collect();
                let short_label = format!("⚡{} · {}ms", seat, st.ping_ms);
                let detail_lines = vec![
                    format!(
                        "⚡极速串流 {} · {}人 · 延迟 {}ms",
                        seat,
                        st.players.len(),
                        st.ping_ms
                    ),
                    format!("游戏: {}  (主机: {})", st.title, st.host_name),
                    format!("接收: {:.0} FPS   码率: {} kbps", st.measured_fps, st.measured_kbps),
                    format!("玩家: {}", p_list.join(" / ")),
                    "ESC 菜单 · F11 全屏 · 点击收回".to_string(),
                ];

                let expanded = st.hud_expanded;
                let mut toggle_clicked = false;
                egui::Area::new(egui::Id::new("stream_netplay_hud"))
                    .fixed_pos(egui::pos2(10.0, 8.0))
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        let frame = if expanded {
                            egui::Frame::NONE
                                .fill(Color32::from_rgba_unmultiplied(12, 16, 28, 195))
                                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(108, 92, 231, 170)))
                                .corner_radius(8.0)
                                .inner_margin(egui::Margin::symmetric(10, 8))
                        } else {
                            egui::Frame::NONE
                                .fill(Color32::from_rgba_unmultiplied(12, 16, 28, 145))
                                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 45)))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(8, 4))
                        };
                        let resp = frame.show(ui, |ui| {
                            if !expanded {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    ui.label(RichText::new("●").size(10.0).color(dot_color));
                                    ui.label(
                                        RichText::new(&short_label)
                                            .size(12.0)
                                            .strong()
                                            .color(Color32::from_rgb(235, 242, 255)),
                                    );
                                });
                            } else {
                                ui.set_max_width(360.0);
                                for (idx, line) in detail_lines.iter().enumerate() {
                                    let (sz, col) = if idx == 0 {
                                        (13.0, dot_color)
                                    } else if idx + 1 == detail_lines.len() {
                                        (11.0, Color32::from_rgb(155, 168, 200))
                                    } else {
                                        (12.0, Color32::from_rgb(225, 234, 255))
                                    };
                                    let mut rt = RichText::new(line).size(sz).color(col);
                                    if idx == 0 {
                                        rt = rt.strong();
                                    }
                                    ui.label(rt);
                                }
                            }
                        });
                        let click_resp = ui.interact(
                            resp.response.rect,
                            egui::Id::new("stream_netplay_hud_toggle"),
                            egui::Sense::click(),
                        );
                        if click_resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if click_resp.clicked() {
                            toggle_clicked = true;
                        }
                    });
                if toggle_clicked {
                    st.hud_expanded = !st.hud_expanded;
                }
            }
        }

        let pause_open = matches!(&self.screen, AppScreen::PlayingStream(st) if st.pause_menu_open);
        if pause_open {
            let mut keymap_active = false;
            let mut active_core_id_copy = String::new();
            egui::Window::new("⚡ 极速串流菜单 (按 ESC 返回游戏)")
                .collapsible(false)
                .resizable(true)
                .default_width(680.0)
                .default_height(440.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if let AppScreen::PlayingStream(ref mut st) = self.screen {
                        active_core_id_copy = st.core_id.clone();
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut st.pause_tab, PauseTab::General, "⚡ 常规");
                            ui.selectable_value(&mut st.pause_tab, PauseTab::Players, "👥 玩家/座位");
                            ui.selectable_value(&mut st.pause_tab, PauseTab::Keymap, "⌨ 改键");
                        });
                        ui.separator();

                        match st.pause_tab {
                            PauseTab::General => {
                                ui.label(
                                    RichText::new(format!("{}  (房间: {})", st.title, st.room_name))
                                        .size(16.0)
                                        .strong(),
                                );
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if ui.button("▶ 继续游戏 (ESC)").clicked() {
                                        st.pause_menu_open = false;
                                    }
                                    if ui.button("🖥 切换全屏 (F11)").clicked() {
                                        want_toggle_fs = true;
                                    }
                                    if ui.button("🔄 刷新关键帧").clicked() {
                                        let _ = st.handle.cmd_tx.send(ClientCommand::RequestResync(0));
                                    }
                                    if ui
                                        .button(RichText::new("🚪 退出房间").color(Color32::from_rgb(255, 110, 110)))
                                        .clicked()
                                    {
                                        want_leave = true;
                                    }
                                });
                                ui.add_space(10.0);
                                if ui
                                    .add(egui::Slider::new(&mut self.config.volume, 0.0..=1.0).text("音量"))
                                    .changed()
                                {
                                    if let Some(ref audio) = st._audio {
                                        audio.set_volume(self.config.volume);
                                    }
                                }
                                ui.checkbox(&mut self.config.keep_aspect_ratio, "保持原始宽高比");
                                ui.checkbox(&mut self.config.pixel_sharp, "像素锐利渲染");
                                ui.checkbox(&mut st.show_hud, "显示左上角状态徽章");
                            }
                            PauseTab::Players => {
                                ui.label("切换控制座位（即刻生效）：");
                                ui.horizontal(|ui| {
                                    for s in 0..st.max_players.min(MAX_PLAYERS as u8) {
                                        let selected = st.local_seat == Some(s as usize);
                                        if ui.selectable_label(selected, format!("{}P", s + 1)).clicked() {
                                            let _ = st.handle.cmd_tx.send(ClientCommand::RequestSeatChange(Some(s)));
                                        }
                                    }
                                    if ui.selectable_label(st.local_seat.is_none(), "👁 观战").clicked() {
                                        let _ = st.handle.cmd_tx.send(ClientCommand::RequestSeatChange(None));
                                    }
                                });
                                ui.separator();
                                for p in &st.players {
                                    let ps = p.seat.map(|s| format!("{}P", s + 1)).unwrap_or_else(|| "观战".into());
                                    ui.label(format!(
                                        "{}  |  {}  {}",
                                        ps,
                                        p.nickname,
                                        if p.is_host { "(主机)" } else { "" }
                                    ));
                                }
                            }
                            PauseTab::Keymap => {
                                keymap_active = true;
                            }
                            _ => {
                                st.pause_tab = PauseTab::General;
                            }
                        }
                    }
                    if keymap_active {
                        self.ui_keymap_panel(ui, Some(active_core_id_copy.as_str()));
                    }
                });
        }

        if want_toggle_fs {
            self.toggle_fullscreen(ctx);
        }
        if want_leave {
            self.leave_current_game("主动退出");
        }
    }

    fn render_toasts(&self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::new("toast_overlay"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-14.0, -14.0])
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    for t in &self.toasts {
                        let bg = if t.is_error {
                            Color32::from_rgba_unmultiplied(150, 35, 35, 230)
                        } else {
                            Color32::from_rgba_unmultiplied(25, 35, 50, 225)
                        };
                        egui::Frame::NONE
                            .fill(bg)
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.label(RichText::new(&t.text).color(Color32::WHITE).size(13.5));
                            });
                        ui.add_space(4.0);
                    }
                });
            });
    }
}

fn sync_cheats_to_core_and_net(game: &mut ActiveGame) {
    game.core.apply_cheats(&game.cheats.to_libretro_list());
    if let SessionMode::Host {
        handle, rollback, ..
    } = &game.mode
    {
        let _ = handle.cmd_tx.send(HostCommand::BroadcastCheats {
            apply_at_frame: rollback.current_frame,
            cheats: game.cheats.entries.clone(),
        });
    }
}

fn configure_visuals(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.window_corner_radius = 8.0.into();
    visuals.panel_fill = Color32::from_rgb(18, 20, 26);
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
}

fn open_folder(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

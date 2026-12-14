use crate::input::keymap::KeymapStore;
use crate::net::protocol::NetplayMode;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_DISCOVERY_PORT: u16 = 45678;
pub const DEFAULT_CONTROL_PORT: u16 = 45679;
pub const DEFAULT_NETPLAY_UDP_PORT: u16 = 45680;
pub const MAX_RECENT_GAMES: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameRecord {
    pub rom_path: String,
    pub rel_path: String,
    pub title: String,
    pub core_id: String,
    #[serde(default)]
    pub last_played_ts: u64,
    #[serde(default)]
    pub play_count: u32,
}

impl GameRecord {
    pub fn matches_game(&self, rom_path: &Path, rel_path: &str) -> bool {
        if !self.rel_path.is_empty() && !rel_path.is_empty() && self.rel_path == rel_path {
            return true;
        }
        Path::new(&self.rom_path) == rom_path
    }

    pub fn resolve_existing_path(&self, roms_dir: &Path) -> Option<PathBuf> {
        let abs = PathBuf::from(&self.rom_path);
        if abs.is_file() {
            return Some(abs);
        }
        if !self.rel_path.is_empty() {
            let mut joined = roms_dir.to_path_buf();
            for seg in self.rel_path.replace('\\', "/").split('/') {
                if !seg.is_empty() && seg != "." && seg != ".." {
                    joined.push(seg);
                }
            }
            if joined.is_file() {
                return Some(joined);
            }
        }
        None
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GameNameDisplayMode {
    #[default]
    Both,
    GameNameOnly,
    FileNameOnly,
}

impl GameNameDisplayMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Both => "游戏名 + 文件名",
            Self::GameNameOnly => "仅显示游戏名",
            Self::FileNameOnly => "仅显示文件名",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub nickname: String,
    pub room_name: String,
    pub discovery_port: u16,
    pub control_port: u16,
    pub netplay_udp_port: u16,
    pub input_delay_frames: u8,
    pub max_rollback_frames: u8,
    #[serde(default)]
    pub netplay_mode: NetplayMode,
    pub volume: f32,
    pub keep_aspect_ratio: bool,
    pub pixel_sharp: bool,
    pub auto_follow_host_game: bool,
    pub last_direct_ip: String,
    #[serde(default)]
    pub custom_rom_dir: Option<String>,
    #[serde(default)]
    pub name_display_mode: GameNameDisplayMode,
    #[serde(default)]
    pub favorites: Vec<GameRecord>,
    #[serde(default)]
    pub recent_games: Vec<GameRecord>,
    pub keymaps: KeymapStore,
}

impl Default for AppConfig {
    fn default() -> Self {
        let host = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "Player".to_string());
        Self {
            nickname: host.clone(),
            room_name: format!("{} 的游戏房", host),
            discovery_port: DEFAULT_DISCOVERY_PORT,
            control_port: DEFAULT_CONTROL_PORT,
            netplay_udp_port: DEFAULT_NETPLAY_UDP_PORT,
            input_delay_frames: 1,
            max_rollback_frames: 8,
            netplay_mode: NetplayMode::Stream,
            volume: 0.85,
            keep_aspect_ratio: true,
            pixel_sharp: true,
            auto_follow_host_game: true,
            last_direct_ip: "127.0.0.1".to_string(),
            custom_rom_dir: None,
            name_display_mode: GameNameDisplayMode::Both,
            favorites: Vec::new(),
            recent_games: Vec::new(),
            keymaps: KeymapStore::default(),
        }
    }
}

impl AppConfig {
    /// Returns the user-selected ROM folder if it exists on this PC,
    /// otherwise cleanly falls back to the local `runtime/roms` beside the exe.
    pub fn effective_roms_dir(&self, paths: &RuntimePaths) -> PathBuf {
        if let Some(ref custom) = self.custom_rom_dir {
            let p = PathBuf::from(custom);
            if p.is_dir() {
                return p;
            }
        }
        paths.roms.clone()
    }

    pub fn is_favorite(&self, rom_path: &Path, rel_path: &str) -> bool {
        self.favorites
            .iter()
            .any(|r| r.matches_game(rom_path, rel_path))
    }

    /// Toggles favorite status and returns the new favorite state (`true` = now favorited).
    pub fn toggle_favorite(
        &mut self,
        rom_path: &Path,
        rel_path: String,
        title: String,
        core_id: String,
    ) -> bool {
        if let Some(pos) = self
            .favorites
            .iter()
            .position(|r| r.matches_game(rom_path, &rel_path))
        {
            self.favorites.remove(pos);
            false
        } else {
            self.favorites.insert(
                0,
                GameRecord {
                    rom_path: rom_path.to_string_lossy().to_string(),
                    rel_path,
                    title,
                    core_id,
                    last_played_ts: unix_now_secs(),
                    play_count: 0,
                },
            );
            true
        }
    }

    /// Records a game launch at the top of `recent_games` (deduplicated, capped at MAX_RECENT_GAMES).
    pub fn record_recent_play(
        &mut self,
        rom_path: &Path,
        rel_path: String,
        title: String,
        core_id: String,
    ) {
        let now = unix_now_secs();
        let prev_count = if let Some(pos) = self
            .recent_games
            .iter()
            .position(|r| r.matches_game(rom_path, &rel_path))
        {
            self.recent_games.remove(pos).play_count
        } else {
            0
        };

        self.recent_games.insert(
            0,
            GameRecord {
                rom_path: rom_path.to_string_lossy().to_string(),
                rel_path: rel_path.clone(),
                title: title.clone(),
                core_id: core_id.clone(),
                last_played_ts: now,
                play_count: prev_count.saturating_add(1),
            },
        );
        self.recent_games.truncate(MAX_RECENT_GAMES);

        // Also update core_id/timestamp if the game is in favorites
        if let Some(fav) = self
            .favorites
            .iter_mut()
            .find(|r| r.matches_game(rom_path, &rel_path))
        {
            fav.core_id = core_id;
            fav.last_played_ts = now;
            fav.play_count = prev_count.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_and_recent_games_work() {
        let mut cfg = AppConfig::default();
        let p1 = Path::new(r"C:\roms\arcade\dino.zip");
        let p2 = Path::new(r"C:\roms\arcade\kov.zip");

        assert!(!cfg.is_favorite(p1, "arcade/dino.zip"));
        assert!(cfg.toggle_favorite(p1, "arcade/dino.zip".into(), "恐龙快打".into(), "fbneo".into()));
        assert!(cfg.is_favorite(p1, "arcade/dino.zip"));

        cfg.record_recent_play(p1, "arcade/dino.zip".into(), "恐龙快打".into(), "fbneo".into());
        cfg.record_recent_play(p2, "arcade/kov.zip".into(), "三国战纪".into(), "fbneo".into());
        cfg.record_recent_play(p1, "arcade/dino.zip".into(), "恐龙快打".into(), "fbneo".into());

        assert_eq!(cfg.recent_games.len(), 2);
        assert_eq!(cfg.recent_games[0].rel_path, "arcade/dino.zip");
        assert_eq!(cfg.recent_games[0].play_count, 2);
        assert_eq!(cfg.recent_games[1].rel_path, "arcade/kov.zip");

        assert!(!cfg.toggle_favorite(p1, "arcade/dino.zip".into(), "恐龙快打".into(), "fbneo".into()));
        assert!(!cfg.is_favorite(p1, "arcade/dino.zip"));
    }
}

#[derive(Debug, Clone)]
pub struct RuntimePaths {
    pub root: PathBuf,
    pub cores: PathBuf,
    pub system: PathBuf,
    pub roms: PathBuf,
    pub cheats: PathBuf,
    pub saves: PathBuf,
    pub config_file: PathBuf,
}

impl RuntimePaths {
    pub fn discover() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));

        // macOS `.app` bundle layout:
        //   LanRetro.app/Contents/MacOS/lanretro
        //   LanRetro.app/Contents/Resources/cores/*.dylib (bundled read-only cores)
        //   User writable data -> beside .app `runtime/` if present, else `~/Documents/LanRetro/`
        #[cfg(target_os = "macos")]
        if let Some(ref dir) = exe_dir {
            if dir.file_name().and_then(|s| s.to_str()) == Some("MacOS") {
                if let Some(contents_dir) = dir.parent() {
                    let res_cores = contents_dir.join("Resources").join("cores");
                    if res_cores.is_dir() {
                        let beside_app = contents_dir
                            .parent()
                            .and_then(|app_dir| app_dir.parent())
                            .map(|parent| parent.join("runtime"));
                        let data_root = if let Some(b) = beside_app.filter(|p| p.is_dir()) {
                            b
                        } else if let Ok(home) = std::env::var("HOME") {
                            PathBuf::from(home).join("Documents").join("LanRetro")
                        } else {
                            PathBuf::from("runtime")
                        };
                        let paths = Self {
                            cores: res_cores,
                            system: data_root.join("system"),
                            roms: data_root.join("roms"),
                            cheats: data_root.join("cheats"),
                            saves: data_root.join("saves"),
                            config_file: data_root.join("saves").join("config.json"),
                            root: data_root,
                        };
                        let _ = paths.ensure_dirs();
                        return paths;
                    }
                }
            }
        }

        let root = if let Some(ref dir) = exe_dir {
            let beside_exe = dir.join("runtime");
            if beside_exe.exists() {
                beside_exe
            } else if dir.join("cores").exists() {
                dir.clone()
            } else {
                let cwd_runtime = std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join("runtime");
                if cwd_runtime.exists() {
                    cwd_runtime
                } else {
                    beside_exe
                }
            }
        } else {
            PathBuf::from("runtime")
        };

        let paths = Self {
            cores: root.join("cores"),
            system: root.join("system"),
            roms: root.join("roms"),
            cheats: root.join("cheats"),
            saves: root.join("saves"),
            config_file: root.join("saves").join("config.json"),
            root,
        };
        let _ = paths.ensure_dirs();
        paths
    }

    pub fn from_root(root: PathBuf) -> Self {
        let paths = Self {
            cores: root.join("cores"),
            system: root.join("system"),
            roms: root.join("roms"),
            cheats: root.join("cheats"),
            saves: root.join("saves"),
            config_file: root.join("saves").join("config.json"),
            root,
        };
        let _ = paths.ensure_dirs();
        paths
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.root,
            &self.cores,
            &self.system,
            &self.roms,
            &self.cheats,
            &self.saves,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        for sub in ["arcade", "nes", "snes", "gba", "gb", "md", "pce", "psx"] {
            std::fs::create_dir_all(self.roms.join(sub))?;
        }
        Ok(())
    }

    pub fn load_config(&self) -> AppConfig {
        if let Ok(text) = std::fs::read_to_string(&self.config_file) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&text) {
                return cfg;
            }
        }
        AppConfig::default()
    }

    pub fn save_config(&self, cfg: &AppConfig) -> Result<()> {
        if let Some(parent) = self.config_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(cfg)?;
        std::fs::write(&self.config_file, text)?;
        Ok(())
    }

    pub fn relative_rom_path(&self, full_path: &Path) -> Option<String> {
        full_path
            .strip_prefix(&self.roms)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
    }
}

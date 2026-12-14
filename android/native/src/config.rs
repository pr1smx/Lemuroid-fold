use crate::net::protocol::NetplayMode;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_DISCOVERY_PORT: u16 = 45678;
pub const DEFAULT_CONTROL_PORT: u16 = 45679;
pub const DEFAULT_NETPLAY_UDP_PORT: u16 = 45680;
pub const MAX_RECENT_GAMES: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GameNameDisplayMode {
    #[default]
    Both,
    GameNameOnly,
    FileNameOnly,
}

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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AndroidAppConfig {
    pub nickname: String,
    pub room_name: String,
    #[serde(default)]
    pub custom_rom_dir: Option<String>,
    #[serde(default)]
    pub name_display_mode: GameNameDisplayMode,
    #[serde(default)]
    pub netplay_mode: NetplayMode,
    #[serde(default)]
    pub favorites: Vec<GameRecord>,
    #[serde(default)]
    pub recent_games: Vec<GameRecord>,
}

impl Default for AndroidAppConfig {
    fn default() -> Self {
        Self {
            nickname: "Android玩家".to_string(),
            room_name: "手机街机房".to_string(),
            custom_rom_dir: None,
            name_display_mode: GameNameDisplayMode::Both,
            netplay_mode: NetplayMode::Stream,
            favorites: Vec::new(),
            recent_games: Vec::new(),
        }
    }
}

impl AndroidAppConfig {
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
        self.favorites.iter().any(|r| r.matches_game(rom_path, rel_path))
    }

    pub fn toggle_favorite(&mut self, rom_path: &Path, rel_path: String, title: String, core_id: String) -> bool {
        if let Some(pos) = self.favorites.iter().position(|r| r.matches_game(rom_path, &rel_path)) {
            self.favorites.remove(pos);
            false
        } else {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            self.favorites.insert(0, GameRecord {
                rom_path: rom_path.to_string_lossy().to_string(),
                rel_path,
                title,
                core_id,
                last_played_ts: now,
                play_count: 0,
            });
            true
        }
    }

    pub fn record_recent_play(&mut self, rom_path: &Path, rel_path: String, title: String, core_id: String) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let prev = if let Some(pos) = self.recent_games.iter().position(|r| r.matches_game(rom_path, &rel_path)) {
            self.recent_games.remove(pos).play_count
        } else {
            0
        };
        self.recent_games.insert(0, GameRecord {
            rom_path: rom_path.to_string_lossy().to_string(),
            rel_path,
            title,
            core_id,
            last_played_ts: now,
            play_count: prev.saturating_add(1),
        });
        self.recent_games.truncate(MAX_RECENT_GAMES);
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
    pub fn new(cores_dir: PathBuf, data_root: PathBuf) -> Self {
        let paths = Self {
            cores: cores_dir,
            system: data_root.join("system"),
            roms: data_root.join("roms"),
            cheats: data_root.join("cheats"),
            saves: data_root.join("saves"),
            config_file: data_root.join("saves").join("config.json"),
            root: data_root,
        };
        let _ = paths.ensure_dirs();
        paths
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [&self.root, &self.system, &self.roms, &self.cheats, &self.saves] {
            std::fs::create_dir_all(dir)?;
        }
        for sub in ["arcade", "nes", "snes", "gba", "gb", "md", "pce", "psx"] {
            std::fs::create_dir_all(self.roms.join(sub))?;
        }
        Ok(())
    }

    pub fn load_config(&self, default_nick: &str) -> AndroidAppConfig {
        if let Ok(text) = std::fs::read_to_string(&self.config_file) {
            if let Ok(cfg) = serde_json::from_str::<AndroidAppConfig>(&text) {
                return cfg;
            }
        }
        let mut cfg = AndroidAppConfig::default();
        if !default_nick.trim().is_empty() {
            cfg.nickname = default_nick.trim().to_string();
            cfg.room_name = format!("{} 的手机房", cfg.nickname);
        }
        cfg
    }

    pub fn save_config(&self, cfg: &AndroidAppConfig) -> Result<()> {
        if let Some(p) = self.config_file.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&self.config_file, serde_json::to_string_pretty(cfg)?)?;
        Ok(())
    }

    pub fn relative_rom_path(&self, full_path: &Path) -> Option<String> {
        full_path
            .strip_prefix(&self.roms)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
    }
}

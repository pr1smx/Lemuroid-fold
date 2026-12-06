use crate::config::GameNameDisplayMode;
use crate::libretro::names::NameResolver;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreCategory {
    Arcade,
    Console,
    Handheld,
}

impl CoreCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Arcade => "街机",
            Self::Console => "家用机",
            Self::Handheld => "掌机",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoreDescriptor {
    pub id: &'static str,
    pub display_name: &'static str,
    pub category: CoreCategory,
    pub rom_subdir: &'static str,
    pub extensions: &'static [&'static str],
    pub max_players: u8,
    pub notes: &'static str,
}

pub const BUILTIN_CORES: &[CoreDescriptor] = &[
    // --- Arcade ---
    CoreDescriptor {
        id: "fbneo",
        display_name: "FinalBurn Neo (街机主力: CPS/NeoGeo/PGM)",
        category: CoreCategory::Arcade,
        rom_subdir: "arcade",
        extensions: &["zip", "7z"],
        max_players: 4,
        notes: "拳皇/合金弹头/三国战纪/西游/街霸/恐龙快打，联机回滚最稳",
    },
    CoreDescriptor {
        id: "fbalpha2012",
        display_name: "FB Alpha 2012 (经典街机兼容)",
        category: CoreCategory::Arcade,
        rom_subdir: "arcade",
        extensions: &["zip", "7z"],
        max_players: 4,
        notes: "兼容老版本 FBA 街机包",
    },
    CoreDescriptor {
        id: "mame2003_plus",
        display_name: "MAME 2003-Plus (老街机全集)",
        category: CoreCategory::Arcade,
        rom_subdir: "arcade",
        extensions: &["zip", "7z"],
        max_players: 4,
        notes: "速度快、确定性高，补齐大量老街机",
    },
    CoreDescriptor {
        id: "mame2010",
        display_name: "MAME 2010 (中世代街机)",
        category: CoreCategory::Arcade,
        rom_subdir: "arcade",
        extensions: &["zip", "7z"],
        max_players: 4,
        notes: "MAME 0.139 街机兼容",
    },
    CoreDescriptor {
        id: "mame",
        display_name: "MAME Current (全量街机兜底)",
        category: CoreCategory::Arcade,
        rom_subdir: "arcade",
        extensions: &["zip", "7z", "chd"],
        max_players: 4,
        notes: "覆盖最新 MAME 街机驱动",
    },
    // --- Consoles ---
    CoreDescriptor {
        id: "fceumm",
        display_name: "FCEUmm (FC / 红白机 / NES)",
        category: CoreCategory::Console,
        rom_subdir: "nes",
        extensions: &["nes", "fds", "unf", "unif"],
        max_players: 4,
        notes: "魂斗罗/双截龙/松鼠大作战/热血系列",
    },
    CoreDescriptor {
        id: "nestopia",
        display_name: "Nestopia UE (FC / NES 高精度)",
        category: CoreCategory::Console,
        rom_subdir: "nes",
        extensions: &["nes", "fds"],
        max_players: 4,
        notes: "FC 备选核心",
    },
    CoreDescriptor {
        id: "snes9x",
        display_name: "Snes9x (SFC / 超任 / SNES)",
        category: CoreCategory::Console,
        rom_subdir: "snes",
        extensions: &["sfc", "smc", "fig", "swc"],
        max_players: 4,
        notes: "超级马里奥世界/幽游白书/忍者神龟",
    },
    CoreDescriptor {
        id: "genesis_plus_gx",
        display_name: "Genesis Plus GX (MD / 世嘉五代 / GG / SMS)",
        category: CoreCategory::Console,
        rom_subdir: "md",
        extensions: &["md", "gen", "smd", "bin", "sms", "gg", "cue", "chd"],
        max_players: 4,
        notes: "怒之铁拳/战斧/幽游白书魔强统一战",
    },
    CoreDescriptor {
        id: "picodrive",
        display_name: "PicoDrive (MD / Sega 32X)",
        category: CoreCategory::Console,
        rom_subdir: "md",
        extensions: &["32x", "md", "gen", "smd", "bin"],
        max_players: 2,
        notes: "支持 Sega 32X 与 MD",
    },
    CoreDescriptor {
        id: "mednafen_pce_fast",
        display_name: "Beetle PCE Fast (PC Engine)",
        category: CoreCategory::Console,
        rom_subdir: "pce",
        extensions: &["pce", "cue", "ccd", "chd"],
        max_players: 4,
        notes: "炸弹人/恶魔城血之轮回",
    },
    CoreDescriptor {
        id: "pcsx_rearmed",
        display_name: "PCSX ReARMed (PlayStation 1 极速版)",
        category: CoreCategory::Console,
        rom_subdir: "psx",
        extensions: &["chd", "pbp", "cue", "bin", "iso", "img", "m3u"],
        max_players: 4,
        notes: "软渲染速度快，适合局域网联机",
    },
    CoreDescriptor {
        id: "mednafen_psx",
        display_name: "Beetle PSX (PlayStation 1 高精度)",
        category: CoreCategory::Console,
        rom_subdir: "psx",
        extensions: &["chd", "pbp", "cue", "m3u"],
        max_players: 4,
        notes: "PS1 备选高精度核心",
    },
    CoreDescriptor {
        id: "stella",
        display_name: "Stella (Atari 2600)",
        category: CoreCategory::Console,
        rom_subdir: "arcade",
        extensions: &["a26"],
        max_players: 2,
        notes: "经典雅达利 2600",
    },
    // --- Handhelds ---
    CoreDescriptor {
        id: "mgba",
        display_name: "mGBA (GBA / GB / GBC)",
        category: CoreCategory::Handheld,
        rom_subdir: "gba",
        extensions: &["gba", "gb", "gbc"],
        max_players: 2,
        notes: "宝可梦/洛克人/星之卡比",
    },
    CoreDescriptor {
        id: "gambatte",
        display_name: "Gambatte (GB / GBC)",
        category: CoreCategory::Handheld,
        rom_subdir: "gb",
        extensions: &["gb", "gbc"],
        max_players: 2,
        notes: "高精度 Game Boy 核心",
    },
    CoreDescriptor {
        id: "mednafen_ngp",
        display_name: "Beetle NeoPop (NeoGeo Pocket)",
        category: CoreCategory::Handheld,
        rom_subdir: "gb",
        extensions: &["ngp", "ngc"],
        max_players: 2,
        notes: "SNK 掌机",
    },
    CoreDescriptor {
        id: "mednafen_wswan",
        display_name: "Beetle WonderSwan",
        category: CoreCategory::Handheld,
        rom_subdir: "gb",
        extensions: &["ws", "wsc"],
        max_players: 2,
        notes: "万代 WonderSwan",
    },
    CoreDescriptor {
        id: "melonds",
        display_name: "melonDS (Nintendo DS)",
        category: CoreCategory::Handheld,
        rom_subdir: "gba",
        extensions: &["nds"],
        max_players: 2,
        notes: "NDS 软渲染核心",
    },
];

pub fn core_library_ext() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "dll"
    }
    #[cfg(target_os = "macos")]
    {
        "dylib"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "so"
    }
}

pub fn core_library_filename(core_id: &str) -> String {
    format!("{}_libretro.{}", core_id, core_library_ext())
}

pub fn core_library_path(cores_dir: &Path, core_id: &str) -> PathBuf {
    cores_dir.join(core_library_filename(core_id))
}

pub fn find_descriptor(core_id: &str) -> Option<&'static CoreDescriptor> {
    BUILTIN_CORES.iter().find(|c| c.id == core_id)
}

#[derive(Debug, Clone)]
pub struct InstalledCore {
    pub id: String,
    pub display_name: String,
    pub category: CoreCategory,
    pub path: PathBuf,
    pub max_players: u8,
}

pub fn scan_installed_cores(cores_dir: &Path) -> Vec<InstalledCore> {
    let ext = core_library_ext();
    let suffix = format!("_libretro.{}", ext);
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // First keep builtin order
    for desc in BUILTIN_CORES {
        let p = core_library_path(cores_dir, desc.id);
        if p.exists() {
            seen.insert(desc.id.to_string());
            found.push(InstalledCore {
                id: desc.id.to_string(),
                display_name: desc.display_name.to_string(),
                category: desc.category,
                path: p,
                max_players: desc.max_players,
            });
        }
    }

    // Also pick up any extra custom *_libretro.dll placed by the user!
    if let Ok(entries) = std::fs::read_dir(cores_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if let Some(id) = name.strip_suffix(&suffix) {
                    if !seen.contains(id) {
                        seen.insert(id.to_string());
                        found.push(InstalledCore {
                            id: id.to_string(),
                            display_name: format!("{} (自定义核心)", id),
                            category: CoreCategory::Arcade,
                            path,
                            max_players: 4,
                        });
                    }
                }
            }
        }
    }
    found
}

/// Known arcade BIOS archives that should not be listed as playable games by themselves
const KNOWN_BIOS_NAMES: &[&str] = &[
    "neogeo",
    "pgm",
    "skns",
    "decocass",
    "isgsm",
    "midssio",
    "namcoc69",
    "namcoc70",
    "namcoc75",
    "neocdz",
    "qsound",
    "qsound_hle",
    "ym2608",
    "coleco",
    "bubsys",
    "channelf",
    "cchip",
    "cpzn1",
    "cpzn2",
    "taitofx1",
    "tps",
    "zn1",
    "zn2",
    "naomi",
    "awbios",
    "hikaru",
    "scph1001",
    "scph5501",
    "scph5500",
    "scph5502",
];

pub fn is_bios_filename(stem_lower: &str) -> bool {
    KNOWN_BIOS_NAMES.contains(&stem_lower)
}

#[derive(Debug, Clone)]
pub struct DiscoveredGame {
    /// Raw ROM filename without extension (e.g. "dino", "kovshp")
    pub title: String,
    /// Resolved human-readable game name (from gamelist.xml or built-in arcade DB)
    pub game_name: Option<String>,
    pub path: PathBuf,
    pub rel_path: String,
    pub subdir: String,
    pub folder_path: String,
    pub extension: String,
    pub recommended_core: String,
    pub size_bytes: u64,
}

impl DiscoveredGame {
    pub fn display_name(&self, mode: GameNameDisplayMode) -> String {
        match (mode, &self.game_name) {
            (GameNameDisplayMode::FileNameOnly, _) | (_, None) => self.title.clone(),
            (GameNameDisplayMode::GameNameOnly, Some(name)) => name.clone(),
            (GameNameDisplayMode::Both, Some(name)) => {
                if name.eq_ignore_ascii_case(&self.title) {
                    name.clone()
                } else {
                    format!("{}  [{}]", name, self.title)
                }
            }
        }
    }

    pub fn matches_search(&self, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        self.title.to_lowercase().contains(query_lower)
            || self.folder_path.to_lowercase().contains(query_lower)
            || self
                .game_name
                .as_ref()
                .is_some_and(|n| n.to_lowercase().contains(query_lower))
    }
}

pub fn friendly_subdir_label(subdir: &str) -> String {
    match subdir.to_lowercase().as_str() {
        "arcade" | "fbneo" | "fba" => "🕹 街机 (arcade)".into(),
        "mame" => "🕹 MAME街机 (mame)".into(),
        "nes" | "fc" | "famicom" => "🎮 FC红白机 (nes)".into(),
        "snes" | "sfc" => "🎮 SFC超任 (snes)".into(),
        "md" | "genesis" | "megadrive" => "🎮 世嘉MD (md)".into(),
        "gba" => "🎮 GBA (gba)".into(),
        "gb" | "gbc" => "🎮 GB/GBC (gb)".into(),
        "pce" | "pcengine" => "🎮 PCE (pce)".into(),
        "psx" | "ps1" => "💿 PS1 (psx)".into(),
        other => format!("📁 {}", other),
    }
}

pub fn recommend_core_for_path(path: &Path, roms_root: &Path, installed: &[InstalledCore]) -> String {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    let subdir = path
        .strip_prefix(roms_root)
        .ok()
        .and_then(|rel| rel.components().next())
        .and_then(|c| c.as_os_str().to_str())
        .unwrap_or("")
        .to_lowercase();

    let is_installed = |id: &str| installed.iter().any(|c| c.id == id);

    // 1. Subdir hint + extension match
    let preferred: &[&str] = match (subdir.as_str(), ext.as_str()) {
        ("arcade" | "fba" | "fbneo" | "neogeo" | "cps", _) => {
            &["fbneo", "mame2003_plus", "fbalpha2012", "mame2010", "mame"]
        }
        ("mame", _) => &["mame2003_plus", "fbneo", "mame2010", "mame"],
        ("nes" | "fc" | "famicom", _) => &["fceumm", "nestopia"],
        ("snes" | "sfc", _) => &["snes9x"],
        ("gba", _) => &["mgba"],
        ("gb" | "gbc", _) => &["gambatte", "mgba"],
        ("md" | "genesis" | "megadrive", _) => &["genesis_plus_gx", "picodrive"],
        ("pce" | "pcengine", _) => &["mednafen_pce_fast"],
        ("psx" | "ps1", _) => &["pcsx_rearmed", "mednafen_psx"],
        (_, "nes" | "fds" | "unf" | "unif") => &["fceumm", "nestopia"],
        (_, "sfc" | "smc" | "fig" | "swc") => &["snes9x"],
        (_, "gba") => &["mgba"],
        (_, "gb" | "gbc") => &["gambatte", "mgba"],
        (_, "md" | "gen" | "smd" | "sms" | "gg") => &["genesis_plus_gx", "picodrive"],
        (_, "32x") => &["picodrive"],
        (_, "pce") => &["mednafen_pce_fast"],
        (_, "chd" | "pbp" | "cue" | "iso" | "img" | "m3u") => &["pcsx_rearmed", "mednafen_psx", "genesis_plus_gx"],
        (_, "nds") => &["melonds"],
        (_, "ngp" | "ngc") => &["mednafen_ngp"],
        (_, "ws" | "wsc") => &["mednafen_wswan"],
        (_, "a26") => &["stella"],
        (_, "zip" | "7z") => &["fbneo", "mame2003_plus", "fbalpha2012", "mame2010", "mame"],
        _ => &["fbneo", "fceumm", "snes9x", "mgba"],
    };

    for id in preferred {
        if is_installed(id) {
            return (*id).to_string();
        }
    }
    installed
        .first()
        .map(|c| c.id.clone())
        .unwrap_or_else(|| preferred[0].to_string())
}

pub fn scan_roms(
    roms_root: &Path,
    system_dir: &Path,
    installed: &[InstalledCore],
) -> Vec<DiscoveredGame> {
    let valid_exts: &[&str] = &[
        "zip", "7z", "nes", "fds", "unf", "sfc", "smc", "gba", "gb", "gbc", "md", "gen", "smd",
        "bin", "32x", "sms", "gg", "pce", "chd", "pbp", "cue", "iso", "m3u", "nds", "ngp", "ngc",
        "ws", "wsc", "a26",
    ];
    let mut games = Vec::new();
    if !roms_root.exists() {
        return games;
    }

    let resolver = NameResolver::build(roms_root, system_dir);

    for entry in WalkDir::new(roms_root)
        .max_depth(6)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let ext = match path.extension().and_then(|s| s.to_str()) {
            Some(e) => e.to_lowercase(),
            None => continue,
        };
        if !valid_exts.contains(&ext.as_str()) {
            continue;
        }
        // Skip raw CD track .bin when a sibling .cue exists
        if ext == "bin" && path.with_extension("cue").exists() {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        if (ext == "zip" || ext == "7z") && is_bios_filename(&stem.to_lowercase()) {
            continue;
        }

        let rel_path = path
            .strip_prefix(roms_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let folder_path = Path::new(&rel_path)
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "根目录".to_string());
        let subdir = path
            .strip_prefix(roms_root)
            .ok()
            .and_then(|r| r.components().next())
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or("root")
            .to_string();

        let recommended_core = recommend_core_for_path(path, roms_root, installed);
        let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let game_name = resolver.resolve(path, stem);

        games.push(DiscoveredGame {
            title: stem.to_string(),
            game_name,
            path: path.to_path_buf(),
            rel_path,
            subdir,
            folder_path,
            extension: ext,
            recommended_core,
            size_bytes,
        });
    }

    games.sort_by(|a, b| {
        a.folder_path
            .cmp(&b.folder_path)
            .then_with(|| a.title.cmp(&b.title))
    });
    games
}

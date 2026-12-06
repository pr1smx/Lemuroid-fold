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
    pub max_players: u8,
}

pub const BUILTIN_CORES: &[CoreDescriptor] = &[
    CoreDescriptor { id: "fbneo", display_name: "FinalBurn Neo (街机主力)", category: CoreCategory::Arcade, rom_subdir: "arcade", max_players: 4 },
    CoreDescriptor { id: "fbalpha2012", display_name: "FB Alpha 2012 (经典街机)", category: CoreCategory::Arcade, rom_subdir: "arcade", max_players: 4 },
    CoreDescriptor { id: "mame2003_plus", display_name: "MAME 2003-Plus (老街机)", category: CoreCategory::Arcade, rom_subdir: "arcade", max_players: 4 },
    CoreDescriptor { id: "mame2010", display_name: "MAME 2010 (中世代街机)", category: CoreCategory::Arcade, rom_subdir: "arcade", max_players: 4 },
    CoreDescriptor { id: "fceumm", display_name: "FCEUmm (FC / 红白机)", category: CoreCategory::Console, rom_subdir: "nes", max_players: 4 },
    CoreDescriptor { id: "nestopia", display_name: "Nestopia UE (FC 备选)", category: CoreCategory::Console, rom_subdir: "nes", max_players: 4 },
    CoreDescriptor { id: "snes9x", display_name: "Snes9x (SFC / 超任)", category: CoreCategory::Console, rom_subdir: "snes", max_players: 4 },
    CoreDescriptor { id: "genesis_plus_gx", display_name: "Genesis Plus GX (世嘉MD)", category: CoreCategory::Console, rom_subdir: "md", max_players: 4 },
    CoreDescriptor { id: "picodrive", display_name: "PicoDrive (MD / 32X)", category: CoreCategory::Console, rom_subdir: "md", max_players: 2 },
    CoreDescriptor { id: "mednafen_pce_fast", display_name: "Beetle PCE Fast (PCE)", category: CoreCategory::Console, rom_subdir: "pce", max_players: 4 },
    CoreDescriptor { id: "pcsx_rearmed", display_name: "PCSX ReARMed (PS1 极速)", category: CoreCategory::Console, rom_subdir: "psx", max_players: 4 },
    CoreDescriptor { id: "mednafen_psx", display_name: "Beetle PSX (PS1 高精度)", category: CoreCategory::Console, rom_subdir: "psx", max_players: 4 },
    CoreDescriptor { id: "stella", display_name: "Stella (Atari 2600)", category: CoreCategory::Console, rom_subdir: "arcade", max_players: 2 },
    CoreDescriptor { id: "mgba", display_name: "mGBA (GBA / GB / GBC)", category: CoreCategory::Handheld, rom_subdir: "gba", max_players: 2 },
    CoreDescriptor { id: "gambatte", display_name: "Gambatte (GB / GBC)", category: CoreCategory::Handheld, rom_subdir: "gb", max_players: 2 },
    CoreDescriptor { id: "mednafen_ngp", display_name: "Beetle NeoPop (NGP)", category: CoreCategory::Handheld, rom_subdir: "gb", max_players: 2 },
    CoreDescriptor { id: "mednafen_wswan", display_name: "Beetle WonderSwan", category: CoreCategory::Handheld, rom_subdir: "gb", max_players: 2 },
    CoreDescriptor { id: "melonds", display_name: "melonDS (Nintendo DS)", category: CoreCategory::Handheld, rom_subdir: "gba", max_players: 2 },
];

/// Android nativeLibraryDir requires `lib*.so` naming for automatic extraction and dlopen under W^X.
pub fn core_library_path(cores_dir: &Path, core_id: &str) -> PathBuf {
    let p1 = cores_dir.join(format!("lib{}_libretro.so", core_id));
    if p1.exists() {
        return p1;
    }
    cores_dir.join(format!("{}_libretro_android.so", core_id))
}

pub fn find_descriptor(core_id: &str) -> Option<&'static CoreDescriptor> {
    BUILTIN_CORES.iter().find(|c| c.id == core_id)
}

#[derive(Debug, Clone)]
pub struct InstalledCore {
    pub id: String,
    pub display_name: String,
    pub category: CoreCategory,
    pub max_players: u8,
}

pub fn scan_installed_cores(cores_dir: &Path) -> Vec<InstalledCore> {
    let mut found = Vec::new();
    for desc in BUILTIN_CORES {
        let p = core_library_path(cores_dir, desc.id);
        if p.exists() {
            found.push(InstalledCore {
                id: desc.id.to_string(),
                display_name: desc.display_name.to_string(),
                category: desc.category,
                max_players: desc.max_players,
            });
        }
    }
    found
}

const KNOWN_BIOS_NAMES: &[&str] = &[
    "neogeo", "pgm", "skns", "decocass", "isgsm", "qsound", "qsound_hle", "cpzn1", "cpzn2",
    "scph1001", "scph5501", "scph5500", "scph5502",
];

#[derive(Debug, Clone)]
pub struct DiscoveredGame {
    pub title: String,
    pub game_name: Option<String>,
    pub path: PathBuf,
    pub rel_path: String,
    pub subdir: String,
    pub folder_path: String,
    pub recommended_core: String,
    pub size_bytes: u64,
}

impl DiscoveredGame {
    pub fn display_name(&self, mode: GameNameDisplayMode) -> String {
        match (mode, &self.game_name) {
            (GameNameDisplayMode::FileNameOnly, _) | (_, None) => self.title.clone(),
            (GameNameDisplayMode::GameNameOnly, Some(n)) => n.clone(),
            (GameNameDisplayMode::Both, Some(n)) => {
                if n.eq_ignore_ascii_case(&self.title) {
                    n.clone()
                } else {
                    format!("{} [{}]", n, self.title)
                }
            }
        }
    }
}

pub fn recommend_core_for_path(path: &Path, roms_root: &Path, installed: &[InstalledCore]) -> String {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
    let subdir = path
        .strip_prefix(roms_root)
        .ok()
        .and_then(|rel| rel.components().next())
        .and_then(|c| c.as_os_str().to_str())
        .unwrap_or("")
        .to_lowercase();
    let is_installed = |id: &str| installed.iter().any(|c| c.id == id);

    let preferred: &[&str] = match (subdir.as_str(), ext.as_str()) {
        ("arcade" | "fba" | "fbneo" | "neogeo" | "cps", _) => &["fbneo", "mame2003_plus", "fbalpha2012", "mame2010"],
        ("mame", _) => &["mame2003_plus", "fbneo", "mame2010"],
        ("nes" | "fc" | "famicom", _) => &["fceumm", "nestopia"],
        ("snes" | "sfc", _) => &["snes9x"],
        ("gba", _) => &["mgba"],
        ("gb" | "gbc", _) => &["gambatte", "mgba"],
        ("md" | "genesis" | "megadrive", _) => &["genesis_plus_gx", "picodrive"],
        ("pce" | "pcengine", _) => &["mednafen_pce_fast"],
        ("psx" | "ps1", _) => &["pcsx_rearmed", "mednafen_psx"],
        (_, "nes" | "fds" | "unf") => &["fceumm", "nestopia"],
        (_, "sfc" | "smc") => &["snes9x"],
        (_, "gba") => &["mgba"],
        (_, "gb" | "gbc") => &["gambatte", "mgba"],
        (_, "md" | "gen" | "smd" | "sms" | "gg") => &["genesis_plus_gx", "picodrive"],
        (_, "32x") => &["picodrive"],
        (_, "pce") => &["mednafen_pce_fast"],
        (_, "chd" | "pbp" | "cue" | "iso" | "m3u") => &["pcsx_rearmed", "mednafen_psx"],
        (_, "nds") => &["melonds"],
        (_, "zip" | "7z") => &["fbneo", "mame2003_plus", "fbalpha2012", "mame2010"],
        _ => &["fbneo", "fceumm", "snes9x", "mgba"],
    };

    for id in preferred {
        if is_installed(id) {
            return (*id).to_string();
        }
    }
    installed.first().map(|c| c.id.clone()).unwrap_or_else(|| "fbneo".to_string())
}

pub fn scan_roms(roms_root: &Path, system_dir: &Path, installed: &[InstalledCore]) -> Vec<DiscoveredGame> {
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

    for entry in WalkDir::new(roms_root).max_depth(6).into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase()) else {
            continue;
        };
        if !valid_exts.contains(&ext.as_str()) {
            continue;
        }
        if ext == "bin" && path.with_extension("cue").exists() {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown");
        if (ext == "zip" || ext == "7z") && KNOWN_BIOS_NAMES.contains(&stem.to_lowercase().as_str()) {
            continue;
        }
        let rel_path = path.strip_prefix(roms_root).unwrap_or(path).to_string_lossy().replace('\\', "/");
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
            recommended_core,
            size_bytes,
        });
    }

    games.sort_by(|a, b| a.folder_path.cmp(&b.folder_path).then_with(|| a.title.cmp(&b.title)));
    games
}

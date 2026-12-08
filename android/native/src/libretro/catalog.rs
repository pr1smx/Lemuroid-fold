use crate::config::GameNameDisplayMode;
use crate::libretro::names::NameResolver;
use std::collections::HashSet;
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
    CoreDescriptor { id: "ppsspp", display_name: "PPSSPP (PSP 掌机 · 3D硬件加速)", category: CoreCategory::Handheld, rom_subdir: "psp", max_players: 1 },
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
    "scph1001", "scph5501", "scph5500", "scph5502", "scph7001", "scph7502",
    "psxonpsp660", "ps1_rom", "openbios",
];

pub fn is_bios_filename(stem_lower: &str) -> bool {
    KNOWN_BIOS_NAMES.contains(&stem_lower)
        || (stem_lower.starts_with("scph") && stem_lower.len() >= 8)
}

pub fn has_ps1_bios(system_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(system_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = name.to_lowercase();
        if (lower.starts_with("scph") && lower.ends_with(".bin"))
            || matches!(
                lower.as_str(),
                "psxonpsp660.bin" | "ps1_rom.bin" | "openbios.bin" | "bios_psx.bin"
            )
        {
            return true;
        }
    }
    false
}

fn collect_cue_referenced_tracks(roms_root: &Path) -> HashSet<PathBuf> {
    let mut referenced = HashSet::new();
    for entry in WalkDir::new(roms_root).max_depth(6).into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let is_cue = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cue"));
        if !is_cue {
            continue;
        }
        let Some(parent) = path.parent() else { continue; };
        let Ok(raw_bytes) = std::fs::read(path) else { continue; };
        let text = String::from_utf8_lossy(&raw_bytes);
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.len() < 5 || !trimmed[..5].eq_ignore_ascii_case("FILE ") {
                continue;
            }
            let filename = if let Some(start) = trimmed.find('"') {
                trimmed[start + 1..].split('"').next().unwrap_or("")
            } else {
                trimmed.split_whitespace().nth(1).unwrap_or("")
            }
            .trim();
            if filename.is_empty() {
                continue;
            }
            let track_path = parent.join(filename);
            if track_path.is_file() {
                referenced.insert(track_path.clone());
                if let Ok(canon) = std::fs::canonicalize(&track_path) {
                    referenced.insert(canon);
                }
            } else if let Ok(dir_entries) = std::fs::read_dir(parent) {
                for de in dir_entries.flatten() {
                    if de.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(filename)) {
                        let p = de.path();
                        referenced.insert(p.clone());
                        if let Ok(canon) = std::fs::canonicalize(&p) {
                            referenced.insert(canon);
                        }
                        break;
                    }
                }
            }
        }
    }
    referenced
}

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

fn preferred_cores_from_folder(subdir: &str) -> Option<&'static [&'static str]> {
    if subdir.is_empty() {
        return None;
    }
    if subdir.contains("psp") {
        return Some(&["ppsspp"]);
    }
    if subdir.contains("psx") || subdir.contains("ps1") || subdir.contains("playstation") {
        return Some(&["pcsx_rearmed", "mednafen_psx"]);
    }
    if subdir.contains("mame") {
        return Some(&["mame2003_plus", "fbneo", "mame2010"]);
    }
    if subdir.contains("arcade")
        || subdir.contains("fbneo")
        || subdir.contains("fba")
        || subdir.contains("neogeo")
        || subdir.contains("cps")
        || subdir.contains("街机")
    {
        return Some(&["fbneo", "mame2003_plus", "fbalpha2012", "mame2010"]);
    }
    if subdir.contains("snes") || subdir.contains("sfc") || subdir.contains("超任") {
        return Some(&["snes9x"]);
    }
    if subdir == "nes"
        || subdir == "fc"
        || subdir.contains("famicom")
        || subdir.starts_with("nes_")
        || subdir.ends_with("_nes")
        || subdir.starts_with("fc_")
        || subdir.ends_with("_fc")
        || subdir.contains("红白机")
    {
        return Some(&["fceumm", "nestopia"]);
    }
    if subdir.contains("gba") {
        return Some(&["mgba"]);
    }
    if subdir.contains("gbc")
        || subdir == "gb"
        || subdir.starts_with("gb_")
        || subdir.ends_with("_gb")
    {
        return Some(&["gambatte", "mgba"]);
    }
    if subdir.contains("nds") {
        return Some(&["melonds"]);
    }
    if subdir == "md"
        || subdir.starts_with("md_")
        || subdir.ends_with("_md")
        || subdir.contains("genesis")
        || subdir.contains("megadrive")
        || subdir.contains("世嘉")
    {
        return Some(&["genesis_plus_gx", "picodrive"]);
    }
    if subdir.contains("pce") || subdir.contains("pcengine") {
        return Some(&["mednafen_pce_fast"]);
    }
    None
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

    let preferred: &[&str] = match ext.as_str() {
        "nes" | "fds" | "unf" | "unif" => &["fceumm", "nestopia"],
        "sfc" | "smc" | "fig" | "swc" => &["snes9x"],
        "gba" => &["mgba"],
        "gb" | "gbc" => &["gambatte", "mgba"],
        "md" | "gen" | "smd" | "sms" | "gg" => &["genesis_plus_gx", "picodrive"],
        "32x" => &["picodrive"],
        "pce" => &["mednafen_pce_fast"],
        "nds" => &["melonds"],
        "cso" => &["ppsspp"],
        "ngp" | "ngc" => &["mednafen_ngp"],
        "ws" | "wsc" => &["mednafen_wswan"],
        "a26" => &["stella"],
        _ => {
            if let Some(folder_pref) = preferred_cores_from_folder(&subdir) {
                folder_pref
            } else {
                match ext.as_str() {
                    "chd" | "pbp" | "cue" | "iso" | "img" | "m3u" => {
                        &["pcsx_rearmed", "mednafen_psx", "genesis_plus_gx"]
                    }
                    "bin" => {
                        let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                        if size_bytes > 16 * 1024 * 1024 {
                            &["pcsx_rearmed", "mednafen_psx", "genesis_plus_gx"]
                        } else {
                            &["genesis_plus_gx", "picodrive", "pcsx_rearmed"]
                        }
                    }
                    "zip" | "7z" => &["fbneo", "mame2003_plus", "fbalpha2012", "mame2010"],
                    _ => &["fbneo", "fceumm", "snes9x", "mgba"],
                }
            }
        }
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
        "bin", "32x", "sms", "gg", "pce", "chd", "pbp", "cue", "iso", "cso", "img", "m3u", "nds",
        "ngp", "ngc", "ws", "wsc", "a26",
    ];
    let mut games = Vec::new();
    if !roms_root.exists() {
        return games;
    }
    let resolver = NameResolver::build(roms_root, system_dir);
    let cue_tracks = collect_cue_referenced_tracks(roms_root);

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
        if matches!(ext.as_str(), "bin" | "iso" | "img") {
            if path.with_extension("cue").exists()
                || cue_tracks.contains(path)
                || std::fs::canonicalize(path)
                    .map(|c| cue_tracks.contains(&c))
                    .unwrap_or(false)
            {
                continue;
            }
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown");
        if matches!(ext.as_str(), "zip" | "7z" | "bin") && is_bios_filename(&stem.to_lowercase()) {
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

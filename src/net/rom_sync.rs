use crate::config::RuntimePaths;
use crate::libretro::catalog;
use crate::net::protocol::{FileTargetDir, RequiredFileSpec};
use anyhow::{Context, Result, anyhow};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct HostedFileEntry {
    pub spec: RequiredFileSpec,
    pub local_path: PathBuf,
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("无法打开文件计算哈希: {}", path.display()))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Validates and resolves a network-supplied relative path safely inside target root,
/// using strictly native platform path separators (crucial for FBNeo/MAME on Windows!).
pub fn safe_resolve_target(paths: &RuntimePaths, target: FileTargetDir, rel_path: &str) -> Result<PathBuf> {
    let clean = rel_path.replace('\\', "/");
    let rel = Path::new(&clean);
    if rel.is_absolute() {
        return Err(anyhow!("拒绝绝对路径: {}", rel_path));
    }
    let mut out = match target {
        FileTargetDir::Roms => paths.roms.clone(),
        FileTargetDir::System => paths.system.clone(),
    };
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            _ => return Err(anyhow!("拒绝非法相对路径: {}", rel_path)),
        }
    }
    Ok(out)
}

/// Collects the primary ROM plus companion files (cue/bin, arcade BIOSes, split parent zip, PSX BIOS).
pub fn collect_required_files(
    rom_path: &Path,
    core_id: &str,
    paths: &RuntimePaths,
) -> Result<(String, Vec<HostedFileEntry>)> {
    let mut entries = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    let default_subdir = catalog::find_descriptor(core_id)
        .map(|d| d.rom_subdir)
        .unwrap_or("arcade");

    let raw_rel = paths
        .relative_rom_path(rom_path)
        .unwrap_or_else(|| {
            let fname = rom_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("game.rom");
            format!("{}/{}", default_subdir, fname)
        });
    let primary_rel = if raw_rel.contains('/') {
        raw_rel
    } else {
        format!("{}/{}", default_subdir, raw_rel)
    };

    let mut add_file = |local: PathBuf, target_dir: FileTargetDir, rel: String, is_primary: bool| -> Result<()> {
        let canon = std::fs::canonicalize(&local).unwrap_or_else(|_| local.clone());
        if !seen_paths.insert(canon) {
            return Ok(());
        }
        let meta = std::fs::metadata(&local)?;
        let sha256 = sha256_file(&local)?;
        let file_id = format!(
            "{}:{}",
            match target_dir {
                FileTargetDir::Roms => "roms",
                FileTargetDir::System => "system",
            },
            rel
        );
        entries.push(HostedFileEntry {
            spec: RequiredFileSpec {
                file_id,
                target_dir,
                rel_path: rel,
                size_bytes: meta.len(),
                sha256,
                is_primary,
            },
            local_path: local,
        });
        Ok(())
    };

    // 1. Primary ROM
    add_file(rom_path.to_path_buf(), FileTargetDir::Roms, primary_rel.clone(), true)?;

    let ext = rom_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let parent_dir = rom_path.parent().unwrap_or_else(|| Path::new("."));
    let primary_rel_parent = Path::new(&primary_rel)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| default_subdir.to_string());

    // 2. Cue sheet / M3U companion disc tracks
    if ext == "cue" {
        if let Ok(raw_bytes) = std::fs::read(rom_path) {
            let text = String::from_utf8_lossy(&raw_bytes);
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("FILE ") {
                    let filename = if let Some(start) = trimmed.find('"') {
                        trimmed[start + 1..].split('"').next().unwrap_or("")
                    } else {
                        trimmed.split_whitespace().nth(1).unwrap_or("")
                    }
                    .trim();
                    if !filename.is_empty() {
                        let track_path = parent_dir.join(filename);
                        if track_path.is_file() {
                            let rel = if primary_rel_parent.is_empty() {
                                filename.to_string()
                            } else {
                                format!("{}/{}", primary_rel_parent, filename)
                            };
                            let _ = add_file(track_path, FileTargetDir::Roms, rel, false);
                        }
                    }
                }
            }
        }
    } else if ext == "m3u" {
        if let Ok(text) = std::fs::read_to_string(rom_path) {
            for line in text.lines() {
                let filename = line.trim();
                if filename.is_empty() || filename.starts_with('#') {
                    continue;
                }
                let disc_path = parent_dir.join(filename);
                if disc_path.is_file() {
                    let rel = if primary_rel_parent.is_empty() {
                        filename.to_string()
                    } else {
                        format!("{}/{}", primary_rel_parent, filename)
                    };
                    let _ = add_file(disc_path, FileTargetDir::Roms, rel, false);
                }
            }
        }
    }

    // 3. Arcade BIOS archives & potential split-set parent zip
    let is_arcade = matches!(
        core_id,
        "fbneo" | "fbalpha2012" | "mame2003_plus" | "mame2010" | "mame"
    );
    if is_arcade {
        let arcade_bios_candidates = [
            "neogeo.zip",
            "pgm.zip",
            "skns.zip",
            "qsound.zip",
            "qsound_hle.zip",
            "cpzn1.zip",
            "cpzn2.zip",
            "decocass.zip",
            "isgsm.zip",
            "namcoc69.zip",
            "namcoc70.zip",
            "namcoc75.zip",
            "ym2608.zip",
            "neocdz.zip",
        ];

        for bios_name in arcade_bios_candidates {
            let in_rom_dir = parent_dir.join(bios_name);
            if in_rom_dir.is_file() {
                let rel = if primary_rel_parent.is_empty() {
                    bios_name.to_string()
                } else {
                    format!("{}/{}", primary_rel_parent, bios_name)
                };
                let _ = add_file(in_rom_dir, FileTargetDir::Roms, rel, false);
            }
            let in_system_dir = paths.system.join(bios_name);
            if in_system_dir.is_file() {
                let _ = add_file(in_system_dir, FileTargetDir::System, bios_name.to_string(), false);
            }
        }

        // Heuristic split-set parent detection (e.g. kof97pls.zip -> kof97.zip, mslug2t.zip -> mslug2.zip)
        if let Some(stem) = rom_path.file_stem().and_then(|s| s.to_str()) {
            let stem_lower = stem.to_lowercase();
            if stem_lower.len() >= 4 {
                for cut in 3..stem_lower.len() {
                    let prefix = &stem_lower[..cut];
                    let cand_name = format!("{}.{}", prefix, ext);
                    let cand_path = parent_dir.join(&cand_name);
                    if cand_path.is_file() && cand_path != rom_path {
                        let rel = if primary_rel_parent.is_empty() {
                            cand_name
                        } else {
                            format!("{}/{}", primary_rel_parent, cand_name)
                        };
                        let _ = add_file(cand_path, FileTargetDir::Roms, rel, false);
                    }
                }
            }
        }
    }

    // 4. PS1 BIOS files in system dir
    if matches!(core_id, "pcsx_rearmed" | "mednafen_psx") {
        if let Ok(read) = std::fs::read_dir(&paths.system) {
            for entry in read.flatten() {
                let p = entry.path();
                if p.is_file() {
                    if let Some(fname) = p.file_name().and_then(|s| s.to_str()).map(|s| s.to_string()) {
                        let lower = fname.to_lowercase();
                        let is_ps1_bios = (lower.starts_with("scph") && lower.ends_with(".bin"))
                            || matches!(
                                lower.as_str(),
                                "psxonpsp660.bin" | "ps1_rom.bin" | "openbios.bin" | "bios_psx.bin"
                            );
                        if is_ps1_bios {
                            let _ = add_file(p, FileTargetDir::System, fname, false);
                        }
                    }
                }
            }
        }
    }

    Ok((primary_rel, entries))
}

/// Checks if a required file already exists locally with matching size and SHA-256.
pub fn file_matches_locally(paths: &RuntimePaths, spec: &RequiredFileSpec) -> Result<bool> {
    let target = safe_resolve_target(paths, spec.target_dir, &spec.rel_path)?;
    if !target.is_file() {
        return Ok(false);
    }
    let meta = std::fs::metadata(&target)?;
    if meta.len() != spec.size_bytes {
        return Ok(false);
    }
    let actual = sha256_file(&target)?;
    Ok(actual.eq_ignore_ascii_case(&spec.sha256))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal_and_uses_native_separators() {
        let paths = RuntimePaths::from_root(PathBuf::from(r"C:\tmp\lanretro_test"));
        assert!(safe_resolve_target(&paths, FileTargetDir::Roms, "../evil.zip").is_err());
        let resolved = safe_resolve_target(&paths, FileTargetDir::Roms, "arcade/dino.zip").unwrap();
        #[cfg(target_os = "windows")]
        assert!(
            !resolved.to_string_lossy().contains('/'),
            "Windows ROM path must not contain forward slashes: {}",
            resolved.display()
        );
    }
}

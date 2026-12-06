use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheatEntry {
    pub desc: String,
    pub code: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CheatManager {
    pub entries: Vec<CheatEntry>,
    pub source_file: Option<PathBuf>,
}

impl CheatManager {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.source_file = None;
    }

    pub fn add_cheat(&mut self, desc: String, code: String, enabled: bool) {
        if code.trim().is_empty() {
            return;
        }
        let desc = if desc.trim().is_empty() {
            format!("金手指 #{}", self.entries.len() + 1)
        } else {
            desc.trim().to_string()
        };
        self.entries.push(CheatEntry {
            desc,
            code: code.trim().to_string(),
            enabled,
        });
    }

    pub fn remove_cheat(&mut self, index: usize) {
        if index < self.entries.len() {
            self.entries.remove(index);
        }
    }

    pub fn to_libretro_list(&self) -> Vec<(usize, bool, String)> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| (i, e.enabled, e.code.clone()))
            .collect()
    }

    /// Auto-discovers matching `.cht` file in `cheats_dir` for the given ROM path.
    pub fn try_autoload_for_rom(&mut self, cheats_dir: &Path, rom_path: &Path) -> bool {
        let Some(stem) = rom_path.file_stem().and_then(|s| s.to_str()) else {
            return false;
        };
        let candidates = [
            cheats_dir.join(format!("{}.cht", stem)),
            rom_path.with_extension("cht"),
        ];
        for cand in candidates {
            if cand.exists() {
                if self.load_cht_file(&cand).is_ok() {
                    return true;
                }
            }
        }
        // Search one level down in cheats_dir subdirs
        if let Ok(read) = std::fs::read_dir(cheats_dir) {
            for entry in read.flatten() {
                if entry.path().is_dir() {
                    let cand = entry.path().join(format!("{}.cht", stem));
                    if cand.exists() && self.load_cht_file(&cand).is_ok() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Parses standard RetroArch `.cht` format.
    pub fn load_cht_file(&mut self, path: &Path) -> Result<()> {
        let content = std::fs::read_to_string(path)?;
        self.entries = parse_cht_str(&content);
        self.source_file = Some(path.to_path_buf());
        Ok(())
    }

    pub fn save_cht_file(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = String::new();
        out.push_str(&format!("cheats = {}\n\n", self.entries.len()));
        for (i, c) in self.entries.iter().enumerate() {
            let desc = c.desc.replace('"', "'");
            let code = c.code.replace('"', "");
            out.push_str(&format!("cheat{}_desc = \"{}\"\n", i, desc));
            out.push_str(&format!("cheat{}_code = \"{}\"\n", i, code));
            out.push_str(&format!("cheat{}_enable = {}\n\n", i, c.enabled));
        }
        std::fs::write(path, out)?;
        Ok(())
    }
}

pub fn parse_cht_str(content: &str) -> Vec<CheatEntry> {
    let mut kv: HashMap<String, String> = HashMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_lowercase();
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            kv.insert(key, val);
        }
    }

    let count = kv
        .get("cheats")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);

    let mut entries = Vec::new();
    if count > 0 {
        for i in 0..count {
            let code = kv.get(&format!("cheat{}_code", i)).cloned().unwrap_or_default();
            if code.is_empty() {
                continue;
            }
            let desc = kv
                .get(&format!("cheat{}_desc", i))
                .cloned()
                .unwrap_or_else(|| format!("Cheat #{}", i + 1));
            let enabled = kv
                .get(&format!("cheat{}_enable", i))
                .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
                .unwrap_or(false);
            entries.push(CheatEntry {
                desc,
                code,
                enabled,
            });
        }
    } else {
        // Fallback: line-by-line `desc | code` or raw `code`
        for (idx, line) in content.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.contains('=') {
                continue;
            }
            if let Some((desc, code)) = line.split_once('|') {
                entries.push(CheatEntry {
                    desc: desc.trim().to_string(),
                    code: code.trim().to_string(),
                    enabled: false,
                });
            } else {
                entries.push(CheatEntry {
                    desc: format!("金手指 #{}", idx + 1),
                    code: line.to_string(),
                    enabled: false,
                });
            }
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_retroarch_cht() {
        let src = r#"
cheats = 2
cheat0_desc = "无限投币"
cheat0_code = "00FF01:09"
cheat0_enable = true
cheat1_desc = "1P 无限血"
cheat1_code = "108234:67"
cheat1_enable = false
"#;
        let list = parse_cht_str(src);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].desc, "无限投币");
        assert_eq!(list[0].code, "00FF01:09");
        assert!(list[0].enabled);
        assert!(!list[1].enabled);
    }
}

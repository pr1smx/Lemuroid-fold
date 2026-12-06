use crate::libretro::sys::*;
use egui::Key;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PadButton {
    Up,
    Down,
    Left,
    Right,
    Select, // 街机投币 / 加钱 / Select
    Start,  // 开始 / Start
    A,      // 街机 A / 轻拳 / 主机主动作键1 (Libretro B)
    B,      // 街机 B / 轻脚 / 主机主动作键2 (Libretro A)
    C,      // 街机 C / 重拳 / 主机 Y (Libretro Y)
    D,      // 街机 D / 重脚 / 主机 X (Libretro X)
    L,      // 5键 / L
    R,      // 6键 / R
    L2,
    R2,
}

impl PadButton {
    pub const ALL: &'static [PadButton] = &[
        PadButton::Up,
        PadButton::Down,
        PadButton::Left,
        PadButton::Right,
        PadButton::Select,
        PadButton::Start,
        PadButton::A,
        PadButton::B,
        PadButton::C,
        PadButton::D,
        PadButton::L,
        PadButton::R,
        PadButton::L2,
        PadButton::R2,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "上 (Up)",
            Self::Down => "下 (Down)",
            Self::Left => "左 (Left)",
            Self::Right => "右 (Right)",
            Self::Select => "投币 / 选择 (Coin / Select)",
            Self::Start => "开始 (Start)",
            Self::A => "按键 A (街机A / FC-B / 拳皇轻拳)",
            Self::B => "按键 B (街机B / FC-A / 拳皇轻脚)",
            Self::C => "按键 C (街机C / SFC-Y / 拳皇重拳)",
            Self::D => "按键 D (街机D / SFC-X / 拳皇重脚)",
            Self::L => "按键 E / L (街机5键 / 肩键L)",
            Self::R => "按键 F / R (街机6键 / 肩键R)",
            Self::L2 => "L2 (扩展键)",
            Self::R2 => "R2 (扩展键)",
        }
    }

    /// Maps logical PadButton to Libretro JOYPAD bit index.
    pub fn retro_bit(self) -> u32 {
        match self {
            Self::Up => RETRO_DEVICE_ID_JOYPAD_UP,
            Self::Down => RETRO_DEVICE_ID_JOYPAD_DOWN,
            Self::Left => RETRO_DEVICE_ID_JOYPAD_LEFT,
            Self::Right => RETRO_DEVICE_ID_JOYPAD_RIGHT,
            Self::Select => RETRO_DEVICE_ID_JOYPAD_SELECT,
            Self::Start => RETRO_DEVICE_ID_JOYPAD_START,
            // Matches FBNeo / MAME / RetroPad standard mapping so J/K/U/I = A/B/C/D naturally
            Self::A => RETRO_DEVICE_ID_JOYPAD_B,
            Self::B => RETRO_DEVICE_ID_JOYPAD_A,
            Self::C => RETRO_DEVICE_ID_JOYPAD_Y,
            Self::D => RETRO_DEVICE_ID_JOYPAD_X,
            Self::L => RETRO_DEVICE_ID_JOYPAD_L,
            Self::R => RETRO_DEVICE_ID_JOYPAD_R,
            Self::L2 => RETRO_DEVICE_ID_JOYPAD_L2,
            Self::R2 => RETRO_DEVICE_ID_JOYPAD_R2,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_turbo_interval_ms() -> u16 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyBindings {
    /// button -> key name (e.g. "W", "S", "A", "D", "Num1", "Num2", "J", "K", "U", "I")
    pub map: HashMap<PadButton, String>,
    /// Buttons with hold-to-rapid-fire (Turbo) enabled
    #[serde(default)]
    pub turbo_buttons: HashSet<PadButton>,
    /// When true, automatically tunes turbo cadence for the active console/arcade core
    #[serde(default = "default_true")]
    pub turbo_auto_platform: bool,
    /// Custom full cycle interval in milliseconds (33ms ~ 350ms) when auto mode is off
    #[serde(default = "default_turbo_interval_ms")]
    pub turbo_interval_ms: u16,
}

impl Default for KeyBindings {
    fn default() -> Self {
        let mut map = HashMap::new();
        map.insert(PadButton::Up, "W".into());
        map.insert(PadButton::Down, "S".into());
        map.insert(PadButton::Left, "A".into());
        map.insert(PadButton::Right, "D".into());
        map.insert(PadButton::Select, "Num1".into()); // 1 = 投币 / 选择
        map.insert(PadButton::Start, "Num2".into());  // 2 = 开始
        map.insert(PadButton::A, "J".into());         // J = A
        map.insert(PadButton::B, "K".into());         // K = B
        map.insert(PadButton::C, "U".into());         // U = C
        map.insert(PadButton::D, "I".into());         // I = D
        map.insert(PadButton::L, "O".into());         // O = E / L
        map.insert(PadButton::R, "L".into());         // L = F / R
        map.insert(PadButton::L2, "Q".into());
        map.insert(PadButton::R2, "E".into());
        Self {
            map,
            turbo_buttons: HashSet::new(),
            turbo_auto_platform: true,
            turbo_interval_ms: default_turbo_interval_ms(),
        }
    }
}

/// Recommended full-cycle turbo interval (ms) per platform so rapid fire feels fast without dropping inputs.
pub fn recommended_turbo_interval_ms(core_id: Option<&str>) -> (u16, &'static str) {
    match core_id.unwrap_or("") {
        "fceumm" | "nestopia" => (67, "FC/红白机高速 (约15次/秒)"),
        "fbneo" | "fbalpha2012" | "mame2003_plus" | "mame2010" | "mame" => {
            (100, "街机黄金节奏 (约10次/秒，防吞键)")
        }
        "snes9x" | "genesis_plus_gx" | "picodrive" | "mednafen_pce_fast" | "mgba" | "gambatte"
        | "mednafen_ngp" | "mednafen_wswan" | "stella" => (100, "16位主机/掌机标准 (约10次/秒)"),
        "pcsx_rearmed" | "mednafen_psx" | "melonds" => (133, "PS1/NDS 稳健节奏 (约7.5次/秒)"),
        _ => (100, "通用默认节奏 (约10次/秒)"),
    }
}

impl KeyBindings {
    pub fn key_for(&self, btn: PadButton) -> Option<Key> {
        self.map.get(&btn).and_then(|s| parse_egui_key(s))
    }

    pub fn display_key(&self, btn: PadButton) -> String {
        self.map
            .get(&btn)
            .map(|s| pretty_key_name(s))
            .unwrap_or_else(|| "未绑定".into())
    }

    pub fn set_key(&mut self, btn: PadButton, key: Key) {
        self.map.insert(btn, key_to_name(key));
    }

    pub fn clear_key(&mut self, btn: PadButton) {
        self.map.remove(&btn);
    }

    pub fn is_turbo(&self, btn: PadButton) -> bool {
        self.turbo_buttons.contains(&btn)
    }

    pub fn set_turbo(&mut self, btn: PadButton, enabled: bool) {
        if enabled {
            self.turbo_buttons.insert(btn);
        } else {
            self.turbo_buttons.remove(&btn);
        }
    }

    pub fn effective_turbo_interval_ms(&self, core_id: Option<&str>) -> u16 {
        if self.turbo_auto_platform {
            recommended_turbo_interval_ms(core_id).0
        } else {
            self.turbo_interval_ms.clamp(33, 350)
        }
    }

    /// Computes `(period_frames, on_frames)` synced to the core's native frame rate.
    pub fn effective_turbo_frames(&self, core_id: Option<&str>, core_fps: f64) -> (u32, u32) {
        let fps = core_fps.clamp(30.0, 120.0);
        let interval_ms = self.effective_turbo_interval_ms(core_id) as f64;
        let period = ((interval_ms * fps / 1000.0).round() as u32).max(2);
        let on_frames = (period / 2).max(1);
        (period, on_frames)
    }

    pub fn turbo_bitmask(&self) -> u16 {
        let mut mask = 0u16;
        for &btn in &self.turbo_buttons {
            mask |= 1u16 << btn.retro_bit();
        }
        mask
    }

    pub fn sample_keyboard(&self, ctx: &egui::Context) -> u16 {
        let mut mask = 0u16;
        ctx.input(|input| {
            for &btn in PadButton::ALL {
                if let Some(key) = self.key_for(btn) {
                    if input.key_down(key) {
                        mask |= 1u16 << btn.retro_bit();
                    }
                }
            }
        });
        mask
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeymapStore {
    pub default_bindings: KeyBindings,
    pub per_core: HashMap<String, KeyBindings>,
}

impl Default for KeymapStore {
    fn default() -> Self {
        Self {
            default_bindings: KeyBindings::default(),
            per_core: HashMap::new(),
        }
    }
}

impl KeymapStore {
    pub fn bindings_for(&self, core_id: Option<&str>) -> &KeyBindings {
        if let Some(id) = core_id {
            if let Some(b) = self.per_core.get(id) {
                return b;
            }
        }
        &self.default_bindings
    }

    pub fn bindings_for_mut(&mut self, core_id: Option<&str>) -> &mut KeyBindings {
        if let Some(id) = core_id {
            let fallback = self.default_bindings.clone();
            return self.per_core.entry(id.to_string()).or_insert(fallback);
        }
        &mut self.default_bindings
    }
}

pub fn key_to_name(key: Key) -> String {
    format!("{:?}", key)
}

pub fn pretty_key_name(name: &str) -> String {
    if let Some(d) = name.strip_prefix("Num") {
        return d.to_string();
    }
    match name {
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        "Space" => "空格".into(),
        "Enter" => "回车".into(),
        "Backspace" => "退格".into(),
        other => other.to_string(),
    }
}

pub fn parse_egui_key(name: &str) -> Option<Key> {
    match name {
        "A" => Some(Key::A),
        "B" => Some(Key::B),
        "C" => Some(Key::C),
        "D" => Some(Key::D),
        "E" => Some(Key::E),
        "F" => Some(Key::F),
        "G" => Some(Key::G),
        "H" => Some(Key::H),
        "I" => Some(Key::I),
        "J" => Some(Key::J),
        "K" => Some(Key::K),
        "L" => Some(Key::L),
        "M" => Some(Key::M),
        "N" => Some(Key::N),
        "O" => Some(Key::O),
        "P" => Some(Key::P),
        "Q" => Some(Key::Q),
        "R" => Some(Key::R),
        "S" => Some(Key::S),
        "T" => Some(Key::T),
        "U" => Some(Key::U),
        "V" => Some(Key::V),
        "W" => Some(Key::W),
        "X" => Some(Key::X),
        "Y" => Some(Key::Y),
        "Z" => Some(Key::Z),
        "Num0" => Some(Key::Num0),
        "Num1" => Some(Key::Num1),
        "Num2" => Some(Key::Num2),
        "Num3" => Some(Key::Num3),
        "Num4" => Some(Key::Num4),
        "Num5" => Some(Key::Num5),
        "Num6" => Some(Key::Num6),
        "Num7" => Some(Key::Num7),
        "Num8" => Some(Key::Num8),
        "Num9" => Some(Key::Num9),
        "ArrowUp" => Some(Key::ArrowUp),
        "ArrowDown" => Some(Key::ArrowDown),
        "ArrowLeft" => Some(Key::ArrowLeft),
        "ArrowRight" => Some(Key::ArrowRight),
        "Space" => Some(Key::Space),
        "Enter" => Some(Key::Enter),
        "Tab" => Some(Key::Tab),
        "Backspace" => Some(Key::Backspace),
        "Insert" => Some(Key::Insert),
        "Delete" => Some(Key::Delete),
        "Home" => Some(Key::Home),
        "End" => Some(Key::End),
        "PageUp" => Some(Key::PageUp),
        "PageDown" => Some(Key::PageDown),
        "Minus" => Some(Key::Minus),
        "Equals" => Some(Key::Equals),
        "OpenBracket" => Some(Key::OpenBracket),
        "CloseBracket" => Some(Key::CloseBracket),
        "Semicolon" => Some(Key::Semicolon),
        "Quote" => Some(Key::Quote),
        "Comma" => Some(Key::Comma),
        "Period" => Some(Key::Period),
        "Slash" => Some(Key::Slash),
        "Backslash" => Some(Key::Backslash),
        "F1" => Some(Key::F1),
        "F2" => Some(Key::F2),
        "F3" => Some(Key::F3),
        "F4" => Some(Key::F4),
        "F5" => Some(Key::F5),
        "F6" => Some(Key::F6),
        "F7" => Some(Key::F7),
        "F8" => Some(Key::F8),
        "F9" => Some(Key::F9),
        "F10" => Some(Key::F10),
        "F12" => Some(Key::F12),
        _ => None,
    }
}

pub const ALL_BINDABLE_KEYS: &[Key] = &[
    Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H, Key::I, Key::J, Key::K,
    Key::L, Key::M, Key::N, Key::O, Key::P, Key::Q, Key::R, Key::S, Key::T, Key::U, Key::V,
    Key::W, Key::X, Key::Y, Key::Z, Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4,
    Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9, Key::ArrowUp, Key::ArrowDown,
    Key::ArrowLeft, Key::ArrowRight, Key::Space, Key::Enter, Key::Tab, Key::Backspace,
    Key::Insert, Key::Delete, Key::Home, Key::End, Key::PageUp, Key::PageDown, Key::Minus,
    Key::Equals, Key::OpenBracket, Key::CloseBracket, Key::Semicolon, Key::Quote, Key::Comma,
    Key::Period, Key::Slash, Key::Backslash,
];

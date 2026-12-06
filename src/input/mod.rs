pub mod keymap;

use crate::input::keymap::{KeyBindings, PadButton};
use crate::libretro::sys::*;
use gilrs::{Axis, Button, Gilrs};

pub struct InputManager {
    gilrs: Option<Gilrs>,
    turbo_hold_frames: [u32; 16],
}

impl InputManager {
    pub fn new() -> Self {
        let gilrs = match Gilrs::new() {
            Ok(g) => Some(g),
            Err(e) => {
                tracing::warn!("手柄初始化失败(仅使用键盘): {}", e);
                None
            }
        };
        Self {
            gilrs,
            turbo_hold_frames: [0; 16],
        }
    }

    pub fn reset_turbo(&mut self) {
        self.turbo_hold_frames = [0; 16];
    }

    /// Applies frame-accurate hold-to-rapid-fire (Turbo) modulation for configured buttons.
    /// Fires immediately on frame 0 of pressing, then toggles cleanly per `(period, on_frames)`.
    pub fn apply_turbo(
        &mut self,
        raw_mask: u16,
        bindings: &KeyBindings,
        core_id: Option<&str>,
        core_fps: f64,
    ) -> u16 {
        let turbo_mask = bindings.turbo_bitmask();
        if turbo_mask == 0 {
            self.turbo_hold_frames = [0; 16];
            return raw_mask;
        }
        let (period, on_frames) = bindings.effective_turbo_frames(core_id, core_fps);
        let mut out = raw_mask;

        for bit in 0..16u32 {
            let bit_flag = 1u16 << bit;
            if (turbo_mask & bit_flag) == 0 {
                self.turbo_hold_frames[bit as usize] = 0;
                continue;
            }
            if (raw_mask & bit_flag) != 0 {
                let held = self.turbo_hold_frames[bit as usize];
                if (held % period) >= on_frames {
                    out &= !bit_flag;
                }
                self.turbo_hold_frames[bit as usize] = held.wrapping_add(1);
            } else {
                self.turbo_hold_frames[bit as usize] = 0;
            }
        }
        out
    }

    pub fn connected_gamepads(&self) -> Vec<String> {
        let Some(ref g) = self.gilrs else {
            return Vec::new();
        };
        g.gamepads()
            .filter(|(_, gp)| gp.is_connected())
            .map(|(_, gp)| gp.name().to_string())
            .collect()
    }

    /// Samples local player's combined keyboard + first connected gamepad bitmask.
    pub fn sample_local(&mut self, ctx: &egui::Context, bindings: &KeyBindings) -> u16 {
        let mut mask = bindings.sample_keyboard(ctx);
        mask |= self.sample_gamepad_mask(0);
        mask
    }

    /// Samples a specific gamepad index (0-based) for local couch co-op or single player.
    pub fn sample_gamepad_mask(&mut self, pad_index: usize) -> u16 {
        let Some(ref mut gilrs) = self.gilrs else {
            return 0;
        };
        while gilrs.next_event().is_some() {}

        let Some((_, gp)) = gilrs
            .gamepads()
            .filter(|(_, g)| g.is_connected())
            .nth(pad_index)
        else {
            return 0;
        };

        let mut mask = 0u16;
        let check = |mask: &mut u16, pressed: bool, bit: u32| {
            if pressed {
                *mask |= 1u16 << bit;
            }
        };

        let lx = gp.value(Axis::LeftStickX);
        let ly = gp.value(Axis::LeftStickY);
        let deadzone = 0.35;

        check(
            &mut mask,
            gp.is_pressed(Button::DPadUp) || ly > deadzone,
            RETRO_DEVICE_ID_JOYPAD_UP,
        );
        check(
            &mut mask,
            gp.is_pressed(Button::DPadDown) || ly < -deadzone,
            RETRO_DEVICE_ID_JOYPAD_DOWN,
        );
        check(
            &mut mask,
            gp.is_pressed(Button::DPadLeft) || lx < -deadzone,
            RETRO_DEVICE_ID_JOYPAD_LEFT,
        );
        check(
            &mut mask,
            gp.is_pressed(Button::DPadRight) || lx > deadzone,
            RETRO_DEVICE_ID_JOYPAD_RIGHT,
        );
        check(
            &mut mask,
            gp.is_pressed(Button::Select),
            PadButton::Select.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::Start),
            PadButton::Start.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::South),
            PadButton::A.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::East),
            PadButton::B.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::West),
            PadButton::C.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::North),
            PadButton::D.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::LeftTrigger),
            PadButton::L.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::RightTrigger),
            PadButton::R.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::LeftTrigger2),
            PadButton::L2.retro_bit(),
        );
        check(
            &mut mask,
            gp.is_pressed(Button::RightTrigger2),
            PadButton::R2.retro_bit(),
        );
        mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turbo_fires_immediately_and_cycles_per_platform() {
        let mut mgr = InputManager::new();
        let mut kb = KeyBindings::default();
        kb.set_turbo(PadButton::A, true);
        kb.turbo_auto_platform = true; // fbneo -> 100ms @ 60fps = 6 frames (3 on, 3 off)

        let bit_a = 1u16 << PadButton::A.retro_bit();
        let bit_right = 1u16 << PadButton::Right.retro_bit();
        let held = bit_a | bit_right;

        let mut seq = Vec::new();
        for _ in 0..9 {
            let out = mgr.apply_turbo(held, &kb, Some("fbneo"), 60.0);
            assert_ne!(out & bit_right, 0, "non-turbo button must stay held");
            seq.push((out & bit_a) != 0);
        }
        assert_eq!(seq, vec![true, true, true, false, false, false, true, true, true]);

        // Releasing resets phase so next press fires on frame 0 immediately
        let _ = mgr.apply_turbo(0, &kb, Some("fbneo"), 60.0);
        let next = mgr.apply_turbo(bit_a, &kb, Some("fbneo"), 60.0);
        assert_ne!(next & bit_a, 0);
    }
}

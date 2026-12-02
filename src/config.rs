// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `config/visor.properties` in the game folder: `key=value` lines, `#` comments. Written with the
//! defaults the first time the mod starts.

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    /// Degrees per snap turn (right stick left/right). 0 turns smoothly instead.
    pub snap_turn_degrees: f32,
    /// Degrees per second of smooth turning at full stick, when `snap_turn_degrees` is 0.
    pub smooth_turn_speed: f32,
    /// What the player aims with: `controller` (the main hand's pointer) or `head`.
    pub aim: Aim,
    /// What the left stick walks relative to: `head` or `controller` (the off hand).
    pub move_relative: Aim,
    /// Left-handed: the left controller aims and attacks, the right one moves.
    pub left_handed: bool,
    /// Blocks per meter of real movement.
    pub world_scale: f32,
    /// Scales each eye's resolution (1.0 = the headset's recommended size).
    pub resolution_scale: f32,
    /// How far the head may lean away from the player's body before it stops, in blocks.
    pub max_lean: f32,
    /// Draw simple pointers where the controllers are.
    pub show_controllers: bool,
    /// The desktop window shows the headset's view (else the player's usual view).
    pub mirror_to_desktop: bool,
    /// Where the VR HUD floats: `view` (below the eyes), `wrist` (on the off-hand controller) or `off`.
    pub hud: HudMode,
    /// The Minecraft client jar item icons are read from, when not found where the launcher keeps it.
    pub minecraft_jar: Option<PathBuf>,
    /// The OpenXR loader to load, when not found next to the game or on PATH.
    pub openxr_loader: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudMode {
    View,
    Wrist,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aim {
    Controller,
    Head,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            snap_turn_degrees: 30.0,
            smooth_turn_speed: 120.0,
            aim: Aim::Controller,
            move_relative: Aim::Head,
            left_handed: false,
            world_scale: 1.0,
            resolution_scale: 1.0,
            max_lean: 0.6,
            show_controllers: true,
            mirror_to_desktop: true,
            hud: HudMode::View,
            minecraft_jar: None,
            openxr_loader: None,
        }
    }
}

const TEMPLATE: &str = "\
# Visor VR for Horizon. Restart the game after editing.
# Degrees per snap turn (right stick). 0 = smooth turning.
snap_turn_degrees=30
# Degrees per second of smooth turning at full stick.
smooth_turn_speed=120
# Aim with: controller | head
aim=controller
# Walk relative to: head | controller
move_relative=head
left_handed=false
# Blocks per meter of real head movement.
world_scale=1.0
# Per-eye resolution scale (1.0 = headset's recommended size).
resolution_scale=1.0
# How far your head may lean away from the player, in blocks.
max_lean=0.6
show_controllers=true
mirror_to_desktop=true
# The VR HUD (health, food, hotbar): view | wrist | off
hud=view
# Full path to openxr_loader.dll, if the game can't find one.
#openxr_loader=C:\\Program Files (x86)\\Steam\\steamapps\\common\\SteamVR\\bin\\win64\\openxr_loader.dll
";

/// The settings as `config/visor.properties` holds them, comments included.
pub fn to_text(config: &Config) -> String {
    let aim = |a: Aim| match a {
        Aim::Controller => "controller",
        Aim::Head => "head",
    };
    let hud = match config.hud {
        HudMode::View => "view",
        HudMode::Wrist => "wrist",
        HudMode::Off => "off",
    };
    let mut text = format!(
        "# Visor VR for Horizon. Also changed from the VR settings in the headset (menu button).\n\
         # Degrees per snap turn (right stick). 0 = smooth turning.\n\
         snap_turn_degrees={}\n\
         # Degrees per second of smooth turning at full stick.\n\
         smooth_turn_speed={}\n\
         # Aim with: controller | head\n\
         aim={}\n\
         # Walk relative to: head | controller\n\
         move_relative={}\n\
         left_handed={}\n\
         # Blocks per meter of real head movement.\n\
         world_scale={}\n\
         # Per-eye resolution scale (1.0 = headset's recommended size). Applies at the next start.\n\
         resolution_scale={}\n\
         # How far your head may lean away from the player, in blocks.\n\
         max_lean={}\n\
         show_controllers={}\n\
         mirror_to_desktop={}\n\
         # The VR HUD (health, food, hotbar): view | wrist | off\n\
         hud={}\n",
        config.snap_turn_degrees,
        config.smooth_turn_speed,
        aim(config.aim),
        aim(config.move_relative),
        config.left_handed,
        config.world_scale,
        config.resolution_scale,
        config.max_lean,
        config.show_controllers,
        config.mirror_to_desktop,
        hud,
    );
    if let Some(path) = &config.minecraft_jar {
        text.push_str(&format!("minecraft_jar={}\n", path.display()));
    }
    if let Some(path) = &config.openxr_loader {
        text.push_str(&format!("openxr_loader={}\n", path.display()));
    }
    text
}

/// Writes the settings back to `config/visor.properties`.
pub fn save(config: &Config) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(error) = std::fs::write(&path, to_text(config)) {
        crate::log(&format!("could not save {}: {error}", path.display()));
    }
}

pub fn path() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_default()
        .join("config")
        .join("visor.properties")
}

pub fn load() -> Config {
    let path = path();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, TEMPLATE);
            TEMPLATE.to_owned()
        }
    };
    parse(&text)
}

pub fn parse(text: &str) -> Config {
    let mut config = Config::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let number = |default: f32| value.parse::<f32>().ok().filter(|v| v.is_finite()).unwrap_or(default);
        let flag = |default: bool| match value {
            "true" | "on" | "1" => true,
            "false" | "off" | "0" => false,
            _ => default,
        };
        let aim = |default: Aim| match value {
            "controller" | "hand" => Aim::Controller,
            "head" => Aim::Head,
            _ => default,
        };
        match key {
            "snap_turn_degrees" => config.snap_turn_degrees = number(30.0).clamp(0.0, 180.0),
            "smooth_turn_speed" => config.smooth_turn_speed = number(120.0).clamp(1.0, 1000.0),
            "aim" => config.aim = aim(Aim::Controller),
            "move_relative" => config.move_relative = aim(Aim::Head),
            "left_handed" => config.left_handed = flag(false),
            "world_scale" => config.world_scale = number(1.0).clamp(0.1, 10.0),
            "resolution_scale" => config.resolution_scale = number(1.0).clamp(0.25, 2.0),
            "max_lean" => config.max_lean = number(0.6).clamp(0.0, 4.0),
            "show_controllers" => config.show_controllers = flag(true),
            "mirror_to_desktop" => config.mirror_to_desktop = flag(true),
            "hud" => {
                config.hud = match value {
                    "wrist" | "hand" => HudMode::Wrist,
                    "off" | "none" | "false" => HudMode::Off,
                    _ => HudMode::View,
                }
            }
            "openxr_loader" if !value.is_empty() => config.openxr_loader = Some(value.into()),
            "minecraft_jar" if !value.is_empty() => config.minecraft_jar = Some(value.into()),
            _ => {}
        }
    }
    config
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_settings_read_back() {
        let mut config = super::Config::default();
        config.snap_turn_degrees = 45.0;
        config.aim = super::Aim::Head;
        config.hud = super::HudMode::Wrist;
        config.left_handed = true;
        let read = super::parse(&super::to_text(&config));
        assert_eq!(read.snap_turn_degrees, 45.0);
        assert_eq!(read.aim, super::Aim::Head);
        assert_eq!(read.hud, super::HudMode::Wrist);
        assert!(read.left_handed);
    }

    #[test]
    fn the_template_reads_as_the_defaults() {
        let read = super::parse(super::TEMPLATE);
        let default = super::Config::default();
        assert_eq!(read.snap_turn_degrees, default.snap_turn_degrees);
        assert_eq!(read.aim, default.aim);
        assert!(read.openxr_loader.is_none());
    }
}

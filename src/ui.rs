// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The VR start menu (the menu button): resume, the inventory, the VR settings, recentring and
//! the game's own menu. Drawn by the mod, pointed at with the main hand.

use crate::config::{Aim, Config, HudMode};
use crate::hud::Canvas;

pub const WIDTH: u32 = 240;
const ROW: i32 = 22;
const TOP: i32 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Main,
    Settings,
}

/// What a row does when clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Resume,
    Inventory,
    OpenSettings,
    Recenter,
    GameMenu,
    Back,
    SnapTurn,
    SmoothSpeed,
    Aim,
    Move,
    Hand,
    Hud,
    WorldScale,
    Controllers,
    Mirror,
}

pub fn rows(page: Page) -> &'static [Action] {
    match page {
        Page::Main => &[
            Action::Resume,
            Action::Inventory,
            Action::OpenSettings,
            Action::Recenter,
            Action::GameMenu,
        ],
        Page::Settings => &[
            Action::SnapTurn,
            Action::SmoothSpeed,
            Action::Aim,
            Action::Move,
            Action::Hand,
            Action::Hud,
            Action::WorldScale,
            Action::Controllers,
            Action::Mirror,
            Action::Back,
        ],
    }
}

pub fn height(page: Page) -> u32 {
    (TOP + rows(page).len() as i32 * ROW + 6) as u32
}

/// A row's label, with the setting's current value.
pub fn label(action: Action, config: &Config) -> String {
    let yes = |b: bool| if b { "Oui" } else { "Non" };
    match action {
        Action::Resume => "Reprendre".into(),
        Action::Inventory => "Inventaire".into(),
        Action::OpenSettings => "Paramètres VR".into(),
        Action::Recenter => "Recentrer la vue".into(),
        Action::GameMenu => "Menu du jeu (options, quitter)".into(),
        Action::Back => "< Retour".into(),
        Action::SnapTurn => {
            if config.snap_turn_degrees > 0.0 {
                format!("Rotation : crans de {}°", config.snap_turn_degrees)
            } else {
                "Rotation : fluide".into()
            }
        }
        Action::SmoothSpeed => format!("Vitesse fluide : {}°/s", config.smooth_turn_speed),
        Action::Aim => format!(
            "Visée : {}",
            if config.aim == Aim::Controller { "manette" } else { "tête" }
        ),
        Action::Move => format!(
            "Marcher selon : {}",
            if config.move_relative == Aim::Head { "la tête" } else { "la manette" }
        ),
        Action::Hand => format!(
            "Main : {} (au redémarrage)",
            if config.left_handed { "gaucher" } else { "droitier" }
        ),
        Action::Hud => format!(
            "HUD : {}",
            match config.hud {
                HudMode::View => "sous le regard",
                HudMode::Wrist => "au poignet",
                HudMode::Off => "masqué",
            }
        ),
        Action::WorldScale => format!("Échelle du monde : {:.2}", config.world_scale),
        Action::Controllers => format!("Pointeurs des manettes : {}", yes(config.show_controllers)),
        Action::Mirror => format!("Miroir sur le PC : {}", yes(config.mirror_to_desktop)),
    }
}

/// A setting row clicked: its next value. True when the config changed.
pub fn cycle(action: Action, config: &mut Config) -> bool {
    fn next(values: &[f32], now: f32) -> f32 {
        let i = values.iter().position(|v| (v - now).abs() < 1e-3);
        values[i.map_or(0, |i| (i + 1) % values.len())]
    }
    match action {
        Action::SnapTurn => config.snap_turn_degrees = next(&[22.5, 30.0, 45.0, 90.0, 0.0], config.snap_turn_degrees),
        Action::SmoothSpeed => config.smooth_turn_speed = next(&[60.0, 90.0, 120.0, 180.0, 240.0], config.smooth_turn_speed),
        Action::Aim => {
            config.aim = if config.aim == Aim::Controller { Aim::Head } else { Aim::Controller }
        }
        Action::Move => {
            config.move_relative = if config.move_relative == Aim::Head { Aim::Controller } else { Aim::Head }
        }
        Action::Hand => config.left_handed = !config.left_handed,
        Action::Hud => {
            config.hud = match config.hud {
                HudMode::View => HudMode::Wrist,
                HudMode::Wrist => HudMode::Off,
                HudMode::Off => HudMode::View,
            }
        }
        Action::WorldScale => config.world_scale = next(&[0.5, 0.75, 1.0, 1.25, 1.5, 2.0], config.world_scale),
        Action::Controllers => config.show_controllers = !config.show_controllers,
        Action::Mirror => config.mirror_to_desktop = !config.mirror_to_desktop,
        _ => return false,
    }
    true
}

/// The row under a point of the menu's picture, 0..1 across and down.
pub fn row_at(page: Page, u: f32, v: f32) -> Option<usize> {
    let y = (v * height(page) as f32) as i32 - TOP;
    let x = (u * WIDTH as f32) as i32;
    if y < 0 || !(4..WIDTH as i32 - 4).contains(&x) {
        return None;
    }
    let row = (y / ROW) as usize;
    (row < rows(page).len() && y % ROW < ROW - 2).then_some(row)
}

/// The menu's picture, `hover` the row pointed at.
pub fn picture(page: Page, hover: Option<usize>, config: &Config) -> Vec<u8> {
    let height = height(page);
    let mut c = Canvas::new(WIDTH, height);
    c.fill(0, 0, WIDTH as i32, height as i32, [18, 18, 24, 225]);
    let title = match page {
        Page::Main => "Visor VR",
        Page::Settings => "Paramètres VR",
    };
    let tw = Canvas::text_width(title);
    c.text((WIDTH as i32 - tw) / 2, 8, title, [255, 220, 120, 255]);
    for (i, action) in rows(page).iter().enumerate() {
        let y = TOP + i as i32 * ROW;
        let lit = hover == Some(i);
        let face = if lit { [90, 110, 170, 240] } else { [55, 55, 70, 230] };
        c.fill(4, y, WIDTH as i32 - 8, ROW - 2, face);
        let edge = if lit { [255, 255, 255, 255] } else { [20, 20, 20, 255] };
        c.fill(4, y, WIDTH as i32 - 8, 1, edge);
        c.fill(4, y + ROW - 3, WIDTH as i32 - 8, 1, edge);
        let text = label(*action, config);
        let w = Canvas::text_width(&text);
        c.text((WIDTH as i32 - w) / 2, y + 6, &text, [240, 240, 240, 255]);
    }
    c.pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_found_where_drawn() {
        for page in [Page::Main, Page::Settings] {
            let h = height(page) as f32;
            for i in 0..rows(page).len() {
                let v = (TOP + i as i32 * ROW + ROW / 2) as f32 / h;
                assert_eq!(row_at(page, 0.5, v), Some(i));
            }
            assert_eq!(row_at(page, 0.5, 2.0 / h), None);
            assert_eq!(picture(page, Some(0), &Config::default()).len(), (WIDTH * height(page) * 4) as usize);
        }
    }

    #[test]
    fn settings_cycle_round() {
        let mut config = Config::default();
        let start = config.snap_turn_degrees;
        for _ in 0..5 {
            assert!(cycle(Action::SnapTurn, &mut config));
        }
        assert_eq!(config.snap_turn_degrees, start);
        assert!(!cycle(Action::Resume, &mut config));
    }
}

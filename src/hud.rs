// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The VR HUD: health, food, armour, air, the hotbar and the off hand, composed on the CPU into
//! one small RGBA picture that the eyes show on a floating panel.
//!
//! In single player the integrated server reads the exact inventory. On a remote server, where
//! the client API has no read of each hotbar slot, the hotbar is learnt as it is used: the item in
//! the main hand is the selected slot's, and an item that leaves the inventory leaves the hotbar.
//! The selected slot itself is always exact.

/// The panel's picture size in pixels.
pub const WIDTH: u32 = 206;
pub const HEIGHT: u32 = 46;

/// The VR inventory's picture size in pixels.
pub const INVENTORY_WIDTH: u32 = 320;
pub const INVENTORY_HEIGHT: u32 = 120;

/// The VR inventory's 2x2 crafting cells and its result, numbered past the inventory's slots.
pub const CRAFT_CELLS: [u32; 4] = [100, 101, 102, 103];
pub const CRAFT_RESULT: u32 = 110;

/// The VR inventory's slots: the inventory's slot numbers (0..8 hotbar, 9..35 main, 36..39 feet
/// to head, 40 off hand), the crafting cells and result, and each slot frame's top-left pixel
/// (22x22).
pub fn inventory_layout() -> Vec<(u32, i32, i32)> {
    let mut slots = vec![
        (39, 2, 2),
        (38, 2, 24),
        (37, 2, 46),
        (36, 2, 68),
        (40, 2, 96),
        (100, 236, 13),
        (101, 258, 13),
        (102, 236, 35),
        (103, 258, 35),
        (110, 296, 24),
    ];
    for row in 0..3 {
        for col in 0..9 {
            slots.push((9 + row * 9 + col, 28 + col as i32 * 22, 2 + row as i32 * 22));
        }
    }
    for col in 0..9 {
        slots.push((col, 28 + col as i32 * 22, 74));
    }
    slots
}

/// The slot under a point of the inventory's picture, 0..1 across and down.
pub fn inventory_slot_at(u: f32, v: f32) -> Option<u32> {
    let x = (u * INVENTORY_WIDTH as f32) as i32;
    let y = (v * INVENTORY_HEIGHT as f32) as i32;
    inventory_layout()
        .into_iter()
        .find(|(_, sx, sy)| x >= *sx && x < sx + 22 && y >= *sy && y < sy + 22)
        .map(|(slot, _, _)| slot)
}

/// Whether `id` may go into inventory slot `slot` (armour slots take their own piece).
pub fn fits_slot(id: &str, slot: u32) -> bool {
    let name = id.rsplit(':').next().unwrap_or(id);
    match slot {
        39 => name.ends_with("_helmet") || name.ends_with("_head") || name.ends_with("_skull") || name == "carved_pumpkin",
        38 => name.ends_with("_chestplate") || name == "elytra",
        37 => name.ends_with("_leggings"),
        36 => name.ends_with("_boots"),
        _ => true,
    }
}

/// The health HUD's numbers, as the game lays out its own rows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vitals {
    pub health: f32,
    pub max_health: f32,
    pub absorption: f32,
    pub armor: i32,
    pub food: i32,
    pub air: i32,
    pub max_air: i32,
    pub under_water: bool,
}

/// One item as the HUD shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub id: String,
    pub count: u32,
}

/// A 16x16 RGBA icon, or a colour standing in for an item with no texture found.
#[derive(Clone)]
pub enum Icon {
    Pixels(Vec<u8>),
    Swatch([u8; 3]),
}

#[derive(Default)]
pub struct Hud {
    pub vitals: Option<Vitals>,
    pub selected: usize,
    pub hotbar: [Option<Shown>; 9],
    pub off_hand: Option<Shown>,
    icons: std::collections::HashMap<String, Icon>,
    /// Settings hurting VR, shown as short codes in the HUD's corner (`VSYNC`, `FPS`, `DIST`).
    warnings: Vec<&'static str>,
    /// The whole inventory as the integrated server last read it (single player), and when.
    server: Option<(std::time::Instant, Vec<(u32, Shown)>)>,
    /// Bumps whenever the server's inventory read changes.
    pub inventory_version: u64,
    /// Bumps whenever the picture changes.
    pub version: u64,
    picture: std::sync::Arc<Vec<u8>>,
    dirty: bool,
}

impl Hud {
    pub fn set_vitals(&mut self, vitals: Vitals) {
        if self.vitals != Some(vitals) {
            self.vitals = Some(vitals);
            self.dirty = true;
        }
    }

    /// The local player's inventory slots as the integrated server holds them: exact hotbar
    /// (slots 0 to 8) and off hand (40). Read while playing single player.
    pub fn set_server_inventory(&mut self, slots: Vec<(u32, Shown)>) {
        let mut hotbar: [Option<Shown>; 9] = Default::default();
        let mut off = None;
        for (slot, shown) in &slots {
            match *slot {
                0..=8 => hotbar[*slot as usize] = Some(shown.clone()),
                40 => off = Some(shown.clone()),
                _ => {}
            }
        }
        if hotbar != self.hotbar || off != self.off_hand {
            self.hotbar = hotbar;
            self.off_hand = off;
            self.dirty = true;
        }
        if self.server.as_ref().is_none_or(|(_, before)| *before != slots) {
            self.inventory_version += 1;
        }
        self.server = Some((std::time::Instant::now(), slots));
    }

    /// The inventory's slots, while the integrated server's read is fresh (single player).
    pub fn inventory(&self) -> Option<&[(u32, Shown)]> {
        self.server
            .as_ref()
            .filter(|_| self.server_fresh())
            .map(|(_, slots)| slots.as_slice())
    }

    /// The VR inventory's picture: `hover` and `selected` slots framed, the crafting cells
    /// showing the inventory slots they take from (`craft`) and `result` what they make.
    pub fn inventory_picture(
        &self,
        hover: Option<u32>,
        selected: Option<u32>,
        craft: [Option<u32>; 4],
        result: Option<&Shown>,
    ) -> Vec<u8> {
        let mut c = Canvas::new(INVENTORY_WIDTH, INVENTORY_HEIGHT);
        c.fill(0, 0, INVENTORY_WIDTH as i32, INVENTORY_HEIGHT as i32, [18, 18, 24, 215]);
        let slots = self.inventory().unwrap_or(&[]);
        c.text(236, 60, "Craft", [200, 200, 200, 255]);
        // The arrow from the grid to its result.
        c.fill(282, 34, 10, 2, [200, 200, 200, 255]);
        c.fill(289, 31, 2, 8, [200, 200, 200, 255]);
        for (slot, x, y) in inventory_layout() {
            if slot >= 100 {
                let edge = if hover == Some(slot) || selected == Some(slot) {
                    [255, 255, 255, 255]
                } else {
                    [110, 110, 110, 220]
                };
                c.slot_framed(x, y, edge, hover == Some(slot));
                let shown = if slot == CRAFT_RESULT {
                    result.cloned()
                } else {
                    craft[(slot - 100) as usize]
                        .and_then(|from| slots.iter().find(|(s, _)| *s == from))
                        .map(|(_, s)| Shown {
                            id: s.id.clone(),
                            count: 1,
                        })
                };
                if let Some(shown) = shown {
                    self.item(&mut c, x + 3, y + 3, &shown);
                }
                continue;
            }
            let edge = if selected == Some(slot) {
                [255, 210, 60, 255]
            } else if hover == Some(slot) {
                [255, 255, 255, 255]
            } else {
                [110, 110, 110, 220]
            };
            c.slot_framed(x, y, edge, selected == Some(slot) || hover == Some(slot));
            if let Some((_, shown)) = slots.iter().find(|(s, _)| *s == slot) {
                self.item(&mut c, x + 3, y + 3, shown);
            }
        }
        c.pixels
    }

    /// The server's read is recent enough to trust over what the client learnt.
    fn server_fresh(&self) -> bool {
        self.server
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed().as_secs_f32() < 2.0)
    }

    /// The local player's state this tick: the selected slot, both hands, and the ids of every
    /// item still in the main inventory (`None` when it could not be read).
    pub fn set_player(
        &mut self,
        selected: usize,
        main: Option<Shown>,
        off: Option<Shown>,
        inventory: Option<&[String]>,
    ) {
        let selected = selected.min(8);
        if self.server_fresh() {
            if selected != self.selected {
                self.selected = selected;
                self.dirty = true;
            }
            return;
        }
        let mut hotbar = self.hotbar.clone();
        hotbar[selected] = main;
        if let Some(ids) = inventory {
            for (slot, shown) in hotbar.iter_mut().enumerate() {
                if slot != selected
                    && shown.as_ref().is_some_and(|s| !ids.iter().any(|id| *id == s.id))
                {
                    *shown = None;
                }
            }
        }
        if selected != self.selected || hotbar != self.hotbar || off != self.off_hand {
            self.selected = selected;
            self.hotbar = hotbar;
            self.off_hand = off;
            self.dirty = true;
        }
    }

    pub fn set_warnings(&mut self, warnings: Vec<&'static str>) {
        if warnings != self.warnings {
            self.warnings = warnings;
            self.dirty = true;
        }
    }

    /// Item ids shown that have no icon yet.
    pub fn missing_icons(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .hotbar
            .iter()
            .chain(std::iter::once(&self.off_hand))
            .flatten()
            .chain(self.server.iter().flat_map(|(_, slots)| slots.iter().map(|(_, s)| s)))
            .map(|s| s.id.clone())
            .filter(|id| !self.icons.contains_key(id))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn set_icon(&mut self, id: String, icon: Icon) {
        self.icons.insert(id, icon);
        self.dirty = true;
    }

    /// The picture, composed again when something changed.
    pub fn picture(&mut self) -> std::sync::Arc<Vec<u8>> {
        if self.dirty || self.picture.is_empty() {
            self.dirty = false;
            self.picture = std::sync::Arc::new(self.compose());
            self.version += 1;
        }
        self.picture.clone()
    }

    /// Whether the picture changed since `version`.
    pub fn changed_since(&self, version: u64) -> bool {
        self.dirty || self.picture.is_empty() || self.version != version
    }

    fn compose(&self) -> Vec<u8> {
        let mut c = Canvas::new(WIDTH, HEIGHT);
        if let Some(v) = self.vitals {
            // Hearts (left), food (right), armour above the hearts, air above the food.
            let hearts = ((v.max_health.max(1.0) / 2.0).ceil() as i32).clamp(1, 10);
            for i in 0..hearts {
                let x = 24 + i * 8;
                c.sprite(x, 12, &HEART, CONTAINER);
                let left = v.health - (i * 2) as f32;
                if left >= 2.0 {
                    c.sprite(x, 12, &HEART_FILL, RED);
                } else if left >= 1.0 {
                    c.sprite_half(x, 12, &HEART_FILL, RED);
                }
            }
            let gold = ((v.absorption / 2.0).ceil() as i32).clamp(0, 10);
            for i in 0..gold {
                c.sprite(24 + i * 8, 3, &HEART, CONTAINER);
                let left = v.absorption - (i * 2) as f32;
                if left >= 2.0 {
                    c.sprite(24 + i * 8, 3, &HEART_FILL, GOLD);
                } else if left > 0.0 {
                    c.sprite_half(24 + i * 8, 3, &HEART_FILL, GOLD);
                }
            }
            if gold == 0 && v.armor > 0 {
                for i in 0..10 {
                    let x = 24 + i * 8;
                    let left = v.armor - i * 2;
                    c.sprite(x, 3, &SHIELD, CONTAINER);
                    if left >= 2 {
                        c.sprite(x, 3, &SHIELD_FILL, IRON);
                    } else if left == 1 {
                        c.sprite_half(x, 3, &SHIELD_FILL, IRON);
                    }
                }
            }
            for i in 0..10 {
                let x = WIDTH as i32 - 9 - i * 8;
                c.sprite(x, 12, &FOOD, CONTAINER);
                let left = v.food - i * 2;
                if left >= 2 {
                    c.sprite(x, 12, &FOOD_FILL, BROWN);
                } else if left == 1 {
                    c.sprite_half_right(x, 12, &FOOD_FILL, BROWN);
                }
            }
            if v.under_water || v.air < v.max_air {
                let full = if v.max_air > 0 {
                    ((v.air.max(0) * 10 + v.max_air - 1) / v.max_air).clamp(0, 10)
                } else {
                    0
                };
                for i in 0..full {
                    c.sprite(WIDTH as i32 - 9 - i * 8, 3, &BUBBLE, AQUA);
                }
            }
        }
        // Settings to fix, above the off hand.
        for (line, word) in self.warnings.iter().take(3).enumerate() {
            c.word(1, 1 + line as i32 * 7, word, [255, 150, 40, 255]);
        }
        // The off hand, then the nine hotbar slots.
        c.slot(0, 23, false);
        if let Some(shown) = &self.off_hand {
            self.item(&mut c, 3, 26, shown);
        }
        for slot in 0..9 {
            let x = 24 + slot as i32 * 20;
            c.slot(x - 1, 23, slot == self.selected);
            if let Some(shown) = &self.hotbar[slot] {
                self.item(&mut c, x + 2, 26, shown);
            }
        }
        c.pixels
    }

    fn item(&self, c: &mut Canvas, x: i32, y: i32, shown: &Shown) {
        match self.icons.get(&shown.id) {
            Some(Icon::Pixels(p)) => c.image(x, y, 16, 16, p),
            Some(Icon::Swatch(rgb)) => c.fill(x + 2, y + 2, 12, 12, [rgb[0], rgb[1], rgb[2], 255]),
            None => c.fill(x + 4, y + 4, 8, 8, [120, 120, 120, 255]),
        }
        if shown.count > 1 {
            c.number(x + 17, y + 11, shown.count);
        }
    }
}

/// A colour standing in for an item with no texture found: stable per id.
pub fn swatch(id: &str) -> [u8; 3] {
    let mut h: u32 = 2166136261;
    for b in id.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    [
        90 + (h & 0x7f) as u8,
        90 + ((h >> 8) & 0x7f) as u8,
        90 + ((h >> 16) & 0x7f) as u8,
    ]
}

/// A sprite's pixels (RGBA8, square, `edge` wide) brought to 16x16, nearest.
pub fn icon_from_sprite(rgba: &[u8]) -> Option<Vec<u8>> {
    let edge = ((rgba.len() / 4) as f64).sqrt() as usize;
    if edge == 0 || edge * edge * 4 != rgba.len() {
        return None;
    }
    let mut out = vec![0u8; 16 * 16 * 4];
    for y in 0..16 {
        for x in 0..16 {
            let sx = x * edge / 16;
            let sy = y * edge / 16;
            let from = (sy * edge + sx) * 4;
            out[(y * 16 + x) * 4..(y * 16 + x) * 4 + 4].copy_from_slice(&rgba[from..from + 4]);
        }
    }
    Some(out)
}

/// The texture names an item's icon may be found under, best first.
pub fn icon_textures(id: &str) -> Vec<String> {
    let (ns, name) = id.split_once(':').unwrap_or(("minecraft", id));
    vec![
        format!("{ns}:item/{name}"),
        format!("{ns}:block/{name}"),
        format!("{ns}:block/{name}_side"),
        format!("{ns}:block/{name}_top"),
        format!("{ns}:block/{name}_front"),
    ]
}

// ---- Pixel drawing --------------------------------------------------------------------------

const CONTAINER: [u8; 4] = [25, 25, 25, 230];
const RED: [u8; 4] = [220, 30, 30, 255];
const GOLD: [u8; 4] = [240, 200, 40, 255];
const IRON: [u8; 4] = [215, 215, 225, 255];
const BROWN: [u8; 4] = [190, 120, 60, 255];
const AQUA: [u8; 4] = [90, 170, 255, 255];

// 7x7 shapes: the outline, then what fills it.
const HEART: [&str; 7] = [
    ".##.##.", "#######", "#######", "#######", ".#####.", "..###..", "...#...",
];
const HEART_FILL: [&str; 7] = [
    ".......", ".##.##.", ".#####.", ".#####.", "..###..", "...#...", ".......",
];
const SHIELD: [&str; 7] = [
    "#######", "#######", "#######", "#######", ".#####.", "..###..", "...#...",
];
const SHIELD_FILL: [&str; 7] = [
    ".......", ".#####.", ".#####.", ".#####.", "..###..", "...#...", ".......",
];
const FOOD: [&str; 7] = [
    "...###.", "..#####", ".######", "#######", "######.", ".####..", "#.#....",
];
const FOOD_FILL: [&str; 7] = [
    ".......", "...###.", "..####.", ".#####.", ".####..", "..##...", ".......",
];
const BUBBLE: [&str; 7] = [
    "..###..", ".#...#.", "#.#...#", "#.....#", "#.....#", ".#...#.", "..###..",
];

const DIGITS: [[&str; 5]; 10] = [
    ["###", "#.#", "#.#", "#.#", "###"],
    [".#.", "##.", ".#.", ".#.", "###"],
    ["###", "..#", "###", "#..", "###"],
    ["###", "..#", ".##", "..#", "###"],
    ["#.#", "#.#", "###", "..#", "..#"],
    ["###", "#..", "###", "..#", "###"],
    ["###", "#..", "###", "#.#", "###"],
    ["###", "..#", ".#.", ".#.", ".#."],
    ["###", "#.#", "###", "#.#", "###"],
    ["###", "#.#", "###", "..#", "###"],
];

/// The few letters the warnings use, 3x5.
fn letter(c: u8) -> Option<[&'static str; 5]> {
    Some(match c {
        b'C' => ["###", "#..", "#..", "#..", "###"],
        b'D' => ["##.", "#.#", "#.#", "#.#", "##."],
        b'F' => ["###", "#..", "##.", "#..", "#.."],
        b'I' => ["###", ".#.", ".#.", ".#.", "###"],
        b'N' => ["#.#", "###", "###", "#.#", "#.#"],
        b'P' => ["##.", "#.#", "##.", "#..", "#.."],
        b'S' => ["###", "#..", "###", "..#", "###"],
        b'T' => ["###", ".#.", ".#.", ".#.", ".#."],
        b'V' => ["#.#", "#.#", "#.#", "#.#", ".#."],
        b'Y' => ["#.#", "#.#", ".#.", ".#.", ".#."],
        b'0'..=b'9' => DIGITS[(c - b'0') as usize],
        _ => return None,
    })
}

/// Minecraft's own font (`font/ascii.png` from the client jar): each printable ASCII glyph's
/// 8x8 coverage and width.
pub struct Font {
    glyphs: Vec<([bool; 64], u8)>,
}

static FONT: std::sync::OnceLock<Font> = std::sync::OnceLock::new();

impl Font {
    /// The 128x128 sheet, 16 glyphs a row, as RGBA8.
    pub fn from_sheet(width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        if width != 128 || height != 128 || rgba.len() != 128 * 128 * 4 {
            return None;
        }
        let mut glyphs = Vec::with_capacity(128);
        for code in 0..128usize {
            let (gx, gy) = ((code % 16) * 8, (code / 16) * 8);
            let mut bits = [false; 64];
            let mut width = 0u8;
            for y in 0..8 {
                for x in 0..8 {
                    let i = ((gy + y) * 128 + gx + x) * 4;
                    if rgba[i + 3] > 127 {
                        bits[y * 8 + x] = true;
                        width = width.max(x as u8 + 1);
                    }
                }
            }
            if code == b' ' as usize {
                width = 3;
            }
            glyphs.push((bits, width));
        }
        Some(Self { glyphs })
    }
}

pub fn set_font(font: Font) {
    let _ = FONT.set(font);
}

/// A letter with its accent dropped: the ASCII sheet has none.
fn plain(c: char) -> char {
    match c {
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'É' | 'È' | 'Ê' => 'E',
        'à' | 'â' | 'ä' => 'a',
        'À' | 'Â' => 'A',
        'ù' | 'û' | 'ü' => 'u',
        'ô' | 'ö' => 'o',
        'î' | 'ï' => 'i',
        'ç' => 'c',
        'Ç' => 'C',
        c => c,
    }
}

/// A picture to draw the HUD and the VR menus on.
pub(crate) struct Canvas {
    width: u32,
    height: u32,
    pub(crate) pixels: Vec<u8>,
}

impl Canvas {
    /// How wide `text` is in pixels, in Minecraft's font.
    pub(crate) fn text_width(text: &str) -> i32 {
        let Some(font) = FONT.get() else {
            return text.chars().count() as i32 * 4;
        };
        text.chars()
            .map(|c| {
                let code = plain(c) as usize;
                font.glyphs.get(code).map_or(4, |(_, w)| *w as i32 + 1)
            })
            .sum()
    }

    /// `text` in Minecraft's font with its shadow, top-left at (`x`, `y`). Without the font
    /// (no client jar), upper-case words in the small built-in letters.
    pub(crate) fn text(&mut self, x: i32, y: i32, text: &str, rgba: [u8; 4]) {
        let Some(font) = FONT.get() else {
            self.word(x, y + 1, &text.to_uppercase(), rgba);
            return;
        };
        let shadow = [rgba[0] / 4, rgba[1] / 4, rgba[2] / 4, rgba[3]];
        let mut at = x;
        for c in text.chars() {
            let Some((bits, width)) = font.glyphs.get(plain(c) as usize) else {
                at += 4;
                continue;
            };
            for (pass, color, dx) in [(0, shadow, 1), (1, rgba, 0)] {
                let _ = pass;
                for gy in 0..8 {
                    for gx in 0..8 {
                        if bits[gy * 8 + gx] {
                            self.put(at + gx as i32 + dx, y + gy as i32 + dx, color);
                        }
                    }
                }
            }
            at += *width as i32 + 1;
        }
    }

    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    fn put(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || rgba[3] == 0 {
            return;
        }
        let i = ((y as u32 * self.width + x as u32) * 4) as usize;
        let a = rgba[3] as u32;
        for k in 0..3 {
            let below = self.pixels[i + k] as u32;
            self.pixels[i + k] = ((rgba[k] as u32 * a + below * (255 - a)) / 255) as u8;
        }
        let below = self.pixels[i + 3] as u32;
        self.pixels[i + 3] = (a + below * (255 - a) / 255).min(255) as u8;
    }

    pub(crate) fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
        for dy in 0..h {
            for dx in 0..w {
                self.put(x + dx, y + dy, rgba);
            }
        }
    }

    fn shape(&mut self, x: i32, y: i32, rows: &[&str], rgba: [u8; 4], columns: std::ops::Range<i32>) {
        for (dy, row) in rows.iter().enumerate() {
            for (dx, c) in row.bytes().enumerate() {
                if c == b'#' && columns.contains(&(dx as i32)) {
                    self.put(x + dx as i32, y + dy as i32, rgba);
                }
            }
        }
    }

    fn sprite(&mut self, x: i32, y: i32, rows: &[&str], rgba: [u8; 4]) {
        self.shape(x, y, rows, rgba, 0..16);
    }

    fn sprite_half(&mut self, x: i32, y: i32, rows: &[&str], rgba: [u8; 4]) {
        self.shape(x, y, rows, rgba, 0..4);
    }

    fn sprite_half_right(&mut self, x: i32, y: i32, rows: &[&str], rgba: [u8; 4]) {
        self.shape(x, y, rows, rgba, 3..16);
    }

    fn image(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: &[u8]) {
        for dy in 0..h {
            for dx in 0..w {
                let i = ((dy * w + dx) * 4) as usize;
                self.put(x + dx, y + dy, [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]);
            }
        }
    }

    /// A slot's frame, 22x22, in `edge`'s colour (doubled when `bold`).
    pub(crate) fn slot_framed(&mut self, x: i32, y: i32, edge: [u8; 4], bold: bool) {
        self.fill(x, y, 22, 22, [0, 0, 0, 150]);
        self.fill(x, y, 22, 1, edge);
        self.fill(x, y + 21, 22, 1, edge);
        self.fill(x, y, 1, 22, edge);
        self.fill(x + 21, y, 1, 22, edge);
        if bold {
            self.fill(x + 1, y + 1, 20, 1, edge);
            self.fill(x + 1, y + 20, 20, 1, edge);
            self.fill(x + 1, y + 1, 1, 20, edge);
            self.fill(x + 20, y + 1, 1, 20, edge);
        }
    }

    /// A hotbar slot's frame, 22x22.
    fn slot(&mut self, x: i32, y: i32, selected: bool) {
        self.fill(x, y, 22, 22, [0, 0, 0, 150]);
        let edge = if selected {
            [255, 255, 255, 255]
        } else {
            [110, 110, 110, 220]
        };
        self.fill(x, y, 22, 1, edge);
        self.fill(x, y + 21, 22, 1, edge);
        self.fill(x, y, 1, 22, edge);
        self.fill(x + 21, y, 1, 22, edge);
        if selected {
            self.fill(x + 1, y + 1, 20, 1, edge);
            self.fill(x + 1, y + 20, 20, 1, edge);
            self.fill(x + 1, y + 1, 1, 20, edge);
            self.fill(x + 20, y + 1, 1, 20, edge);
        }
    }

    /// A short upper-case word, top-left at (`x`, `y`), with a shadow.
    fn word(&mut self, x: i32, y: i32, text: &str, rgba: [u8; 4]) {
        let mut at = x;
        for c in text.bytes() {
            if let Some(glyph) = letter(c) {
                self.shape(at + 1, y + 1, &glyph, [0, 0, 0, 255], 0..3);
                self.shape(at, y, &glyph, rgba, 0..3);
            }
            at += 4;
        }
    }

    /// `n` right-aligned so its last digit ends at `right`, top at `y`, with a shadow.
    fn number(&mut self, right: i32, y: i32, n: u32) {
        let text = n.to_string();
        let mut x = right - text.len() as i32 * 4 + 1;
        for c in text.bytes() {
            let d = &DIGITS[(c - b'0') as usize];
            self.shape(x + 1, y + 1, d, [40, 40, 40, 255], 0..3);
            self.shape(x, y, d, [255, 255, 255, 255], 0..3);
            x += 4;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selected_slot_learns_the_main_hand_item() {
        let mut hud = Hud::default();
        let sword = Shown {
            id: "minecraft:iron_sword".into(),
            count: 1,
        };
        hud.set_player(2, Some(sword.clone()), None, None);
        hud.set_player(3, None, None, Some(&["minecraft:iron_sword".to_owned()]));
        assert_eq!(hud.hotbar[2], Some(sword));
        assert_eq!(hud.selected, 3);
        // Gone from the inventory: gone from the hotbar.
        hud.set_player(3, None, None, Some(&[]));
        assert_eq!(hud.hotbar[2], None);
    }

    #[test]
    fn the_server_inventory_is_exact() {
        let mut hud = Hud::default();
        let shown = |id: &str| Shown {
            id: id.into(),
            count: 3,
        };
        hud.set_server_inventory(vec![(0, shown("a")), (8, shown("b")), (20, shown("c")), (40, shown("d"))]);
        assert_eq!(hud.hotbar[0], Some(shown("a")));
        assert_eq!(hud.hotbar[8], Some(shown("b")));
        assert_eq!(hud.off_hand, Some(shown("d")));
        // The client's guesses don't override it while it is fresh; the selection still moves.
        hud.set_player(4, Some(shown("z")), None, Some(&[]));
        assert_eq!(hud.hotbar[4], None);
        assert_eq!(hud.selected, 4);
    }

    #[test]
    fn inventory_slots_are_found_where_drawn() {
        let layout = inventory_layout();
        assert_eq!(layout.len(), 46);
        for (slot, x, y) in layout {
            let u = (x as f32 + 11.0) / INVENTORY_WIDTH as f32;
            let v = (y as f32 + 11.0) / INVENTORY_HEIGHT as f32;
            assert_eq!(inventory_slot_at(u, v), Some(slot));
        }
        assert!(fits_slot("minecraft:iron_helmet", 39));
        assert!(!fits_slot("minecraft:dirt", 36));
        assert!(fits_slot("minecraft:dirt", 12));
        let hud = Hud::default();
        assert_eq!(
            hud.inventory_picture(Some(3), None, [Some(4), None, None, None], None).len(),
            (INVENTORY_WIDTH * INVENTORY_HEIGHT * 4) as usize
        );
    }

    #[test]
    fn the_picture_has_the_panel_size_and_versions() {
        let mut hud = Hud::default();
        hud.set_vitals(Vitals {
            health: 15.0,
            max_health: 20.0,
            food: 7,
            max_air: 300,
            air: 300,
            ..Default::default()
        });
        let len = hud.picture().len();
        assert_eq!(len, (WIDTH * HEIGHT * 4) as usize);
        let v = hud.version;
        assert!(!hud.changed_since(v));
        hud.set_player(5, None, None, None);
        assert!(hud.changed_since(v));
    }

    #[test]
    fn sprites_shrink_to_sixteen() {
        assert_eq!(icon_from_sprite(&vec![255u8; 32 * 32 * 4]).unwrap().len(), 16 * 16 * 4);
        assert!(icon_from_sprite(&[1, 2, 3]).is_none());
        assert_eq!(icon_textures("minecraft:stone")[1], "minecraft:block/stone");
    }
}

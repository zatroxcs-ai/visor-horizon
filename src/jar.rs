// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Item icons from the player's own Minecraft client jar (the one Horizon prepares its resources
//! from): `assets/minecraft/textures/{item,block}/*.png`, read on demand.
//!
//! Horizon's sprite reads only hold the textures block models use, so most items (tools, food...)
//! have no sprite there; the jar has every one.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

struct Entry {
    method: u16,
    compressed: u32,
    local: u32,
}

pub struct Jar {
    file: File,
    entries: HashMap<String, Entry>,
}

impl Jar {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let mut file = File::open(path)?;
        let len = file.seek(SeekFrom::End(0))?;
        let tail = len.min(66_000);
        file.seek(SeekFrom::Start(len - tail))?;
        let mut end = vec![0u8; tail as usize];
        file.read_exact(&mut end)?;
        let at = (0..end.len().saturating_sub(21))
            .rev()
            .find(|&i| end[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
            .ok_or_else(|| invalid("no zip directory"))?;
        let count = u16le(&end, at + 10) as usize;
        let size = u32le(&end, at + 12) as usize;
        let offset = u32le(&end, at + 16) as u64;
        file.seek(SeekFrom::Start(offset))?;
        let mut dir = vec![0u8; size];
        file.read_exact(&mut dir)?;
        let mut entries = HashMap::with_capacity(count);
        let mut i = 0;
        while i + 46 <= dir.len() && dir[i..i + 4] == [0x50, 0x4b, 0x01, 0x02] {
            let method = u16le(&dir, i + 10);
            let compressed = u32le(&dir, i + 20);
            let name_len = u16le(&dir, i + 28) as usize;
            let extra = u16le(&dir, i + 30) as usize;
            let comment = u16le(&dir, i + 32) as usize;
            let local = u32le(&dir, i + 42);
            let name = String::from_utf8_lossy(&dir[i + 46..(i + 46 + name_len).min(dir.len())]).into_owned();
            entries.insert(
                name,
                Entry {
                    method,
                    compressed,
                    local,
                },
            );
            i += 46 + name_len + extra + comment;
        }
        Ok(Self { file, entries })
    }

    pub fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        let entry = self.entries.get(name)?;
        let mut header = [0u8; 30];
        self.file.seek(SeekFrom::Start(entry.local as u64)).ok()?;
        self.file.read_exact(&mut header).ok()?;
        if header[..4] != [0x50, 0x4b, 0x03, 0x04] {
            return None;
        }
        let skip = u16le(&header, 26) as i64 + u16le(&header, 28) as i64;
        self.file.seek(SeekFrom::Current(skip)).ok()?;
        let mut raw = vec![0u8; entry.compressed as usize];
        self.file.read_exact(&mut raw).ok()?;
        match entry.method {
            0 => Some(raw),
            8 => miniz_oxide::inflate::decompress_to_vec(&raw).ok(),
            _ => None,
        }
    }
}

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn invalid(why: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, why)
}

/// Where the client jar may be, best first.
pub fn candidates(configured: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = configured {
        out.push(path.to_path_buf());
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let appdata = PathBuf::from(appdata);
        out.push(appdata.join(r"horizon-launcher\minecraft\versions\26.3\26.3.jar"));
        out.push(appdata.join(r".minecraft\versions\26.3\26.3.jar"));
    }
    out
}

/// A PNG as RGBA8 rows: (width, height, pixels).
pub fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let n = (w * h) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..n * 4].to_vec(),
        png::ColorType::Rgb => buf[..n * 3]
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..n * 2]
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..n].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    Some((w, h, rgba))
}

/// The top square of a picture (an animated texture's first frame), as RGBA8.
pub fn first_square(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let edge = width.min(height) as usize;
    let mut out = Vec::with_capacity(edge * edge * 4);
    for y in 0..edge {
        let row = y * width as usize * 4;
        out.extend_from_slice(&rgba[row..row + edge * 4]);
    }
    out
}

/// The texture files an item's icon may be, best first.
pub fn icon_paths(id: &str) -> Vec<String> {
    let (ns, name) = id.split_once(':').unwrap_or(("minecraft", id));
    let mut names = vec![name.to_owned()];
    // Shaped blocks draw with their material's texture.
    for suffix in [
        "_stairs",
        "_slab",
        "_wall",
        "_fence_gate",
        "_fence",
        "_pressure_plate",
        "_button",
        "_carpet",
        "_pane",
    ] {
        if let Some(base) = name.strip_suffix(suffix) {
            names.push(base.to_owned());
            names.push(format!("{base}s"));
            names.push(format!("{base}_planks"));
            names.push(format!("{base}_block"));
            names.push(base.replace("_brick", "_bricks"));
        }
    }
    let mut out = Vec::new();
    for n in &names {
        out.push(format!("assets/{ns}/textures/item/{n}.png"));
    }
    for n in &names {
        for side in ["", "_side", "_top", "_front", "_0"] {
            out.push(format!("assets/{ns}/textures/block/{n}{side}.png"));
        }
    }
    out
}

/// An item's 16x16 RGBA icon from the jar.
pub fn item_icon(jar: &mut Jar, id: &str) -> Option<Vec<u8>> {
    for path in icon_paths(id) {
        if let Some(bytes) = jar.read(&path)
            && let Some((w, h, rgba)) = decode_png(&bytes)
        {
            return crate::hud::icon_from_sprite(&first_square(w, h, &rgba));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn stairs_look_for_their_planks() {
        let paths = super::icon_paths("minecraft:oak_stairs");
        assert!(paths.iter().any(|p| p == "assets/minecraft/textures/block/oak_planks.png"));
        assert_eq!(paths[0], "assets/minecraft/textures/item/oak_stairs.png");
    }

    /// Reads real icons from the client jar when this computer has one.
    #[test]
    fn icons_from_the_installed_jar() {
        let Some(path) = super::candidates(None).into_iter().find(|p| p.is_file()) else {
            return;
        };
        let mut jar = super::Jar::open(&path).expect("jar opens");
        for id in ["minecraft:diamond_sword", "minecraft:dirt", "minecraft:oak_stairs", "minecraft:apple"] {
            let icon = super::item_icon(&mut jar, id);
            assert_eq!(icon.map(|i| i.len()), Some(16 * 16 * 4), "{id}");
        }
    }
}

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

/// A PNG as RGBA8 rows: (width, height, pixels). 8-bit, non-interlaced pictures (every
/// vanilla texture): grey, RGB, palette (with its transparency), grey with alpha and RGBA.
pub fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() < 8 || bytes[..8] != [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        return None;
    }
    let (mut width, mut height, mut color, mut depth, mut interlace) = (0u32, 0u32, 0u8, 0u8, 0u8);
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut alpha: Vec<u8> = Vec::new();
    let mut data = Vec::new();
    let mut i = 8;
    while i + 8 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
        let kind = &bytes[i + 4..i + 8];
        let body = bytes.get(i + 8..i + 8 + len)?;
        match kind {
            b"IHDR" if len >= 13 => {
                width = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                height = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
                depth = body[8];
                color = body[9];
                interlace = body[12];
            }
            b"PLTE" => palette = body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"tRNS" => alpha = body.to_vec(),
            b"IDAT" => data.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        i += 12 + len;
    }
    let channels = match color {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    // Palette and grey pictures may pack 1, 2 or 4 bits a pixel; the others are 8-bit here.
    let sub_byte = matches!(color, 0 | 3) && matches!(depth, 1 | 2 | 4);
    if !(depth == 8 || sub_byte)
        || interlace != 0
        || width == 0
        || height == 0
        || width > 4096
        || height > 4096
    {
        return None;
    }
    let bits = channels * depth as usize;
    // What filters compare against: the byte one whole pixel back (at least one byte).
    let step = (bits / 8).max(1);
    let stride = (width as usize * bits).div_ceil(8);
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&data).ok()?;
    if raw.len() < (stride + 1) * height as usize {
        return None;
    }
    // Undo each row's filter.
    let mut rows = vec![0u8; stride * height as usize];
    for y in 0..height as usize {
        let filter = raw[y * (stride + 1)];
        let src = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for x in 0..stride {
            let a = if x >= step { rows[y * stride + x - step] as i32 } else { 0 };
            let b = if y > 0 { rows[(y - 1) * stride + x] as i32 } else { 0 };
            let c = if x >= step && y > 0 {
                rows[(y - 1) * stride + x - step] as i32
            } else {
                0
            };
            let predicted = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => return None,
            };
            rows[y * stride + x] = (src[x] as i32 + predicted) as u8;
        }
    }
    // One byte (or channel set) per pixel, sub-byte samples spread out.
    let pixels: Vec<u8> = if sub_byte {
        let per_byte = 8 / depth as usize;
        let mask = (1u16 << depth) as u8 - 1;
        let mut out = Vec::with_capacity((width * height) as usize);
        for y in 0..height as usize {
            for x in 0..width as usize {
                let byte = rows[y * stride + x / per_byte];
                let shift = 8 - depth as usize * (x % per_byte + 1);
                let mut v = (byte >> shift) & mask;
                if color == 0 {
                    v = (v as u32 * 255 / mask as u32) as u8;
                }
                out.push(v);
            }
        }
        out
    } else {
        rows
    };
    let n = (width * height) as usize;
    let rgba: Vec<u8> = match color {
        6 => pixels,
        2 => pixels.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        4 => pixels.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        0 => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => pixels
            .iter()
            .flat_map(|&k| {
                let [r, g, b] = palette.get(k as usize).copied().unwrap_or([0, 0, 0]);
                [r, g, b, alpha.get(k as usize).copied().unwrap_or(255)]
            })
            .collect(),
    };
    (rgba.len() == n * 4).then_some((width, height, rgba))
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
        for id in [
            "minecraft:diamond_sword",
            "minecraft:dirt",
            "minecraft:stone",
            "minecraft:grass_block",
            "minecraft:oak_stairs",
            "minecraft:apple",
            "minecraft:torch",
        ] {
            let icon = super::item_icon(&mut jar, id);
            assert_eq!(icon.map(|i| i.len()), Some(16 * 16 * 4), "{id}");
        }
    }

    /// Every item and block texture of the installed jar decodes.
    #[test]
    fn every_texture_of_the_installed_jar_decodes() {
        let Some(path) = super::candidates(None).into_iter().find(|p| p.is_file()) else {
            return;
        };
        let mut jar = super::Jar::open(&path).expect("jar opens");
        let names: Vec<String> = jar
            .entries
            .keys()
            .filter(|n| {
                (n.starts_with("assets/minecraft/textures/item/")
                    || n.starts_with("assets/minecraft/textures/block/"))
                    && n.ends_with(".png")
            })
            .cloned()
            .collect();
        let failed: Vec<&String> = names
            .iter()
            .filter(|n| jar.read(n).and_then(|b| super::decode_png(&b)).is_none())
            .collect();
        assert!(names.len() > 500, "{}", names.len());
        assert!(failed.is_empty(), "{} of {} failed, e.g. {:?}", failed.len(), names.len(), &failed[..failed.len().min(5)]);
    }

    /// Minecraft's font sheet loads from the installed jar.
    #[test]
    fn the_font_loads_from_the_installed_jar() {
        let Some(path) = super::candidates(None).into_iter().find(|p| p.is_file()) else {
            return;
        };
        let mut jar = super::Jar::open(&path).expect("jar opens");
        let bytes = jar.read("assets/minecraft/textures/font/ascii.png").expect("font sheet");
        let (w, h, rgba) = super::decode_png(&bytes).expect("decodes");
        assert!(crate::hud::Font::from_sheet(w, h, &rgba).is_some());
    }
}

// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The game's own window, through Win32: its picture while a menu is open (Horizon's mod API has
//! no GUI texture yet), and the mouse and keys the controllers stand in for.
//!
//! `PrintWindow` with `PW_RENDERFULLCONTENT` asks the compositor for the window's last frame,
//! which works for a Direct3D 12 flip-model swapchain where reading the window's DC gives black.
//! Input goes in as window messages, so the window needs no focus.

#![allow(clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

type HWND = isize;
type HDC = isize;
type HGDIOBJ = isize;

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(callback: extern "system" fn(HWND, isize) -> i32, param: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: HWND) -> i32;
    fn IsWindow(hwnd: HWND) -> i32;
    fn GetClientRect(hwnd: HWND, rect: *mut Rect) -> i32;
    fn ClientToScreen(hwnd: HWND, point: *mut Point) -> i32;
    fn GetDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
    fn PostMessageW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn CreateDIBSection(
        hdc: HDC,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: isize,
        offset: u32,
    ) -> HGDIOBJ;
    fn SelectObject(hdc: HDC, object: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(object: HGDIOBJ) -> i32;
    fn DeleteDC(hdc: HDC) -> i32;
}

const PW_CLIENTONLY: u32 = 1;
const PW_RENDERFULLCONTENT: u32 = 2;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MOUSEWHEEL: u32 = 0x020A;
const MK_LBUTTON: usize = 1;
const MK_RBUTTON: usize = 2;
const VK_ESCAPE: usize = 0x1B;

static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// The game's main window: this process's largest visible top-level window.
pub fn window() -> Option<HWND> {
    let known = WINDOW.load(Ordering::Relaxed);
    if known != 0 && unsafe { IsWindow(known) } != 0 {
        return Some(known);
    }
    struct Search {
        pid: u32,
        best: HWND,
        area: i64,
    }
    extern "system" fn visit(hwnd: HWND, param: isize) -> i32 {
        // Safety: `param` is the `Search` below, alive for the whole enumeration.
        let search = unsafe { &mut *(param as *mut Search) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            let mut rect = Rect::default();
            unsafe { GetClientRect(hwnd, &mut rect) };
            let area = (rect.right - rect.left) as i64 * (rect.bottom - rect.top) as i64;
            if area > search.area {
                search.area = area;
                search.best = hwnd;
            }
        }
        1
    }
    let mut search = Search {
        pid: unsafe { GetCurrentProcessId() },
        best: 0,
        area: 0,
    };
    unsafe { EnumWindows(visit, &mut search as *mut Search as isize) };
    (search.best != 0).then(|| {
        WINDOW.store(search.best, Ordering::Relaxed);
        search.best
    })
}

/// The window's client size in pixels.
pub fn client_size(hwnd: HWND) -> Option<(u32, u32)> {
    let mut rect = Rect::default();
    if unsafe { GetClientRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    (w > 0 && h > 0).then_some((w as u32, h as u32))
}

/// The window's picture as RGBA8 rows, scaled down to at most `max_width` wide.
pub fn capture(hwnd: HWND, max_width: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = client_size(hwnd)?;
    let info = BitmapInfo {
        header: BitmapInfoHeader {
            size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            width: w as i32,
            // Negative: rows top to bottom.
            height: -(h as i32),
            planes: 1,
            bit_count: 32,
            compression: 0,
            size_image: 0,
            x_pels_per_meter: 0,
            y_pels_per_meter: 0,
            clr_used: 0,
            clr_important: 0,
        },
        colors: [0],
    };
    // Safety: plain GDI calls on objects made and freed here; `bits` is the DIB's own memory,
    // read only while the bitmap lives.
    unsafe {
        let screen = GetDC(hwnd);
        if screen == 0 {
            return None;
        }
        let dc = CreateCompatibleDC(screen);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, 0, 0);
        let mut out = None;
        if bitmap != 0 && !bits.is_null() {
            let old = SelectObject(dc, bitmap);
            if PrintWindow(hwnd, dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT) != 0 {
                let bgra = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
                out = Some(scale_bgra(bgra, w, h, max_width));
            }
            SelectObject(dc, old);
            DeleteObject(bitmap);
        }
        DeleteDC(dc);
        ReleaseDC(hwnd, screen);
        out
    }
}

/// BGRA rows into opaque RGBA, averaged down to at most `max_width` wide.
fn scale_bgra(bgra: &[u8], w: u32, h: u32, max_width: u32) -> (u32, u32, Vec<u8>) {
    let factor = w.div_ceil(max_width.max(1)).max(1);
    let (dw, dh) = (w / factor, h / factor);
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let samples = factor * factor;
    for y in 0..dh {
        for x in 0..dw {
            let mut sum = [0u32; 3];
            for sy in 0..factor {
                let row = ((y * factor + sy) * w) as usize;
                for sx in 0..factor {
                    let i = (row + (x * factor + sx) as usize) * 4;
                    sum[0] += bgra[i + 2] as u32;
                    sum[1] += bgra[i + 1] as u32;
                    sum[2] += bgra[i] as u32;
                }
            }
            let o = ((y * dw + x) * 4) as usize;
            out[o] = (sum[0] / samples) as u8;
            out[o + 1] = (sum[1] / samples) as u8;
            out[o + 2] = (sum[2] / samples) as u8;
            out[o + 3] = 255;
        }
    }
    (dw, dh, out)
}

/// A mouse or key event for the window, at a client pixel where it has one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Move { x: i32, y: i32 },
    Left { x: i32, y: i32, down: bool },
    Right { x: i32, y: i32, down: bool },
    /// Notches up (positive) or down.
    Wheel { x: i32, y: i32, notches: i32 },
    Escape,
}

fn point(x: i32, y: i32) -> isize {
    (((y & 0xffff) << 16) | (x & 0xffff)) as isize
}

pub fn send(hwnd: HWND, input: Input) {
    // Safety: posting messages to a window of this process.
    unsafe {
        match input {
            Input::Move { x, y } => {
                PostMessageW(hwnd, WM_MOUSEMOVE, 0, point(x, y));
            }
            Input::Left { x, y, down } => {
                let (msg, keys) = if down {
                    (WM_LBUTTONDOWN, MK_LBUTTON)
                } else {
                    (WM_LBUTTONUP, 0)
                };
                PostMessageW(hwnd, msg, keys, point(x, y));
            }
            Input::Right { x, y, down } => {
                let (msg, keys) = if down {
                    (WM_RBUTTONDOWN, MK_RBUTTON)
                } else {
                    (WM_RBUTTONUP, 0)
                };
                PostMessageW(hwnd, msg, keys, point(x, y));
            }
            Input::Wheel { x, y, notches } => {
                // The wheel's position is in screen coordinates.
                let mut at = Point { x, y };
                ClientToScreen(hwnd, &mut at);
                let delta = ((notches * 120) as i16 as u16 as usize) << 16;
                PostMessageW(hwnd, WM_MOUSEWHEEL, delta, point(at.x, at.y));
            }
            Input::Escape => {
                // Scan code 1 is Escape; key up adds the previous-state and transition bits.
                let down = 1 | (0x01 << 16);
                let up = down | (1 << 30) | (1 << 31);
                PostMessageW(hwnd, WM_KEYDOWN, VK_ESCAPE, down);
                PostMessageW(hwnd, WM_KEYUP, VK_ESCAPE, up as isize);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn scaling_averages_blocks() {
        // 4x2 BGRA: left half blue 200, right half red 100.
        let mut bgra = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                if x < 2 {
                    bgra.extend_from_slice(&[200, 0, 0, 0]);
                } else {
                    bgra.extend_from_slice(&[0, 0, 100, 0]);
                }
            }
        }
        let (w, h, rgba) = super::scale_bgra(&bgra, 4, 2, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(&rgba[..4], &[0, 0, 200, 255]);
        assert_eq!(&rgba[4..8], &[100, 0, 0, 255]);
    }

    #[test]
    fn points_pack_low_x_high_y() {
        assert_eq!(super::point(3, 2), (2 << 16) | 3);
    }
}

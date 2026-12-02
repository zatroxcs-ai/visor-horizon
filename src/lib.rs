// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Visor VR for Horizon: a Rust port of the Visor VR core mod (OpenXR) to Horizon's native mods.
//!
//! The launcher compiles this crate against the pinned game. Horizon's hooks drive the frame loop
//! and the controls (`impl Hooks` below); two HEAD mixins on Horizon's raw render functions
//! (`src/mixins/`, declared in `horizon-mod.toml`) ask for one world view per eye and copy each
//! eye's picture into the headset's swapchain. The mixins hold the GPU code, since they see the
//! game's `wgpu`; this crate holds OpenXR, the tracking maths and the state, and talks to them
//! with plain values only.

mod config;
mod hud;
mod input;
mod jar;
mod math;
mod ui;
mod vr;
mod win;

use mod_api::{
    CameraPoseEvent, ClientHost, ClientTickPreEvent, FlipFrameEvent, Flow, HealthHudEvent, Hooks,
    HostSide, LevelTickPostEvent, MovementInputEvent, RenderFramePreEvent,
    ScreenTransparentBackgroundEvent,
};
use std::any::Any;
use std::sync::{Arc, Mutex, MutexGuard};

pub use vr::{EYE_VIEW_IDS, EyeTarget, PROBE_VIEW_ID, Panel, VIEW_BASE, ViewRequest};
use vr::{HostAction, Vr};

static STATE: Mutex<Option<Vr>> = Mutex::new(None);
/// What the controllers asked of the game since the last client tick.
static PENDING: Mutex<Vec<HostAction>> = Mutex::new(Vec::new());
/// The local player, for the integrated server's inventory read.
static LOCAL_PLAYER: Mutex<Option<u128>> = Mutex::new(None);
/// The client jar item icons come from: opened once, `Some(None)` when none was found.
static JAR: Mutex<Option<Option<jar::Jar>>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn with_vr<R>(f: impl FnOnce(&mut Vr) -> R) -> R {
    let mut state = lock(&STATE);
    let vr = state.get_or_insert_with(|| {
        let config = config::load();
        log(&format!("loaded {}", config::path().display()));
        Vr::new(config)
    });
    f(vr)
}

/// Writes a line to the game's log output.
pub fn log(message: &str) {
    eprintln!("[Visor] {message}");
}

// ---- Called by the mixin helpers (plain values only) ------------------------------------------

/// Whether a world view id is one of this mod's.
pub fn owns_view(id: u64) -> bool {
    id & 0xFFFF_FFFF_FF00_0000 == VIEW_BASE
}

/// The world views to ask for this frame.
pub fn wanted_views() -> Vec<ViewRequest> {
    with_vr(|vr| vr.wanted_views())
}

pub fn view_refused(id: u64, reason: &str) {
    with_vr(|vr| vr.view_refused(id, reason));
}

/// The game's `ID3D12Device` and `ID3D12CommandQueue`, as addresses.
pub fn init_d3d12(device: usize, queue: usize) {
    with_vr(|vr| vr.init_d3d12(device, queue));
}

/// The game draws with another graphics API than Direct3D 12.
pub fn not_dx12() {
    with_vr(|vr| vr.not_dx12());
}

/// The swapchain image eye view `id` goes into this frame, drawn from `camera`.
pub fn eye_target(id: u64, camera: [f64; 3]) -> Option<EyeTarget> {
    with_vr(|vr| vr.eye_target(id, camera))
}

/// The eye's picture was copied into its image.
pub fn eye_encoded(eye: usize) {
    with_vr(|vr| vr.eye_encoded(eye));
}

/// The panels (the HUD, or an open menu's screen) eye camera `camera` draws.
pub fn panels(camera: [f64; 3]) -> Vec<Panel> {
    with_vr(|vr| vr.panels(camera))
}

/// A GPU object a mixin keeps between frames (a pipeline, a buffer, a wrapped image).
pub fn gpu_get(key: &str) -> Option<Arc<dyn Any + Send + Sync>> {
    with_vr(|vr| vr.gpu_get(key))
}

pub fn gpu_put(key: &str, value: Arc<dyn Any + Send + Sync>) {
    with_vr(|vr| vr.gpu_put(key, value));
}

/// Copies an eye's world picture into its swapchain image, cropping the symmetric view to the
/// eye's own (asymmetric) field of view. Parameters: `tan` = the eye's tangents left, right, up,
/// down; `half` = the picture's half-extent tangents; `decode` = 1 to write linear light for an
/// sRGB image (the world picture is in vanilla's gamma space).
pub const BLIT_WGSL: &str = r#"
struct Params {
    tan: vec4<f32>,
    half_decode: vec4<f32>,
};
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var picture_sampler: sampler;
@group(0) @binding(2) var<uniform> params: Params;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) index: u32) -> Out {
    let x = f32((index << 1u) & 2u);
    let y = f32(index & 2u);
    var out: Out;
    out.position = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    let tx = mix(params.tan.x, params.tan.y, in.uv.x);
    let ty = mix(params.tan.z, params.tan.w, in.uv.y);
    let uv = vec2<f32>(
        0.5 + 0.5 * tx / params.half_decode.x,
        0.5 - 0.5 * ty / params.half_decode.y,
    );
    var color = clamp(textureSampleLevel(picture, picture_sampler, uv, 0.0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if (params.half_decode.z > 0.5) {
        let low = color / 12.92;
        let high = pow((color + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
        color = select(high, low, color <= vec3<f32>(0.04045));
    }
    return vec4<f32>(color, 1.0);
}
"#;

/// Draws the controller pointers into an eye's world picture, depth-tested against the world
/// (reversed depth: nearer is larger).
pub const BOX_WGSL: &str = r#"
struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> Out {
    var out: Out;
    out.position = camera.view_proj * vec4<f32>(position, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

/// Draws the HUD panel: a textured quad over the eye's picture, premultiplied alpha.
pub const HUD_WGSL: &str = r#"
struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var panel: texture_2d<f32>;
@group(0) @binding(2) var panel_sampler: sampler;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>) -> Out {
    var out: Out;
    out.position = camera.view_proj * vec4<f32>(position, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    return textureSample(panel, panel_sampler, in.uv);
}
"#;

/// Bytes of floats, for buffer uploads from the mixins.
pub fn float_bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

// ---- Hooks ----------------------------------------------------------------------------------

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// Once a frame, before it is drawn: wait for and begin the headset's frame.
    fn render_frame_pre(&self, host: &mut dyn ClientHost, _: &mut RenderFramePreEvent) {
        let open = host.observed_screen_id().is_some();
        let actions = with_vr(|vr| {
            vr.set_menu_open(open);
            vr.frame_pre()
        });
        check_settings(host);
        capture_menu();
        if !actions.is_empty() {
            let mut pending = lock(&PENDING);
            for action in actions {
                // Mouse and keys for menus go to the window now, not at the next tick.
                if let HostAction::Window(input) = action {
                    if let Some(window) = win::window() {
                        win::send(window, input);
                    }
                    continue;
                }
                // Only the newest aim matters.
                if matches!(action, HostAction::Rotate { .. }) {
                    pending.retain(|a| !matches!(a, HostAction::Rotate { .. }));
                }
                pending.push(action);
            }
        }
    }

    /// The frame was presented: end the headset's frame with the eyes drawn in it.
    fn flip_frame(&self, _: &mut dyn ClientHost, _: &mut FlipFrameEvent) {
        with_vr(|vr| vr.frame_flipped());
    }

    /// Vanilla's camera: where the headset is laid in the world. The desktop window can show what
    /// the headset sees.
    fn camera_pose(&self, _: &dyn ClientHost, event: &mut CameraPoseEvent<'_>) {
        let position = [event.position[0], event.position[1], event.position[2]];
        if let Some((at, yaw, pitch)) = with_vr(|vr| vr.camera_pose(position, event.yaw)) {
            event.position[0] = at[0];
            event.position[1] = at[1];
            event.position[2] = at[2];
            event.yaw = yaw;
            event.pitch = pitch;
        }
    }

    /// The controllers act on the game once a tick: aim, held keys, clicks.
    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        let actions = std::mem::take(&mut *lock(&PENDING));
        for action in actions {
            let result = match &action {
                HostAction::Rotate { yaw, pitch } => host
                    .set_local_rotation(*yaw, *pitch)
                    .map_err(|e| format!("{e:?}")),
                HostAction::Hold { mapping, down } => host
                    .set_mapping_down(mapping, *down)
                    .map_err(|e| format!("{e:?}")),
                HostAction::Click { mapping } => {
                    host.click_mapping(mapping).map_err(|e| format!("{e:?}"))
                }
                HostAction::SelectSlot { slot } => host
                    .select_hotbar_slot(*slot)
                    .map_err(|e| format!("{e:?}")),
                HostAction::Window(_) => Ok(()),
            };
            // Outside a world these are refused; nothing to report.
            let _ = result;
        }
        read_player(host);
    }

    /// Single player: the integrated server holds the exact inventory; read it for the HUD.
    fn level_tick_post(&self, host: HostSide<'_>, _: &mut LevelTickPostEvent) {
        let HostSide::Server(host) = host else {
            return;
        };
        let Some(uuid) = *lock(&LOCAL_PLAYER) else {
            return;
        };
        let Some(player) = host.player(uuid) else {
            return;
        };
        // The VR inventory's moves: each a swap of two slots.
        let swaps = with_vr(|vr| vr.take_swaps());
        if !swaps.is_empty()
            && let Some(slots) = player.inventory_slots(host)
        {
            let stack_at = |slot: u32| {
                slots
                    .iter()
                    .find(|(n, _)| *n == slot)
                    .map(|(_, stack)| stack.clone())
            };
            for (from, to) in swaps {
                let (carried, there) = (stack_at(from), stack_at(to));
                if let Err(error) = player.set_inventory_slot(host, to, carried) {
                    log(&format!("inventory move refused: {error:?}"));
                    continue;
                }
                let _ = player.set_inventory_slot(host, from, there);
            }
        }
        craft(host, player);
        let Some(slots) = player.inventory_slots(host) else {
            return;
        };
        let slots: Vec<(u32, hud::Shown)> = slots
            .into_iter()
            .map(|(slot, stack)| {
                (
                    slot,
                    hud::Shown {
                        id: stack.item().id(host),
                        count: stack.count(),
                    },
                )
            })
            .collect();
        with_vr(|vr| vr.hud.set_server_inventory(slots));
    }

    /// Menus in VR float on their own: no dark gradient behind them.
    fn screen_transparent_background(
        &self,
        _: &dyn ClientHost,
        _: &mut ScreenTransparentBackgroundEvent<'_>,
    ) -> Flow {
        if with_vr(|vr| vr.active()) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    /// The game's health HUD numbers, for the VR HUD (Horizon still draws its own).
    fn health_hud(
        &self,
        _: &mut dyn ClientHost,
        event: &mut HealthHudEvent<'_>,
    ) -> Option<Vec<mod_api::client::hud_layout::GuiDraw>> {
        let inputs = &event.inputs;
        let vitals = hud::Vitals {
            health: inputs.health,
            max_health: inputs.max_health,
            absorption: inputs.absorption,
            armor: inputs.armor,
            food: inputs.food,
            air: inputs.air,
            max_air: inputs.max_air,
            under_water: inputs.under_water,
        };
        with_vr(|vr| vr.hud.set_vitals(vitals));
        // Nothing replaced: Horizon draws its own rows on the desktop.
        None
    }

    /// The left stick walks, at its tilt.
    fn movement_input(&self, _: &dyn ClientHost, event: &mut MovementInputEvent) {
        if let Some((forward, strafe)) = with_vr(|vr| vr.movement()) {
            event.forward = forward;
            event.strafe = strafe;
        }
    }
}

/// The local player's hotbar selection and hands, and icons for items the HUD hasn't seen.
fn read_player(host: &mut dyn ClientHost) {
    let Some(player) = host.local_player() else {
        return;
    };
    let host: &dyn ClientHost = host;
    *lock(&LOCAL_PLAYER) = Some(player.uuid());
    let living = mod_api::LivingRef::new(player.entity());
    let selected = player.selected_slot(host).unwrap_or(0);
    let shown = |stack: mod_api::ItemStack| hud::Shown {
        id: stack.item().id(host),
        count: stack.count(),
    };
    let main = living.hand_item(host, mod_api::Hand::Main).map(shown);
    let off = living.hand_item(host, mod_api::Hand::Off).map(shown);
    let inventory: Option<Vec<String>> = player
        .inventory(host)
        .map(|stacks| stacks.iter().map(|s| s.item().id(host)).collect());
    let missing = with_vr(|vr| {
        vr.hud.set_player(selected, main, off, inventory.as_deref());
        vr.hud.missing_icons()
    });
    let mut jar = lock(&JAR);
    let first = jar.is_none();
    if !first && missing.is_empty() {
        return;
    }
    if first {
        let configured = with_vr(|vr| vr.minecraft_jar());
        let opened = jar::candidates(configured.as_deref())
            .into_iter()
            .filter(|path| path.is_file())
            .find_map(|path| jar::Jar::open(&path).ok());
        if opened.is_none() {
            log("no Minecraft 26.3 client jar found for item icons; set minecraft_jar in config/visor.properties");
        }
        *jar = Some(opened);
        // Minecraft's own font, for the VR menus.
        if let Some(Some(jar)) = jar.as_mut()
            && let Some(bytes) = jar.read("assets/minecraft/textures/font/ascii.png")
            && let Some((w, h, rgba)) = jar::decode_png(&bytes)
            && let Some(font) = hud::Font::from_sheet(w, h, &rgba)
        {
            hud::set_font(font);
        }
    }
    for id in missing {
        if let Some(Some(jar)) = jar.as_mut()
            && let Some(pixels) = jar::item_icon(jar, &id)
        {
            with_vr(|vr| vr.hud.set_icon(id, hud::Icon::Pixels(pixels)));
            continue;
        }
        let names = hud::icon_textures(&id);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let sprite = host.texture_sprites(&names).into_iter().flatten().next();
        let pixels = sprite
            .and_then(|sprite| host.sprite_pixels(&[sprite]).ok())
            .and_then(|mut all| all.pop().flatten())
            .and_then(|rgba| hud::icon_from_sprite(&rgba));
        let icon = match pixels {
            Some(pixels) => hud::Icon::Pixels(pixels),
            None => hud::Icon::Swatch(hud::swatch(&id)),
        };
        with_vr(|vr| vr.hud.set_icon(id, icon));
    }
}

/// Graphics settings that add latency in VR, shown in the HUD's corner. Checked every second.
fn check_settings(host: &dyn ClientHost) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = host.millis();
    if now.saturating_sub(LAST.load(Ordering::Relaxed)) < 1000 {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    let graphics = host.graphics_options();
    with_vr(|vr| {
        if !vr.active() {
            return;
        }
        let hz = vr.display_hz.max(60.0);
        let mut warnings = Vec::new();
        // VSync holds every frame to the desktop monitor before the headset gets it.
        if graphics.vsync {
            warnings.push("VSYNC");
        }
        // 260 is unlimited; anything under the headset's rate starves it.
        if graphics.max_fps < 260 && (graphics.max_fps as f32) < hz {
            warnings.push("FPS");
        }
        // Every eye draws the world again: far render distances cost three times over.
        if graphics.render_distance > 16 {
            warnings.push("DIST");
        }
        vr.hud.set_warnings(warnings);
    });
}

/// While a menu is open in VR: the window's picture for its screen, every other frame.
fn capture_menu() {
    use std::sync::atomic::{AtomicU32, Ordering};
    static FRAME: AtomicU32 = AtomicU32::new(0);
    if !with_vr(|vr| vr.active() && vr.menu_open()) {
        return;
    }
    if FRAME.fetch_add(1, Ordering::Relaxed) % 2 != 0 {
        return;
    }
    let Some(window) = win::window() else {
        return;
    };
    let Some(size) = win::client_size(window) else {
        return;
    };
    if let Some((width, height, mut rgba)) = win::capture(window, 1280) {
        // The desktop looked into the void: its black is the space around the menu.
        for pixel in rgba.chunks_exact_mut(4) {
            if pixel[0] <= 10 && pixel[1] <= 10 && pixel[2] <= 10 {
                pixel.copy_from_slice(&[0, 0, 0, 0]);
            }
        }
        with_vr(|vr| vr.set_menu_image(width, height, size, rgba));
    }
}

/// The VR inventory's 2x2 crafting grid, on the integrated server: what it makes, and the crafts
/// asked for. Each cell takes one item from the inventory slot it names.
fn craft(host: &mut dyn mod_api::ServerHost, player: mod_api::PlayerRef) {
    let (cells, mut requests) = with_vr(|vr| (vr.craft_cells(), vr.take_craft_requests()));
    if cells.iter().all(Option::is_none) {
        with_vr(|vr| vr.set_craft_result(None, &[]));
        return;
    }
    let Some(level) = player.level(host) else {
        return;
    };
    let Ok(kind) = mod_api::Identifier::parse("minecraft:crafting") else {
        return;
    };
    loop {
        let Some(slots) = player.inventory_slots(host) else {
            return;
        };
        let stack_of = |slot: u32| {
            slots
                .iter()
                .find(|(n, _)| *n == slot)
                .map(|(_, stack)| stack.clone())
        };
        let mut emptied = Vec::new();
        let inputs: Vec<Option<mod_api::ItemStack>> = cells
            .iter()
            .enumerate()
            .map(|(cell, slot)| {
                slot.and_then(|slot| {
                    let stack = stack_of(slot);
                    if stack.is_none() {
                        emptied.push(cell);
                    }
                    stack
                })
            })
            .collect();
        let input = mod_api::RecipeInput::Crafting {
            width: 2,
            height: 2,
            slots: inputs.clone(),
        };
        let matched = level.recipe_for(host, &kind, &input).ok().flatten();
        let shown = matched.as_ref().map(|m| hud::Shown {
            id: m.output.item().id(host),
            count: m.output.count(),
        });
        with_vr(|vr| vr.set_craft_result(shown, &emptied));
        let Some(matched) = matched else {
            return;
        };
        if requests == 0 || !emptied.is_empty() {
            return;
        }
        requests -= 1;
        // Each slot the grid takes from, and how many cells take from it.
        let mut takes: Vec<(u32, u32, usize)> = Vec::new();
        for (cell, slot) in cells.iter().enumerate() {
            if let Some(slot) = slot {
                match takes.iter_mut().find(|(s, _, _)| s == slot) {
                    Some(entry) => entry.1 += 1,
                    None => takes.push((*slot, 1, cell)),
                }
            }
        }
        // Somewhere to put what it makes: an empty main slot, then hotbar slot. A slot the grid
        // empties counts as free.
        let left: Vec<(u32, Option<mod_api::ItemStack>)> = takes
            .iter()
            .map(|(slot, count, cell)| {
                let after = if *count == 1 {
                    matched.remainders.get(*cell).cloned().flatten()
                } else {
                    stack_of(*slot).and_then(|stack| stack.shrink(*count))
                };
                (*slot, after)
            })
            .collect();
        let free = (9..36).chain(0..9).find(|slot| {
            let emptied_here = left.iter().any(|(s, after)| s == slot && after.is_none());
            emptied_here || stack_of(*slot).is_none()
        });
        let Some(free) = free else {
            log("crafting: no free inventory slot for the result");
            return;
        };
        for (slot, after) in left {
            let _ = player.set_inventory_slot(host, slot, after);
        }
        if let Err(error) = player.set_inventory_slot(host, free, Some(matched.output.clone())) {
            log(&format!("crafting: result refused: {error:?}"));
            return;
        }
    }
}

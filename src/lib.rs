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
mod input;
mod math;
mod vr;

use mod_api::{
    CameraPoseEvent, ClientHost, ClientTickPreEvent, FlipFrameEvent, Hooks, MovementInputEvent,
    RenderFramePreEvent,
};
use std::any::Any;
use std::sync::{Arc, Mutex, MutexGuard};

pub use vr::{EYE_VIEW_IDS, EyeTarget, PROBE_VIEW_ID, VIEW_BASE, ViewRequest};
use vr::{HostAction, Vr};

static STATE: Mutex<Option<Vr>> = Mutex::new(None);
/// What the controllers asked of the game since the last client tick.
static PENDING: Mutex<Vec<HostAction>> = Mutex::new(Vec::new());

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
    fn render_frame_pre(&self, _: &mut dyn ClientHost, _: &mut RenderFramePreEvent) {
        let actions = with_vr(|vr| vr.frame_pre());
        if !actions.is_empty() {
            let mut pending = lock(&PENDING);
            for action in actions {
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
            };
            // Outside a world these are refused; nothing to report.
            let _ = result;
        }
    }

    /// The left stick walks, at its tilt.
    fn movement_input(&self, _: &dyn ClientHost, event: &mut MovementInputEvent) {
        if let Some((forward, strafe)) = with_vr(|vr| vr.movement()) {
            event.forward = forward;
            event.strafe = strafe;
        }
    }
}

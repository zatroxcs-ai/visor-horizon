// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The VR session: OpenXR on the game's own Direct3D 12 device, its frame loop, and where the
//! headset and the controllers are in the world.
//!
//! A frame, in the order the game runs it:
//! 1. `render_frame_pre` ([`Vr::frame_pre`]): ends the last frame if nothing ended it, waits for
//!    the headset's next frame, begins it, locates the eyes, reads the controllers.
//! 2. `camera_pose` ([`Vr::camera_pose`]): the player's camera as vanilla placed it, the anchor
//!    the headset is laid around; the desktop window can show the headset's view.
//! 3. `world_views` ([`Vr::wanted_views`]): one world view per eye, from its pose.
//! 4. `world_view_drawn` ([`Vr::eye_target`]): each eye's picture is drawn; the mixin copies it
//!    into the eye's swapchain image, in the frame's own command encoder.
//! 5. `flip_frame` ([`Vr::frame_flipped`]): the frame was submitted, so the images are released
//!    and the frame ends with the projection layer.

use crate::config::{Aim, Config, HudMode};
use crate::hud::{CRAFT_RESULT, Hud, Shown};
use crate::ui;
use crate::input::{Actions, Button, InputFrame};
use crate::math::{self, V3};
use openxr as xr;
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// The world view ids this mod uses ("VISOR" in the high bytes).
pub const VIEW_BASE: u64 = 0x5649_534F_5200_0000;
/// A tiny view asked for once, so that its `world_view_drawn` hands over the graphics device.
pub const PROBE_VIEW_ID: u64 = VIEW_BASE | 0xFF;
pub const EYE_VIEW_IDS: [u64; 2] = [VIEW_BASE | 1, VIEW_BASE | 2];

const MAX_SIDE: u32 = 4096;
const VIEW_CONFIG: xr::ViewConfigurationType = xr::ViewConfigurationType::PRIMARY_STEREO;

/// One world view to ask the renderer for.
#[derive(Clone, Copy, Debug)]
pub struct ViewRequest {
    pub id: u64,
    pub camera: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub fov_degrees: f32,
    pub size: [u32; 2],
}

/// The swapchain image an eye's picture goes into this frame, and how.
#[derive(Clone, Debug)]
pub struct EyeTarget {
    pub eye: usize,
    /// Changes whenever the swapchains are made again: cached GPU wrappers of older ones go.
    pub generation: u64,
    /// The `ID3D12Resource` of the image.
    pub image: usize,
    pub image_index: u32,
    pub width: u32,
    pub height: u32,
    /// 0 `Rgba8UnormSrgb`, 1 `Bgra8UnormSrgb`, 2 `Rgba8Unorm`, 3 `Bgra8Unorm`.
    pub format: u32,
    /// The blit shader's parameters: the eye's tangents left, right, up, down; the view's
    /// half-extent tangents x, y; 1 when the picture must be decoded to linear for an sRGB image.
    pub blit: [f32; 8],
    /// Controller pointers, camera-relative triangles: x, y, z, r, g, b, a per vertex.
    pub boxes: Vec<f32>,
}

/// What the game should do for the controllers, done by the hook with the host.
#[derive(Clone, Debug, PartialEq)]
pub enum HostAction {
    Rotate { yaw: f32, pitch: f32 },
    Hold { mapping: &'static str, down: bool },
    Click { mapping: String },
    SelectSlot { slot: u8 },
    /// Mouse or keys for the game's window, sent at once (menus).
    Window(crate::win::Input),
}

/// A flat picture floating in the world, drawn over each eye's picture: the HUD or a menu.
#[derive(Clone, Debug)]
pub struct Panel {
    /// The mixin's name for its texture.
    pub key: &'static str,
    pub width: u32,
    pub height: u32,
    /// Changes whenever `pixels` does: the mixin uploads only then.
    pub version: u64,
    /// RGBA8 rows, premultiplied.
    pub pixels: Arc<Vec<u8>>,
    /// Two camera-relative triangles: x, y, z, u, v per vertex.
    pub vertices: Vec<f32>,
}

/// A menu's screen, fixed in tracking space while the menu is open.
struct Menu {
    center: V3,
    right: V3,
    up: V3,
    width: f32,
    image: Option<MenuImage>,
    /// Where the main hand points on it, 0..1 across and down.
    pointer: Option<[f32; 2]>,
    last_pixel: Option<(i32, i32)>,
    left: bool,
    right_button: bool,
}

/// The VR inventory, fixed in tracking space while open (single player).
struct Inventory {
    center: V3,
    right: V3,
    up: V3,
    width: f32,
    hover: Option<u32>,
    /// The slot picked up, waiting for where it goes.
    selected: Option<u32>,
    /// It was picked up with the grip: it goes where the grip lets go.
    dragging: bool,
    /// What its picture was last drawn from: hover, selection, inventory and icons.
    drawn: Option<(Option<u32>, Option<u32>, u64, u64)>,
    pixels: Arc<Vec<u8>>,
    version: u64,
}

/// The VR start menu, fixed in tracking space while open.
struct Start {
    page: ui::Page,
    hover: Option<usize>,
    center: V3,
    right: V3,
    up: V3,
    width: f32,
    drawn: Option<(ui::Page, Option<usize>, u64)>,
    pixels: Arc<Vec<u8>>,
    version: u64,
}

struct MenuImage {
    width: u32,
    height: u32,
    /// The window's client size the picture was taken at.
    window: (u32, u32),
    pixels: Arc<Vec<u8>>,
    version: u64,
}

struct EyeSwap {
    swapchain: xr::Swapchain<xr::D3D12>,
    images: Vec<usize>,
    width: u32,
    height: u32,
    format: u32,
    acquired: bool,
}

struct Xr {
    instance: xr::Instance,
    session: xr::Session<xr::D3D12>,
    waiter: xr::FrameWaiter,
    stream: xr::FrameStream<xr::D3D12>,
    space: xr::Space,
    swaps: Vec<EyeSwap>,
    actions: Actions,
    running: bool,
}

// Every access goes through the mod's one mutex.
unsafe impl Send for Xr {}

#[derive(Clone, Copy)]
struct EyeParams {
    blit: [f32; 8],
}

struct Frame {
    time: xr::Time,
    should_render: bool,
    views: Vec<xr::View>,
    eyes: [Option<EyeParams>; 2],
    encoded: [bool; 2],
    /// The world correction that keeps the head within `max_lean` of the player.
    lean_fix: V3,
}

#[derive(Clone, Copy)]
struct Vanilla {
    eye: [f64; 3],
    yaw: f32,
}

pub struct Vr {
    config: Config,
    xr: Option<Xr>,
    failed: bool,
    frame: Option<Frame>,
    generation: u64,
    /// Where the tracking space is turned to in the world (degrees).
    world_yaw: f32,
    /// The head's place in tracking space that maps onto the player's eyes.
    ref_head: V3,
    calibrated: bool,
    recenter: bool,
    vanilla: Option<Vanilla>,
    input: InputFrame,
    previous: InputFrame,
    turn_latched: bool,
    pub hud: Hud,
    menu: Option<Menu>,
    menu_version: u64,
    inventory: Option<Inventory>,
    start: Option<Start>,
    /// Bumps whenever a setting changes, to draw the settings again.
    config_version: u64,
    /// The 2x2 crafting grid: which inventory slot each cell takes from.
    craft: [Option<u32>; 4],
    /// What the grid makes, as the integrated server matched it.
    craft_result: Option<Shown>,
    /// Crafts asked for and not made yet.
    craft_requests: u32,
    /// Inventory swaps the integrated server should make: (from slot, to slot).
    swaps: Vec<(u32, u32)>,
    /// The off hand left the head since the gesture last fired.
    gesture_armed: bool,
    /// Where the main hand's ray meets the open menu or inventory: how far, for the laser.
    pointer_distance: Option<f32>,
    /// The head's last tracked place and orientation, for placing a menu as it opens.
    last_head: Option<(V3, math::Q)>,
    /// When the menu button went down: a short press is Escape, a long one recentres.
    menu_button_since: Option<Instant>,
    recentred_this_press: bool,
    next_wheel: Option<Instant>,
    /// The view HUD's yaw in tracking space (radians about +Y), following the head lazily.
    hud_yaw: Option<f32>,
    hud_follow: bool,
    /// The yaw the player was last turned to, for walking relative to it.
    player_yaw: Option<f32>,
    /// The walk this frame, a world direction scaled by the stick.
    walk: V3,
    last_frame: Option<Instant>,
    /// The headset's refresh rate, from the runtime's frame period.
    pub display_hz: f32,
    gpu: HashMap<String, Arc<dyn Any + Send + Sync>>,
    refused_logged: bool,
}

impl Vr {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            xr: None,
            failed: false,
            frame: None,
            generation: 0,
            world_yaw: 0.0,
            ref_head: [0.0; 3],
            calibrated: false,
            recenter: false,
            vanilla: None,
            input: InputFrame::default(),
            previous: InputFrame::default(),
            turn_latched: false,
            hud: Hud::default(),
            menu: None,
            menu_version: 0,
            inventory: None,
            start: None,
            config_version: 0,
            craft: [None; 4],
            craft_result: None,
            craft_requests: 0,
            swaps: Vec::new(),
            gesture_armed: true,
            pointer_distance: None,
            last_head: None,
            menu_button_since: None,
            recentred_this_press: false,
            next_wheel: None,
            hud_yaw: None,
            hud_follow: false,
            player_yaw: None,
            walk: [0.0; 3],
            last_frame: None,
            display_hz: 0.0,
            gpu: HashMap::new(),
            refused_logged: false,
        }
    }

    pub fn minecraft_jar(&self) -> Option<std::path::PathBuf> {
        self.config.minecraft_jar.clone()
    }

    pub fn active(&self) -> bool {
        self.xr.as_ref().is_some_and(|x| x.running) && self.calibrated
    }

    // ---- GPU objects the mixins keep -------------------------------------------------------

    pub fn gpu_get(&self, key: &str) -> Option<Arc<dyn Any + Send + Sync>> {
        self.gpu.get(key).cloned()
    }

    pub fn gpu_put(&mut self, key: &str, value: Arc<dyn Any + Send + Sync>) {
        self.gpu.insert(key.to_owned(), value);
    }

    // ---- Start-up ----------------------------------------------------------------------------

    /// The game's graphics device, from the probe view: starts OpenXR on it.
    pub fn init_d3d12(&mut self, device: usize, queue: usize) {
        if self.xr.is_some() || self.failed {
            return;
        }
        match create(device, queue, &self.config) {
            Ok(xr) => {
                crate::log("OpenXR session created; put on the headset.");
                self.generation += 1;
                self.gpu.retain(|key, _| !key.starts_with("visor/sc/"));
                self.xr = Some(xr);
            }
            Err(error) => {
                crate::log(&format!("VR could not start: {error}"));
                self.failed = true;
            }
        }
    }

    pub fn not_dx12(&mut self) {
        if !self.failed {
            crate::log(
                "VR needs the DirectX 12 graphics API: set Options > Video Settings > Advanced > \
                 Graphics API to DirectX 12 (or start the game with HORIZON_GRAPHICS_API=dx12), \
                 then restart.",
            );
            self.failed = true;
        }
    }

    pub fn view_refused(&mut self, id: u64, reason: &str) {
        if !self.refused_logged {
            crate::log(&format!("the renderer refused view {id:#x}: {reason}"));
            self.refused_logged = true;
        }
    }

    // ---- The frame loop ----------------------------------------------------------------------

    pub fn frame_pre(&mut self) -> Vec<HostAction> {
        self.poll_events();
        if !self.xr.as_ref().is_some_and(|x| x.running) {
            return Vec::new();
        }
        if let Some(frame) = self.frame.take() {
            self.end_frame(frame);
        }
        let begun = (|| -> xr::Result<(xr::FrameState, Vec<xr::View>, InputFrame)> {
            let xr = self.xr.as_mut().expect("running");
            let state = xr.waiter.wait()?;
            xr.stream.begin()?;
            let (_, views) =
                xr.session
                    .locate_views(VIEW_CONFIG, state.predicted_display_time, &xr.space)?;
            let input = xr
                .actions
                .read(&xr.session, &xr.space, state.predicted_display_time)?;
            Ok((state, views, input))
        })();
        let (state, views, input) = match begun {
            Ok(begun) => begun,
            Err(error) => {
                crate::log(&format!("OpenXR frame failed: {error}"));
                return Vec::new();
            }
        };
        let period = state.predicted_display_period.as_nanos();
        if period > 0 {
            self.display_hz = 1e9 / period as f32;
        }
        self.frame = Some(Frame {
            time: state.predicted_display_time,
            should_render: state.should_render && views.len() == 2,
            views,
            eyes: [None; 2],
            encoded: [false; 2],
            lean_fix: [0.0; 3],
        });
        if let Some(frame) = &self.frame
            && frame.views.len() == 2
        {
            self.last_head = Some(head_pose(&frame.views));
        }
        self.previous = self.input;
        self.input = input;
        let now = Instant::now();
        let dt = self
            .last_frame
            .map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
        self.last_frame = Some(now);
        self.controls(dt)
    }

    /// The frame was presented: its work is on the GPU queue, so its images can go back.
    pub fn frame_flipped(&mut self) {
        if let Some(frame) = self.frame.take() {
            self.end_frame(frame);
        }
    }

    fn end_frame(&mut self, frame: Frame) {
        let Some(xr) = self.xr.as_mut() else {
            return;
        };
        for swap in &mut xr.swaps {
            if swap.acquired {
                swap.acquired = false;
                if let Err(error) = swap.swapchain.release_image() {
                    crate::log(&format!("releasing a swapchain image failed: {error}"));
                }
            }
        }
        let drawn = frame.should_render && frame.encoded == [true, true];
        let result = if drawn {
            let views: Vec<_> = (0..2)
                .map(|eye| {
                    let swap = &xr.swaps[eye];
                    xr::CompositionLayerProjectionView::new()
                        .pose(frame.views[eye].pose)
                        .fov(frame.views[eye].fov)
                        .sub_image(
                            xr::SwapchainSubImage::new()
                                .swapchain(&swap.swapchain)
                                .image_array_index(0)
                                .image_rect(xr::Rect2Di {
                                    offset: xr::Offset2Di { x: 0, y: 0 },
                                    extent: xr::Extent2Di {
                                        width: swap.width as i32,
                                        height: swap.height as i32,
                                    },
                                }),
                        )
                })
                .collect();
            let layer = xr::CompositionLayerProjection::new()
                .space(&xr.space)
                .views(&views);
            xr.stream
                .end(frame.time, xr::EnvironmentBlendMode::OPAQUE, &[&layer])
        } else {
            xr.stream
                .end(frame.time, xr::EnvironmentBlendMode::OPAQUE, &[])
        };
        if let Err(error) = result {
            crate::log(&format!("ending the OpenXR frame failed: {error}"));
        }
    }

    fn poll_events(&mut self) {
        let Some(xr) = self.xr.as_mut() else {
            return;
        };
        let mut buffer = xr::EventDataBuffer::new();
        let mut lost = false;
        loop {
            let event = match xr.instance.poll_event(&mut buffer) {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(error) => {
                    crate::log(&format!("OpenXR events failed: {error}"));
                    break;
                }
            };
            match event {
                xr::Event::SessionStateChanged(change) => match change.state() {
                    xr::SessionState::READY => match xr.session.begin(VIEW_CONFIG) {
                        Ok(_) => {
                            xr.running = true;
                            crate::log("headset ready.");
                        }
                        Err(error) => crate::log(&format!("session begin failed: {error}")),
                    },
                    xr::SessionState::STOPPING => {
                        let _ = xr.session.end();
                        xr.running = false;
                    }
                    xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => lost = true,
                    _ => {}
                },
                xr::Event::InstanceLossPending(_) => lost = true,
                _ => {}
            }
        }
        if lost {
            crate::log("the VR runtime ended the session; restart the game to use VR again.");
            self.frame = None;
            self.xr = None;
            self.failed = true;
            self.gpu.retain(|key, _| !key.starts_with("visor/sc/"));
        }
    }

    // ---- Placing the headset in the world ----------------------------------------------------

    /// Vanilla's camera this frame: the anchor. Returns the desktop camera to draw instead, when
    /// the desktop mirrors the headset.
    pub fn camera_pose(&mut self, position: [f64; 3], yaw: f32) -> Option<([f64; 3], f32, f32)> {
        self.vanilla = Some(Vanilla { eye: position, yaw });
        // While a menu is open, the desktop looks down into the void under the world: its picture
        // is the menu over black, which the capture turns transparent. The eyes keep their own
        // cameras.
        if self.menu.is_some() && self.active() {
            return Some(([position[0], -4000.0, position[2]], yaw, 90.0));
        }
        if !self.config.mirror_to_desktop || !self.active() {
            return None;
        }
        let frame = self.frame.as_ref()?;
        if frame.views.len() != 2 {
            return None;
        }
        let head = head_pose(&frame.views);
        let world = self.place(head.0, position);
        let (yaw, pitch, _) = math::orientation_angles(head.1, self.world_yaw);
        Some((world, yaw, pitch))
    }

    /// A tracked point, in the world, around vanilla's eye `anchor`.
    fn place(&self, tracked: V3, anchor: [f64; 3]) -> [f64; 3] {
        let fix = self.frame.as_ref().map_or([0.0; 3], |f| f.lean_fix);
        let offset = math::add(
            math::to_world(
                math::scale(math::sub(tracked, self.ref_head), self.config.world_scale),
                self.world_yaw,
            ),
            fix,
        );
        [
            anchor[0] + offset[0] as f64,
            anchor[1] + offset[1] as f64,
            anchor[2] + offset[2] as f64,
        ]
    }

    pub fn wanted_views(&mut self) -> Vec<ViewRequest> {
        let Some(vanilla) = self.vanilla else {
            return Vec::new();
        };
        if self.xr.is_none() {
            if self.failed {
                return Vec::new();
            }
            return vec![ViewRequest {
                id: PROBE_VIEW_ID,
                camera: vanilla.eye,
                yaw: vanilla.yaw,
                pitch: 0.0,
                roll: 0.0,
                fov_degrees: 70.0,
                size: [16, 16],
            }];
        }
        let Some(frame) = self.frame.as_ref() else {
            return Vec::new();
        };
        if !frame.should_render {
            return Vec::new();
        }
        let head = head_pose(&frame.views);
        if !self.calibrated || self.recenter {
            self.world_yaw = math::wrap_degrees(vanilla.yaw - math::tracking_yaw(head.1));
            self.ref_head = head.0;
            self.calibrated = true;
            self.recenter = false;
            self.hud_yaw = None;
        }
        // The view HUD turns with the head only once the head has turned away from it.
        let facing = math::rotate(head.1, [0.0, 0.0, -1.0]);
        let head_yaw = (-facing[0]).atan2(-facing[2]);
        match self.hud_yaw {
            None => self.hud_yaw = Some(head_yaw),
            Some(yaw) => {
                let turn = math::wrap_degrees((head_yaw - yaw).to_degrees()).to_radians();
                if self.hud_follow || turn.abs() > 0.6 {
                    self.hud_follow = turn.abs() > 0.05;
                    self.hud_yaw = Some(yaw + turn * 0.1);
                }
            }
        }
        // Keep the head within reach of the player's body: lean, don't walk through walls.
        let head_world = math::to_world(
            math::scale(math::sub(head.0, self.ref_head), self.config.world_scale),
            self.world_yaw,
        );
        let mut lean_fix = [0.0f32; 3];
        let flat = (head_world[0] * head_world[0] + head_world[2] * head_world[2]).sqrt();
        let max = self.config.max_lean;
        if flat > max {
            let k = max / flat - 1.0;
            lean_fix[0] = head_world[0] * k;
            lean_fix[2] = head_world[2] * k;
        }
        let low = head_world[1].clamp(-1.5, 0.6);
        lean_fix[1] = low - head_world[1];

        let xr = self.xr.as_ref().expect("checked");
        let frame = self.frame.as_mut().expect("checked");
        frame.lean_fix = lean_fix;
        let mut requests = Vec::with_capacity(2);
        for eye in 0..2 {
            let view = frame.views[eye];
            let swap = &xr.swaps[eye];
            let fov = view.fov;
            let (tl, tr, tu, td) = (
                fov.angle_left.tan(),
                fov.angle_right.tan(),
                fov.angle_up.tan(),
                fov.angle_down.tan(),
            );
            // A symmetric frustum that holds the eye's, at the eye's pixel density.
            let tv = tu.max(-td).max(0.05);
            let th = tr.max(-tl).max(0.05);
            let mut height = (swap.height as f32 * 2.0 * tv / (tu - td).max(0.01)).ceil();
            let mut width = (height * th / tv).ceil();
            let fit = (MAX_SIDE as f32 / width).min(MAX_SIDE as f32 / height).min(1.0);
            height = (height * fit).max(16.0).floor();
            width = (width * fit).max(16.0).floor();
            let half_x = tv * width / height;
            let decode = if swap.format < 2 { 1.0 } else { 0.0 };
            frame.eyes[eye] = Some(EyeParams {
                blit: [tl, tr, tu, td, half_x, tv, decode, 0.0],
            });
            let p = view.pose.position;
            let o = view.pose.orientation;
            let q = [o.x, o.y, o.z, o.w];
            let (yaw, pitch, roll) = math::orientation_angles(q, self.world_yaw);
            let offset = math::add(
                math::to_world(
                    math::scale(math::sub([p.x, p.y, p.z], self.ref_head), self.config.world_scale),
                    self.world_yaw,
                ),
                lean_fix,
            );
            requests.push(ViewRequest {
                id: EYE_VIEW_IDS[eye],
                camera: [
                    vanilla.eye[0] + offset[0] as f64,
                    vanilla.eye[1] + offset[1] as f64,
                    vanilla.eye[2] + offset[2] as f64,
                ],
                yaw,
                pitch: pitch.clamp(-90.0, 90.0),
                roll,
                fov_degrees: (2.0 * tv.atan()).to_degrees().clamp(1.0, 170.0),
                size: [width as u32, height as u32],
            });
        }
        requests
    }

    /// The eye `id`'s picture is drawn from `camera`: its swapchain image, acquired, and how to
    /// copy into it. None when this frame has no image for it.
    pub fn eye_target(&mut self, id: u64, camera: [f64; 3]) -> Option<EyeTarget> {
        let eye = EYE_VIEW_IDS.iter().position(|e| *e == id)?;
        let params = self.frame.as_ref()?.eyes[eye]?;
        let boxes = if self.config.show_controllers {
            self.controller_boxes(camera)
        } else {
            Vec::new()
        };
        let generation = self.generation;
        let xr = self.xr.as_mut()?;
        let swap = &mut xr.swaps[eye];
        if swap.acquired {
            return None;
        }
        let index = match swap.swapchain.acquire_image() {
            Ok(index) => index,
            Err(error) => {
                crate::log(&format!("acquiring a swapchain image failed: {error}"));
                return None;
            }
        };
        swap.acquired = true;
        if let Err(error) = swap.swapchain.wait_image(xr::Duration::INFINITE) {
            crate::log(&format!("waiting for a swapchain image failed: {error}"));
            return None;
        }
        Some(EyeTarget {
            eye,
            generation,
            image: swap.images[index as usize],
            image_index: index,
            width: swap.width,
            height: swap.height,
            format: swap.format,
            blit: params.blit,
            boxes,
        })
    }

    /// The mixin copied the eye's picture into its image.
    pub fn eye_encoded(&mut self, eye: usize) {
        if let Some(frame) = self.frame.as_mut() {
            frame.encoded[eye] = true;
        }
    }

    fn controller_boxes(&self, camera: [f64; 3]) -> Vec<f32> {
        let Some(vanilla) = self.vanilla else {
            return Vec::new();
        };
        let main = self.main_hand();
        let mut out = Vec::new();
        for hand in 0..2 {
            let Some(pose) = self.input.aim[hand] else {
                continue;
            };
            let p = pose.position;
            let o = pose.orientation;
            let q = [o.x, o.y, o.z, o.w];
            let at = self.place([p.x, p.y, p.z], vanilla.eye);
            let rel = [
                (at[0] - camera[0]) as f32,
                (at[1] - camera[1]) as f32,
                (at[2] - camera[2]) as f32,
            ];
            let color = if hand == main {
                [0.35, 0.85, 1.0, 1.0]
            } else {
                [1.0, 0.65, 0.25, 1.0]
            };
            push_box(&mut out, rel, q, self.world_yaw, color, 0.012, -0.20, 0.03);
            // The laser, from the main hand to what it points at in a menu or the inventory.
            if hand == main
                && let Some(length) = self.pointer_distance
            {
                let scale = self.config.world_scale;
                push_box(&mut out, rel, q, self.world_yaw, [1.0, 1.0, 1.0, 1.0], 0.0015, -length * scale, 0.0);
            }
        }
        out
    }

    /// A quad in tracking space as camera-relative triangles for an eye at `camera`.
    #[allow(clippy::too_many_arguments)]
    fn quad(&self, center: V3, right: V3, up: V3, width: f32, height: f32, camera: [f64; 3], anchor: [f64; 3]) -> Vec<f32> {
        let corner = |x: f32, y: f32| -> [f32; 3] {
            let at = math::add(
                center,
                math::add(math::scale(right, x * width / 2.0), math::scale(up, y * height / 2.0)),
            );
            let world = self.place(at, anchor);
            [
                (world[0] - camera[0]) as f32,
                (world[1] - camera[1]) as f32,
                (world[2] - camera[2]) as f32,
            ]
        };
        let (tl, tr, bl, br) = (corner(-1.0, 1.0), corner(1.0, 1.0), corner(-1.0, -1.0), corner(1.0, -1.0));
        let mut vertices = Vec::with_capacity(30);
        for (p, uv) in [
            (tl, [0.0, 0.0]),
            (bl, [0.0, 1.0]),
            (br, [1.0, 1.0]),
            (tl, [0.0, 0.0]),
            (br, [1.0, 1.0]),
            (tr, [1.0, 0.0]),
        ] {
            vertices.extend_from_slice(&[p[0], p[1], p[2], uv[0], uv[1]]);
        }
        vertices
    }

    /// The panels eye view `camera` draws: the open menu's screen, else the HUD.
    pub fn panels(&mut self, camera: [f64; 3]) -> Vec<Panel> {
        let mut panels = Vec::new();
        if !self.active() {
            return panels;
        }
        let Some(vanilla) = self.vanilla else {
            return panels;
        };
        if let Some(menu) = &self.menu {
            if let Some(image) = &menu.image {
                let height = menu.width * image.height as f32 / image.width as f32;
                panels.push(Panel {
                    key: "menu",
                    width: image.width,
                    height: image.height,
                    version: image.version,
                    pixels: image.pixels.clone(),
                    vertices: self.quad(menu.center, menu.right, menu.up, menu.width, height, camera, vanilla.eye),
                });
            }
            return panels;
        }
        if let Some(start) = self.start.as_mut() {
            let key = (start.page, start.hover, self.config_version);
            if start.drawn != Some(key) {
                start.drawn = Some(key);
                start.pixels = Arc::new(ui::picture(start.page, start.hover, &self.config));
                start.version += 1;
            }
        }
        if let Some(start) = self.start.as_ref() {
            let h = ui::height(start.page);
            let height = start.width * h as f32 / ui::WIDTH as f32;
            panels.push(Panel {
                key: if start.page == ui::Page::Main { "start" } else { "settings" },
                width: ui::WIDTH,
                height: h,
                version: start.version,
                pixels: start.pixels.clone(),
                vertices: self.quad(start.center, start.right, start.up, start.width, height, camera, vanilla.eye),
            });
        }
        if let Some(inv) = self.inventory.as_mut() {
            let craft_key = (self.craft, self.craft_result.clone());
            let key = (
                inv.hover,
                inv.selected,
                self.hud.inventory_version,
                self.hud.version ^ hash_craft(&craft_key),
            );
            if inv.drawn != Some(key) {
                inv.drawn = Some(key);
                inv.pixels = Arc::new(self.hud.inventory_picture(
                    inv.hover,
                    inv.selected,
                    self.craft,
                    self.craft_result.as_ref(),
                ));
                inv.version += 1;
            }
        }
        if let Some(inv) = self.inventory.as_ref() {
            let height = inv.width * crate::hud::INVENTORY_HEIGHT as f32 / crate::hud::INVENTORY_WIDTH as f32;
            panels.push(Panel {
                key: "inventory",
                width: crate::hud::INVENTORY_WIDTH,
                height: crate::hud::INVENTORY_HEIGHT,
                version: inv.version,
                pixels: inv.pixels.clone(),
                vertices: self.quad(inv.center, inv.right, inv.up, inv.width, height, camera, vanilla.eye),
            });
        }
        // The HUD only where the game draws its own health HUD: in a world, not under F1.
        if self.config.hud == HudMode::Off || self.hud.vitals.is_none() {
            return panels;
        }
        let Some(frame) = self.frame.as_ref().filter(|f| f.views.len() == 2) else {
            return panels;
        };
        let head = head_pose(&frame.views);
        let geometry = match self.config.hud {
            HudMode::Wrist => self.input.aim[1 - self.main_hand()].map(|pose| {
                let o = pose.orientation;
                let q = [o.x, o.y, o.z, o.w];
                let p = [pose.position.x, pose.position.y, pose.position.z];
                // Lying on the controller, read along it.
                let right = math::rotate(q, [1.0, 0.0, 0.0]);
                let along = math::rotate(q, [0.0, 0.0, -1.0]);
                let lift = math::rotate(q, [0.0, 1.0, 0.0]);
                let center = math::add(math::add(p, math::scale(lift, 0.035)), math::scale(along, -0.03));
                (center, right, along, 0.16)
            }),
            _ => {
                let a = self.hud_yaw.unwrap_or(0.0);
                let forward = [-a.sin(), 0.0, -a.cos()];
                let right = [a.cos(), 0.0, -a.sin()];
                // Below the eyes, leaning back like a page on a desk.
                let tilt = 40f32.to_radians();
                let up = math::add(math::scale([0.0, 1.0, 0.0], tilt.cos()), math::scale(forward, tilt.sin()));
                let center = math::add(math::add(head.0, math::scale(forward, 0.55)), [0.0, -0.32, 0.0]);
                Some((center, right, up, 0.34))
            }
        };
        let Some((center, right, up, width)) = geometry else {
            return panels;
        };
        let height = width * crate::hud::HEIGHT as f32 / crate::hud::WIDTH as f32;
        let vertices = self.quad(center, right, up, width, height, camera, vanilla.eye);
        let pixels = self.hud.picture();
        panels.push(Panel {
            key: "hud",
            width: crate::hud::WIDTH,
            height: crate::hud::HEIGHT,
            version: self.hud.version,
            pixels,
            vertices,
        });
        panels
    }

    // ---- Menus -----------------------------------------------------------------------------

    /// Whether the game has a screen open (a menu, the inventory, a container, chat...).
    pub fn set_menu_open(&mut self, open: bool) {
        if open {
            self.inventory = None;
            self.start = None;
        }
        if open == self.menu.is_some() {
            return;
        }
        if !open {
            self.menu = None;
            return;
        }
        let Some((head, q)) = self.last_head else {
            return;
        };
        // In front of the head, upright, facing it.
        let facing = math::rotate(q, [0.0, 0.0, -1.0]);
        let a = (-facing[0]).atan2(-facing[2]);
        let forward = [-a.sin(), 0.0, -a.cos()];
        self.menu = Some(Menu {
            center: math::add(math::add(head, math::scale(forward, 0.9)), [0.0, -0.08, 0.0]),
            right: [a.cos(), 0.0, -a.sin()],
            up: [0.0, 1.0, 0.0],
            width: 1.1,
            image: None,
            pointer: None,
            last_pixel: None,
            left: false,
            right_button: false,
        });
    }

    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    /// The window's picture while a menu is open, `window` its client size; the pointer is drawn
    /// on it.
    pub fn set_menu_image(&mut self, width: u32, height: u32, window: (u32, u32), mut rgba: Vec<u8>) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        if let Some([u, v]) = menu.pointer {
            draw_cursor(&mut rgba, width, height, (u * width as f32) as i32, (v * height as f32) as i32);
        }
        self.menu_version += 1;
        menu.image = Some(MenuImage {
            width,
            height,
            window,
            pixels: Arc::new(rgba),
            version: self.menu_version,
        });
    }

    /// Where the main hand's ray meets a panel (`width` x `height`, in tracking space): 0..1
    /// across and down, and how far along the ray.
    #[allow(clippy::too_many_arguments)]
    fn ray_on_panel(&self, center: V3, right: V3, up: V3, width: f32, height: f32) -> Option<([f32; 2], f32)> {
        let pose = self.input.aim[self.main_hand()]?;
        let o = pose.orientation;
        let origin = [pose.position.x, pose.position.y, pose.position.z];
        let direction = math::rotate([o.x, o.y, o.z, o.w], [0.0, 0.0, -1.0]);
        let normal = math::normalize(math::cross(right, up));
        let facing = math::dot(direction, normal);
        if facing.abs() < 1e-4 {
            return None;
        }
        let t = math::dot(math::sub(center, origin), normal) / facing;
        if t < 0.0 {
            return None;
        }
        let hit = math::sub(math::add(origin, math::scale(direction, t)), center);
        let x = math::dot(hit, right) / (width / 2.0);
        let y = math::dot(hit, up) / (height / 2.0);
        if x.abs() > 1.05 || y.abs() > 1.05 {
            return None;
        }
        Some(([((x + 1.0) / 2.0).clamp(0.0, 1.0), ((1.0 - y) / 2.0).clamp(0.0, 1.0)], t))
    }

    /// Where the main hand's ray meets the menu's screen, 0..1 across and down.
    fn menu_pointer(&self) -> Option<([f32; 2], f32)> {
        let menu = self.menu.as_ref()?;
        let image = menu.image.as_ref()?;
        let height = menu.width * image.height as f32 / image.width as f32;
        self.ray_on_panel(menu.center, menu.right, menu.up, menu.width, height)
    }

    // ---- The VR inventory ------------------------------------------------------------------

    pub fn inventory_open(&self) -> bool {
        self.inventory.is_some()
    }

    /// Swaps the integrated server should make, taken.
    pub fn take_swaps(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.swaps)
    }

    /// Opens or closes the VR inventory: the mod's own panel in single player, else the game's.
    fn toggle_inventory(&mut self, actions: &mut Vec<HostAction>) {
        self.start = None;
        if self.inventory.take().is_some() {
            return;
        }
        if self.hud.inventory().is_none() {
            // No integrated server to move items with: the game's inventory screen instead.
            actions.push(HostAction::Click {
                mapping: "key.inventory".to_owned(),
            });
            return;
        }
        let Some((head, q)) = self.last_head else {
            return;
        };
        let facing = math::rotate(q, [0.0, 0.0, -1.0]);
        let a = (-facing[0]).atan2(-facing[2]);
        let forward = [-a.sin(), 0.0, -a.cos()];
        // Within arm's reach, a little low, leaning back toward the eyes.
        let tilt = 20f32.to_radians();
        self.inventory = Some(Inventory {
            center: math::add(math::add(head, math::scale(forward, 0.55)), [0.0, -0.2, 0.0]),
            right: [a.cos(), 0.0, -a.sin()],
            up: math::add(math::scale([0.0, 1.0, 0.0], tilt.cos()), math::scale(forward, tilt.sin())),
            width: 0.62,
            hover: None,
            selected: None,
            dragging: false,
            drawn: None,
            pixels: Arc::new(Vec::new()),
            version: 0,
        });
    }

    /// The main hand in the VR inventory: the trigger picks a stack and puts it down; the grip
    /// holds it while it is carried and lets go of it on another slot. Dropped on a crafting cell,
    /// a slot's item becomes that cell's; the result crafts.
    fn inventory_controls(&mut self, click: bool, grip_down: bool, grip_up: bool) {
        let Some(inv) = self.inventory.as_ref() else {
            return;
        };
        let height = inv.width * crate::hud::INVENTORY_HEIGHT as f32 / crate::hud::INVENTORY_WIDTH as f32;
        let hit = self.ray_on_panel(inv.center, inv.right, inv.up, inv.width, height);
        self.pointer_distance = hit.map(|(_, t)| t);
        let hover = hit.and_then(|([u, v], _)| crate::hud::inventory_slot_at(u, v));
        let occupied: Vec<u32> = self
            .hud
            .inventory()
            .map(|s| s.iter().map(|(n, _)| *n).collect())
            .unwrap_or_default();
        let has_item = |slot: u32, craft: &[Option<u32>; 4], result: bool| match slot {
            CRAFT_RESULT => result,
            100..=103 => craft[(slot - 100) as usize].is_some(),
            _ => occupied.contains(&slot),
        };
        let result = self.craft_result.is_some();
        let craft = self.craft;
        let Some(inv) = self.inventory.as_mut() else {
            return;
        };
        inv.hover = hover;
        let mut drop = None;
        let mut make = false;
        if click {
            match (inv.selected, hover) {
                (None, Some(CRAFT_RESULT)) => make = result,
                (None, Some(t)) if has_item(t, &craft, result) => {
                    inv.selected = Some(t);
                    inv.dragging = false;
                }
                (Some(f), Some(t)) if f != t => {
                    drop = Some((f, t));
                    inv.selected = None;
                }
                (Some(_), _) => inv.selected = None,
                _ => {}
            }
        }
        if grip_down {
            match hover {
                Some(CRAFT_RESULT) => make = result,
                Some(t) if has_item(t, &craft, result) => {
                    inv.selected = Some(t);
                    inv.dragging = true;
                }
                _ => {}
            }
        }
        if grip_up && inv.dragging {
            if let (Some(f), Some(t)) = (inv.selected, hover)
                && f != t
            {
                drop = Some((f, t));
            } else if let (Some(f @ 100..=103), None) = (inv.selected, hover) {
                // A crafting cell's item carried off the panel: the cell empties.
                drop = Some((f, f));
            }
            inv.selected = None;
            inv.dragging = false;
        }
        if make {
            self.craft_requests += 1;
        }
        if let Some((from, to)) = drop {
            self.drop_item(from, to);
        }
    }

    /// What carrying the item of `from` onto `to` does.
    fn drop_item(&mut self, from: u32, to: u32) {
        let id_at = |slot: u32| {
            self.hud
                .inventory()
                .and_then(|s| s.iter().find(|(n, _)| *n == slot))
                .map(|(_, shown)| shown.id.clone())
        };
        match (from, to) {
            // Onto a crafting cell: the cell takes from that slot.
            (0..=40, 100..=103) => self.craft[(to - 100) as usize] = Some(from),
            // A cell's item moved to another cell, or carried away.
            (100..=103, 100..=103) => {
                let taken = self.craft[(from - 100) as usize].take();
                if from != to {
                    self.craft[(to - 100) as usize] = taken;
                }
            }
            (100..=103, _) => self.craft[(from - 100) as usize] = None,
            (0..=40, 0..=40) => {
                // Both ways must fit: armour slots take only their own piece.
                let carried_fits = id_at(from).is_none_or(|id| crate::hud::fits_slot(&id, to));
                let back_fits = id_at(to).is_none_or(|id| crate::hud::fits_slot(&id, from));
                if carried_fits && back_fits {
                    self.swaps.push((from, to));
                    // Crafting cells follow their items.
                    for cell in &mut self.craft {
                        if *cell == Some(from) {
                            *cell = Some(to);
                        } else if *cell == Some(to) {
                            *cell = Some(from);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // ---- Crafting, for the integrated server -------------------------------------------------

    /// Which inventory slot each crafting cell takes from.
    pub fn craft_cells(&self) -> [Option<u32>; 4] {
        self.craft
    }

    /// The server's match: what the grid makes, and cells whose slot emptied.
    pub fn set_craft_result(&mut self, result: Option<Shown>, emptied: &[usize]) {
        for &cell in emptied {
            self.craft[cell] = None;
        }
        self.craft_result = result;
    }

    pub fn take_craft_requests(&mut self) -> u32 {
        std::mem::take(&mut self.craft_requests)
    }

    // ---- The start menu ----------------------------------------------------------------------

    fn open_start(&mut self) {
        self.inventory = None;
        let Some((head, q)) = self.last_head else {
            return;
        };
        let facing = math::rotate(q, [0.0, 0.0, -1.0]);
        let a = (-facing[0]).atan2(-facing[2]);
        let forward = [-a.sin(), 0.0, -a.cos()];
        let tilt = 10f32.to_radians();
        self.start = Some(Start {
            page: ui::Page::Main,
            hover: None,
            center: math::add(math::add(head, math::scale(forward, 0.6)), [0.0, -0.1, 0.0]),
            right: [a.cos(), 0.0, -a.sin()],
            up: math::add(math::scale([0.0, 1.0, 0.0], tilt.cos()), math::scale(forward, tilt.sin())),
            width: 0.5,
            drawn: None,
            pixels: Arc::new(Vec::new()),
            version: 0,
        });
    }

    pub fn start_open(&self) -> bool {
        self.start.is_some()
    }

    fn start_controls(&mut self, click: bool, actions: &mut Vec<HostAction>) {
        let Some(start) = self.start.as_ref() else {
            return;
        };
        let height = start.width * ui::height(start.page) as f32 / ui::WIDTH as f32;
        let hit = self.ray_on_panel(start.center, start.right, start.up, start.width, height);
        self.pointer_distance = hit.map(|(_, t)| t);
        let page = start.page;
        let hover = hit.and_then(|([u, v], _)| ui::row_at(page, u, v));
        if let Some(start) = self.start.as_mut() {
            start.hover = hover;
        }
        let (true, Some(row)) = (click, hover) else {
            return;
        };
        match ui::rows(page)[row] {
            ui::Action::Resume => self.start = None,
            ui::Action::Inventory => self.toggle_inventory(actions),
            ui::Action::OpenSettings | ui::Action::Back => {
                if let Some(start) = self.start.as_mut() {
                    start.page = if page == ui::Page::Main { ui::Page::Settings } else { ui::Page::Main };
                    start.hover = None;
                }
            }
            ui::Action::Recenter => {
                self.recenter = true;
                self.start = None;
            }
            ui::Action::GameMenu => {
                self.start = None;
                actions.push(HostAction::Window(crate::win::Input::Escape));
            }
            setting => {
                if ui::cycle(setting, &mut self.config) {
                    crate::config::save(&self.config);
                    self.config_version += 1;
                }
            }
        }
    }

    /// The controllers as the window's mouse while a menu is open.
    fn menu_controls(&mut self, pressed_inventory: bool) -> Vec<HostAction> {
        let mut actions = Vec::new();
        let hit = self.menu_pointer();
        self.pointer_distance = hit.map(|(_, t)| t);
        let pointer = hit.map(|(uv, _)| uv);
        let input = self.input;
        let previous = self.previous;
        let now = Instant::now();
        let wheel = input.turn_stick[1];
        let wheel_due = wheel.abs() > 0.6 && self.next_wheel.is_none_or(|at| now >= at);
        let Some(menu) = self.menu.as_mut() else {
            return actions;
        };
        menu.pointer = pointer;
        if pressed_inventory {
            actions.push(HostAction::Window(crate::win::Input::Escape));
        }
        let (Some([u, v]), Some(image)) = (pointer, menu.image.as_ref()) else {
            return actions;
        };
        let x = (u * image.window.0 as f32) as i32;
        let y = (v * image.window.1 as f32) as i32;
        if menu.last_pixel != Some((x, y)) {
            menu.last_pixel = Some((x, y));
            actions.push(HostAction::Window(crate::win::Input::Move { x, y }));
        }
        let left = input.held(Button::Attack);
        if left != previous.held(Button::Attack) || left != menu.left {
            menu.left = left;
            actions.push(HostAction::Window(crate::win::Input::Left { x, y, down: left }));
        }
        let right = input.held(Button::Use);
        if right != previous.held(Button::Use) || right != menu.right_button {
            menu.right_button = right;
            actions.push(HostAction::Window(crate::win::Input::Right { x, y, down: right }));
        }
        if wheel_due {
            self.next_wheel = Some(now + std::time::Duration::from_millis(150));
            let notches = if wheel > 0.0 { 1 } else { -1 };
            actions.push(HostAction::Window(crate::win::Input::Wheel { x, y, notches }));
        } else if wheel.abs() < 0.3 {
            self.next_wheel = None;
        }
        actions
    }

    // ---- Controls --------------------------------------------------------------------------

    fn main_hand(&self) -> usize {
        if self.config.left_handed { 0 } else { 1 }
    }

    fn controls(&mut self, dt: f32) -> Vec<HostAction> {
        let mut actions = Vec::new();
        if !self.calibrated {
            return actions;
        }
        let input = self.input;
        let previous = self.previous;
        let pressed = |b: Button| input.held(b) && !previous.held(b);

        // The menu button: a short press is Escape (pause, or back out of a menu), a long one
        // recentres.
        let mut actions_first = Vec::new();
        if input.held(Button::Recenter) {
            let since = *self.menu_button_since.get_or_insert_with(Instant::now);
            if !self.recentred_this_press && since.elapsed().as_secs_f32() > 0.6 {
                self.recenter = true;
                self.recentred_this_press = true;
            }
        } else if previous.held(Button::Recenter) {
            if !self.recentred_this_press {
                if self.menu.is_some() {
                    actions_first.push(HostAction::Window(crate::win::Input::Escape));
                } else if self.start.take().is_none() {
                    self.open_start();
                }
            }
            self.menu_button_since = None;
            self.recentred_this_press = false;
        }
        self.pointer_distance = None;
        if self.menu.is_some() {
            self.walk = [0.0; 3];
            let mut actions = actions_first;
            actions.extend(self.menu_controls(pressed(Button::Inventory)));
            return actions;
        }
        actions.extend(actions_first);

        // The inventory: the off hand brought up to the head, or the inventory button.
        let near_head = match (self.input.aim[1 - self.main_hand()], self.last_head) {
            (Some(hand), Some((head, _))) => Some(math::length(math::sub(
                [hand.position.x, hand.position.y, hand.position.z],
                head,
            ))),
            _ => None,
        };
        let mut gesture = false;
        match near_head {
            Some(d) if d < 0.2 && self.gesture_armed => {
                gesture = true;
                self.gesture_armed = false;
            }
            Some(d) if d > 0.3 => self.gesture_armed = true,
            _ => {}
        }
        if gesture || pressed(Button::Inventory) {
            self.toggle_inventory(&mut actions);
        }
        let grip_down = pressed(Button::HotbarNext);
        let grip_up = !input.held(Button::HotbarNext) && previous.held(Button::HotbarNext);
        if self.start.is_some() {
            self.start_controls(pressed(Button::Attack) || grip_down, &mut actions);
        }
        if self.inventory.is_some() {
            self.inventory_controls(pressed(Button::Attack), grip_down, grip_up);
        }
        // The panels take the triggers and grips while open.
        let inventory_open = self.inventory.is_some() || self.start.is_some();

        // Turning.
        let turn = input.turn_stick[0];
        if self.config.snap_turn_degrees > 0.0 {
            if !self.turn_latched && turn.abs() > 0.7 {
                self.world_yaw =
                    math::wrap_degrees(self.world_yaw + turn.signum() * self.config.snap_turn_degrees);
                self.turn_latched = true;
            } else if turn.abs() < 0.3 {
                self.turn_latched = false;
            }
        } else if turn.abs() > 0.15 {
            self.world_yaw =
                math::wrap_degrees(self.world_yaw + turn * self.config.smooth_turn_speed * dt);
        }

        // Aiming: the player looks where the main hand (or the head) points.
        let head = self
            .frame
            .as_ref()
            .filter(|f| f.views.len() == 2)
            .map(|f| head_pose(&f.views));
        let aim_q = match self.config.aim {
            Aim::Controller => self.input.aim[self.main_hand()]
                .map(|p| [p.orientation.x, p.orientation.y, p.orientation.z, p.orientation.w])
                .or(head.map(|h| h.1)),
            Aim::Head => head.map(|h| h.1),
        };
        if let Some(q) = aim_q {
            let forward = math::to_world(math::rotate(q, [0.0, 0.0, -1.0]), self.world_yaw);
            let (yaw, pitch) = math::yaw_pitch(forward);
            actions.push(HostAction::Rotate { yaw, pitch });
            self.player_yaw = Some(yaw);
        }

        // Walking, relative to the head or the off hand.
        let stick = input.move_stick;
        let magnitude = (stick[0] * stick[0] + stick[1] * stick[1]).sqrt();
        self.walk = if magnitude > 0.15 {
            let off = 1 - self.main_hand();
            let reference = match self.config.move_relative {
                Aim::Controller => self.input.aim[off]
                    .map(|p| [p.orientation.x, p.orientation.y, p.orientation.z, p.orientation.w])
                    .or(head.map(|h| h.1)),
                Aim::Head => head.map(|h| h.1),
            };
            match reference {
                Some(q) => {
                    let forward = math::to_world(math::rotate(q, [0.0, 0.0, -1.0]), self.world_yaw);
                    let yaw = math::yaw_pitch([forward[0], 0.0, forward[2]]).0;
                    let right = math::scale(math::yaw_left(yaw), -1.0);
                    math::add(
                        math::scale(math::yaw_forward(yaw), stick[1].clamp(-1.0, 1.0)),
                        math::scale(right, stick[0].clamp(-1.0, 1.0)),
                    )
                }
                None => [0.0; 3],
            }
        } else {
            [0.0; 3]
        };

        // Buttons onto vanilla's key mappings.
        for button in Button::ALL {
            let now = input.held(button);
            let before = previous.held(button);
            if now == before {
                continue;
            }
            // The inventory button is the VR inventory's; the triggers are its hands while open.
            if button == Button::Inventory
                || (inventory_open && matches!(button, Button::Attack | Button::Use))
            {
                continue;
            }
            match button.mapping() {
                Some((mapping, true)) => actions.push(HostAction::Hold { mapping, down: now }),
                Some((mapping, false)) if now => actions.push(HostAction::Click {
                    mapping: mapping.to_owned(),
                }),
                _ => {}
            }
        }
        let step = if inventory_open {
            0
        } else if pressed(Button::HotbarNext) {
            1
        } else if pressed(Button::HotbarPrev) {
            8
        } else {
            0
        };
        if step != 0 {
            let slot = (self.hud.selected + step) % 9;
            actions.push(HostAction::SelectSlot { slot: slot as u8 });
        }
        actions
    }

    /// The left stick's walk as vanilla's move input, when the stick is pushed: (forward, strafe).
    pub fn movement(&self) -> Option<(f32, f32)> {
        if !self.active() || math::length(self.walk) < 1e-3 {
            return None;
        }
        let yaw = self.player_yaw.or(self.vanilla.map(|v| v.yaw))?;
        let forward = math::dot(self.walk, math::yaw_forward(yaw)).clamp(-1.0, 1.0);
        let strafe = math::dot(self.walk, math::yaw_left(yaw)).clamp(-1.0, 1.0);
        Some((forward, strafe))
    }
}

/// The point between the eyes and the head's orientation, in tracking space.
fn head_pose(views: &[xr::View]) -> (V3, math::Q) {
    let a = views[0].pose.position;
    let b = views[1].pose.position;
    let o = views[0].pose.orientation;
    (
        math::lerp([a.x, a.y, a.z], [b.x, b.y, b.z], 0.5),
        [o.x, o.y, o.z, o.w],
    )
}

/// A pointer stick along the controller's aim, 36 vertices.
#[allow(clippy::too_many_arguments)]
fn push_box(out: &mut Vec<f32>, at: V3, q: math::Q, world_yaw: f32, color: [f32; 4], w: f32, z0: f32, z1: f32) {
    let corner = |x: f32, y: f32, z: f32| -> V3 {
        math::add(at, math::to_world(math::rotate(q, [x, y, z]), world_yaw))
    };
    let c = [
        corner(-w, -w, z0),
        corner(w, -w, z0),
        corner(w, w, z0),
        corner(-w, w, z0),
        corner(-w, -w, z1),
        corner(w, -w, z1),
        corner(w, w, z1),
        corner(-w, w, z1),
    ];
    const FACES: [[usize; 4]; 6] = [
        [0, 1, 2, 3],
        [5, 4, 7, 6],
        [4, 0, 3, 7],
        [1, 5, 6, 2],
        [3, 2, 6, 7],
        [4, 5, 1, 0],
    ];
    for (i, face) in FACES.iter().enumerate() {
        // A little shading so the stick reads as solid.
        let shade = [1.0, 0.7, 0.85, 0.85, 1.0, 0.6][i];
        for k in [0, 1, 2, 0, 2, 3] {
            let p = c[face[k]];
            out.extend_from_slice(&[
                p[0],
                p[1],
                p[2],
                color[0] * shade,
                color[1] * shade,
                color[2] * shade,
                color[3],
            ]);
        }
    }
}

// ---- OpenXR start-up ------------------------------------------------------------------------

fn load_entry(config: &Config) -> Result<xr::Entry, String> {
    let mut tried = Vec::new();
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(path) = &config.openxr_loader {
        candidates.push(path.clone());
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("openxr_loader.dll"));
    }
    if let Ok(dir) = std::env::current_dir() {
        candidates.push(dir.join("openxr_loader.dll"));
    }
    for path in &candidates {
        if path.is_file() {
            match unsafe { xr::Entry::load_from(path, &()) } {
                Ok(entry) => return Ok(entry),
                Err(error) => tried.push(format!("{}: {error}", path.display())),
            }
        }
    }
    match unsafe { xr::Entry::load(&()) } {
        Ok(entry) => return Ok(entry),
        Err(error) => tried.push(format!("openxr_loader.dll on PATH: {error}")),
    }
    // SteamVR ships the Khronos loader.
    for root in [
        r"C:\Program Files (x86)\Steam\steamapps\common\SteamVR\bin\win64\openxr_loader.dll",
        r"C:\Program Files\Steam\steamapps\common\SteamVR\bin\win64\openxr_loader.dll",
    ] {
        let path = std::path::Path::new(root);
        if path.is_file() {
            match unsafe { xr::Entry::load_from(path, &()) } {
                Ok(entry) => return Ok(entry),
                Err(error) => tried.push(format!("{root}: {error}")),
            }
        }
    }
    Err(format!(
        "no OpenXR loader found ({}); set openxr_loader in {}",
        tried.join("; "),
        crate::config::path().display()
    ))
}

fn create(device: usize, queue: usize, config: &Config) -> Result<Xr, String> {
    let s = |e: xr::sys::Result| e.to_string();
    let entry = load_entry(config)?;
    let available = entry.enumerate_extensions().map_err(s)?;
    if !available.khr_d3d12_enable {
        return Err("the active OpenXR runtime has no Direct3D 12 support".into());
    }
    let mut extensions = xr::ExtensionSet::default();
    extensions.khr_d3d12_enable = true;
    let instance = entry
        .create_instance(
            &xr::ApplicationInfo {
                application_name: "Visor for Horizon",
                application_version: 1,
                engine_name: "Horizon",
                engine_version: 0,
                api_version: xr::Version::new(1, 0, 0),
            },
            &extensions,
            &[],
            &(),
        )
        .map_err(s)?;
    if let Ok(properties) = instance.properties() {
        crate::log(&format!(
            "OpenXR runtime: {} {}",
            properties.runtime_name, properties.runtime_version
        ));
    }
    let system = instance
        .system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)
        .map_err(|e| format!("no headset found ({e}); is it connected and the runtime running?"))?;
    // Required before the session: the runtime checks the device against it.
    let _ = instance
        .graphics_requirements::<xr::D3D12>(system)
        .map_err(s)?;
    let (session, waiter, stream) = unsafe {
        instance.create_session::<xr::D3D12>(
            system,
            &xr::d3d::SessionCreateInfoD3D12 {
                device: device as *mut _,
                queue: queue as *mut _,
            },
        )
    }
    .map_err(|e| format!("creating the session on the game's device failed: {e}"))?;
    let space = session
        .create_reference_space(xr::ReferenceSpaceType::LOCAL, xr::Posef::IDENTITY)
        .map_err(s)?;
    let configs = instance
        .enumerate_view_configuration_views(system, VIEW_CONFIG)
        .map_err(s)?;
    if configs.len() != 2 {
        return Err(format!("expected 2 eyes, the runtime has {}", configs.len()));
    }
    let formats = session.enumerate_swapchain_formats().map_err(s)?;
    // DXGI formats: sRGB first, which the runtime displays as is.
    let (format, code) = [(29u32, 0u32), (91, 1), (28, 2), (87, 3)]
        .into_iter()
        .find(|(f, _)| formats.contains(f))
        .ok_or_else(|| format!("no 8-bit RGBA swapchain format among {formats:?}"))?;
    let mut swaps = Vec::new();
    for view in &configs {
        let width = ((view.recommended_image_rect_width as f32 * config.resolution_scale) as u32)
            .clamp(16, view.max_image_rect_width.max(16));
        let height = ((view.recommended_image_rect_height as f32 * config.resolution_scale) as u32)
            .clamp(16, view.max_image_rect_height.max(16));
        let swapchain = session
            .create_swapchain(&xr::SwapchainCreateInfo {
                create_flags: xr::SwapchainCreateFlags::EMPTY,
                usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT
                    | xr::SwapchainUsageFlags::SAMPLED,
                format,
                sample_count: 1,
                width,
                height,
                face_count: 1,
                array_size: 1,
                mip_count: 1,
            })
            .map_err(s)?;
        let images = swapchain
            .enumerate_images()
            .map_err(s)?
            .into_iter()
            .map(|image| image as usize)
            .collect();
        swaps.push(EyeSwap {
            swapchain,
            images,
            width,
            height,
            format: code,
            acquired: false,
        });
    }
    let actions = Actions::new(&instance, &session, config.left_handed).map_err(s)?;
    session.attach_action_sets(&[&actions.set]).map_err(s)?;
    crate::log(&format!(
        "eyes {}x{}, swapchain format {format}",
        swaps[0].width, swaps[0].height
    ));
    Ok(Xr {
        instance,
        session,
        waiter,
        stream,
        space,
        swaps,
        actions,
        running: false,
    })
}

/// A number that changes with the crafting grid and its result, for redrawing.
fn hash_craft(craft: &([Option<u32>; 4], Option<Shown>)) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    craft.0.hash(&mut h);
    if let Some(shown) = &craft.1 {
        shown.id.hash(&mut h);
        shown.count.hash(&mut h);
    }
    h.finish() | 1
}

/// A small arrow cursor with its tip at (`x`, `y`), into RGBA rows.
fn draw_cursor(rgba: &mut [u8], width: u32, height: u32, x: i32, y: i32) {
    const ARROW: [&str; 12] = [
        "X...........",
        "XX..........",
        "XWX.........",
        "XWWX........",
        "XWWWX.......",
        "XWWWWX......",
        "XWWWWWX.....",
        "XWWWWWWX....",
        "XWWWXXXXX...",
        "XWXWX.......",
        "XX.XWX......",
        "X...XX......",
    ];
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, c) in row.bytes().enumerate() {
            let color = match c {
                b'X' => [0, 0, 0, 255],
                b'W' => [255, 255, 255, 255],
                _ => continue,
            };
            let (px, py) = (x + dx as i32, y + dy as i32);
            if px >= 0 && py >= 0 && (px as u32) < width && (py as u32) < height {
                let i = ((py as u32 * width + px as u32) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&color);
            }
        }
    }
}

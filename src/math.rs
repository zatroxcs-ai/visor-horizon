// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Small vector maths between OpenXR's space and the Minecraft world.
//!
//! OpenXR spaces are right-handed with +Y up and -Z forward, in meters. The Minecraft world is
//! right-handed too (+X east, +Y up, +Z south), in blocks; yaw 0 looks south (+Z), yaw grows
//! clockwise seen from above (90 looks west), and a positive pitch looks down.
//!
//! The tracking space is laid into the world turned by the "world yaw" (the player's turning,
//! snap or smooth, and the recentre): with a world yaw of 0, OpenXR's forward (-Z) is the world's
//! south (+Z).

pub type V3 = [f32; 3];
/// A quaternion as OpenXR stores it: x, y, z, w.
pub type Q = [f32; 4];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn length(a: V3) -> f32 {
    dot(a, a).sqrt()
}
pub fn normalize(a: V3) -> V3 {
    let l = length(a);
    if l > 1e-6 { scale(a, 1.0 / l) } else { a }
}
pub fn lerp(a: V3, b: V3, t: f32) -> V3 {
    add(a, scale(sub(b, a), t))
}

/// `v` turned by the unit quaternion `q`.
pub fn rotate(q: Q, v: V3) -> V3 {
    let u = [q[0], q[1], q[2]];
    let w = q[3];
    let t = scale(cross(u, v), 2.0);
    add(add(v, scale(t, w)), cross(u, t))
}

/// A direction (or offset) in the tracking space, as a direction in the world turned by
/// `world_yaw` degrees.
pub fn to_world(v: V3, world_yaw: f32) -> V3 {
    // OpenXR's forward (-Z) is the world's south (+Z) at a world yaw of 0: half a turn about Y.
    let a = [-v[0], v[1], -v[2]];
    let (s, c) = world_yaw.to_radians().sin_cos();
    [a[0] * c - a[2] * s, a[1], a[0] * s + a[2] * c]
}

/// Yaw and pitch, in degrees, of a world direction.
pub fn yaw_pitch(forward: V3) -> (f32, f32) {
    let f = normalize(forward);
    let yaw = (-f[0]).atan2(f[2]).to_degrees();
    let pitch = (-f[1]).clamp(-1.0, 1.0).asin().to_degrees();
    (yaw, pitch)
}

/// The world forward of a yaw (degrees), on the ground.
pub fn yaw_forward(yaw: f32) -> V3 {
    let (s, c) = yaw.to_radians().sin_cos();
    [-s, 0.0, c]
}

/// The player's left of a yaw (degrees), on the ground: what a positive strafe walks toward.
pub fn yaw_left(yaw: f32) -> V3 {
    let (s, c) = yaw.to_radians().sin_cos();
    [c, 0.0, s]
}

/// A tracked orientation in the world: yaw, pitch and roll in degrees, as a camera takes them.
/// A positive roll is the head tilted to its right, which turns the picture counterclockwise.
pub fn orientation_angles(q: Q, world_yaw: f32) -> (f32, f32, f32) {
    let forward = normalize(to_world(rotate(q, [0.0, 0.0, -1.0]), world_yaw));
    let up = normalize(to_world(rotate(q, [0.0, 1.0, 0.0]), world_yaw));
    let (yaw, pitch) = yaw_pitch(forward);
    // The up a camera at this yaw and pitch has without roll, then the angle from it to the
    // real up, about the forward axis.
    let world_up = [0.0, 1.0, 0.0];
    let level_up = sub(world_up, scale(forward, dot(forward, world_up)));
    if length(level_up) < 1e-4 {
        // Looking straight up or down: roll is folded into yaw.
        return (yaw, pitch, 0.0);
    }
    let level_up = normalize(level_up);
    let roll = dot(cross(level_up, up), forward)
        .atan2(dot(level_up, up))
        .to_degrees();
    (yaw, pitch, roll)
}

/// The yaw (degrees) of a tracked orientation in tracking space, with a world yaw of 0.
pub fn tracking_yaw(q: Q) -> f32 {
    let forward = to_world(rotate(q, [0.0, 0.0, -1.0]), 0.0);
    yaw_pitch([forward[0], 0.0, forward[2]]).0
}

/// An angle in degrees brought to -180..180.
pub fn wrap_degrees(a: f32) -> f32 {
    let mut a = a % 360.0;
    if a >= 180.0 {
        a -= 360.0;
    }
    if a < -180.0 {
        a += 360.0;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: Q = [0.0, 0.0, 0.0, 1.0];

    fn about_y(degrees: f32) -> Q {
        let (s, c) = (degrees.to_radians() / 2.0).sin_cos();
        [0.0, s, 0.0, c]
    }

    #[test]
    fn forward_is_south_at_world_yaw_zero() {
        let (yaw, pitch, roll) = orientation_angles(IDENTITY, 0.0);
        assert!(yaw.abs() < 1e-3 && pitch.abs() < 1e-3 && roll.abs() < 1e-3);
    }

    #[test]
    fn turning_the_head_right_raises_the_yaw() {
        // A head turned right is a negative rotation about +Y in OpenXR.
        let (yaw, _, _) = orientation_angles(about_y(-90.0), 0.0);
        assert!((yaw - 90.0).abs() < 1e-3, "{yaw}");
        let (yaw, _, _) = orientation_angles(IDENTITY, 30.0);
        assert!((yaw - 30.0).abs() < 1e-3, "{yaw}");
    }

    #[test]
    fn looking_up_is_a_negative_pitch() {
        let (s, c) = (20f32.to_radians() / 2.0).sin_cos();
        let (_, pitch, _) = orientation_angles([s, 0.0, 0.0, c], 0.0);
        assert!((pitch + 20.0).abs() < 1e-3, "{pitch}");
    }

    #[test]
    fn a_head_tilted_right_rolls_positive() {
        // The right of a viewer looking down -Z is +X: tilted right, up leans toward +X, which is
        // a negative rotation about +Z.
        let (s, c) = ((-15f32).to_radians() / 2.0).sin_cos();
        let (_, _, roll) = orientation_angles([0.0, 0.0, s, c], 0.0);
        assert!((roll - 15.0).abs() < 1e-3, "{roll}");
    }

    #[test]
    fn strafe_left_is_east_when_facing_south() {
        assert!(dot(yaw_left(0.0), [1.0, 0.0, 0.0]) > 0.99);
        assert!(dot(yaw_forward(0.0), [0.0, 0.0, 1.0]) > 0.99);
    }
}

// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy
// of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Motion controller actions: OpenXR's action system, suggested bindings for the common
//! controllers, and what they read each frame.

use openxr as xr;

/// A digital action and the vanilla key mapping it holds or clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Attack,
    Use,
    Jump,
    Sneak,
    Sprint,
    Inventory,
    Drop,
    HotbarNext,
    HotbarPrev,
    SwapHands,
    Recenter,
}

impl Button {
    pub const ALL: [Button; 11] = [
        Button::Attack,
        Button::Use,
        Button::Jump,
        Button::Sneak,
        Button::Sprint,
        Button::Inventory,
        Button::Drop,
        Button::HotbarNext,
        Button::HotbarPrev,
        Button::SwapHands,
        Button::Recenter,
    ];

    fn name(self) -> &'static str {
        match self {
            Button::Attack => "attack",
            Button::Use => "use",
            Button::Jump => "jump",
            Button::Sneak => "sneak",
            Button::Sprint => "sprint",
            Button::Inventory => "inventory",
            Button::Drop => "drop",
            Button::HotbarNext => "hotbar_next",
            Button::HotbarPrev => "hotbar_prev",
            Button::SwapHands => "swap_hands",
            Button::Recenter => "recenter",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Button::Attack => "Attack / destroy",
            Button::Use => "Use item / place",
            Button::Jump => "Jump",
            Button::Sneak => "Sneak",
            Button::Sprint => "Sprint",
            Button::Inventory => "Inventory",
            Button::Drop => "Drop item",
            Button::HotbarNext => "Next hotbar slot",
            Button::HotbarPrev => "Previous hotbar slot",
            Button::SwapHands => "Swap hands",
            Button::Recenter => "Recenter view",
        }
    }

    /// The vanilla mapping a press acts on, and whether it is held (else clicked once).
    pub fn mapping(self) -> Option<(&'static str, bool)> {
        Some(match self {
            Button::Attack => ("key.attack", true),
            Button::Use => ("key.use", true),
            Button::Jump => ("key.jump", true),
            Button::Sneak => ("key.sneak", true),
            Button::Sprint => ("key.sprint", true),
            Button::Inventory => ("key.inventory", false),
            Button::Drop => ("key.drop", false),
            Button::SwapHands => ("key.swapOffhand", false),
            Button::HotbarNext | Button::HotbarPrev | Button::Recenter => return None,
        })
    }
}

/// What the controllers say this frame. Hands are indexed 0 = left, 1 = right.
#[derive(Clone, Copy, Debug, Default)]
pub struct InputFrame {
    pub move_stick: [f32; 2],
    pub turn_stick: [f32; 2],
    pub buttons: [bool; Button::ALL.len()],
    /// Each hand's aim pose in tracking space, when tracked.
    pub aim: [Option<xr::Posef>; 2],
}

impl InputFrame {
    pub fn held(&self, button: Button) -> bool {
        self.buttons[button as usize]
    }
}

pub struct Actions {
    pub set: xr::ActionSet,
    move_stick: xr::Action<xr::Vector2f>,
    turn_stick: xr::Action<xr::Vector2f>,
    buttons: Vec<xr::Action<bool>>,
    aim: xr::Action<xr::Posef>,
    aim_spaces: [xr::Space; 2],
}

impl Actions {
    /// Makes the action set and suggests bindings. Call before the session's action sets are
    /// attached; `left_handed` swaps which hand does what.
    pub fn new<G: xr::Graphics>(
        instance: &xr::Instance,
        session: &xr::Session<G>,
        left_handed: bool,
    ) -> xr::Result<Self> {
        let set = instance.create_action_set("visor_gameplay", "Visor gameplay", 0)?;
        let hands = [
            instance.string_to_path("/user/hand/left")?,
            instance.string_to_path("/user/hand/right")?,
        ];
        let move_stick = set.create_action::<xr::Vector2f>("move", "Move", &[])?;
        let turn_stick = set.create_action::<xr::Vector2f>("turn", "Turn", &[])?;
        let buttons = Button::ALL
            .iter()
            .map(|b| set.create_action::<bool>(b.name(), b.label(), &[]))
            .collect::<xr::Result<Vec<_>>>()?;
        let aim = set.create_action::<xr::Posef>("aim", "Aim", &hands)?;
        Self::suggest(instance, &move_stick, &turn_stick, &buttons, &aim, left_handed)?;
        let aim_spaces = [
            aim.create_space(session, hands[0], xr::Posef::IDENTITY)?,
            aim.create_space(session, hands[1], xr::Posef::IDENTITY)?,
        ];
        Ok(Self {
            set,
            move_stick,
            turn_stick,
            buttons,
            aim,
            aim_spaces,
        })
    }

    /// Suggests bindings for the common controllers.
    fn suggest<'a>(
        instance: &xr::Instance,
        move_stick: &'a xr::Action<xr::Vector2f>,
        turn_stick: &'a xr::Action<xr::Vector2f>,
        buttons: &'a [xr::Action<bool>],
        aim: &'a xr::Action<xr::Posef>,
        left_handed: bool,
    ) -> xr::Result<()> {
        // `main` is the hand that aims and attacks, `off` the one that walks.
        let (main, off) = if left_handed {
            ("/user/hand/left", "/user/hand/right")
        } else {
            ("/user/hand/right", "/user/hand/left")
        };
        let button = |b: Button| &buttons[b as usize];

        type Row<'a> = (&'a str, Vec<(String, Bound<'a>)>);
        enum Bound<'a> {
            Vec2(&'a xr::Action<xr::Vector2f>),
            Bool(&'a xr::Action<bool>),
            Pose(&'a xr::Action<xr::Posef>),
        }
        let p = |hand: &str, rest: &str| format!("{hand}/{rest}");
        let poses = |rows: &mut Vec<(String, Bound<'a>)>| {
            rows.push((p("/user/hand/left", "input/aim/pose"), Bound::Pose(aim)));
            rows.push((p("/user/hand/right", "input/aim/pose"), Bound::Pose(aim)));
        };

        let mut profiles: Vec<Row<'_>> = Vec::new();
        // Meta Quest (Touch), also what Virtual Desktop, Link and SteamVR report for Quests.
        let mut touch = vec![
            (p(off, "input/thumbstick"), Bound::Vec2(move_stick)),
            (p(main, "input/thumbstick"), Bound::Vec2(turn_stick)),
            (p(main, "input/trigger/value"), Bound::Bool(button(Button::Attack))),
            (p(off, "input/trigger/value"), Bound::Bool(button(Button::Use))),
            (p(main, "input/squeeze/value"), Bound::Bool(button(Button::HotbarNext))),
            (p(off, "input/squeeze/value"), Bound::Bool(button(Button::HotbarPrev))),
            (p(off, "input/thumbstick/click"), Bound::Bool(button(Button::Sprint))),
            (p(main, "input/thumbstick/click"), Bound::Bool(button(Button::SwapHands))),
            ("/user/hand/left/input/menu/click".to_owned(), Bound::Bool(button(Button::Recenter))),
        ];
        // Face buttons are fixed per hand on Touch: A/B right, X/Y left.
        let (main_low, main_high, off_low, off_high) = if left_handed {
            ("/user/hand/left/input/x/click", "/user/hand/left/input/y/click", "/user/hand/right/input/a/click", "/user/hand/right/input/b/click")
        } else {
            ("/user/hand/right/input/a/click", "/user/hand/right/input/b/click", "/user/hand/left/input/x/click", "/user/hand/left/input/y/click")
        };
        touch.push((main_low.to_owned(), Bound::Bool(button(Button::Jump))));
        touch.push((main_high.to_owned(), Bound::Bool(button(Button::Sneak))));
        touch.push((off_low.to_owned(), Bound::Bool(button(Button::Drop))));
        touch.push((off_high.to_owned(), Bound::Bool(button(Button::Inventory))));
        poses(&mut touch);
        profiles.push(("/interaction_profiles/oculus/touch_controller", touch));

        // Valve Index (Knuckles): A/B on both hands.
        let mut index = vec![
            (p(off, "input/thumbstick"), Bound::Vec2(move_stick)),
            (p(main, "input/thumbstick"), Bound::Vec2(turn_stick)),
            (p(main, "input/trigger/value"), Bound::Bool(button(Button::Attack))),
            (p(off, "input/trigger/value"), Bound::Bool(button(Button::Use))),
            (p(main, "input/squeeze/value"), Bound::Bool(button(Button::HotbarNext))),
            (p(off, "input/squeeze/value"), Bound::Bool(button(Button::HotbarPrev))),
            (p(off, "input/thumbstick/click"), Bound::Bool(button(Button::Sprint))),
            (p(main, "input/thumbstick/click"), Bound::Bool(button(Button::SwapHands))),
            (p(main, "input/a/click"), Bound::Bool(button(Button::Jump))),
            (p(main, "input/b/click"), Bound::Bool(button(Button::Sneak))),
            (p(off, "input/a/click"), Bound::Bool(button(Button::Drop))),
            (p(off, "input/b/click"), Bound::Bool(button(Button::Inventory))),
            (p(off, "input/trackpad/force"), Bound::Bool(button(Button::Recenter))),
        ];
        poses(&mut index);
        profiles.push(("/interaction_profiles/valve/index_controller", index));

        // HTC Vive wands: trackpads stand in for sticks.
        let mut vive = vec![
            (p(off, "input/trackpad"), Bound::Vec2(move_stick)),
            (p(main, "input/trackpad"), Bound::Vec2(turn_stick)),
            (p(main, "input/trigger/value"), Bound::Bool(button(Button::Attack))),
            (p(off, "input/trigger/value"), Bound::Bool(button(Button::Use))),
            (p(main, "input/squeeze/click"), Bound::Bool(button(Button::HotbarNext))),
            (p(off, "input/squeeze/click"), Bound::Bool(button(Button::HotbarPrev))),
            (p(main, "input/trackpad/click"), Bound::Bool(button(Button::Jump))),
            (p(off, "input/trackpad/click"), Bound::Bool(button(Button::Sneak))),
            (p(main, "input/menu/click"), Bound::Bool(button(Button::Inventory))),
            (p(off, "input/menu/click"), Bound::Bool(button(Button::Recenter))),
        ];
        poses(&mut vive);
        profiles.push(("/interaction_profiles/htc/vive_controller", vive));

        // Anything else: the generic two-button controller.
        let mut simple = vec![
            (p(main, "input/select/click"), Bound::Bool(button(Button::Attack))),
            (p(off, "input/select/click"), Bound::Bool(button(Button::Use))),
            (p(main, "input/menu/click"), Bound::Bool(button(Button::Inventory))),
            (p(off, "input/menu/click"), Bound::Bool(button(Button::Recenter))),
        ];
        poses(&mut simple);
        profiles.push(("/interaction_profiles/khr/simple_controller", simple));

        for (profile, rows) in &profiles {
            let paths = rows
                .iter()
                .map(|(path, _)| instance.string_to_path(path))
                .collect::<xr::Result<Vec<_>>>()?;
            let bindings: Vec<xr::Binding<'_>> = rows
                .iter()
                .zip(&paths)
                .map(|((_, bound), path)| match bound {
                    Bound::Vec2(a) => xr::Binding::new(*a, *path),
                    Bound::Bool(a) => xr::Binding::new(*a, *path),
                    Bound::Pose(a) => xr::Binding::new(*a, *path),
                })
                .collect();
            // A runtime that doesn't know a profile refuses it; the others still apply.
            if let Err(error) = instance
                .suggest_interaction_profile_bindings(instance.string_to_path(profile)?, &bindings)
            {
                crate::log(&format!("bindings for {profile} refused: {error}"));
            }
        }
        Ok(())
    }

    /// Syncs the actions and reads them, poses located in `base` at `time`.
    pub fn read<G: xr::Graphics>(
        &self,
        session: &xr::Session<G>,
        base: &xr::Space,
        time: xr::Time,
    ) -> xr::Result<InputFrame> {
        session.sync_actions(&[xr::ActiveActionSet::new(&self.set)])?;
        let mut frame = InputFrame::default();
        let stick = |action: &xr::Action<xr::Vector2f>| -> xr::Result<[f32; 2]> {
            let state = action.state(session, xr::Path::NULL)?;
            Ok(if state.is_active {
                [state.current_state.x, state.current_state.y]
            } else {
                [0.0, 0.0]
            })
        };
        frame.move_stick = stick(&self.move_stick)?;
        frame.turn_stick = stick(&self.turn_stick)?;
        for (i, action) in self.buttons.iter().enumerate() {
            let state = action.state(session, xr::Path::NULL)?;
            frame.buttons[i] = state.is_active && state.current_state;
        }
        let _ = &self.aim;
        for (hand, space) in self.aim_spaces.iter().enumerate() {
            let location = space.locate(base, time)?;
            let flags = location.location_flags;
            if flags.contains(xr::SpaceLocationFlags::POSITION_VALID)
                && flags.contains(xr::SpaceLocationFlags::ORIENTATION_VALID)
            {
                frame.aim[hand] = Some(location.pose);
            }
        }
        Ok(frame)
    }
}

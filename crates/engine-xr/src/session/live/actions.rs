use super::*;

pub(super) struct Actions {
    trigger: xr::Action<f32>,
    grip: xr::Action<f32>,
    thumbstick: xr::Action<xr::Vector2f>,
    thumbstick_click: xr::Action<bool>,
    primary: xr::Action<bool>,
    secondary: xr::Action<bool>,
    menu: xr::Action<bool>,
    pub(super) haptic: xr::Action<xr::Haptic>,
    pub(super) grip_spaces: [xr::Space; 2],
    pub(super) aim_spaces: [xr::Space; 2],
    // Pose actions stay alive as long as the spaces created from them.
    _grip_pose: xr::Action<xr::Posef>,
    _aim_pose: xr::Action<xr::Posef>,
    pub(super) set: xr::ActionSet,
    pub(super) hands: [xr::Path; 2],
}
impl Actions {
    pub(super) fn new(
        instance: &xr::Instance,
        session: &xr::Session<xr::Vulkan>,
        notes: &mut Vec<String>,
    ) -> Result<Self, XrError> {
        let path = |p: &str| {
            instance
                .string_to_path(p)
                .map_err(runtime("xrStringToPath"))
        };
        let hands = [path(Hand::Left.path())?, path(Hand::Right.path())?];
        let set = instance
            .create_action_set(input::ACTION_SET, "Engine", 0)
            .map_err(runtime("xrCreateActionSet"))?;
        macro_rules! action {
            ($ty:ty, $id:expr) => {
                set.create_action::<$ty>($id.name(), $id.localized_name(), &hands)
                    .map_err(runtime("xrCreateAction"))?
            };
        }
        let trigger = action!(f32, ActionId::Trigger);
        let grip = action!(f32, ActionId::Grip);
        let thumbstick = action!(xr::Vector2f, ActionId::Thumbstick);
        let thumbstick_click = action!(bool, ActionId::ThumbstickClick);
        let primary = action!(bool, ActionId::Primary);
        let secondary = action!(bool, ActionId::Secondary);
        let menu = action!(bool, ActionId::Menu);
        let grip_pose = action!(xr::Posef, ActionId::GripPose);
        let aim_pose = action!(xr::Posef, ActionId::AimPose);
        let haptic = action!(xr::Haptic, ActionId::Haptic);
        for profile in input::PROFILES {
            let suggested = input::suggested_bindings(profile).unwrap_or_default();
            let mut bindings = Vec::with_capacity(suggested.len());
            for binding in &suggested {
                let target = path(&binding.path)?;
                bindings.push(match binding.action {
                    ActionId::Trigger => xr::Binding::new(&trigger, target),
                    ActionId::Grip => xr::Binding::new(&grip, target),
                    ActionId::Thumbstick => xr::Binding::new(&thumbstick, target),
                    ActionId::ThumbstickClick => xr::Binding::new(&thumbstick_click, target),
                    ActionId::Primary => xr::Binding::new(&primary, target),
                    ActionId::Secondary => xr::Binding::new(&secondary, target),
                    ActionId::Menu => xr::Binding::new(&menu, target),
                    ActionId::GripPose => xr::Binding::new(&grip_pose, target),
                    ActionId::AimPose => xr::Binding::new(&aim_pose, target),
                    ActionId::Haptic => xr::Binding::new(&haptic, target),
                });
            }
            if let Err(result) =
                instance.suggest_interaction_profile_bindings(path(profile)?, &bindings)
            {
                notes.push(format!(
                    "{profile} bindings rejected with {}",
                    result_name(result)
                ));
            }
        }
        session
            .attach_action_sets(&[&set])
            .map_err(runtime("xrAttachSessionActionSets"))?;
        let space = |action: &xr::Action<xr::Posef>, hand: xr::Path| {
            action
                .create_space(session, hand, xr::Posef::IDENTITY)
                .map_err(runtime("xrCreateActionSpace"))
        };
        Ok(Self {
            grip_spaces: [space(&grip_pose, hands[0])?, space(&grip_pose, hands[1])?],
            aim_spaces: [space(&aim_pose, hands[0])?, space(&aim_pose, hands[1])?],
            trigger,
            grip,
            thumbstick,
            thumbstick_click,
            primary,
            secondary,
            menu,
            haptic,
            _grip_pose: grip_pose,
            _aim_pose: aim_pose,
            set,
            hands,
        })
    }
    pub(super) fn controls(
        &self,
        session: &xr::Session<xr::Vulkan>,
        hand: usize,
    ) -> Result<XrHandControls, XrError> {
        let path = self.hands[hand];
        let float = |a: &xr::Action<f32>| {
            a.state(session, path)
                .map(|s| {
                    if s.is_active {
                        s.current_state.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                })
                .map_err(runtime("xrGetActionStateFloat"))
        };
        let button = |a: &xr::Action<bool>| {
            a.state(session, path)
                .map(|s| s.is_active && s.current_state)
                .map_err(runtime("xrGetActionStateBoolean"))
        };
        let stick = self
            .thumbstick
            .state(session, path)
            .map_err(runtime("xrGetActionStateVector2f"))?;
        let stick = if stick.is_active {
            [stick.current_state.x, stick.current_state.y].map(|v| {
                if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            })
        } else {
            [0.0; 2]
        };
        Ok(XrHandControls {
            trigger: float(&self.trigger)?,
            grip: float(&self.grip)?,
            thumbstick: stick,
            thumbstick_click: button(&self.thumbstick_click)?,
            primary: button(&self.primary)?,
            secondary: button(&self.secondary)?,
            menu: button(&self.menu)?,
        })
    }
}

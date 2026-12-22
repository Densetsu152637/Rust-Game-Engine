//! The authored `engine.UiWorldPanel` component: panel size, placement and picking.
use crate::{Error, Result};
use bevy_ecs::prelude::Component;
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};

/// Largest panel surface edge in pixels.
pub const MAX_PANEL_PIXELS: u32 = 4096;

/// How a world panel turns toward the camera.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiBillboard {
    /// Use the entity's rotation.
    #[default]
    None,
    /// Face the active 3D camera on every axis.
    Full,
    /// Rotate about the Y axis only, staying upright.
    Yaw,
}

/// Which camera converts the screen pointer into a ray.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiWorldPointer {
    /// The active `Camera3D` when there is one, else the `Camera2D`.
    #[default]
    Auto,
    /// Pointer rays from the 2D camera.
    Camera2d,
    /// Pointer rays from the 3D camera.
    Camera3d,
    /// Not interactive.
    None,
}

/// Renders the `engine.UiRoot` on the same entity onto a world-space quad
/// (`engine.UiWorldPanel`). The root leaves the screen-space UI.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct UiWorldPanel {
    /// Format version.
    pub version: u32,
    /// Quad size in world units (before the entity's scale).
    pub size: [f32; 2],
    /// UI pixels per world unit; `size * pixelsPerUnit` is the UI viewport.
    pub pixels_per_unit: f32,
    /// Quad origin as a fraction of `size`, from the top-left (0.5, 0.5 is centred).
    pub pivot: [f32; 2],
    /// How the quad turns toward the camera.
    pub billboard: UiBillboard,
    /// Which camera delivers pointer input.
    pub pointer: UiWorldPointer,
    /// Also receive keyboard/gamepad navigation actions (`ui_next`, `ui_confirm`, ...).
    pub keyboard: bool,
}

impl Default for UiWorldPanel {
    fn default() -> Self {
        Self {
            version: 1,
            size: [2.0, 1.0],
            pixels_per_unit: 100.0,
            pivot: [0.5, 0.5],
            billboard: UiBillboard::None,
            pointer: UiWorldPointer::Auto,
            keyboard: false,
        }
    }
}

fn panel_error(message: impl Into<String>) -> Error {
    Error::new("ui.world_panel.invalid", message)
}

impl UiWorldPanel {
    /// Checks the panel settings.
    ///
    /// # Errors
    /// Returns an error when a field is out of range.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(panel_error("Unsupported UiWorldPanel version"));
        }
        let ok = self
            .size
            .iter()
            .all(|v| v.is_finite() && *v > 0.0 && *v <= 10_000.0)
            && self.pixels_per_unit.is_finite()
            && (1.0..=4096.0).contains(&self.pixels_per_unit)
            && self
                .pivot
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v));
        if !ok {
            return Err(panel_error(
                "Panel size, pixelsPerUnit or pivot out of range",
            ));
        }
        let pixels = self.surface_pixels();
        if pixels
            .iter()
            .any(|p| *p < 1.0 || *p > MAX_PANEL_PIXELS as f32)
        {
            return Err(panel_error(
                "Panel surface (size x pixelsPerUnit) must be 1..=4096 pixels per axis",
            ));
        }
        Ok(())
    }

    fn surface_pixels(&self) -> [f32; 2] {
        [
            (self.size[0] * self.pixels_per_unit).round(),
            (self.size[1] * self.pixels_per_unit).round(),
        ]
    }

    /// UI viewport in pixels.
    pub fn pixel_size(&self) -> [u32; 2] {
        let p = self.surface_pixels();
        [
            (p[0] as u32).clamp(1, MAX_PANEL_PIXELS),
            (p[1] as u32).clamp(1, MAX_PANEL_PIXELS),
        ]
    }

    /// Panel-local position (before the entity matrix) of UI pixel `pixel`;
    /// the UI's y axis points down, the panel's y axis up.
    pub fn local_point(&self, pixel: [f32; 2]) -> Vec3 {
        let [w, h] = self.pixel_size();
        Vec3::new(
            pixel[0] / w as f32 * self.size[0] - self.size[0] * self.pivot[0],
            self.size[1] * self.pivot[1] - pixel[1] / h as f32 * self.size[1],
            0.0,
        )
    }

    /// World positions of the top-left, top-right, bottom-right and
    /// bottom-left UI pixel corners under `matrix`.
    pub fn corners(&self, matrix: Mat4) -> [[f32; 3]; 4] {
        let [w, h] = self.pixel_size();
        let (w, h) = (w as f32, h as f32);
        [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]
            .map(|p| matrix.transform_point3(self.local_point(p)).to_array())
    }

    /// The matrix that places the quad: the entity's world matrix, rotated to
    /// face `camera` when billboarding. Position and scale are kept.
    pub fn placement(&self, world: Mat4, camera: Option<Vec3>) -> Mat4 {
        let Some(camera) = camera else {
            return world;
        };
        if self.billboard == UiBillboard::None {
            return world;
        }
        let position = world.w_axis.truncate();
        let scale = Vec3::new(
            world.x_axis.truncate().length(),
            world.y_axis.truncate().length(),
            world.z_axis.truncate().length(),
        );
        let mut forward = camera - position;
        if self.billboard == UiBillboard::Yaw {
            forward.y = 0.0;
        }
        if forward.length_squared() < 1e-12 {
            return world;
        }
        let forward = forward.normalize();
        let reference = if forward.y.abs() > 0.999 {
            Vec3::X
        } else {
            Vec3::Y
        };
        let right = reference.cross(forward).normalize();
        let up = forward.cross(right);
        Mat4::from_cols(
            (right * scale.x).extend(0.0),
            (up * scale.y).extend(0.0),
            (forward * scale.z).extend(0.0),
            position.extend(1.0),
        )
    }

    /// UI pixel under the ray `origin + t * direction` (`t >= 0`) when the
    /// panel is placed by `matrix`; `None` when the ray misses the quad or
    /// runs parallel to it.
    pub fn pick(&self, matrix: Mat4, origin: Vec3, direction: Vec3) -> Option<[f32; 2]> {
        if !matrix.is_finite() || matrix.determinant().abs() < 1e-12 {
            return None;
        }
        let inverse = matrix.inverse();
        let o = inverse.transform_point3(origin);
        let d = inverse.transform_vector3(direction);
        if d.z.abs() < 1e-9 {
            return None;
        }
        let t = -o.z / d.z;
        if t < 0.0 {
            return None;
        }
        let hit = o + d * t;
        let [w, h] = self.pixel_size();
        let pixel = [
            (hit.x + self.size[0] * self.pivot[0]) / self.size[0] * w as f32,
            (self.size[1] * self.pivot[1] - hit.y) / self.size[1] * h as f32,
        ];
        let inside =
            pixel[0] >= 0.0 && pixel[1] >= 0.0 && pixel[0] <= w as f32 && pixel[1] <= h as f32;
        inside.then_some(pixel)
    }
}

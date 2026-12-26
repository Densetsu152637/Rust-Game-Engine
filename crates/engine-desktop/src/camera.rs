use crate::error::{Result, ensure};
use engine_project::{Camera2D, input::ViewportPointer};

/// Physical framebuffer rectangle, with a top-left origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelRect {
    /// Left edge in pixels.
    pub x: u32,
    /// Top edge in pixels.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl PixelRect {
    /// Map a physical cursor to unclamped output pixels for 3D picking.
    /// Empty viewports and non-finite samples have no pointer.
    pub fn viewport_pointer(self, physical: [f32; 2]) -> Option<ViewportPointer> {
        if self.width == 0 || self.height == 0 || !physical.into_iter().all(f32::is_finite) {
            return None;
        }
        Some(ViewportPointer {
            position: [physical[0] - self.x as f32, physical[1] - self.y as f32],
            size: [self.width, self.height],
        })
    }
}

/// Desktop 3D framing. The 2D camera always keeps its centred pixel fit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneFraming {
    /// Reveal more of the world horizontally on wider outputs within the culling frustum.
    #[default]
    ExpandHorizontal,
    /// Keep the 3D world inside the authored 2D viewport.
    Fixed,
}

impl SceneFraming {
    /// Return the 2D camera and physical 3D output rectangle for a framebuffer.
    /// Use the rectangle for both projection and picking, even when upscaling.
    ///
    /// # Errors
    ///
    /// Returns the validation errors of [`CameraView::new`].
    pub fn fit(
        self,
        camera: &Camera2D,
        width: u32,
        height: u32,
    ) -> Result<(CameraView, PixelRect)> {
        let hud = CameraView::new(camera, width, height)?;
        let [lw, lh] = camera.logical_size;
        let wider = u64::from(width) * u64::from(lh) > u64::from(height) * u64::from(lw);
        let limit = f64::from(engine_project::runtime::MAX_CULLED_ASPECT);
        let scene = if self == Self::ExpandHorizontal
            && wider
            && f64::from(width) <= limit * f64::from(height)
        {
            PixelRect {
                x: 0,
                y: 0,
                width,
                height,
            }
        } else {
            hud.viewport
        };
        Ok((hud, scene))
    }
}

/// A 2D camera fitted into a framebuffer: the letterboxed viewport and the matrices
/// of the world and UI spaces.
#[derive(Clone, Copy, Debug)]
pub struct CameraView {
    /// The centred area of the framebuffer the camera draws into.
    pub viewport: PixelRect,
    /// Column-major clip-from-world matrix (world Y up).
    pub world: [f32; 16],
    /// Column-major clip-from-UI matrix (logical pixels, Y down).
    pub ui: [f32; 16],
    /// Physical pixels per logical pixel.
    pub scale: f64,
}

impl CameraView {
    /// Integer fit above 1x, fractional fit for smaller windows. World Y points
    /// up; UI Y points down. Camera centers snap in source-pixel space.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if the logical size is zero, the
    /// pixels per unit are not finite and positive, the center is not finite, or the
    /// resulting matrix is out of range.
    pub fn new(camera: &Camera2D, width: u32, height: u32) -> Result<Self> {
        let [lw, lh] = camera.logical_size;
        ensure!(lw > 0 && lh > 0, "camera logical size must be positive");
        ensure!(
            camera.pixels_per_unit.is_finite() && camera.pixels_per_unit > 0.0,
            "camera pixels per unit must be finite and positive"
        );
        ensure!(
            camera.center.iter().all(|x| x.is_finite()),
            "invalid camera center"
        );
        let fit = (width as f64 / lw as f64).min(height as f64 / lh as f64);
        let scale = if fit >= 1.0 { fit.floor() } else { fit };
        // A fractional scale is a quotient (e.g. 98 / 180), so the product can land
        // just below the integer window size; the epsilon keeps the fit exact.
        let extent = |logical: u32| (logical as f64 * scale + 1e-9).floor() as u32;
        let vw = extent(lw).max(1).min(width);
        let vh = extent(lh).max(1).min(height);
        let viewport = PixelRect {
            x: (width - vw) / 2,
            y: (height - vh) / 2,
            width: vw,
            height: vh,
        };
        let ppu = camera.pixels_per_unit;
        let mut center = camera.center;
        if camera.pixel_snap {
            center = center.map(|x| (x * ppu).round() / ppu);
        }
        let sx = 2.0 * ppu / lw as f32;
        let sy = 2.0 * ppu / lh as f32;
        ensure!(
            [sx, sy, center[0] * sx, center[1] * sy]
                .iter()
                .all(|n| n.is_finite()),
            "camera matrix exceeds finite range"
        );
        Ok(Self {
            viewport,
            scale,
            world: [
                sx,
                0.0,
                0.0,
                0.0,
                0.0,
                sy,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                -center[0] * sx,
                -center[1] * sy,
                0.0,
                1.0,
            ],
            ui: [
                2.0 / lw as f32,
                0.0,
                0.0,
                0.0,
                0.0,
                -2.0 / lh as f32,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                -1.0,
                1.0,
                0.0,
                1.0,
            ],
        })
    }

    /// The world matrix with a world-space translation of `offset` applied to
    /// the geometry before the camera (`world * translate(offset)`), so a draw
    /// can be shifted without touching its mesh. A zero offset returns
    /// [`Self::world`] unchanged, bit for bit.
    pub fn world_with_offset(&self, offset: [f32; 3]) -> [f32; 16] {
        let mut matrix = self.world;
        if offset == [0.0; 3] {
            return matrix;
        }
        for row in 0..4 {
            matrix[12 + row] += offset[0] * self.world[row]
                + offset[1] * self.world[4 + row]
                + offset[2] * self.world[8 + row];
        }
        matrix
    }

    /// Convert a logical UI clip to an intersected physical scissor. An empty
    /// intersection returns `None` and must skip the draw, not disable clipping.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if the viewport is not empty and
    /// the clip has a non-finite value or a negative size.
    pub fn scissor(&self, clip: Option<[f32; 4]>) -> Result<Option<PixelRect>> {
        let v = self.viewport;
        if v.width == 0 || v.height == 0 {
            return Ok(None);
        }
        let Some([x, y, w, h]) = clip else {
            return Ok(Some(v));
        };
        ensure!(
            [x, y, w, h].iter().all(|n| n.is_finite()) && w >= 0.0 && h >= 0.0,
            "invalid draw clip"
        );
        if w == 0.0 || h == 0.0 {
            return Ok(None);
        }
        let left = (x as f64 * self.scale).floor().clamp(0.0, v.width as f64) as u32;
        let top = (y as f64 * self.scale).floor().clamp(0.0, v.height as f64) as u32;
        let right = ((x as f64 + w as f64) * self.scale)
            .ceil()
            .clamp(0.0, v.width as f64) as u32;
        let bottom = ((y as f64 + h as f64) * self.scale)
            .ceil()
            .clamp(0.0, v.height as f64) as u32;
        if right <= left || bottom <= top {
            return Ok(None);
        }
        Ok(Some(PixelRect {
            x: v.x + left,
            y: v.y + top,
            width: right - left,
            height: bottom - top,
        }))
    }

    /// Convert a physical framebuffer position to logical UI pixels. A position outside
    /// the viewport maps outside the logical size; a zero scale gives `[0.0, 0.0]`.
    pub fn logical_pointer(&self, physical: [f32; 2]) -> [f32; 2] {
        if self.scale == 0.0 {
            return [0.0; 2];
        }
        [
            ((physical[0] as f64 - self.viewport.x as f64) / self.scale) as f32,
            ((physical[1] as f64 - self.viewport.y as f64) / self.scale) as f32,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Clip-space X/Y of a world point under a column-major matrix.
    fn project(matrix: &[f32; 16], point: [f32; 3]) -> [f32; 2] {
        let at = |row: usize| {
            matrix[row] * point[0]
                + matrix[4 + row] * point[1]
                + matrix[8 + row] * point[2]
                + matrix[12 + row]
        };
        [at(0), at(1)]
    }

    #[test]
    fn a_zero_offset_returns_the_world_matrix_bit_for_bit() {
        let view = CameraView::new(&Camera2D::default(), 640, 360).unwrap();
        assert_eq!(view.world_with_offset([0.0; 3]), view.world);
    }

    #[test]
    fn an_offset_moves_world_points_like_translating_them_first() {
        let camera = Camera2D {
            center: [3.0, -2.0],
            ..Default::default()
        };
        let view = CameraView::new(&camera, 640, 360).unwrap();
        let moved = view.world_with_offset([1.5, -0.25, 0.0]);
        for point in [[0.0, 0.0, 0.0], [4.0, 1.0, 2.0], [-3.0, 7.0, 0.5]] {
            let translated = [point[0] + 1.5, point[1] - 0.25, point[2]];
            let want = project(&view.world, translated);
            let got = project(&moved, point);
            assert!((want[0] - got[0]).abs() < 1e-5 && (want[1] - got[1]).abs() < 1e-5);
        }
        assert_eq!(
            moved[..12],
            view.world[..12],
            "only the translation changes"
        );
    }

    #[test]
    fn scene_expansion_respects_authored_aspect_and_extraction_limit() {
        let camera = Camera2D::default();
        let framing = SceneFraming::default();
        for (width, height) in [(0, 0), (1000, 700), (1600, 900), (4001, 1000)] {
            let (hud, world) = framing.fit(&camera, width, height).unwrap();
            assert_eq!(world, hud.viewport);
        }
        let (hud, world) = framing.fit(&camera, 4000, 1000).unwrap();
        assert_eq!((world.width, world.height), (4000, 1000));
        assert_eq!((hud.viewport.width, hud.viewport.height), (1600, 900));
        assert_eq!(
            world.viewport_pointer([0.0, 0.0]).unwrap().position,
            [0.0, 0.0]
        );
    }

    #[test]
    fn viewport_pointer_preserves_bars_and_rejects_invalid_samples() {
        let camera = Camera2D::default();
        let view = CameraView::new(&camera, 1000, 700).unwrap();
        let bar = view.viewport.viewport_pointer([10.5, 78.0]).unwrap();
        assert_eq!(bar.position, [-9.5, -2.0]);
        assert!(view.viewport.viewport_pointer([f32::NAN, 80.0]).is_none());
        let empty = CameraView::new(&camera, 0, 700).unwrap();
        assert!(empty.viewport.viewport_pointer([0.0; 2]).is_none());
    }

    #[test]
    fn fit_snap_clip_and_minimize() {
        let camera = Camera2D {
            center: [0.04, -0.04],
            ..Default::default()
        };
        let v = CameraView::new(&camera, 1000, 700).unwrap();
        assert_eq!(
            v.viewport,
            PixelRect {
                x: 20,
                y: 80,
                width: 960,
                height: 540
            }
        );
        assert_eq!(v.logical_pointer([20.0, 80.0]), [0.0, 0.0]);
        assert_eq!(
            v.scissor(Some([-10.0, -10.0, 20.0, 20.0])).unwrap(),
            Some(PixelRect {
                x: 20,
                y: 80,
                width: 30,
                height: 30
            })
        );
        assert_eq!(v.scissor(Some([400.0, 0.0, 1.0, 1.0])).unwrap(), None);
        assert_eq!(v.scissor(Some([0.1, 0.1, 0.0, 1.0])).unwrap(), None);
        assert!(v.world[12] < 0.0 && v.world[13] > 0.0);
        assert_eq!(
            CameraView::new(&camera, 0, 0)
                .unwrap()
                .scissor(None)
                .unwrap(),
            None
        );
        assert_eq!(CameraView::new(&camera, 160, 90).unwrap().scale, 0.5);
    }
}

//! What blended surfaces need to see the clouds in front of them.
//!
//! `engine.clouds` covers opaque geometry and the sky before anything blended is drawn.
//! A blended surface behind a cloud therefore marches the clouds between the camera and
//! itself in its own shader (`clouds_surface.wgsl`, part of `engine::fog`). It reads the
//! layer from the fog uniform of the view group and needs no binding of its own.

use super::gpu::march_source;
use super::{CloudFrame, CloudUniform};
use bytemuck::{Pod, Zeroable};

/// Heights at which the uniform holds the sunlight.
const LIGHT_HEIGHTS: usize = 8;

const SURFACE_WGSL: &str = include_str!("../wgsl/clouds_surface.wgsl");

/// The clouds for the `engine::fog` module, whose uniform holds theirs.
pub(crate) fn surface_source() -> String {
    format!(
        "const ENGINE_CLOUD_LIGHT_HEIGHTS: u32 = {LIGHT_HEIGHTS}u;\n{}\n{SURFACE_WGSL}",
        march_source()
    )
    .replace("engine_clouds.", "engine_fog.clouds.medium.")
}

/// `EngineCloudSurface` in `clouds_surface.wgsl` (std140: nineteen `vec4`s).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct CloudSurfaceUniform {
    medium: CloudUniform,
    lighting: [f32; 4],
    sunlight: [[f32; 4]; LIGHT_HEIGHTS],
}

impl CloudSurfaceUniform {
    /// The clouds of `frame` with the sun in the unit direction `toward`.
    ///
    /// The shader has no atmosphere tables, so the sunlight is tabulated over the height
    /// of the layer straight above the camera. Around a planet the sun stands slightly
    /// differently over clouds far away.
    pub(super) fn new(frame: &CloudFrame, toward: Option<[f32; 3]>) -> Self {
        let above_air = frame
            .atmosphere
            .and_then(|atmosphere| atmosphere.sun_irradiance)
            .map(|suns| suns[0]);
        let irradiance = above_air.unwrap_or([1.0; 3]);
        let thickness = frame.settings.thickness();
        let sunlight = std::array::from_fn(|k| {
            let Some([_, mu, _]) = toward else {
                return [0.0; 4];
            };
            let height = thickness * k as f64 / (LIGHT_HEIGHTS - 1) as f64;
            let [r, g, b] = frame.sun_share(height, f64::from(mu));
            [
                r as f32 * irradiance[0],
                g as f32 * irradiance[1],
                b as f32 * irradiance[2],
                0.0,
            ]
        });
        Self {
            medium: CloudUniform::new(frame),
            lighting: [if above_air.is_some() { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
            sunlight,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atmosphere::AtmosphereFrame;
    use crate::clouds::CloudSettings;

    fn frame() -> CloudFrame {
        CloudFrame::new(CloudSettings::default(), [0.0, 2.0, 0.0], 0.0).unwrap()
    }

    #[test]
    fn the_module_replaces_every_use_of_the_uniform_and_matches_the_rust_size() {
        assert!(!surface_source().contains("engine_clouds."));
        let source = crate::ShaderComposer::new()
            .compose("#import engine::fog")
            .unwrap();
        let module = crate::validate_wgsl(&source).unwrap();
        let span = module.types.iter().find_map(|(_, ty)| match ty.inner {
            naga::TypeInner::Struct { span, .. }
                if ty.name.as_deref() == Some("EngineCloudSurface") =>
            {
                Some(span as usize)
            }
            _ => None,
        });
        assert_eq!(span, Some(std::mem::size_of::<CloudSurfaceUniform>()));
        assert_eq!(std::mem::size_of::<CloudSurfaceUniform>(), 19 * 16);
    }

    #[test]
    fn the_sunlight_follows_the_height_in_the_air() {
        let toward = Some([0.0, 0.1, -0.995]);
        // Without an atmosphere: a share of the light in the light list.
        let flat = CloudSurfaceUniform::new(&frame(), toward);
        assert_eq!(flat.lighting[0], 0.0);
        assert_eq!(flat.sunlight, [[1.0, 1.0, 1.0, 0.0]; LIGHT_HEIGHTS]);
        // In the air: what is left of the irradiance above it, more at the top.
        let mut air = AtmosphereFrame::new(Default::default(), 2.0).unwrap();
        let mut suns = [[0.0; 3]; crate::atmosphere::MAX_SUNS];
        suns[0] = [3.0; 3];
        air.sun_irradiance = Some(suns);
        let lit = CloudSurfaceUniform::new(&frame().in_atmosphere(air), toward);
        assert_eq!(lit.lighting[0], 1.0);
        let (base, top) = (lit.sunlight[0], lit.sunlight[LIGHT_HEIGHTS - 1]);
        assert!(base[0] > base[2] && top[2] > base[2] && top[0] < 3.0);
        // No sun, no light.
        let dark = CloudSurfaceUniform::new(&frame(), None);
        assert_eq!(dark.sunlight, [[0.0; 4]; LIGHT_HEIGHTS]);
    }
}

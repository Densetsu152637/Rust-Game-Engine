//! The atmosphere of a camera as light for a bake: the sky that lights surfaces, and the suns
//! after the air has taken its share.
//!
//! Both follow the desktop renderer. `prepare` in `engine-desktop/src/renderer/atmosphere.rs` decides
//! whether a camera has an active atmosphere and attenuates its suns once, for the altitude of
//! the camera. `atmosphere_environment.wgsl` in `engine-render-pipeline` renders the sky that lights
//! surfaces: every scattering order and the planet, without the sun disks. Here the CPU model of
//! the pipeline does the same ([`AtmosphereFrame::attenuate_sun`], [`sky_radiance`]).
use super::collect::cube_direction;
use engine_lightmap::{BakeLight, BakeLightShape, Sky};
use engine_project::Scene;
use engine_project::lights::DirectionalLight;
use engine_project::rendering3d::{
    ATMOSPHERE_AERIAL_FEATURE, ATMOSPHERE_FEATURE, Atmosphere3D, Camera3D,
};
use engine_render_pipeline::atmosphere::{
    ATMOSPHERE_LIGHTING_FEATURE, AtmosphereFrame, AtmosphereSettings, MAX_RADIANCE, MAX_SUNS,
    SkyModel, absolute_altitude, normalize, sky_radiance,
};
use engine_render_pipeline::{Light, LightList};

/// Edge of a face of the baked sky in texels, about 1.4 degrees each. The diffuse light of the cube
/// is then within 1% of the integral of the model, also with a haze peak of anisotropy 0.98.
const SKY_EDGE: u32 = 64;
/// The altitude counts in steps of 1 mm. A rotated or scaled parent can give a camera heights that
/// differ in the last bit between platforms, and the input hash must not.
const STEPS_PER_METRE: f64 = 1000.0;

/// The active atmosphere of one camera.
#[derive(Clone, Debug)]
pub(super) struct Air {
    frame: AtmosphereFrame,
    /// Whether the sky lights surfaces: `engine.atmosphere.lighting` runs in the view.
    lights_surfaces: bool,
}

impl Air {
    /// The atmosphere of `camera`, `height` metres above world `y = 0`. `None` when the renderer
    /// gives the camera none: without settings, with both the sky and the aerial perspective
    /// turned off in `render_features`, or with an `intensity` of zero.
    ///
    /// The origin of the world is zero, as for every other position of a bake.
    ///
    /// # Errors
    /// Returns the error of [`AtmosphereFrame::new`] for settings out of range.
    pub(super) fn of(
        camera: &Camera3D,
        height: f32,
    ) -> Result<Option<Self>, engine_render_pipeline::Error> {
        let Some(authored) = &camera.atmosphere else {
            return Ok(None);
        };
        let altitude = (absolute_altitude(0.0, height) * STEPS_PER_METRE).round() / STEPS_PER_METRE;
        let frame = AtmosphereFrame::new(settings(authored), altitude)?;
        // The defaults of the camera are in this map already.
        let features = camera.effective_render_features();
        let sky = features.get(ATMOSPHERE_FEATURE) != Some(&false);
        let aerial = features.get(ATMOSPHERE_AERIAL_FEATURE) != Some(&false);
        let active = (sky || aerial) && frame.settings.intensity > 0.0;
        Ok(active.then(|| Self {
            frame,
            // On with the sky unless the camera says otherwise (`enable_surface_inputs`).
            lights_surfaces: features
                .get(ATMOSPHERE_LIGHTING_FEATURE)
                .copied()
                .unwrap_or(sky),
        }))
    }

    /// The values of the atmosphere that a bake depends on, empty if there are none. Every other
    /// setting only changes the picture. `sky` and `suns` say what the scene takes from the air.
    ///
    /// The number of values tells which of the two are in the list.
    fn inputs(&self, sky: bool, suns: bool) -> Vec<f32> {
        let sky = sky && self.lights_surfaces;
        if !(sky || suns) {
            return Vec::new();
        }
        let AtmosphereSettings {
            planet_radius,
            atmosphere_radius,
            rayleigh_scattering: [rayleigh_r, rayleigh_g, rayleigh_b],
            rayleigh_scale_height,
            mie_scattering,
            mie_absorption,
            mie_scale_height,
            mie_anisotropy,
            ozone_absorption: [ozone_r, ozone_g, ozone_b],
            ozone_center_height,
            ozone_width,
            ground_albedo: [ground_r, ground_g, ground_b],
            sun_angular_diameter,
            intensity,
            // The air between the camera and a surface is live.
            aerial_perspective_scale: _,
        } = self.frame.settings;
        let mut values = vec![
            self.frame.shader_altitude(),
            planet_radius,
            atmosphere_radius,
            rayleigh_r,
            rayleigh_g,
            rayleigh_b,
            rayleigh_scale_height,
            mie_scattering,
            mie_absorption,
            mie_scale_height,
            ozone_r,
            ozone_g,
            ozone_b,
            ozone_center_height,
            ozone_width,
        ];
        if sky {
            values.extend([mie_anisotropy, ground_r, ground_g, ground_b, intensity]);
        }
        if suns {
            // How long a setting sun still lights surfaces. The disk itself is not baked.
            values.push(sun_angular_diameter);
        }
        values
    }

    /// The light of each sun that reaches surfaces: `lux * exposure` and colour, times what the
    /// air leaves of it at the altitude of the camera. `intensity` is not part of it.
    fn reaching(&self, suns: &[Sun<'_>]) -> Vec<[f32; 3]> {
        let beam = |sun: &Sun<'_>| {
            Light::directional(sun.toward.map(|v| -v).into(), sun.irradiance.into(), 1.0)
        };
        let mut list = LightList {
            lights: suns.iter().map(beam).collect(),
        };
        let mut frame = self.frame;
        frame.attenuate_sun(&mut list);
        let reached = list.lights.iter();
        reached
            .map(|light| (light.color * light.intensity).to_array())
            .collect()
    }

    /// The sky and the planet around the camera, plus `ambient`, which the renderer adds to them.
    fn sky(&self, suns: &[Sun<'_>], ambient: [f32; 3]) -> Sky {
        let model = SkyModel::new(&self.frame.settings);
        let altitude = f64::from(self.frame.shader_altitude());
        let intensity = f64::from(self.frame.settings.intensity);
        let suns: Vec<_> = suns
            .iter()
            .map(|sun| {
                let toward = normalize(sun.toward.map(f64::from));
                (toward, sun.irradiance.map(|v| f64::from(v) * intensity))
            })
            .collect();
        let texel = |face: usize, row: u32, column: u32| -> [f32; 3] {
            let at = |cell: u32| (f64::from(cell) + 0.5) / f64::from(SKY_EDGE) * 2.0 - 1.0;
            let direction = normalize(cube_direction(face, at(column), at(row)));
            let mut radiance = [0.0_f64; 3];
            for (toward, irradiance) in &suns {
                // A radius of zero leaves out the disk: the suns light surfaces as lights.
                let light = sky_radiance(&model, altitude, direction, *toward, *irradiance, 0.0);
                for (sum, value) in radiance.iter_mut().zip(light) {
                    *sum += value;
                }
            }
            std::array::from_fn(|channel| {
                radiance[channel].min(MAX_RADIANCE) as f32 + ambient[channel]
            })
        };
        Sky::Cube {
            edge: SKY_EDGE,
            faces: std::array::from_fn(|face| {
                (0..SKY_EDGE)
                    .flat_map(|row| (0..SKY_EDGE).map(move |column| (row, column)))
                    .map(|(row, column)| texel(face, row, column))
                    .collect()
            }),
            rotation: [0.0, 0.0, 0.0, 1.0],
            intensity: 1.0,
        }
    }
}

/// The settings of the pipeline for the authored ones, field by field as in the desktop renderer.
fn settings(authored: &Atmosphere3D) -> AtmosphereSettings {
    let Atmosphere3D {
        planet_radius,
        atmosphere_radius,
        rayleigh_scattering,
        rayleigh_scale_height,
        mie_scattering,
        mie_absorption,
        mie_scale_height,
        mie_anisotropy,
        ozone_absorption,
        ozone_center_height,
        ozone_width,
        ground_albedo,
        sun_angular_diameter,
        intensity,
        aerial_perspective_scale,
    } = *authored;
    AtmosphereSettings {
        planet_radius,
        atmosphere_radius,
        rayleigh_scattering,
        rayleigh_scale_height,
        mie_scattering,
        mie_absorption,
        mie_scale_height,
        mie_anisotropy,
        ozone_absorption,
        ozone_center_height,
        ozone_width,
        ground_albedo,
        sun_angular_diameter,
        intensity,
        aerial_perspective_scale,
    }
}

/// The directional lights that are suns: the first [`MAX_SUNS`] enabled ones by entity ID, which is
/// the order of the renderer's light list. They light the sky whether they are static or not.
pub(super) fn authored_suns(scene: &Scene) -> Vec<(&str, &DirectionalLight)> {
    let mut suns: Vec<_> = scene
        .entities
        .iter()
        .filter_map(|entity| {
            let light = entity.components.directional_light.as_ref()?;
            light.enabled.then_some((entity.id.as_str(), light))
        })
        .collect();
    suns.sort_by_key(|(entity, _)| *entity);
    suns.truncate(MAX_SUNS);
    suns
}

/// One sun, above the air.
pub(super) struct Sun<'a> {
    pub(super) entity: &'a str,
    pub(super) authored: &'a DirectionalLight,
    /// Unit direction toward the sun.
    toward: [f32; 3],
    /// Colour times `lux * exposure`.
    irradiance: [f32; 3],
}

impl<'a> Sun<'a> {
    /// The sun `authored` of `entity` with the direction and the units of `light`, its form for
    /// the baker. `None` if that is no directional light.
    pub(super) fn new(
        entity: &'a str,
        authored: &'a DirectionalLight,
        light: &BakeLight,
    ) -> Option<Self> {
        let BakeLightShape::Directional { toward } = light.shape else {
            return None;
        };
        Some(Self {
            entity,
            authored,
            toward,
            irradiance: light.intensity,
        })
    }

    fn is(&self, light: &BakeLight) -> bool {
        light.entity == self.entity && matches!(light.shape, BakeLightShape::Directional { .. })
    }
}

/// The atmospheres of all cameras of a scene, and what a bake takes from that of the primary one.
pub(super) struct SceneAir<'a> {
    cameras: Vec<(&'a str, Option<Air>)>,
    primary: Option<Air>,
    suns: Vec<Sun<'a>>,
    /// The maps hold a sky that an atmosphere can light.
    reads_sky: bool,
    /// The maps hold the bounced light of a sun.
    reads_suns: bool,
}

impl<'a> SceneAir<'a> {
    /// `cameras` holds every camera with its atmosphere, `primary` is the index of the one that the
    /// bake uses. `sky` is the sky without an atmosphere, and `lights` are the static lights. An
    /// authored global environment replaces the sky of the atmosphere, as in the renderer.
    pub(super) fn new(
        cameras: Vec<(&'a str, Option<Air>)>,
        primary: usize,
        suns: Vec<Sun<'a>>,
        sky: &Sky,
        lights: &[BakeLight],
    ) -> Self {
        Self {
            primary: cameras.get(primary).and_then(|(_, air)| air.clone()),
            cameras,
            reads_sky: matches!(sky, Sky::Constant(_)) && !suns.is_empty(),
            reads_suns: lights
                .iter()
                .any(|light| suns.iter().any(|sun| sun.is(light))),
            suns,
        }
    }

    fn inputs_of(&self, air: Option<&Air>) -> Vec<f32> {
        air.map_or_else(Vec::new, |air| air.inputs(self.reads_sky, self.reads_suns))
    }

    /// The values of the atmosphere for the input hash; empty when it does not change the bake.
    pub(super) fn inputs(&self) -> Vec<f32> {
        self.inputs_of(self.primary.as_ref())
    }

    /// The cameras through which the maps do not fit the sky or the colour of the suns.
    pub(super) fn differing(&self) -> impl Iterator<Item = &'a str> {
        let baked = self.inputs();
        self.cameras
            .iter()
            .filter(move |(_, air)| self.inputs_of(air.as_ref()) != baked)
            .map(|(camera, _)| *camera)
    }

    /// The suns whose light the baked sky holds.
    pub(super) fn sky_suns(&self) -> &[Sun<'a>] {
        let lit = |air: &Air| self.reads_sky && air.lights_surfaces;
        if self.primary.as_ref().is_some_and(lit) {
            &self.suns
        } else {
            &[]
        }
    }

    /// Gives the suns among `lights` the light that the air leaves of them.
    pub(super) fn attenuate(&self, lights: &mut [BakeLight]) {
        let Some(air) = self.primary.as_ref().filter(|_| self.reads_suns) else {
            return;
        };
        for (sun, reached) in self.suns.iter().zip(air.reaching(&self.suns)) {
            for light in lights.iter_mut().filter(|light| sun.is(light)) {
                light.intensity = reached;
            }
        }
    }

    /// Whether [`Self::attenuate`] changes the directional light of `entity`.
    pub(super) fn attenuates(&self, entity: &str) -> bool {
        self.primary.is_some() && self.suns.iter().any(|sun| sun.entity == entity)
    }

    /// The sky of the bake: `sky`, and the atmosphere where it lights surfaces.
    pub(super) fn light_sky(&self, sky: Sky) -> Sky {
        match (&self.primary, self.sky_suns(), sky) {
            (Some(air), suns @ [_, ..], Sky::Constant(ambient)) => air.sky(suns, ambient),
            (_, _, sky) => sky,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(edit: impl FnOnce(&mut Atmosphere3D)) -> Camera3D {
        let mut atmosphere = Atmosphere3D::default();
        edit(&mut atmosphere);
        Camera3D {
            atmosphere: Some(atmosphere),
            ..Camera3D::default()
        }
    }

    /// The project loader refuses such settings before; this is the second line.
    #[test]
    fn settings_and_heights_out_of_range_are_errors() {
        assert!(Air::of(&camera(|a| a.mie_anisotropy = 1.5), 0.0).is_err());
        assert!(Air::of(&camera(|a| a.planet_radius = f32::NAN), 0.0).is_err());
        assert!(Air::of(&camera(|_| {}), f32::INFINITY).is_err());
        assert!(Air::of(&Camera3D::default(), f32::NAN).unwrap().is_none());
    }

    #[test]
    fn the_altitude_counts_in_millimetres_and_not_below_the_ground() {
        let altitude = |height: f32| {
            let air = Air::of(&camera(|_| {}), height).unwrap().unwrap();
            air.frame.shader_altitude()
        };
        assert_eq!(altitude(1.7), 1.7);
        assert_eq!(altitude(1.7_f32.next_up()), 1.7);
        assert_eq!(altitude(1.701), 1.701);
        assert_eq!(altitude(123_456.79), 123_456.79);
        assert_eq!(altitude(-4.0), 0.0);
    }

    #[test]
    fn the_values_for_the_sky_and_for_the_suns_differ() {
        let air = Air::of(&camera(|_| {}), 2.0).unwrap().unwrap();
        assert!(air.inputs(false, false).is_empty());
        let counts = [(false, true), (true, false), (true, true)]
            .map(|(sky, suns)| air.inputs(sky, suns).len());
        assert_eq!(counts, [16, 20, 21]);
    }
}

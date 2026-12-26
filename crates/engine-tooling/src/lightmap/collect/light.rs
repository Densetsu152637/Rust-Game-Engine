//! Authored lights to the lights of the baker, with the conversions of the renderer
//! (`scene_light` in `engine-desktop/src/renderer/scene3d.rs`).
use crate::lightmap::{LightmapToolError, Result};
use engine_lightmap::{BakeLight, BakeLightShape};
use engine_project::Components;
use engine_project::lights::SceneLight;
use engine_render_pipeline::photometric;

/// The enabled lights of an entity in the order directional, point, spot, rectangle. The
/// renderer draws no other ones.
pub(super) fn enabled_lights(components: &Components) -> Vec<SceneLight> {
    let directional = components.directional_light.as_ref();
    let point = components.point_light.as_ref();
    let spot = components.spot_light.as_ref();
    let area = components.area_light.as_ref();
    [
        directional
            .filter(|light| light.enabled)
            .map(|light| SceneLight::Directional(light.clone())),
        point
            .filter(|light| light.enabled)
            .map(|light| SceneLight::Point(light.clone())),
        spot.filter(|light| light.enabled)
            .map(|light| SceneLight::Spot(light.clone())),
        area.filter(|light| light.enabled)
            .map(|light| SceneLight::Area(light.clone())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The light's own shadow switch.
pub(super) fn casts_shadows(light: &SceneLight) -> bool {
    match light {
        SceneLight::Directional(light) => light.shadows.enabled,
        SceneLight::Point(light) => light.shadows.enabled,
        SceneLight::Spot(light) => light.shadows.enabled,
        SceneLight::Area(light) => light.shadows.enabled,
    }
}

/// `light` in the units of the baker: lux, candela or luminance, times `exposure`. `world` is
/// the column-major world matrix of the entity; its scale does not resize a rectangle.
///
/// # Errors
/// Returns [`LightmapToolError::NotStatic`] when the matrix leaves the light no direction, which
/// the renderer rejects too.
pub(super) fn bake_light(
    entity: &str,
    light: &SceneLight,
    world: &[[f32; 4]; 4],
    exposure: f32,
) -> Result<BakeLight> {
    let degenerate = || LightmapToolError::NotStatic {
        entity: entity.to_owned(),
        reason: "its world transform leaves the light no direction".to_owned(),
    };
    let position = truncate(world[3]);
    if position.iter().any(|value| !value.is_finite()) {
        return Err(degenerate());
    }
    // A light travels along the local -Z axis of its entity.
    let direction = normalize(truncate(world[2]).map(|value| -value)).ok_or_else(degenerate)?;
    let (color, amount, shape) = match light {
        SceneLight::Directional(light) => (
            light.color,
            light.lux,
            BakeLightShape::Directional {
                toward: direction.map(|value| -value),
            },
        ),
        SceneLight::Point(light) => (
            light.color,
            photometric::candela_from_lumens(light.lumens),
            BakeLightShape::Point {
                position,
                range: light.range,
            },
        ),
        // The candela of a spot do not depend on its cone.
        SceneLight::Spot(light) => (
            light.color,
            photometric::candela_from_lumens(light.lumens),
            BakeLightShape::Spot {
                position,
                direction,
                range: light.range,
                cos_inner: light.inner_angle_radians.cos(),
                cos_outer: light.outer_angle_radians.cos(),
            },
        ),
        SceneLight::Area(light) => (
            light.color,
            // Halved for a two-sided light.
            photometric::area_luminance_from_lumens(
                light.lumens,
                light.width * light.height,
                light.two_sided,
            ),
            BakeLightShape::Rectangle {
                center: position,
                direction,
                tangent: tangent(truncate(world[0]), direction).ok_or_else(degenerate)?,
                half_size: [light.width * 0.5, light.height * 0.5],
                range: light.range,
                two_sided: light.two_sided,
            },
        ),
    };
    let intensity = amount * exposure;
    Ok(BakeLight {
        entity: entity.to_owned(),
        intensity: color.map(|channel| channel * intensity),
        shape,
        direct: false,
        casts_shadows: casts_shadows(light),
    })
}

fn truncate([x, y, z, _]: [f32; 4]) -> [f32; 3] {
    [x, y, z]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The unit vector along `vector`, or `None` where the renderer finds none either.
fn normalize(vector: [f32; 3]) -> Option<[f32; 3]> {
    let scale = 1.0 / dot(vector, vector).sqrt();
    (scale.is_finite() && scale > 0.0).then(|| vector.map(|value| value * scale))
}

/// The width axis of a rectangle: `right` without its part along `direction`, so that it stays
/// perpendicular under a sheared matrix.
fn tangent(right: [f32; 3], direction: [f32; 3]) -> Option<[f32; 3]> {
    let along = dot(right, direction);
    normalize([
        right[0] - direction[0] * along,
        right[1] - direction[1] * along,
        right[2] - direction[2] * along,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::lights::{
        AreaLight, DirectionalLight, DirectionalShadows, LightShadows, PointLight, SpotLight,
    };
    use std::f32::consts::{FRAC_PI_3, PI};

    /// Local X to world Z, Y to Y and Z to -X (90 degrees about -Y), scaled by 2, at (1, 2, 3).
    /// Local -Z, the direction of a light, is world +X.
    const WORLD: [[f32; 4]; 4] = [
        [0.0, 0.0, 2.0, 0.0],
        [0.0, 2.0, 0.0, 0.0],
        [-2.0, 0.0, 0.0, 0.0],
        [1.0, 2.0, 3.0, 1.0],
    ];

    fn close(a: [f32; 3], b: [f32; 3]) {
        assert!(
            a.iter()
                .zip(b)
                .all(|(a, b)| (a - b).abs() <= 1e-5 * b.abs().max(1.0)),
            "{a:?} is not {b:?}"
        );
    }

    fn bake(light: &SceneLight, exposure: f32) -> BakeLight {
        bake_light("lamp", light, &WORLD, exposure).unwrap()
    }

    #[test]
    fn a_directional_light_is_lux_times_exposure_from_the_opposite_direction() {
        let light = SceneLight::Directional(DirectionalLight {
            color: [1.0, 0.5, 0.0],
            lux: 8.0,
            shadows: DirectionalShadows {
                enabled: true,
                ..DirectionalShadows::default()
            },
            ..DirectionalLight::default()
        });
        let baked = bake(&light, 0.25);
        // 8 lux x 0.25 = 2.
        close(baked.intensity, [2.0, 1.0, 0.0]);
        assert!(baked.casts_shadows);
        let BakeLightShape::Directional { toward } = baked.shape else {
            panic!("{:?}", baked.shape);
        };
        close(toward, [-1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_point_light_is_lumens_over_four_pi_times_exposure() {
        let light = SceneLight::Point(PointLight {
            color: [1.0, 0.0, 0.5],
            lumens: 400.0 * PI,
            range: 7.0,
            ..PointLight::default()
        });
        let baked = bake(&light, 0.5);
        // 400 pi lm / 4 pi sr = 100 cd, x 0.5 = 50.
        close(baked.intensity, [50.0, 0.0, 25.0]);
        assert!(!baked.casts_shadows, "shadows are off by default");
        assert_eq!(
            baked.shape,
            BakeLightShape::Point {
                position: [1.0, 2.0, 3.0],
                range: 7.0
            }
        );
    }

    #[test]
    fn a_spot_light_keeps_the_candela_of_a_point_light_and_has_cosines() {
        for outer in [FRAC_PI_3, FRAC_PI_3 / 2.0] {
            let light = SceneLight::Spot(SpotLight {
                lumens: 40.0 * PI,
                range: 9.0,
                inner_angle_radians: 0.0,
                outer_angle_radians: outer,
                shadows: LightShadows {
                    enabled: true,
                    ..LightShadows::default()
                },
                ..SpotLight::default()
            });
            let baked = bake(&light, 2.0);
            // 40 pi lm / 4 pi sr = 10 cd, x 2 = 20, whatever the cone.
            close(baked.intensity, [20.0; 3]);
            assert!(baked.casts_shadows);
            let BakeLightShape::Spot {
                position,
                direction,
                range,
                cos_inner,
                cos_outer,
            } = baked.shape
            else {
                panic!("{:?}", baked.shape);
            };
            assert_eq!((position, range), ([1.0, 2.0, 3.0], 9.0));
            close(direction, [1.0, 0.0, 0.0]);
            assert!((cos_inner - 1.0).abs() < 1e-6);
            // cos 60 = 0.5 and cos 30 = 0.8660254.
            let expected = if outer == FRAC_PI_3 { 0.5 } else { 0.866_025_4 };
            assert!((cos_outer - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn a_rectangle_is_luminance_and_a_two_sided_one_is_halved() {
        for (two_sided, expected) in [(false, 6.0), (true, 3.0)] {
            let light = SceneLight::Area(AreaLight {
                lumens: 4.0 * PI,
                range: 5.0,
                width: 2.0,
                height: 1.0,
                two_sided,
                ..AreaLight::default()
            });
            let baked = bake(&light, 3.0);
            // 4 pi lm / (pi x 2 m2) = 2 cd/m2, x 3 = 6; half of it per side when two-sided.
            close(baked.intensity, [expected; 3]);
            let BakeLightShape::Rectangle {
                center,
                direction,
                tangent,
                half_size,
                range,
                two_sided: baked_sides,
            } = baked.shape
            else {
                panic!("{:?}", baked.shape);
            };
            close(center, [1.0, 2.0, 3.0]);
            close(direction, [1.0, 0.0, 0.0]);
            close(tangent, [0.0, 0.0, 1.0]);
            // The entity's scale of 2 does not resize the light.
            assert_eq!((half_size, range), ([1.0, 0.5], 5.0));
            assert_eq!(baked_sides, two_sided);
        }
    }

    #[test]
    fn a_matrix_without_a_direction_is_refused() {
        let light = SceneLight::Point(PointLight::default());
        let mut flat = WORLD;
        flat[2] = [0.0; 4];
        let error = bake_light("lamp", &light, &flat, 1.0).unwrap_err();
        assert_eq!(error.code(), "lightmap.static.invalid");
        let mut far = WORLD;
        far[3][0] = f32::INFINITY;
        assert!(bake_light("lamp", &light, &far, 1.0).is_err());
    }

    #[test]
    fn only_enabled_lights_count_and_kinds_keep_their_order() {
        let components = Components {
            area_light: Some(AreaLight::default()),
            spot_light: Some(SpotLight {
                enabled: false,
                ..SpotLight::default()
            }),
            point_light: Some(PointLight::default()),
            directional_light: Some(DirectionalLight::default()),
            ..Components::default()
        };
        let lights = enabled_lights(&components);
        assert!(matches!(
            lights.as_slice(),
            [
                SceneLight::Directional(_),
                SceneLight::Point(_),
                SceneLight::Area(_)
            ]
        ));
    }
}

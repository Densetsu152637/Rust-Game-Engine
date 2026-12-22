//! Clouds between the camera and the water.

use super::*;
use engine_render_pipeline::clouds::{
    self, CLOUDS_FEATURE, CloudControls, CloudFrame, CloudSettings, composite,
};

/// A bank of cloud between the camera and a lake covers the finished surface once. The
/// floor under the water gets none of its own, although `engine.clouds` had covered it as
/// opaque geometry.
#[test]
#[ignore = "requires a native GPU adapter"]
fn the_water_surface_is_covered_by_the_clouds_in_front_of_it() -> Result<()> {
    let mut r = Renderer::new()?;
    let controls = CloudControls::default();
    let mut registry = FeatureRegistry::default();
    clouds::register_features(&mut registry, &controls)?;
    r.pipeline.add_features(registry)?;
    let floor = quad(
        &r.gpu,
        [
            Vec3::new(-60.0, -2.0, -60.0),
            Vec3::new(60.0, -2.0, -60.0),
            Vec3::new(60.0, -2.0, 60.0),
            Vec3::new(-60.0, -2.0, 60.0),
        ],
    )?;
    let meshes = [unlit("floor", &floor, [1.0, 1.0, 1.0, 1.0])];
    let world = world_with(surface(lake(50.0), Waves::Flat, 0.0), 50.0, 16);
    let eye = Vec3::new(0.0, 5.0, 10.0);
    let mut v = view(eye, Vec3::new(0.0, 0.0, -2.0))?;
    r.render(&v, &meshes, Some(&world))?;
    let clear = r.pipeline.read_scene_hdr(v.id)?;
    let settings = CloudSettings {
        base_altitude: 1.0,
        top_altitude: 4.0,
        density: 0.25,
        coverage: 1.0,
        noise_amount: 0.0,
        light_distance: 4.0,
        primary_steps: 96,
        ..Default::default()
    };
    let frame = CloudFrame::new(settings, eye.as_dvec3().to_array(), 0.0)?;
    controls.set(v.id, Some(frame))?;
    v.features.set(CLOUDS_FEATURE, true);
    r.render(&v, &meshes, Some(&world))?;
    let clouded = r.pipeline.read_scene_hdr(v.id)?;
    let toward_sun = -sun().lights[0].direction.as_dvec3().normalize();
    for (x, y) in [(80, 60), (30, 80), (130, 100), (80, 40)] {
        let dir = pixel_dir(&v, x, y);
        let [red, green, blue, _] = clear.pixel(x, y);
        let expected = composite(
            &frame,
            dir.as_dvec3().normalize().to_array(),
            Some(f64::from(eye.y / -dir.y)),
            [red, green, blue].map(f64::from),
            Some((toward_sun.to_array(), [1.0; 3])),
            [f64::from(0.1f32); 3],
        );
        close_hdr(
            clouded.pixel(x, y),
            expected,
            0.04,
            &format!("water at ({x},{y})"),
        );
        // In green: the water swallows the red of the floor, which leaves about the red of the
        // clouds.
        let change = (f64::from(clear.pixel(x, y)[1]) - expected[1]).abs();
        assert!(change > 0.05, "the clouds change ({x},{y}) by {change}");
    }
    // The clouds off again are the first image.
    v.features.set(CLOUDS_FEATURE, false);
    r.render(&v, &meshes, Some(&world))?;
    assert_eq!(r.pipeline.read_scene_hdr(v.id)?.pixels, clear.pixels);
    Ok(())
}

//! Blended meshes in front of, inside and behind the clouds.

use super::rig::*;

const WALL: [f32; 3] = [0.2, 0.5, 0.8];
const TINT: [f32; 3] = [0.9, 0.6, 0.3];

/// A panel across the view, `z` metres in front of `shot`.
fn pane(rig: &Rig, shot: &Shot, z: f32, alpha: f32) -> SceneMesh<'static> {
    let [r, g, b] = TINT;
    panel(&rig.gpu, shot, z, [-1.1, 1.1], [r, g, b, alpha], true)
}

fn lit_shot(id: u64) -> Shot {
    let mut shot = Shot::new(id);
    shot.settings = Some(lumpy());
    shot.sun = true;
    shot.ambient = 0.2;
    shot
}

#[test]
#[ignore = "requires a GPU adapter"]
fn a_blended_mesh_is_covered_by_exactly_the_clouds_in_front_of_it() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let up = lit_shot(80);
    // From above, looking down through the layer.
    let mut down = lit_shot(80);
    down.camera[1] = 500.0;
    down.pitch = -0.6;
    // In front of the layer, inside it and behind it.
    for (name, shot) in [("up", up), ("down", down)] {
        rig.wall_at(&shot, WALL, BEYOND);
        rig.meshes.clear();
        let bare = rig.render(&shot)?;
        for z in [60.0f32, 260.0, 450.0, 1500.0] {
            for alpha in [1.0f32, 0.4] {
                rig.meshes = vec![pane(&rig, &shot, z, alpha)];
                let image = rig.render(&shot)?;
                for (x, y) in SAMPLES {
                    let glass = shot.expected(x, y, TINT.map(f64::from), Some(z));
                    let behind = shot.expected(x, y, WALL.map(f64::from), Some(BEYOND));
                    let a = f64::from(alpha);
                    assert_close(
                        rgb(image.pixel(x, y)),
                        std::array::from_fn(|k| a * glass[k] + (1.0 - a) * behind[k]),
                        0.04,
                        &format!("looking {name}, pane at {z} m, alpha {alpha}, ({x},{y})"),
                    );
                }
            }
        }
        // A pane that is not there changes nothing: the clouds are not added twice.
        rig.meshes = vec![pane(&rig, &shot, 1500.0, 0.0)];
        assert!(max_difference(&rig.render(&shot)?, &bare) < 1.0e-3);
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn without_clouds_a_blended_mesh_is_drawn_as_before() -> Result<()> {
    let mut plain = Rig::new(false, false)?;
    let mut rig = Rig::new(true, false)?;
    let mut shot = lit_shot(81);
    for rig in [&mut plain, &mut rig] {
        rig.wall_at(&shot, WALL, BEYOND);
        rig.meshes = vec![pane(rig, &shot, 1500.0, 0.4)];
    }
    // A clouded frame first: nothing of it stays.
    let clouded = rig.render(&shot)?;
    let want = plain.render(&shot)?;
    assert!(max_difference(&clouded, &want) > 0.05);
    shot.clouds = false;
    assert_eq!(rig.render(&shot)?.pixels, want.pixels, "feature off");
    shot.clouds = true;
    shot.settings = None;
    assert_eq!(rig.render(&shot)?.pixels, want.pixels, "no settings");
    Ok(())
}

/// The clouds and the fog in front of an opaque panel come from the full-screen passes,
/// those in front of a blended one from its own shader. With alpha one they must agree.
#[test]
#[ignore = "requires a GPU adapter"]
fn a_blended_mesh_looks_like_an_opaque_one_in_air_clouds_and_fog() -> Result<()> {
    let mut rig = Rig::linked()?;
    let mut shot = lit_shot(82);
    shot.linked = true;
    shot.atmosphere = true;
    shot.sun_elevation = 8.0;
    rig.set_wall(None);
    for fogged in [false, true] {
        shot.fog = fogged.then(|| FogSettings {
            density: 0.002,
            height_falloff: 0.0,
            ..Default::default()
        });
        for z in [60.0f32, 1500.0] {
            let [r, g, b] = TINT;
            let mut images = Vec::new();
            for transparent in [false, true] {
                let mesh = panel(&rig.gpu, &shot, z, [-1.1, 1.1], [r, g, b, 1.0], transparent);
                rig.meshes = vec![mesh];
                images.push(rig.render(&shot)?);
            }
            for (x, y) in SAMPLES {
                assert_close(
                    rgb(images[1].pixel(x, y)),
                    rgb(images[0].pixel(x, y)),
                    0.05,
                    &format!("fog {fogged}, panel at {z} m, ({x},{y})"),
                );
            }
        }
    }
    Ok(())
}

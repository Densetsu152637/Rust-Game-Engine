use super::*;
use engine_desktop::skin_compute::GpuSkin;
use engine_project::simulation::skin_compute::{PoseCache, SkinInput, SkinSource};

const EPSILON: f32 = 0.00002;

fn bounds(positions: &[Vec3]) -> [Vec3; 2] {
    [
        positions.iter().copied().reduce(Vec3::min).unwrap(),
        positions.iter().copied().reduce(Vec3::max).unwrap(),
    ]
}

// On the test quad UVs are unit square corners. Each horizontal edge
// gives dP/du, which the material derives in the fragment shader.
fn tangents(positions: &[Vec3]) -> [Vec3; 2] {
    [
        (positions[1] - positions[0]).normalize(),
        (positions[2] - positions[3]).normalize(),
    ]
}

#[test]
#[ignore = "requires a native compute and graphics adapter"]
fn gpu_skin_matches_animated_geometry_and_shadow_pixels() -> anyhow::Result<()> {
    let mut renderer =
        OffscreenSprites::wgpu(WgpuBackends::Primary, 64, 64, RenderLimits::default())?;
    let backend = GpuSkin::new(&renderer.gpu_renderer().unwrap().gpu).unwrap();
    let mut frame = scene();
    let mut light = DirectionalLight::default();
    light.shadows.enabled = true;
    light.shadows.resolution = 256;
    light.shadows.cascades = 1;
    light.shadows.max_distance = 6.;
    light.shadows.caster_extension = 10.;
    frame.lights = vec![sun([0.8, 0., 1.], light)];
    frame.meshes = vec![quad("receiver", -3., 1.5), quad("caster", -2., 0.3)];
    frame.meshes[1].normal_texture = Some(texel([160, 128, 250, 255]));
    let source = frame.meshes[1].mesh.clone();
    let positions: Vec<_> = source
        .vertices
        .iter()
        .map(|v| Vec3::from(v.position))
        .collect();
    let mut cache = PoseCache::default();
    let normal = Vec3::new(0.1, 0., 1.).normalize();
    let mut geometry = Arc::new(SkinSource {
        positions,
        normals: vec![normal; 4],
        joints: vec![[0, 1, 0, 1]; 4],
        weights: vec![[1., 2., 0., 1.]; 4],
    });
    for (angle, bytes) in [(-0.25, 512), (0., 256), (0.375, 512)] {
        if angle > 0. {
            Arc::make_mut(&mut geometry).positions[0].y += 0.05;
        }
        let matrices = [
            Mat4::from_translation(Vec3::Y * angle),
            Mat4::from_rotation_y(angle) * Mat4::from_scale(Vec3::new(0.8, 1., 1.2)),
        ];
        let input = SkinInput {
            source: &geometry,
            matrices: &matrices,
        };
        let (p, n) = input.cpu()?;
        let result = backend.deform(input).unwrap();
        assert_eq!(result.upload_bytes, bytes);
        let points = p.iter().zip(&result.positions);
        for (a, b) in points.chain(n.iter().zip(&result.normals)) {
            assert!(a.abs_diff_eq(*b, EPSILON));
        }
        for measure in [bounds, tangents] {
            for (a, b) in measure(&p).into_iter().zip(measure(&result.positions)) {
                assert!(a.abs_diff_eq(b, EPSILON));
            }
        }
        frame.meshes[1].mesh = cache.update(&p, &n, || (*source).clone())?;
        frame.meshes[1].material.cast_shadows = false;
        renderer.render_scene(&frame)?;
        let unshadowed = renderer.read_rgba()?;
        frame.meshes[1].material.cast_shadows = true;
        renderer.render_scene(&frame)?;
        let reference = renderer.read_rgba()?;
        let mut shadow = unshadowed.iter().zip(&reference);
        assert!(shadow.any(|(a, b)| a.abs_diff(*b) > 20));
        frame.meshes[1].mesh =
            cache.update(&result.positions, &result.normals, || (*source).clone())?;
        renderer.render_scene(&frame)?;
        let pixels = renderer.read_rgba()?;
        let pairs = pixels.iter().zip(&reference);
        let errors = pairs.filter(|(a, b)| a.abs_diff(**b) > 2);
        assert!(errors.count() <= 12);
    }
    Ok(())
}

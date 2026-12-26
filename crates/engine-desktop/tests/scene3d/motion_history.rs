use super::*;
use engine_desktop::render_pipeline::ViewId;
use engine_desktop::render_pipeline::motion_history::{MotionKey, PoseHistory};
use engine_desktop::skin_compute::GpuSkin;
use engine_project::simulation::skin_compute::{SkinInput, SkinSource};

fn actor() -> Arc<SkinSource> {
    let mut positions = Vec::new();
    let mut joints = Vec::new();
    for (joint, center) in [(0, -0.45), (1, 0.25)] {
        for v in &quad("part", -2., 0.2).mesh.vertices {
            positions.push(Vec3::from(v.position) + Vec3::X * center);
            joints.push([joint; 4]);
        }
    }
    Arc::new(SkinSource {
        positions,
        joints,
        normals: vec![Vec3::Z; 8],
        weights: vec![[1., 0., 0., 0.]; 8],
    })
}

fn pose(source: &Arc<SkinSource>, x: [f32; 2], backend: Option<&GpuSkin>) -> Arc<Mesh> {
    let input = SkinInput {
        source,
        matrices: &x.map(|offset| Mat4::from_translation(Vec3::X * offset)),
    };
    let positions = match backend {
        Some(gpu) => gpu.deform(input).unwrap().positions,
        None => input.cpu().unwrap().0,
    };
    Arc::new(Mesh {
        vertices: positions
            .into_iter()
            .map(|p| Vertex {
                position: p.to_array(),
                uv: [0.; 2],
                color: [1.; 4],
            })
            .collect(),
        indices: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
        ..Default::default()
    })
}

#[test]
fn cpu_skinned_limb_moves_from_last_presented_pose() {
    let source = actor();
    let mut history = PoseHistory::default();
    let start = pose(&source, [0., 0.], None);
    let key = MotionKey::new(1, 0, 0, 8, &start.indices);
    history.stage("actor", key, start);
    history.commit();
    let _skipped = pose(&source, [0., 0.1], None);
    let current = pose(&source, [0., 0.25], None);
    let prior = history.stage("actor", key, current.clone()).unwrap();
    for (i, (now, old)) in current.vertices.iter().zip(&prior.vertices).enumerate() {
        let [dx, dy] = engine_desktop::pixel_motion(
            Vec3::from(now.position).extend(1.),
            Vec3::from(old.position).extend(1.),
            [64, 64],
        );
        assert_eq!(dy, 0.);
        let expected = if i < 4 { 0. } else { -8. };
        assert!((dx - expected).abs() < 0.00001);
    }
}

#[test]
#[ignore = "requires a native compute and graphics adapter"]
fn gpu_prepass_tracks_cpu_and_gpu_skin_and_custom_positions() -> anyhow::Result<()> {
    let mut renderer =
        OffscreenSprites::wgpu(WgpuBackends::Primary, 64, 64, RenderLimits::default())?;
    let gpu = GpuSkin::new(&renderer.gpu_renderer().unwrap().gpu).unwrap();
    let source = actor();
    for backend in [None, Some(&gpu)] {
        let mut frame = scene();
        frame.camera3d.as_mut().unwrap().camera.motion_blur = Some(MotionBlur3D::default());
        frame.meshes = vec![quad("actor", -2., 0.2)];
        frame.mesh_motion.insert(
            "actor".into(),
            MotionSnapshot {
                owner: 1,
                motion: MeshMotion::default(),
            },
        );
        renderer.gpu_renderer().unwrap().reset_temporal_history();
        frame.meshes[0].mesh = pose(&source, [-0.1, -0.1], backend);
        render_motion(&mut renderer, &frame, [-0.55, 0.15], [0., 0.])?;
        // Prove both sample points cover geometry before expecting a stationary torso.
        frame.meshes[0].mesh = pose(&source, [0., 0.], backend);
        render_motion(&mut renderer, &frame, [-0.45, 0.25], [-0.1, -0.1])?;
        let _skipped = pose(&source, [0., 0.1], backend);
        frame.meshes[0].mesh = pose(&source, [0., 0.2], backend);
        render_motion(&mut renderer, &frame, [-0.45, 0.45], [0., -0.2])?;
        let motion = &mut frame.mesh_motion.get_mut("actor").unwrap().motion;
        motion.displaced = Some(pose(&source, [0., 0.], backend));
        render_motion(&mut renderer, &frame, [-0.45, 0.25], [0., 0.2])?;
        renderer.gpu_renderer().unwrap().reset_temporal_history();
        frame.mesh_motion.get_mut("actor").unwrap().motion.displaced = None;
        render_motion(&mut renderer, &frame, [-0.45, 0.45], [0., 0.])?;
        frame.mesh_motion.clear();
        frame.meshes[0].mesh = pose(&source, [0., 0.], backend);
        render_motion(&mut renderer, &frame, [-0.45, 0.25], [0., 0.])?;
    }
    Ok(())
}

fn render_motion(
    renderer: &mut OffscreenSprites,
    frame: &SceneRenderFrame,
    centers: [f32; 2],
    offsets: [f32; 2],
) -> anyhow::Result<()> {
    renderer.render_scene(frame)?;
    let pipeline = renderer.gpu_renderer().unwrap().pipeline()?;
    let motion = pipeline.read_motion(ViewId::MAIN)?;
    let camera = camera_matrix(frame.camera3d.as_ref().unwrap(), 1.)?;
    let column = |x| (camera.project_point3(Vec3::new(x, 0., -2.)).x + 1.) * 32.;
    for (center, delta) in centers.into_iter().zip(offsets) {
        let sample = motion.pixel(column(center) as u32, 32);
        let expected = column(center + delta) - column(center);
        if delta != 0. {
            assert!(sample[0].abs() > 0.05, "missing motion at {center}");
        }
        assert!((sample[0] - expected).abs() < 0.05 && sample[1].abs() < 0.05);
    }
    Ok(())
}

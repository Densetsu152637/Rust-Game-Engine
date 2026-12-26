use super::*;

fn profile(quality: SubsurfaceQuality) -> Subsurface {
    Subsurface {
        distance: [0.5, 0.2, 0.0],
        strength: 1.0,
        tint: [1.0; 3],
        thickness: None,
        thickness_from_red: false,
        quality,
    }
}

fn spot() -> LightList {
    LightList {
        lights: vec![Light::spot(
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::ONE,
            4.0,
            8.0,
            0.15,
            0.3,
        )],
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn subsurface_spreads_red_outside_the_spot_and_isolates_adjacent_materials() -> Result<()> {
    let gpu = gpu()?;
    let mut pipeline = ScenePipeline::new(gpu.clone())?;
    let floor = floor_mesh(&gpu, 1.0);
    let view = top_view([128, 128], Vec3::ZERO, 4.0, 2.0);
    let mut meshes = [
        draw("left", &floor, Mat4::from_translation(Vec3::NEG_X), None),
        draw("right", &floor, Mat4::from_translation(Vec3::X), None),
    ];
    let baseline = render(&mut pipeline, &view, &meshes, &spot())?.0;
    for quality in [SubsurfaceQuality::Low, SubsurfaceQuality::High] {
        meshes[0].params.subsurface = Some(profile(quality));
        let image = render(&mut pipeline, &view, &meshes, &spot())?.0;
        let edge = image.pixel(32, 64);
        let local = baseline.pixel(32, 64);
        eprintln!("{quality:?} outside spot {edge:?}, local {local:?}");
        assert!(image.pixel(63, 64)[0] < baseline.pixel(63, 64)[0]);
        assert!(edge[0] > local[0] + 0.05);
        assert!(edge[0] - local[0] > edge[1] - local[1]);
        assert_eq!(edge[2], local[2]);
        for x in 64..128 {
            assert_eq!(image.pixel(x, 64), baseline.pixel(x, 64));
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn subsurface_bypasses_disabled_unlit_metal_and_custom_materials() -> Result<()> {
    let gpu = gpu()?;
    let mut pipeline = ScenePipeline::new(gpu.clone())?;
    let floor = floor_mesh(&gpu, 2.0);
    let view = top_view([64, 64], Vec3::ZERO, 4.0, 2.0);
    for (unlit, metallic, shader, strength) in [
        (false, 0.0, None, 0.0),
        (true, 0.0, None, 1.0),
        (false, 1.0, None, 1.0),
        (false, 0.0, Some(IRRADIANCE_WGSL), 1.0),
    ] {
        let mut meshes = [draw("floor", &floor, Mat4::IDENTITY, shader)];
        meshes[0].params.unlit = unlit;
        meshes[0].params.metallic = metallic;
        let baseline = render(&mut pipeline, &view, &meshes, &spot())?.0;
        meshes[0].params.subsurface = Some(Subsurface {
            strength,
            ..profile(SubsurfaceQuality::High)
        });
        let image = render(&mut pipeline, &view, &meshes, &spot())?.0;
        for x in 0..64 {
            assert_eq!(image.pixel(x, 32), baseline.pixel(x, 32));
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn subsurface_transmission_falls_with_mapped_thickness() -> Result<()> {
    let gpu = gpu()?;
    let mut pipeline = ScenePipeline::new(gpu.clone())?;
    let floor = floor_mesh(&gpu, 2.0);
    let view = top_view([64, 64], Vec3::ZERO, 4.0, 2.0);
    let lights = LightList {
        lights: vec![Light::directional(Vec3::Y, Vec3::ONE, 3.0)],
    };
    let mut meshes = [draw("floor", &floor, Mat4::IDENTITY, None)];
    meshes[0].params.subsurface = Some(Subsurface {
        thickness: Some(1.0),
        thickness_from_red: true,
        ..profile(SubsurfaceQuality::Low)
    });
    let mut sample = |red| -> Result<_> {
        meshes[0].metallic_roughness = Some(GpuTexture::rgba8(
            &gpu.device,
            &gpu.queue,
            "slab",
            [1, 1],
            &[red, 255, 0, 255],
        )?);
        Ok(render(&mut pipeline, &view, &meshes, &lights)?
            .0
            .pixel(32, 32))
    };
    let thin = sample(0)?;
    let thick = sample(255)?;
    eprintln!("thin {thin:?}, thick {thick:?}");
    assert!(thin[0] > thick[0] + 0.4);
    assert!(thick[0] > thick[1]);
    assert_eq!(thin[2], thick[2]);
    Ok(())
}

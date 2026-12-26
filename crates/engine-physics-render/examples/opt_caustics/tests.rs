use super::*;

#[test]
fn fixture_has_flat_water_waves_dry_edges_and_shadow() {
    let floor = pool::tiles(128);
    let flat = pool::normals(128, 0);
    let wave = pool::normals(128, 1);
    let center = (64 * 128 + 64) * 4;
    assert_eq!(floor[center + 3], 0);
    assert_eq!(flat[center + 3], 255);
    assert_eq!(flat[127 * 4 + 3], 0);
    assert_eq!(flat[2], 255);
    assert_ne!(flat, wave);
    assert_ne!(wave, pool::normals(128, 2));
    validate(&floor, &flat, &floor, None);
}

#[test]
#[ignore = "requires a compute adapter"]
fn stable_refraction_and_visibility() -> BoxResult<()> {
    let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
    for mode in [Mode::Full, Mode::Half, Mode::Projected] {
        let run = Run::new(&gpu, 128, Some(mode))?;
        let (_, flat) = run.step(0)?;
        let (_, wave) = run.step(1)?;
        let (_, next) = run.step(2)?;
        assert_eq!(wave, run.step(1)?.1);
        if mode == Mode::Projected {
            assert_eq!(flat, wave);
        } else {
            assert_ne!(flat, wave);
            assert_ne!(wave, next);
            let delta: u64 = wave
                .iter()
                .zip(next)
                .map(|(a, b)| u64::from(a.abs_diff(b)))
                .sum();
            // Adjacent frames should move light locally, without a global flash.
            assert!(delta < 128 * 128 * 3 * 5);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a compute adapter"]
fn escaped_rays_and_missing_surface() -> BoxResult<()> {
    let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
    let floor = pool::image(&gpu, 64);
    let normal = pool::image(&gpu, 64);
    let tiles = [100, 100, 100, 255].repeat(64 * 64);
    pool::upload(&gpu, &floor, &tiles);
    let pass = Caustics::new(&gpu.device, &floor, Mode::Full)?;
    let render = |input| -> BoxResult<_> {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mode = pass.encode(&gpu.device, &mut encoder, input, None)?;
        gpu.queue.submit([encoder.finish()]);
        let pixels = read_texture_rgba(&gpu, pass.output(), 64, 64)?;
        gpu.check_errors()?;
        Ok((mode, pixels))
    };
    // Keep every receiver wet so a wrapped or clamped ray is visible.
    // Only the corner faces the light and can scatter.
    let mut rays = [128, 128, 0, 255].repeat(64 * 64);
    rays[..4].copy_from_slice(&[255, 128, 129, 255]);
    pool::upload(&gpu, &normal, &rays);
    assert_eq!(render(Some(&normal))?.1, tiles);
    // Focus the central patch onto the middle cell. Its gain must saturate.
    for y in 30..=34 {
        for x in 30..=34 {
            let i = (y * 64 + x) * 4;
            let slope = |p: usize| (128 + (p as i32 - 32) * 48) as u8;
            rays[i..i + 4].copy_from_slice(&[slope(x), 255 - slope(y), 220, 255]);
        }
    }
    pool::upload(&gpu, &normal, &rays);
    let concentrated = render(Some(&normal))?.1;
    assert_eq!(concentrated[(32 * 64 + 32) * 4], 150);
    let (mode, pattern) = render(None)?;
    assert_eq!(mode, Mode::Projected);
    validate(&tiles, &tiles, &pattern, Some(mode));
    Ok(())
}

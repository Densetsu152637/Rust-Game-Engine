use super::scene::Scene;
use engine_render_pipeline::fog::ShaftBudget;
use engine_render_pipeline::{BoxResult, HdrImage};

#[derive(Default)]
pub(super) struct Quality {
    pub edge_error: f32,
    pub cut_residual: f32,
    pub rgb_error: f32,
}

fn centre(image: &HdrImage) -> [f32; 4] {
    image.pixel(image.size[0] / 2, image.size[1] / 2)
}

// Bits describe visible red, green and blue at the crossing. The near
// shutter should leave only sunlight scattered along the first three metres.
pub(super) fn signature(image: &HdrImage) -> BoxResult<u64> {
    if image.pixels.iter().flatten().any(|v| !v.is_finite()) {
        return Err("non-finite HDR pixel".into());
    }
    let [r, g, b, _] = centre(image);
    Ok(u64::from(r > 0.002) | (u64::from(g > 0.002) << 1) | (u64::from(b > 0.002) << 2))
}

fn difference(a: &HdrImage, b: &HdrImage) -> f32 {
    a.pixels
        .iter()
        .zip(&b.pixels)
        .flat_map(|(x, y)| (0..3).map(move |i| (x[i] - y[i]).abs()))
        .fold(0.0, f32::max)
}

fn edge_error(a: &HdrImage, b: &HdrImage) -> f32 {
    let width = a.size[0] as usize;
    let mut peak = 0.0_f32;
    for (i, (x, y)) in a.pixels.iter().zip(&b.pixels).enumerate() {
        for offset in [1, width] {
            if i < offset || (offset == 1 && i.is_multiple_of(width)) {
                continue;
            }
            for c in 0..3 {
                let baseline = x[c] - a.pixels[i - offset][c];
                let candidate = y[c] - b.pixels[i - offset][c];
                peak = peak.max((baseline - candidate).abs());
            }
        }
    }
    peak
}

fn validate_open(image: &HdrImage) -> BoxResult<()> {
    let dominant = |a: usize, b: usize| {
        image
            .pixels
            .iter()
            .any(|p| p[a] > 0.01 && p[a] > p[b] * 2.0)
    };
    if signature(image)? != 7 || !dominant(0, 2) || !dominant(2, 0) {
        return Err("expected red and blue lobes and both beams at the crossing".into());
    }
    Ok(())
}

pub(super) fn check(scene: &mut Scene, budget: ShaftBudget) -> BoxResult<Quality> {
    let mut quality = Quality::default();
    let mut open = [0.0; 2];
    for step in 0..6 {
        let full = scene.draw(step, None)?;
        let reduced = scene.draw(step, Some(budget))?;
        for (index, image) in [&full, &reduced].into_iter().enumerate() {
            let mask = signature(image)?;
            if step == 0 {
                validate_open(image)?;
                open[index] = centre(image)[1];
            }
            if step == 1 && centre(image)[1] >= open[index] * 0.9 {
                return Err("moving shutter did not shadow the sun".into());
            }
            if step == 2 && mask != 2 {
                return Err("depth shutter must exclude both beams".into());
            }
        }
        quality.rgb_error = quality.rgb_error.max(difference(&full, &reduced));
        quality.edge_error = quality.edge_error.max(edge_error(&full, &reduced));
    }
    // Keep the same grid allocated through the cut, then discard all view
    // resources and render the destination as the first frame of a fresh view.
    for mode in [None, Some(budget)] {
        scene.draw(2, mode)?;
        let cut = scene.draw(3, mode)?;
        scene.reset();
        let fresh = scene.draw(3, mode)?;
        signature(&fresh)?;
        signature(&cut)?;
        quality.cut_residual = quality.cut_residual.max(difference(&cut, &fresh));
    }
    if quality.cut_residual > 0.001 {
        return Err("camera cut retained light from previous frame".into());
    }
    Ok(quality)
}

#[test]
fn colour_and_edge_checks_reject_flat_or_invalid_images() {
    let mut image = HdrImage {
        size: [3, 1],
        pixels: vec![[1.0, 0.0, 0.0, 1.0], [1.0; 4], [0.0, 0.0, 1.0, 1.0]],
    };
    let flat = HdrImage {
        size: [3, 1],
        pixels: vec![[1.0; 4]; 3],
    };
    assert!(validate_open(&image).is_ok());
    assert!(validate_open(&flat).is_err());
    assert_eq!(edge_error(&image, &flat), 1.0);
    image.pixels[0][0] = f32::NAN;
    assert!(signature(&image).is_err());
}

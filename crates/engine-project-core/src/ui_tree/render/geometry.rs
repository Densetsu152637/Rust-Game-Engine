//! Mesh geometry: quads, outlines, fitted images and nine-slices.
use crate::{
    content::{Mesh, Texture, Vertex},
    ui::Rect,
    ui_tree::UiImageFit,
};

/// Destination rectangle and UV rectangle `[u0, v0, u1, v1]` for an image.
pub(super) fn fit_image(
    area: Rect,
    texture: &Texture,
    uv: [f32; 4],
    fit: UiImageFit,
) -> (Rect, [f32; 4]) {
    let full = [uv[0], uv[1], uv[0] + uv[2], uv[1] + uv[3]];
    let source = [uv[2] * texture.width as f32, uv[3] * texture.height as f32];
    if fit == UiImageFit::Stretch
        || source[0] <= 0.0
        || source[1] <= 0.0
        || area.width <= 0.0
        || area.height <= 0.0
    {
        return (area, full);
    }
    let sx = area.width / source[0];
    let sy = area.height / source[1];
    match fit {
        UiImageFit::Contain => {
            let scale = sx.min(sy);
            let size = [source[0] * scale, source[1] * scale];
            (
                Rect {
                    x: area.x + (area.width - size[0]) / 2.0,
                    y: area.y + (area.height - size[1]) / 2.0,
                    width: size[0],
                    height: size[1],
                },
                full,
            )
        }
        _ => {
            let scale = sx.max(sy);
            let fraction = [
                area.width / scale / source[0],
                area.height / scale / source[1],
            ];
            let u0 = uv[0] + uv[2] * (1.0 - fraction[0]) / 2.0;
            let v0 = uv[1] + uv[3] * (1.0 - fraction[1]) / 2.0;
            (
                area,
                [u0, v0, u0 + uv[2] * fraction[0], v0 + uv[3] * fraction[1]],
            )
        }
    }
}

pub(super) fn nine_slice(
    mesh: &mut Mesh,
    r: Rect,
    texture: &Texture,
    slices: [f32; 4],
    border: [f32; 4],
    center: bool,
    tint: [f32; 4],
) {
    let (tw, th) = (texture.width.max(1) as f32, texture.height.max(1) as f32);
    // Shrink borders proportionally when they exceed the destination.
    let fit = |a: f32, b: f32, total: f32| {
        let sum = a + b;
        if sum > total && sum > 0.0 {
            (a * total / sum, b * total / sum)
        } else {
            (a, b)
        }
    };
    let (l, rr) = fit(border[0], border[2], r.width);
    let (t, b) = fit(border[1], border[3], r.height);
    let xs = [r.x, r.x + l, r.x + r.width - rr, r.x + r.width];
    let ys = [r.y, r.y + t, r.y + r.height - b, r.y + r.height];
    let us = [
        0.0,
        (slices[0] / tw).min(1.0),
        (1.0 - slices[2] / tw).max(0.0),
        1.0,
    ];
    let vs = [
        0.0,
        (slices[1] / th).min(1.0),
        (1.0 - slices[3] / th).max(0.0),
        1.0,
    ];
    for row in 0..3 {
        for col in 0..3 {
            if row == 1 && col == 1 && !center {
                continue;
            }
            textured(
                mesh,
                Rect {
                    x: xs[col],
                    y: ys[row],
                    width: xs[col + 1] - xs[col],
                    height: ys[row + 1] - ys[row],
                },
                [us[col], vs[row], us[col + 1], vs[row + 1]],
                tint,
            );
        }
    }
}

/// Textured quad; vertex order matches `content::text_mesh` glyphs
/// (bottom-left, bottom-right, top-right, top-left).
pub(super) fn textured(mesh: &mut Mesh, r: Rect, uv: [f32; 4], color: [f32; 4]) {
    if r.width <= 0.0 || r.height <= 0.0 || color[3] <= 0.0 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    for ([x, y], uv) in [
        ([r.x, r.y + r.height], [uv[0], uv[3]]),
        ([r.x + r.width, r.y + r.height], [uv[2], uv[3]]),
        ([r.x + r.width, r.y], [uv[2], uv[1]]),
        ([r.x, r.y], [uv[0], uv[1]]),
    ] {
        mesh.vertices.push(Vertex {
            position: [x, y, 0.0],
            uv,
            color,
        });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| i + base));
}

pub(super) fn quad(mesh: &mut Mesh, r: Rect, color: [f32; 4]) {
    if r.width <= 0.0 || r.height <= 0.0 || color[3] <= 0.0 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    for [x, y] in [
        [r.x, r.y],
        [r.x + r.width, r.y],
        [r.x + r.width, r.y + r.height],
        [r.x, r.y + r.height],
    ] {
        mesh.vertices.push(Vertex {
            position: [x, y, 0.0],
            uv: [0.0; 2],
            color,
        });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| i + base));
}

pub(super) fn outline(mesh: &mut Mesh, r: Rect, color: [f32; 4], thickness: f32) {
    let thickness = thickness.min(r.width / 2.0).min(r.height / 2.0);
    quad(
        mesh,
        Rect {
            height: thickness,
            ..r
        },
        color,
    );
    quad(
        mesh,
        Rect {
            y: r.y + r.height - thickness,
            height: thickness,
            ..r
        },
        color,
    );
    quad(
        mesh,
        Rect {
            width: thickness,
            ..r
        },
        color,
    );
    quad(
        mesh,
        Rect {
            x: r.x + r.width - thickness,
            width: thickness,
            ..r
        },
        color,
    );
}

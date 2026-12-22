//! Draw emission shared by the node and overlay painters: paint transforms,
//! glyph batching and inline images.
use super::{Painter, geometry::textured};
use crate::{
    Error, Result,
    content::{Mesh, Texture},
    runtime::{Draw, DrawSpace, DrawState},
    ui::Rect,
    ui_tree::{UiNode, UiTextKind, UiTextLayout, layout::text_request},
};
use std::sync::Arc;

/// `p -> scale * p + translate`: the composed paint scales of a node's
/// ancestors-or-self, each about its own border-box centre.
#[derive(Clone, Copy)]
pub(super) struct PaintTransform {
    scale: f32,
    translate: [f32; 2],
}

impl PaintTransform {
    pub(super) const IDENTITY: Self = Self {
        scale: 1.0,
        translate: [0.0; 2],
    };
    fn is_identity(&self) -> bool {
        self.scale == 1.0 && self.translate == [0.0; 2]
    }
}

/// Glyph quads grouped by atlas page; the flag marks SDF pages.
#[derive(Default)]
pub(super) struct TextBatch(Vec<(Arc<Texture>, Mesh, bool)>);

impl TextBatch {
    pub(super) fn add(&mut self, layout: &UiTextLayout, origin: [f32; 2], alpha: f32) {
        for glyph in &layout.glyphs {
            let Some(page) = layout.pages.get(glyph.page as usize) else {
                continue;
            };
            let slot = match self.0.iter().position(|(p, ..)| Arc::ptr_eq(p, page)) {
                Some(slot) => slot,
                None => {
                    self.0.push((page.clone(), Mesh::default(), layout.sdf));
                    self.0.len() - 1
                }
            };
            let mut color = glyph.color;
            color[3] *= alpha;
            let rect = Rect {
                x: glyph.rect.x + origin[0],
                y: glyph.rect.y + origin[1],
                ..glyph.rect
            };
            textured(&mut self.0[slot].1, rect, glyph.uv, color);
        }
    }
}

impl Painter<'_> {
    pub(super) fn push(
        &mut self,
        id: String,
        mesh: Mesh,
        texture: Option<Arc<Texture>>,
        layer: i32,
        clip: Rect,
    ) {
        if mesh.indices.is_empty() {
            return;
        }
        let (mut mesh, mut clip) = (mesh, clip);
        if !self.xf.is_identity() {
            let PaintTransform { scale, translate } = self.xf;
            for v in &mut mesh.vertices {
                v.position[0] = v.position[0] * scale + translate[0];
                v.position[1] = v.position[1] * scale + translate[1];
            }
            clip = Rect {
                x: clip.x * scale + translate[0],
                y: clip.y * scale + translate[1],
                width: clip.width * scale,
                height: clip.height * scale,
            };
        }
        self.draws.push(Draw {
            id,
            mesh: Arc::new(mesh),
            texture,
            layer,
            space: DrawSpace::Ui,
            clip: Some([clip.x, clip.y, clip.width, clip.height]),
            state: DrawState::default(),
            motion: None,
            offset: [0.0; 3],
        });
    }

    pub(super) fn push_text(&mut self, key: &str, batch: TextBatch, layer: i32, clip: Rect) {
        for (page, (texture, mesh, sdf)) in batch.0.into_iter().enumerate() {
            // SDF runs carry `s` instead of `2` (see `is_sdf_draw`): only the
            // `ui.sdf_text` feature can draw them.
            let tag = if sdf { 's' } else { '2' };
            self.push(
                format!("{key}:{tag}{page:02}"),
                mesh,
                Some(texture),
                layer,
                clip,
            );
        }
    }

    pub(super) fn texture(&self, key: &str) -> Result<Arc<Texture>> {
        self.textures
            .get(key)
            .cloned()
            .ok_or_else(|| Error::new("render.texture.unknown", key))
    }

    /// Inline images of a laid-out rich label, grouped by texture.
    pub(super) fn inline_images(
        &self,
        layout: &UiTextLayout,
        origin: [f32; 2],
        alpha: f32,
    ) -> Result<Vec<(Arc<Texture>, Mesh)>> {
        let mut groups: Vec<(Arc<Texture>, Mesh)> = vec![];
        for image in &layout.images {
            let page = self.texture(&image.key)?;
            let slot = match groups.iter().position(|(p, _)| Arc::ptr_eq(p, &page)) {
                Some(slot) => slot,
                None => {
                    groups.push((page, Mesh::default()));
                    groups.len() - 1
                }
            };
            let rect = Rect {
                x: image.rect.x + origin[0],
                y: image.rect.y + origin[1],
                ..image.rect
            };
            textured(
                &mut groups[slot].1,
                rect,
                [0.0, 0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0, alpha],
            );
        }
        Ok(groups)
    }

    pub(super) fn layout_text(
        &self,
        node: &UiNode,
        text: &str,
        kind: UiTextKind,
        width: Option<f32>,
    ) -> Result<UiTextLayout> {
        self.text.layout(&text_request(node, text, kind, width))
    }

    /// Opacity product and paint transform inherited by `node` from itself and
    /// its ancestors (`UiStyle::opacity` and `UiStyle::scale`).
    pub(super) fn paint_inheritance(&self, node: usize) -> (f32, PaintTransform) {
        let nodes = &self.root.tree.nodes;
        let mut opacity = 1.0;
        let mut xf = PaintTransform::IDENTITY;
        let mut cursor = Some(node);
        while let Some(n) = cursor {
            let style = &nodes[n].style;
            opacity *= style.opacity;
            if style.scale != 1.0
                && let Some(rect) = self.latest[n]
            {
                let k = style.scale;
                let c = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
                xf.scale *= k;
                xf.translate = [
                    xf.translate[0] * k + c[0] * (1.0 - k),
                    xf.translate[1] * k + c[1] * (1.0 - k),
                ];
            }
            cursor = self.laid.hierarchy.parents[n];
        }
        (opacity, xf)
    }
}

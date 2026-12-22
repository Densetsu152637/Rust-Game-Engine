//! World-space text (`engine.WorldText`): shaped text laid out at a fixed
//! raster density and placed through the entity's world transform.
//!
//! Extraction runs the text through `engine-text` (rich markup, fallback chains,
//! bidirectional text), maps the glyph quads through
//! [`engine_text::transform_quads`] and emits one `DrawSpace::World` mesh per
//! atlas page, textured with the coverage atlas. Layout is y-down pixels, so the
//! quad transform is `world * scale(1/ppu, -1/ppu, 1) * translate(-anchor * box)`.
//!
//! `DrawSpace::World` draws use the 2D world camera. With a `Camera3D` and the
//! `ui.world` render feature of `engine-ui-render` ready, [`extract_items`]
//! hands the same quads to the feature instead: it depth-tests them against the
//! scene, sorts them back to front, faces `billboard` text toward each view's
//! camera and draws `atlas: "sdf"` text from an SDF atlas. `atlas: "sdf"`
//! without that feature is reported through `TextRenderStatus` and rendered
//! through a coverage atlas at the pixel size actually needed (the routing
//! rule is in `docs/ui-render.md`).
use crate::{
    Error, Result, Transform,
    content::{FontAtlasMode, Mesh, Texture, Vertex},
    runtime::AuthoredId,
    ui_tree::{
        EngineTextBackend, PlacedText, UiTextKind, UiTextRequest, WorldBillboard, WorldUiDraw,
        WorldUiItem, WorldUiKind,
    },
};
use bevy_ecs::prelude::World;
use engine_text::transform_quads;
use glam::{Mat4, Quat, Vec3};
use std::sync::Arc;

pub use engine_project_core::world_text::{
    MAX_WORLD_TEXT, WORLD_TEXT_COMPONENT, WorldText, WorldTextAlign, descriptor,
};

/// Register the `engine.WorldText` component with `app`.
///
/// # Errors
///
/// The error of registering the component.
pub fn register(app: &mut engine_core::EngineApp) -> Result<()> {
    crate::register_component::<WorldText>(app, WORLD_TEXT_COMPONENT, 1)
}

/// One extracted world-text draw (a mesh per atlas page).
#[doc(hidden)]
pub struct WorldTextDraw {
    /// ID of the text's entity.
    pub id: String,
    /// Sort layer.
    pub layer: i32,
    /// The atlas page or texture the mesh samples.
    pub texture: Arc<Texture>,
    /// The glyph quads.
    pub mesh: Mesh,
    /// Entity position, for presentation-time interpolation.
    pub position: [f32; 3],
}

fn rotation_free(matrix: Mat4) -> Mat4 {
    let (scale, _, translation) = matrix.to_scale_rotation_translation();
    Mat4::from_scale_rotation_translation(scale, Quat::IDENTITY, translation)
}

/// The text-to-world matrix for a laid-out box of `box_size` layout pixels.
fn placement(text: &WorldText, world: Mat4, box_size: [f32; 2]) -> Mat4 {
    let base = if text.billboard {
        rotation_free(world)
    } else {
        world
    };
    base * local_from_layout(text, box_size)
}

/// Layout pixels (y down) to text-local world units (x right, y up), with the
/// anchor at the origin.
fn local_from_layout(text: &WorldText, box_size: [f32; 2]) -> Mat4 {
    let s = 1.0 / text.pixels_per_unit;
    Mat4::from_scale(Vec3::new(s, -s, 1.0))
        * Mat4::from_translation(Vec3::new(
            -text.anchor[0] * box_size[0],
            -text.anchor[1] * box_size[1],
            0.0,
        ))
}

/// One text laid out and ready to place.
struct PlacedWorldText {
    id: String,
    text: WorldText,
    world: Mat4,
    position: [f32; 3],
    placed: PlacedText,
    box_size: [f32; 2],
}

/// Shape every visible `WorldText`. `sdf_pages` selects SDF atlas pages for
/// texts that request SDF (the 3D feature draws them); otherwise a text that
/// requests SDF is only counted in `TextRenderStatus` and uses a coverage atlas.
fn place_all(
    world: &World,
    engine: Option<&EngineTextBackend>,
    sdf_pages: bool,
) -> Result<Vec<PlacedWorldText>> {
    let mut out = vec![];
    let localization = world.get_resource::<crate::localization::Localization>();
    for entity in crate::walk::with_both::<WorldText, Transform>(world) {
        let (Some(text), Some(_)) = (entity.get::<WorldText>(), entity.get::<Transform>()) else {
            continue;
        };
        if !text.visible || text.text.is_empty() {
            continue;
        }
        text.validate()?;
        // `@key` text and per-locale font keys resolve here, not in the component.
        let resolved = localization.and_then(|l| l.resolve_text(&text.text, text.markup));
        let content = resolved.as_deref().unwrap_or(&text.text);
        let font = localization.map_or_else(|| text.font.clone(), |l| l.asset(&text.font));
        let engine = engine.ok_or_else(|| Error::new("render.font.unknown", &font))?;
        let id = entity
            .get::<AuthoredId>()
            .map(|a| a.id.clone())
            .unwrap_or_else(|| format!("entity:{}", entity.id().to_bits()));
        let transform = crate::world_transform(world, entity.id())?;
        let wants_sdf = text.atlas == FontAtlasMode::Sdf || engine.wants_sdf(&font);
        if wants_sdf {
            engine.note_sdf_request();
        }
        let pixels = text.size * text.pixels_per_unit;
        let family_size = engine
            .pixel_size(&font, 1.0)
            .ok_or_else(|| Error::new("render.font.unknown", &font))?;
        let request = UiTextRequest {
            text: content,
            kind: if text.markup {
                UiTextKind::Markup
            } else {
                UiTextKind::Plain
            },
            font: &font,
            scale: pixels / family_size,
            color: text.color,
            max_width: text.max_width.map(|w| w * text.pixels_per_unit),
        };
        let placed = engine.place_text(&request, text.align.engine(), wants_sdf && sdf_pages)?;
        let box_width = request
            .max_width
            .unwrap_or(placed.bounds.width)
            .max(placed.bounds.width);
        out.push(PlacedWorldText {
            id,
            text: text.clone(),
            world: Mat4::from_cols_array_2d(&transform.matrix),
            position: transform.position(),
            box_size: [box_width, placed.bounds.height],
            placed,
        });
    }
    Ok(out)
}

/// Extract every visible `WorldText` as world-space draws. A project with
/// world text but no `font_face` assets fails with `render.font.unknown`.
///
/// # Errors
///
/// A world text cannot be placed, for example `render.font.unknown`.
#[doc(hidden)]
pub fn extract(world: &World, engine: Option<&EngineTextBackend>) -> Result<Vec<WorldTextDraw>> {
    let mut draws = vec![];
    for item in place_all(world, engine, false)? {
        let matrix = placement(&item.text, item.world, item.box_size);
        let mut meshes: Vec<(u32, Mesh)> = vec![];
        for quad in transform_quads(&item.placed.quads, matrix) {
            let slot = match meshes.iter().position(|(page, _)| *page == quad.page) {
                Some(slot) => slot,
                None => {
                    meshes.push((quad.page, Mesh::default()));
                    meshes.len() - 1
                }
            };
            push_quad(
                &mut meshes[slot].1,
                quad.corners,
                quad.uv,
                quad.color.to_f32(),
            );
        }
        for (page, mesh) in meshes {
            let Some(texture) = item.placed.pages.get(page as usize) else {
                continue;
            };
            draws.push(WorldTextDraw {
                id: format!("worldtext:{}:{page:02}", item.id),
                layer: item.text.layer,
                texture: texture.clone(),
                mesh,
                position: item.position,
            });
        }
    }
    draws.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(draws)
}

/// The same texts as items for the `ui.world` render feature: quads in
/// text-local units (anchor at the origin, x right, y up) with the entity
/// matrix and the camera-facing mode left to the feature. Texts that request
/// SDF use SDF atlas pages.
///
/// # Errors
///
/// A world text cannot be placed, for example `render.font.unknown`.
#[doc(hidden)]
pub fn extract_items(
    world: &World,
    engine: Option<&EngineTextBackend>,
) -> Result<Vec<WorldUiItem>> {
    let mut items = vec![];
    for item in place_all(world, engine, true)? {
        let local = local_from_layout(&item.text, item.box_size);
        let mut groups: Vec<(u32, Mesh)> = vec![];
        for quad in transform_quads(&item.placed.quads, local) {
            let slot = match groups.iter().position(|(page, _)| *page == quad.page) {
                Some(slot) => slot,
                None => {
                    groups.push((quad.page, Mesh::default()));
                    groups.len() - 1
                }
            };
            push_quad(
                &mut groups[slot].1,
                quad.corners,
                quad.uv,
                quad.color.to_f32(),
            );
        }
        let draws: Vec<WorldUiDraw> = groups
            .into_iter()
            .filter_map(|(page, mesh)| {
                let texture = item.placed.pages.get(page as usize)?.clone();
                Some(WorldUiDraw {
                    mesh: Arc::new(mesh),
                    texture: Some(texture),
                    sdf: item.placed.sdf,
                })
            })
            .collect();
        if draws.is_empty() {
            continue;
        }
        items.push(WorldUiItem {
            id: format!("worldtext:{}", item.id),
            kind: WorldUiKind::Text,
            layer: item.text.layer,
            world_from_local: item.world.to_cols_array_2d(),
            billboard: if item.text.billboard {
                WorldBillboard::Screen
            } else {
                WorldBillboard::None
            },
            draws,
        });
    }
    items.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(items)
}

fn push_quad(mesh: &mut Mesh, corners: [Vec3; 4], uv: engine_text::UvRect, color: [f32; 4]) {
    let base = mesh.vertices.len() as u32;
    let uvs = [
        [uv.u0, uv.v0],
        [uv.u1, uv.v0],
        [uv.u1, uv.v1],
        [uv.u0, uv.v1],
    ];
    for (corner, uv) in corners.iter().zip(uvs) {
        mesh.vertices.push(Vertex {
            position: corner.to_array(),
            uv,
            color,
        });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| i + base));
}

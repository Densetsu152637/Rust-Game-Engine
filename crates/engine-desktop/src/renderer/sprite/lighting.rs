//! The per-draw uniforms of the `SpriteLit` materials.

use super::SpriteRenderer;
use crate::error::{Result, ensure};
use engine_project::lighting2d::Light2DKind;
use engine_project::rendering3d::LightingFrame2D;
use engine_project::runtime::{DrawSpace, RenderFrame};
use engine_render::RenderBackend;
use engine_render_pipeline::Light;
use engine_render_pipeline::sprite_lighting::{SpriteLight, SpriteLighting, SpriteLightingUniform};
use glam::Vec3;
use std::collections::BTreeMap;

impl<B: RenderBackend> SpriteRenderer<B> {
    pub(super) fn prepare_lighting(
        &self,
        frame: &RenderFrame,
        authored: &LightingFrame2D,
    ) -> Result<BTreeMap<String, SpriteLightingUniform>> {
        if authored.materials.is_empty() {
            return Ok(BTreeMap::new());
        }
        let lights = authored
            .lighting
            .lights
            .iter()
            .map(|item| {
                let color = Vec3::from_array(item.light.color);
                let intensity = item.light.intensity * authored.lighting.exposure;
                let light = match item.light.kind {
                    Light2DKind::Point => Light::point(
                        Vec3::from_array(item.position),
                        color,
                        intensity,
                        item.light.range,
                    ),
                    Light2DKind::Directional => {
                        Light::directional(Vec3::from_array(item.light.direction), color, intensity)
                    }
                };
                SpriteLight::new(item.id.clone(), light)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let ambient = Vec3::from_array(authored.lighting.ambient) * authored.lighting.exposure;
        let lighting = SpriteLighting::new(ambient, lights)?;
        let mut selected: Vec<_> = frame
            .draws
            .iter()
            .filter(|draw| authored.materials.contains_key(&draw.id))
            .collect();
        selected.sort_by(|a, b| {
            (a.space == DrawSpace::Ui, a.layer, &a.id).cmp(&(
                b.space == DrawSpace::Ui,
                b.layer,
                &b.id,
            ))
        });
        ensure!(
            selected.len() == authored.materials.len(),
            "lit material references a missing draw"
        );
        ensure!(
            selected.iter().all(|draw| draw.space == DrawSpace::World),
            "SpriteLit requires world-space draws"
        );
        let offsets: Vec<_> = selected
            .iter()
            .map(|draw| Vec3::from_array(draw.offset))
            .collect();
        let values = lighting.prepare_draws(&self.lighting_limits, &offsets)?;
        Ok(selected
            .into_iter()
            .zip(values)
            .map(|(draw, uniform)| (draw.id.clone(), uniform))
            .collect())
    }
}

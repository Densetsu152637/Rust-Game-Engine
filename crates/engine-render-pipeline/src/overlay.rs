//! Ordered presentation producers and stage execution. Painter keys are
//! supplied by producers; this module never derives order from geometry.
use crate::context::FrameIo;
use crate::error::{Context, Result, ensure};
use crate::feature::{Activity, FeatureBody, FeatureRegistry, ResolvedFeatures};
use crate::instancing::DrawStats;
use crate::{FeatureContext, HostStages, PipelineLayouts, Stage, ViewData};
use bevy_ecs::world::World;
use engine_render_wgpu::GpuContext;
use std::collections::BTreeSet;

/// Producer-defined painter order. World draws precede UI; ties use layer
/// and a stable authored paint ID (which may differ from a cache identity).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OverlayOrderKey {
    /// Whether the item is UI, which draws after world items.
    pub ui: bool,
    /// Painter layer; lower draws first.
    pub layer: i32,
    /// Stable authored paint id breaking ties within a layer.
    pub id: String,
}

/// One paintable item a producer contributes to the shared stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayItem {
    /// Where the item sorts in the painter stream.
    pub order: OverlayOrderKey,
    /// Opaque producer-local token, valid for this output's retained snapshot.
    pub token: u64,
}

/// One contiguous run of a producer in the merged painter stream. A source
/// is initialized/finished once even if it supplied no visible items.
#[derive(Clone, Copy, Debug)]
pub struct OverlayBatch<'a> {
    /// The producer's tokens to paint, in order.
    pub tokens: &'a [u64],
    /// This is the producer's first batch of the frame.
    pub first: bool,
    /// This is the producer's last batch of the frame.
    pub last: bool,
}

fn painter_order(sources: &[Option<Vec<OverlayItem>>]) -> Result<Vec<(usize, u64)>> {
    let mut items = Vec::new();
    let mut keys = BTreeSet::new();
    for (source, entries) in sources.iter().enumerate() {
        let mut tokens = BTreeSet::new();
        if let Some(entries) = entries {
            for item in entries {
                ensure!(
                    keys.insert(item.order.clone()),
                    "duplicate ordered overlay paint key {:?}",
                    item.order
                );
                ensure!(
                    tokens.insert(item.token),
                    "duplicate ordered overlay token {} in producer {source}",
                    item.token
                );
                items.push((item.order.clone(), source, item.token));
            }
        }
    }
    ensure!(
        items.len() <= 1 << 20,
        "ordered overlay exceeds 1048576 items"
    );
    items.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(items
        .into_iter()
        .map(|(_, source, token)| (source, token))
        .collect())
}

/// Everything one view's late presentation encodes with, shared by the
/// overlay and composite stages.
pub(crate) struct PresentationFrame<'a> {
    pub gpu: &'a GpuContext,
    pub layouts: &'a PipelineLayouts,
    pub registry: &'a mut FeatureRegistry,
    pub view_bind_group: &'a wgpu::BindGroup,
    pub view: &'a ViewData,
    pub world: Option<&'a World>,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub io: &'a mut FrameIo,
    pub resolved: &'a mut ResolvedFeatures,
    pub stats: &'a mut DrawStats,
    pub host: &'a mut dyn HostStages,
}

pub(crate) fn run_presentation(stage: Stage, frame: &mut PresentationFrame<'_>) -> Result<()> {
    let sources = overlay_sources(stage, frame)?;
    let painter = painter_order(&sources)?;
    let order = frame.registry.ordered();
    let anchor = order
        .iter()
        .copied()
        .find(|&i| {
            frame.registry.features[i].descriptor.name == crate::names::SPRITES
                && sources[i].is_some()
        })
        .or_else(|| order.iter().copied().find(|&i| sources[i].is_some()));
    for position in 0..frame.registry.ordered().len() {
        let index = frame.registry.ordered()[position];
        let descriptor = &frame.registry.features[index].descriptor;
        if descriptor.stage != stage || !frame.resolved.is_enabled(&descriptor.name) {
            continue;
        }
        if sources[index].is_some() {
            if Some(index) == anchor {
                encode_ordered(stage, frame, &sources, &painter)?;
            }
            continue;
        }
        let registered = &mut frame.registry.features[index];
        let name = registered.descriptor.name.as_str();
        match &mut registered.body {
            FeatureBody::Host => {
                flush(frame.gpu, frame.encoder);
                frame
                    .host
                    .overlay(
                        name,
                        frame.gpu,
                        frame.io.output.as_ref().context("no output target")?,
                    )
                    .with_context(|| format!("host overlay {name}"))?;
            }
            FeatureBody::Owned(feature) => {
                if stage == Stage::Composite && !feature.composite_active(frame.view) {
                    frame.resolved.set_activity(name, Activity::Idle);
                    continue;
                }
                let mut context = FeatureContext {
                    gpu: frame.gpu,
                    encoder: &mut *frame.encoder,
                    stage,
                    view: frame.view,
                    view_bind_group: frame.view_bind_group,
                    layouts: frame.layouts,
                    world: frame.world,
                    shadows: None,
                    io: &mut *frame.io,
                    stats: &mut *frame.stats,
                    name,
                };
                feature
                    .encode(&mut context)
                    .with_context(|| format!("render feature {name}"))?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// The ordered items of every enabled producer, indexed like the registry.
/// Only the overlay stage has producers.
fn overlay_sources(
    stage: Stage,
    frame: &mut PresentationFrame<'_>,
) -> Result<Vec<Option<Vec<OverlayItem>>>> {
    let mut sources = vec![None; frame.registry.features.len()];
    if stage == Stage::Overlay {
        for position in 0..frame.registry.ordered().len() {
            let index = frame.registry.ordered()[position];
            let registered = &mut frame.registry.features[index];
            let name = &registered.descriptor.name;
            if registered.descriptor.stage != stage || !frame.resolved.is_enabled(name) {
                continue;
            }
            sources[index] = match &mut registered.body {
                FeatureBody::Host => frame.host.overlay_items(name, frame.view)?,
                FeatureBody::Owned(feature) => feature.overlay_items(frame.view)?,
                _ => None,
            };
        }
    }
    Ok(sources)
}

/// Encode every producer's items as one painter-ordered stream.
fn encode_ordered(
    stage: Stage,
    frame: &mut PresentationFrame<'_>,
    sources: &[Option<Vec<OverlayItem>>],
    painter: &[(usize, u64)],
) -> Result<()> {
    flush(frame.gpu, frame.encoder);
    frame.host.begin_overlay(
        frame.gpu,
        frame.io.output.as_ref().context("no output target")?,
    )?;
    // Empty producers still receive one complete batch, before items.
    for (source, entries) in sources.iter().enumerate() {
        if entries.as_ref().is_some_and(Vec::is_empty) {
            let batch = OverlayBatch {
                tokens: &[],
                first: true,
                last: true,
            };
            encode_source(source, batch, stage, frame)?;
        }
    }
    let mut encoded = vec![0; sources.len()];
    let mut start = 0;
    while start < painter.len() {
        let source = painter[start].0;
        let end = (start + 1..painter.len())
            .find(|&i| painter[i].0 != source)
            .unwrap_or(painter.len());
        let tokens: Vec<u64> = painter[start..end].iter().map(|p| p.1).collect();
        let first = encoded[source] == 0;
        encoded[source] += tokens.len();
        #[allow(clippy::expect_used)] // Invariant: painter entries come from `Some` sources.
        let total = sources[source].as_ref().expect("ordered source").len();
        let batch = OverlayBatch {
            tokens: &tokens,
            first,
            last: encoded[source] == total,
        };
        encode_source(source, batch, stage, frame)?;
        start = end;
    }
    Ok(())
}

fn flush(gpu: &GpuContext, encoder: &mut wgpu::CommandEncoder) {
    let finished = std::mem::replace(
        encoder,
        gpu.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("engine presentation"),
            }),
    );
    gpu.queue.submit([finished.finish()]);
}

fn encode_source(
    index: usize,
    batch: OverlayBatch<'_>,
    stage: Stage,
    frame: &mut PresentationFrame<'_>,
) -> Result<()> {
    let registered = &mut frame.registry.features[index];
    let name = registered.descriptor.name.as_str();
    match &mut registered.body {
        FeatureBody::Host => {
            flush(frame.gpu, frame.encoder);
            frame
                .host
                .overlay_batch(
                    name,
                    frame.gpu,
                    frame.io.output.as_ref().context("no output target")?,
                    batch,
                )
                .with_context(|| format!("host overlay {name}"))?;
        }
        FeatureBody::Owned(feature) => {
            let mut context = FeatureContext {
                gpu: frame.gpu,
                encoder: &mut *frame.encoder,
                stage,
                view: frame.view,
                view_bind_group: frame.view_bind_group,
                layouts: frame.layouts,
                world: frame.world,
                shadows: None,
                io: &mut *frame.io,
                stats: &mut *frame.stats,
                name,
            };
            feature
                .encode_overlay(&mut context, batch)
                .with_context(|| format!("ordered overlay {name}"))?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(ui: bool, layer: i32, id: &str, token: u64) -> OverlayItem {
        OverlayItem {
            order: OverlayOrderKey {
                ui,
                layer,
                id: id.into(),
            },
            token,
        }
    }
    #[test]
    fn painter_merges_producers_without_grouping_away_authored_order() {
        let sources = [
            Some(vec![item(true, 2, "a:0", 0), item(true, 2, "a:3", 1)]),
            Some(vec![item(true, 2, "a:2", 9)]),
            Some(vec![item(false, 100, "world", 5)]),
        ];
        assert_eq!(
            painter_order(&sources).unwrap(),
            [(2, 5), (0, 0), (1, 9), (0, 1)]
        );
    }
    #[test]
    fn duplicate_paint_keys_and_tokens_are_rejected() {
        assert!(
            painter_order(&[
                Some(vec![item(true, 0, "same", 0)]),
                Some(vec![item(true, 0, "same", 1)])
            ])
            .is_err()
        );
        assert!(
            painter_order(&[Some(vec![item(true, 0, "a", 7), item(true, 0, "b", 7)])]).is_err()
        );
    }
}

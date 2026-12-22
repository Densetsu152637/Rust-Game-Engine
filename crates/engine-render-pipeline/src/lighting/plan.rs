//! CPU light planning: culling, the light budget, shadow allocation and
//! the cluster grid header.

use super::{
    CLUSTER_DIMS, CLUSTER_HEADER_BYTES, ClusterMode, LightPlan, LightingFrame, LightingReport,
    MAX_LIGHTS_PER_CLUSTER, frustum_planes, sphere_in_frustum,
};
use crate::error::{Context, Result};
use crate::lights::{
    GpuLight, GpuShadow, Light, LightKind, LightShape, MAX_LIGHTS, MAX_SHADOWS, ShadowSettings,
    ShadowView,
};
use crate::shadows::{
    ShadowRenderView, cascade_splits, cascade_view, cube_views, pack_atlas, projection_depth_range,
    spot_view,
};
use crate::view::ViewData;
use glam::Vec3;
use std::collections::HashMap;

fn shadow_view_count(light: &Light, settings: &ShadowSettings) -> u32 {
    match light.kind() {
        LightKind::Directional => settings.cascades.count,
        LightKind::Spot => 1,
        LightKind::Point | LightKind::Area => 6,
    }
}

fn shadow_views(view: &ViewData, light: &Light, settings: &ShadowSettings) -> Vec<ShadowView> {
    let resolution = settings.resolution;
    let margin = settings.kernel_texels();
    match light.shape {
        LightShape::Directional => {
            let (near, far) = projection_depth_range(view.clip_from_view);
            let c = &settings.cascades;
            let splits = cascade_splits(near, c.max_distance.min(far), c.count, c.split_lambda);
            splits
                .windows(2)
                .map(|split| {
                    cascade_view(
                        view.world_from_view,
                        view.clip_from_view,
                        [split[0], split[1]],
                        light.direction,
                        resolution,
                        c.caster_extension,
                    )
                })
                .collect()
        }
        LightShape::Spot { outer_angle, .. } => vec![spot_view(
            light.position,
            light.direction,
            outer_angle,
            settings.near,
            light.range,
            resolution,
            margin,
        )],
        LightShape::Point | LightShape::Area { .. } => cube_views(
            light.position,
            settings.near,
            light.range,
            resolution,
            margin,
        )
        .to_vec(),
    }
}

/// Cull, budget, order and shadow-plan one view's lights (no GPU work).
pub(crate) fn plan_lights(frame: &LightingFrame<'_>) -> Result<LightPlan> {
    let lights = &frame.lights.lights;
    frame.atlas.validate()?;
    let mut report = LightingReport {
        submitted: lights.len(),
        cluster_dims: CLUSTER_DIMS,
        shadows_enabled: frame.shadows,
        atlas_page_size: frame.atlas.page_size,
        atlas_texels_capacity: frame.atlas.capacity(),
        cluster_mode: if frame.clusters {
            ClusterMode::Clustered
        } else {
            ClusterMode::AllLights
        },
        ..Default::default()
    };
    let (directional, local) = cull_lights(frame, &mut report);
    let order = budget_lights(directional, local, &mut report);
    let mut gpu: Vec<GpuLight> = order.order.iter().map(|&i| lights[i].gpu()).collect();
    report.clustered = if frame.clusters { report.local } else { 0 };

    // Shadows: directional lights first, then local lights nearest first.
    let mut placed = ShadowPlan::default();
    if frame.shadows {
        let admitted = admit_shadows(frame, &order, &mut report);
        placed = place_shadows(frame, &order, &admitted, &mut gpu)?;
        report.shadowed_lights = admitted.views.len();
        report.shadow_views = placed.shadows.len();
        report.atlas_pages = placed.pages;
        report.atlas_texels_used = admitted.used;
    }

    let header = cluster_header(frame.view, &gpu[order.directional..], &report, gpu.len());
    Ok(LightPlan {
        lights: gpu,
        directional: order.directional as u32,
        shadows: placed.shadows,
        draws: placed.draws,
        pages: placed.pages,
        header,
        report,
    })
}

/// The kept lights of a view in upload order.
struct LightOrder {
    /// Directional lights at the front of `order`.
    directional: usize,
    /// Indices into the frame's light list: directional lights, then local
    /// lights in list order.
    order: Vec<usize>,
    /// Shadow priority (distance outside the light's range) of each kept
    /// local light, by light index.
    priorities: HashMap<usize, f32>,
}

/// Split the frame's lights into directional light indices and visible local
/// lights with their priority, counting the culled ones.
fn cull_lights(
    frame: &LightingFrame<'_>,
    report: &mut LightingReport,
) -> (Vec<usize>, Vec<(usize, f32)>) {
    let planes = frustum_planes(frame.view.clip_from_world());
    let camera = frame.view.camera_position();
    let mut directional = Vec::new();
    let mut local: Vec<(usize, f32)> = Vec::new();
    for (index, light) in frame.lights.lights.iter().enumerate() {
        if light.kind() == LightKind::Directional {
            directional.push(index);
        } else if light.intensity > 0.0
            && light.color.max_element() > 0.0
            && sphere_in_frustum(&planes, light.position, light.range)
        {
            let priority = (light.position.distance(camera) - light.range).max(0.0);
            local.push((index, priority));
        } else {
            report.culled += 1;
        }
    }
    (directional, local)
}

/// Apply the [`MAX_LIGHTS`] budget (farthest local lights dropped first) and
/// order the kept lights.
fn budget_lights(
    mut directional: Vec<usize>,
    mut local: Vec<(usize, f32)>,
    report: &mut LightingReport,
) -> LightOrder {
    if directional.len() > MAX_LIGHTS {
        report.over_budget += directional.len() - MAX_LIGHTS;
        report.reason(format!(
            "{} directional lights over the {MAX_LIGHTS}-light view budget were dropped",
            directional.len() - MAX_LIGHTS
        ));
        directional.truncate(MAX_LIGHTS);
    }
    let budget = MAX_LIGHTS - directional.len();
    if local.len() > budget {
        local.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        let dropped = local.len() - budget;
        report.over_budget += dropped;
        report.reason(format!(
            "{dropped} visible local lights over the {MAX_LIGHTS}-light view budget were \
             dropped (farthest first)"
        ));
        local.truncate(budget);
    }
    let priorities: HashMap<usize, f32> = local.iter().copied().collect();
    local.sort_by_key(|entry| entry.0);
    let order: Vec<usize> = directional
        .iter()
        .copied()
        .chain(local.iter().map(|entry| entry.0))
        .collect();
    report.directional = directional.len();
    report.local = local.len();
    LightOrder {
        directional: directional.len(),
        order,
        priorities,
    }
}

/// Shadowed lights that fit the view and atlas budgets.
struct AdmittedShadows {
    /// Upload slot and shadow views of each admitted light, in priority order.
    views: Vec<(usize, Vec<ShadowView>)>,
    /// Atlas texels the admitted views use.
    used: u64,
}

/// The shadow views of a frame, placed in the atlas.
#[derive(Default)]
struct ShadowPlan {
    shadows: Vec<GpuShadow>,
    draws: Vec<ShadowRenderView>,
    pages: u32,
}

/// Admit shadow requests by priority until the view or atlas budget runs
/// out, reporting the dropped ones.
fn admit_shadows(
    frame: &LightingFrame<'_>,
    order: &LightOrder,
    report: &mut LightingReport,
) -> AdmittedShadows {
    let lights = &frame.lights.lights;
    let mut requests: Vec<usize> = (0..order.order.len())
        .filter(|&slot| lights[order.order[slot]].shadow.is_some())
        .collect();
    requests.sort_by(|&a, &b| {
        let priority = |slot: usize| {
            if slot < order.directional {
                -1.0
            } else {
                order.priorities[&order.order[slot]]
            }
        };
        priority(a).total_cmp(&priority(b)).then(a.cmp(&b))
    });
    let capacity = frame.atlas.capacity();
    let mut used = 0u64;
    let mut admitted: Vec<(usize, Vec<ShadowView>)> = Vec::new();
    let mut view_count = 0;
    let (mut atlas_full, mut view_limit) = (0, 0);
    for slot in requests {
        let light = &lights[order.order[slot]];
        #[allow(clippy::expect_used)] // Invariant: only lights with shadow settings become requests.
        let settings = light.shadow.expect("filtered above");
        let count = shadow_view_count(light, &settings) as usize;
        let size = settings.resolution.min(frame.atlas.page_size);
        let area = u64::from(size).pow(2) * count as u64;
        if view_count + count > MAX_SHADOWS {
            view_limit += 1;
            continue;
        }
        if used + area > capacity {
            atlas_full += 1;
            continue;
        }
        let mut views = shadow_views(frame.view, light, &settings);
        for view in &mut views {
            view.resolution = size;
        }
        used += area;
        view_count += count;
        admitted.push((slot, views));
    }
    if atlas_full > 0 {
        report.reason(format!(
            "{atlas_full} shadowed lights did not fit the shadow atlas ({} pages of {}^2 \
             texels); lower their resolution or raise ShadowAtlasConfig",
            frame.atlas.max_pages, frame.atlas.page_size
        ));
    }
    if view_limit > 0 {
        report.reason(format!(
            "{view_limit} shadowed lights exceeded the {MAX_SHADOWS} shadow view limit"
        ));
    }
    report.shadow_dropped = atlas_full + view_limit;
    AdmittedShadows {
        views: admitted,
        used,
    }
}

/// Pack the admitted shadow views into atlas pages and build their GPU
/// records and draws, pointing each shadowed light at its first record.
fn place_shadows(
    frame: &LightingFrame<'_>,
    order: &LightOrder,
    admitted: &AdmittedShadows,
    gpu: &mut [GpuLight],
) -> Result<ShadowPlan> {
    let lights = &frame.lights.lights;
    let sizes: Vec<u32> = admitted
        .views
        .iter()
        .flat_map(|(_, views)| views.iter().map(|v| v.resolution))
        .collect();
    let slots =
        pack_atlas(&sizes, &frame.atlas).context("shadow views admitted by area always pack")?;
    let page = frame.atlas.page_size as f32;
    let mut plan = ShadowPlan::default();
    let mut next = 0usize;
    for (slot, views) in &admitted.views {
        let light = &lights[order.order[*slot]];
        #[allow(clippy::expect_used)] // Invariant: admitted lights have shadow settings.
        let settings = light.shadow.expect("admitted lights have shadows");
        gpu[*slot].shadow_index = plan.shadows.len() as i32;
        for (view_index, view) in views.iter().enumerate() {
            let atlas_slot = slots[next];
            next += 1;
            plan.pages = plan.pages.max(atlas_slot.page + 1);
            plan.draws.push(ShadowRenderView {
                light_index: order.order[*slot],
                light_slot: *slot as u32,
                light_kind: light.kind(),
                view_index: view_index as u32,
                view: *view,
                layer: atlas_slot.page,
                x: atlas_slot.x,
                y: atlas_slot.y,
                size: atlas_slot.size,
                index: plan.shadows.len() as u32,
            });
            plan.shadows.push(view.gpu(
                &settings,
                [
                    atlas_slot.x as f32 / page,
                    atlas_slot.y as f32 / page,
                    atlas_slot.size as f32 / page,
                    atlas_slot.page as f32,
                ],
            ));
        }
    }
    Ok(plan)
}

/// `EngineClusterGrid` header: dims, logarithmic depth slicing between the
/// camera near plane and the farthest local light extent, tile scale and
/// mode.
fn cluster_header(
    view: &ViewData,
    local: &[GpuLight],
    report: &LightingReport,
    light_count: usize,
) -> [u8; CLUSTER_HEADER_BYTES as usize] {
    let (near, far) = projection_depth_range(view.clip_from_view);
    let near = near.max(1e-3);
    let view_from_world = view.view_from_world();
    let extent = local
        .iter()
        .map(|light| {
            -view_from_world
                .transform_point3(Vec3::from(light.position))
                .z
                + light.range
        })
        .fold(f32::NEG_INFINITY, f32::max);
    let cluster_far = if extent.is_finite() {
        extent.clamp(near * 1.01, far.max(near * 1.01))
    } else {
        far.max(near * 1.01)
    };
    let slices = CLUSTER_DIMS[2] as f32;
    let log_ratio = (cluster_far / near).ln();
    let depth = [
        near,
        cluster_far,
        slices / log_ratio,
        -slices * near.ln() / log_ratio,
    ];
    let tile = [
        CLUSTER_DIMS[0] as f32 / view.render_size[0] as f32,
        CLUSTER_DIMS[1] as f32 / view.render_size[1] as f32,
        0.0,
        0.0,
    ];
    let mode = match report.cluster_mode {
        ClusterMode::Clustered => 0u32,
        ClusterMode::AllLights => 1,
    };
    let dims = [
        CLUSTER_DIMS[0],
        CLUSTER_DIMS[1],
        CLUSTER_DIMS[2],
        MAX_LIGHTS_PER_CLUSTER,
    ];
    let params = [mode, report.directional as u32, light_count as u32, 0];
    let mut header = [0u8; CLUSTER_HEADER_BYTES as usize];
    header[0..16].copy_from_slice(bytemuck::cast_slice(&dims));
    header[16..32].copy_from_slice(bytemuck::cast_slice(&depth));
    header[32..48].copy_from_slice(bytemuck::cast_slice(&tile));
    header[48..64].copy_from_slice(bytemuck::cast_slice(&params));
    header
}

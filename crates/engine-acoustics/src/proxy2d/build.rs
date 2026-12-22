//! [`AcousticWorldBuilder::add_proxy_2d`]: validation, then assembly of the proxy.

use super::area::proxy_air;
use super::mesh::{ProxyGeometry, proxy_geometry};
use super::outline::outline;
use super::{P2, ProxyMapping, proxy_err};
use crate::world::{
    AcousticWorldBuilder, InstanceData, MeshData, invalid, limit, validate_transform,
};
use crate::{
    AcousticsError, Enclosure, Footprint, IDENTITY_AFFINE, InstanceId, Mobility, Proxy2DSettings,
    ProxyPlane, Result,
};

/// A validated mesh and the number of degenerate triangles dropped from it.
type Checked = (MeshData, u32);

/// The validated meshes of a proxy, ready to be added.
struct CheckedGeometry {
    statics: Option<Checked>,
    dynamics: Vec<(usize, Checked)>,
}

impl AcousticWorldBuilder {
    /// Synthesizes the proxy world from 2D footprints. A world holds at most one
    /// proxy. Every footprint and setting is validated before anything is added.
    ///
    /// # Errors
    /// `acoustics.proxy.invalid` for bad settings or footprints, `acoustics.material.invalid`
    /// for a material that was not added, `acoustics.world.limit` when a limit is exceeded and
    /// `acoustics.world.invalid` for unusable geometry. The builder is unchanged on error.
    pub fn add_proxy_2d(
        &mut self,
        footprints: &[Footprint],
        settings: &Proxy2DSettings,
    ) -> Result<ProxyMapping> {
        let st = settings;
        self.check_proxy_settings(footprints, st)?;
        let s = 1.0 / f64::from(st.units_per_meter);
        let outlines = self.acoustic_outlines(footprints, s)?;
        let mut bounds = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in outlines.iter().flatten() {
            for k in 0..2 {
                bounds.0[k] = bounds.0[k].min(p[k]);
                bounds.1[k] = bounds.1[k].max(p[k]);
            }
        }
        let enclosure = enclosure_rect(st.enclosure, &outlines, bounds, s)?;
        // Planes spanning the level: the enclosure, else the footprint bounds.
        let span = enclosure.or((!outlines.is_empty()).then_some(bounds));
        self.check_proxy_extent(&outlines, span, st)?;
        let geometry = proxy_geometry(footprints, &outlines, st, enclosure, span);
        // Validate every mesh and the instance room before adding anything.
        let checked = self.check_proxy_geometry(geometry)?;
        let air = enclosure.map(|rect| proxy_air(&outlines, rect, st));
        let footprint_instances = self.push_proxy_geometry(footprints, checked)?;
        let mapping = ProxyMapping {
            plane: st.plane,
            scale: s as f32,
            ear_height_m: st.ear_height_m,
            air,
            footprint_instances,
            enclosure: enclosure.map(|(a, b)| [a.map(|v| v as f32), b.map(|v| v as f32)]),
        };
        self.proxy = Some(mapping.clone());
        Ok(mapping)
    }

    fn check_proxy_settings(&self, footprints: &[Footprint], st: &Proxy2DSettings) -> Result<()> {
        let limits = self.limits();
        if self.proxy.is_some() {
            return Err(proxy_err("a world holds at most one 2D proxy"));
        }
        if footprints.len() > limits.max_proxy_footprints as usize {
            return Err(limit(format!(
                "at most {} proxy footprints",
                limits.max_proxy_footprints
            )));
        }
        let positive = |v: f32| v.is_finite() && v > 0.0;
        if !(st.units_per_meter.is_finite() && (0.001..=1000.0).contains(&st.units_per_meter)) {
            return Err(proxy_err("units_per_meter must be 0.001-1000"));
        }
        if !positive(st.depth_m) || !positive(st.wall_height_m) {
            return Err(proxy_err(
                "depth_m and wall_height_m must be finite and positive",
            ));
        }
        if !(st.ear_height_m.is_finite() && st.ear_height_m >= 0.0) {
            return Err(proxy_err("ear_height_m must be finite and >= 0"));
        }
        if st.plane == ProxyPlane::TopDown && st.ear_height_m > st.wall_height_m {
            return Err(proxy_err("ear_height_m must not exceed wall_height_m"));
        }
        for m in [
            st.material,
            st.floor_material,
            st.ceiling_material,
            st.side_material,
        ] {
            self.check_material(m)?;
        }
        Ok(())
    }

    /// The footprint outlines in acoustic metres (`s` metres per game unit).
    fn acoustic_outlines(&self, footprints: &[Footprint], s: f64) -> Result<Vec<Vec<P2>>> {
        let limits = self.limits();
        let mut outlines = Vec::with_capacity(footprints.len());
        for (i, f) in footprints.iter().enumerate() {
            self.check_material(f.material)?;
            let pts = outline(&f.shape, limits.max_footprint_vertices).map_err(|e| {
                AcousticsError::new(e.code, format!("footprint {i}: {}", e.message))
            })?;
            if pts.len() > limits.max_footprint_vertices as usize {
                return Err(limit(format!(
                    "footprint {i} has more than {} vertices",
                    limits.max_footprint_vertices
                )));
            }
            outlines.push(
                pts.into_iter()
                    .map(|p| [p[0] * s, p[1] * s])
                    .collect::<Vec<P2>>(),
            );
        }
        Ok(outlines)
    }

    fn check_proxy_extent(
        &self,
        outlines: &[Vec<P2>],
        span: Option<(P2, P2)>,
        st: &Proxy2DSettings,
    ) -> Result<()> {
        let max_c = f64::from(self.limits().max_coordinate_m);
        let outside = |p: &P2| p[0].abs() > max_c || p[1].abs() > max_c;
        if outlines.iter().flatten().any(outside)
            || span.is_some_and(|r| outside(&r.0) || outside(&r.1))
            || f64::from(st.depth_m.max(st.wall_height_m)) > max_c
        {
            return Err(limit(format!(
                "proxy exceeds the {max_c} m coordinate limit"
            )));
        }
        Ok(())
    }

    fn check_proxy_geometry(&self, geometry: ProxyGeometry) -> Result<CheckedGeometry> {
        let limits = self.limits();
        let ProxyGeometry { statics, dynamics } = geometry;
        let static_mesh = if statics.triangles.is_empty() {
            None
        } else {
            Some(self.validate_mesh(statics.into_mesh())?)
        };
        let mut dynamic_meshes = Vec::with_capacity(dynamics.len());
        for (i, mesh) in dynamics {
            dynamic_meshes.push((i, self.validate_mesh(mesh)?));
        }
        let static_count = u64::from(static_mesh.is_some());
        if let Some((m, _)) = &static_mesh {
            self.check_instance_room(0, m.triangles.len() as u64, Mobility::Static)?;
        }
        let dynamic_tris: u64 = dynamic_meshes
            .iter()
            .map(|(_, (m, _))| m.triangles.len() as u64)
            .sum();
        self.check_instance_room(dynamic_meshes.len() as u64, dynamic_tris, Mobility::Dynamic)?;
        if self.instances.len() as u64 + static_count + dynamic_meshes.len() as u64
            > u64::from(limits.max_instances)
        {
            return Err(limit(format!(
                "a world holds at most {} instances",
                limits.max_instances
            )));
        }
        let max_coordinate = limits.max_coordinate_m as f32;
        for (m, _) in static_mesh
            .iter()
            .chain(dynamic_meshes.iter().map(|(_, d)| d))
        {
            validate_transform(&IDENTITY_AFFINE, &m.bounds, max_coordinate)?;
        }
        Ok(CheckedGeometry {
            statics: static_mesh,
            dynamics: dynamic_meshes,
        })
    }

    /// Adds the meshes and instances; returns the instance of each footprint.
    fn push_proxy_geometry(
        &mut self,
        footprints: &[Footprint],
        checked: CheckedGeometry,
    ) -> Result<Vec<InstanceId>> {
        let mut footprint_instances = vec![InstanceId(u32::MAX); footprints.len()];
        if let Some((data, dropped)) = checked.statics {
            let mesh = self.push_mesh(data, dropped);
            let id = self.push_instance(identity_instance(mesh.0, Mobility::Static));
            for (slot, f) in footprint_instances.iter_mut().zip(footprints) {
                if f.mobility == Mobility::Static {
                    *slot = id;
                }
            }
        }
        for (i, (data, dropped)) in checked.dynamics {
            let mesh = self.push_mesh(data, dropped);
            footprint_instances[i] =
                self.push_instance(identity_instance(mesh.0, Mobility::Dynamic));
        }
        if footprint_instances.contains(&InstanceId(u32::MAX)) {
            return Err(invalid("a proxy footprint produced no geometry"));
        }
        Ok(footprint_instances)
    }
}

/// The enclosure rectangle in acoustic metres, if any.
fn enclosure_rect(
    enclosure: Enclosure,
    outlines: &[Vec<P2>],
    bounds: (P2, P2),
    s: f64,
) -> Result<Option<(P2, P2)>> {
    Ok(match enclosure {
        Enclosure::None => None,
        Enclosure::Auto { margin_m } => {
            if !(margin_m.is_finite() && margin_m >= 0.0) {
                return Err(proxy_err("margin_m must be finite and >= 0"));
            }
            if outlines.is_empty() {
                return Err(proxy_err("an automatic enclosure needs footprints"));
            }
            let m = f64::from(margin_m);
            Some((
                [bounds.0[0] - m, bounds.0[1] - m],
                [bounds.1[0] + m, bounds.1[1] + m],
            ))
        }
        Enclosure::Bounds { min, max } => {
            if !(min.iter().chain(&max).all(|v| v.is_finite())
                && min[0] < max[0]
                && min[1] < max[1])
            {
                return Err(proxy_err("enclosure bounds need finite min < max"));
            }
            Some((
                [f64::from(min[0]) * s, f64::from(min[1]) * s],
                [f64::from(max[0]) * s, f64::from(max[1]) * s],
            ))
        }
    })
}

fn identity_instance(mesh: u32, mobility: Mobility) -> InstanceData {
    InstanceData {
        mesh,
        transform: IDENTITY_AFFINE,
        inverse: IDENTITY_AFFINE,
        mobility,
        mask: u8::MAX,
    }
}

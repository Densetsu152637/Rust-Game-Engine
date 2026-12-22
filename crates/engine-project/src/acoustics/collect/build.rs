//! A [`Collected`] description to a built `engine_acoustics::AcousticWorld` or a baked
//! world document.
use super::*;

/// A built acoustic world and the handles that drive it afterwards.
pub struct WorldBuild {
    /// The built world.
    pub world: ac::AcousticWorld,
    /// Present for `proxy2d` environments.
    pub proxy: Option<ac::ProxyMapping>,
    /// Authored ID of every dynamic instance with its engine handle.
    pub dynamic: Vec<(String, ac::InstanceId)>,
}

fn acoustic_mesh(mesh: &Mesh, material: ac::MaterialId) -> ac::AcousticMesh {
    ac::AcousticMesh {
        positions: mesh.vertices.iter().map(|v| v.position).collect(),
        triangles: mesh.indices.as_chunks::<3>().0.to_vec(),
        materials: vec![material],
    }
}
fn footprint(
    shape: &FootprintShape,
    material: ac::MaterialId,
    mobility: Mobility,
) -> ac::Footprint {
    ac::Footprint {
        shape: match *shape {
            FootprintShape::Rect {
                center,
                half_extents,
                rotation,
            } => ac::Footprint2D::Rect {
                center,
                half_extents,
                rotation,
            },
            FootprintShape::Circle { center, radius } => ac::Footprint2D::Circle { center, radius },
            FootprintShape::Capsule {
                center,
                half_height,
                radius,
                rotation,
            } => ac::Footprint2D::Capsule {
                center,
                half_height,
                radius,
                rotation,
            },
            FootprintShape::Polygon { ref points } => ac::Footprint2D::Polygon {
                points: points.clone(),
            },
        },
        material,
        mobility: mobility.into(),
    }
}
fn proxy_settings(spec: &ProxySpec, ids: &[ac::MaterialId]) -> ac::Proxy2DSettings {
    let p = &spec.settings;
    ac::Proxy2DSettings {
        plane: match p.plane {
            Plane::SideView => ac::ProxyPlane::SideView,
            Plane::TopDown => ac::ProxyPlane::TopDown,
        },
        units_per_meter: p.units_per_meter,
        depth_m: p.depth_m,
        enclose_depth: p.enclose_depth,
        wall_height_m: p.wall_height_m,
        ear_height_m: p.ear_height_m,
        floor: p.floor,
        ceiling: p.ceiling,
        open_sky: p.open_sky,
        enclosure: match (p.enclosure, p.bounds) {
            (EnclosureMode::None, _) => ac::Enclosure::None,
            (EnclosureMode::Auto, _) => ac::Enclosure::Auto {
                margin_m: p.margin_m,
            },
            (EnclosureMode::Bounds, b) => {
                let b = b.unwrap_or_default();
                ac::Enclosure::Bounds {
                    min: [b[0], b[1]],
                    max: [b[2], b[3]],
                }
            }
        },
        material: ids[spec.material],
        floor_material: ids[spec.floor_material],
        ceiling_material: ids[spec.ceiling_material],
        side_material: ids[spec.side_material],
    }
}

/// Build the acoustic world. Fails with the builder's `acoustics.*` code (limits,
/// invalid material or proxy) and never returns a partial world.
///
/// # Errors
///
/// `acoustics.material.invalid`, `acoustics.proxy.invalid`, or `acoustics.world.invalid`,
/// `acoustics.world.limit` and `acoustics.world.budget` for geometry the builder rejects.
///
/// # Panics
///
/// When a material index of `collected` is out of range, or an instance or volume names a mesh
/// that is not in [`Collected::meshes`]; [`collect`] never produces either.
pub fn build_world(collected: &Collected) -> Result<WorldBuild> {
    let mut builder = ac::AcousticWorldBuilder::new(ac::WorldLimits::default());
    let mut ids = Vec::with_capacity(collected.materials.len());
    for spec in &collected.materials {
        let material = spec.resolve().map_err(from_engine)?;
        ids.push(builder.add_material(material).map_err(from_engine)?);
    }
    let mut meshes: BTreeMap<(&str, usize), ac::MeshId> = BTreeMap::new();
    let mut dynamic = vec![];
    for i in &collected.instances {
        let mesh = match meshes.get(&(i.mesh.as_str(), i.material)) {
            Some(id) => *id,
            None => {
                let id = builder
                    .add_mesh(acoustic_mesh(&collected.meshes[&i.mesh], ids[i.material]))
                    .map_err(from_engine)?;
                meshes.insert((i.mesh.as_str(), i.material), id);
                id
            }
        };
        let id = builder
            .add_instance(mesh, i.transform, i.mobility.into(), i.mask)
            .map_err(from_engine)?;
        if i.mobility == Mobility::Dynamic {
            dynamic.push((i.key.clone(), id));
        }
    }
    for v in &collected.volumes {
        let shape = match &v.geometry {
            VolumeGeometry::Box { half_extents } => ac::VolumeShape::Box {
                half_extents: *half_extents,
            },
            VolumeGeometry::Mesh(asset) => ac::VolumeShape::Mesh(
                builder
                    .add_mesh(acoustic_mesh(&collected.meshes[asset], ids[v.material]))
                    .map_err(from_engine)?,
            ),
        };
        let volume = ac::AcousticVolume {
            shape,
            kind: match v.kind {
                VolumeKind::Solid => ac::VolumeKind::Solid,
                VolumeKind::Room => ac::VolumeKind::Room {
                    open_faces: v.open_mask,
                },
            },
            material: ids[v.material],
            mobility: v.mobility.into(),
        };
        let id = builder
            .add_volume(volume, v.transform)
            .map_err(from_engine)?;
        if v.mobility == Mobility::Dynamic {
            dynamic.push((v.key.clone(), id));
        }
    }
    let proxy = match &collected.proxy {
        Some(spec) => {
            // Footprints are rebuild-tracked (see `Collected::signature`), so they
            // are submitted as static even when a physics body can move.
            let footprints: Vec<_> = collected
                .footprints
                .iter()
                .map(|f| footprint(&f.shape, ids[f.material], Mobility::Static))
                .collect();
            Some(
                builder
                    .add_proxy_2d(&footprints, &proxy_settings(spec, &ids))
                    .map_err(from_engine)?,
            )
        }
        None => None,
    };
    let world = builder.build().map_err(from_engine)?;
    Ok(WorldBuild {
        world,
        proxy,
        dynamic,
    })
}

/// Which geometry families a baked document keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeInclude {
    /// Mesh and physics box instances.
    pub meshes: bool,
    /// Footprints and settings of the 2D proxy.
    pub proxy2d: bool,
    /// `engine.AcousticVolume` solids and rooms.
    pub volumes: bool,
}
impl Default for BakeInclude {
    fn default() -> Self {
        Self {
            meshes: true,
            proxy2d: true,
            volumes: true,
        }
    }
}

/// Source geometry of the collected world as an `AcousticWorldDocument` (the
/// `"acoustics"` asset kind). It stores meshes, instances, volumes and proxy
/// footprints, never a BVH; loading replays it through the builder. Dynamic
/// instances keep their `dynamic` mobility. The result is sealed with its content
/// hash.
///
/// # Errors
///
/// `acoustics.material.invalid` for a material that does not resolve and
/// `acoustics.world.invalid` for more than 65536 materials.
///
/// # Panics
///
/// Under the conditions of [`build_world`].
pub fn to_document(
    collected: &Collected,
    include: BakeInclude,
    source_scene: Option<String>,
) -> Result<ac::AcousticWorldDocument> {
    let mut doc = ac::AcousticWorldDocument::new(source_scene);
    let mut ids = Vec::with_capacity(collected.materials.len());
    for (index, spec) in collected.materials.iter().enumerate() {
        doc.materials.push(spec.resolve().map_err(from_engine)?);
        ids.push(ac::MaterialId(
            u16::try_from(index).map_err(|_| invalid("more than 65535 acoustic materials"))?,
        ));
    }
    let mut meshes: BTreeMap<(&str, usize), ac::MeshId> = BTreeMap::new();
    if include.meshes {
        for i in &collected.instances {
            let mesh = match meshes.get(&(i.mesh.as_str(), i.material)) {
                Some(id) => *id,
                None => {
                    let id = ac::MeshId(doc.meshes.len() as u32);
                    doc.meshes
                        .push(acoustic_mesh(&collected.meshes[&i.mesh], ids[i.material]));
                    meshes.insert((i.mesh.as_str(), i.material), id);
                    id
                }
            };
            doc.instances.push(ac::DocumentInstance {
                mesh,
                transform: i.transform,
                mobility: i.mobility.into(),
                mask: i.mask,
            });
        }
    }
    if include.volumes {
        for v in &collected.volumes {
            let shape = match &v.geometry {
                VolumeGeometry::Box { half_extents } => ac::VolumeShape::Box {
                    half_extents: *half_extents,
                },
                VolumeGeometry::Mesh(asset) => {
                    let id = ac::MeshId(doc.meshes.len() as u32);
                    doc.meshes
                        .push(acoustic_mesh(&collected.meshes[asset], ids[v.material]));
                    ac::VolumeShape::Mesh(id)
                }
            };
            doc.volumes.push(ac::DocumentVolume {
                volume: ac::AcousticVolume {
                    shape,
                    kind: match v.kind {
                        VolumeKind::Solid => ac::VolumeKind::Solid,
                        VolumeKind::Room => ac::VolumeKind::Room {
                            open_faces: v.open_mask,
                        },
                    },
                    material: ids[v.material],
                    mobility: v.mobility.into(),
                },
                transform: v.transform,
            });
        }
    }
    if include.proxy2d
        && let Some(spec) = &collected.proxy
    {
        doc.proxy = Some(ac::DocumentProxy {
            footprints: collected
                .footprints
                .iter()
                .map(|f| footprint(&f.shape, ids[f.material], Mobility::Static))
                .collect(),
            settings: proxy_settings(spec, &ids),
        });
    }
    doc.seal();
    Ok(doc)
}

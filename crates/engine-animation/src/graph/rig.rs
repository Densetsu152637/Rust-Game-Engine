//! Explicit named rig bindings and deterministic asset dependencies for retarget sources.
use super::{Graph, compile::Node};
use crate::error::{Error, Result, ensure};
use crate::{
    Clip, Skeleton,
    retarget::{RetargetDefinition, RetargetMap},
};
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc};
/// A compiled `retarget_clip` node: a clip played on a source rig and retargeted.
#[derive(Clone, Debug)]
pub struct RetargetClip {
    /// Clip asset ID, authored for the source rig.
    pub clip: String,
    /// Source rig asset ID.
    pub source_rig: String,
    /// Target rig asset ID.
    pub target_rig: String,
    /// Validated joint mapping.
    pub mapping: RetargetDefinition,
    /// Playback rate.
    pub speed: f32,
    /// Whether the clip loops.
    pub looping: bool,
}
/// The kind of asset a graph depends on.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphAssetKind {
    /// An animation clip.
    Animation,
    /// A model providing a rig.
    Model,
}
/// One asset a graph needs before it can be bound.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct GraphDependency<'a> {
    /// Asset ID.
    pub id: &'a str,
    /// Asset kind.
    pub kind: GraphAssetKind,
}
/// Named rigs for a retarget graph: the target rig and every source rig by asset ID.
#[derive(Clone, Debug)]
pub struct GraphRigs {
    pub(super) target_id: String,
    pub(super) target: Arc<Skeleton>,
    pub(super) sources: BTreeMap<String, Arc<Skeleton>>,
}
impl GraphRigs {
    /// Binds the target rig and up to 16 source rigs.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when an ID is empty, over 128 bytes or has control characters,
    /// there are more than 16 sources, or the sources exceed 65536 joints in total.
    pub fn new(
        target_id: String,
        target: Arc<Skeleton>,
        sources: BTreeMap<String, Arc<Skeleton>>,
    ) -> Result<Self> {
        let valid =
            |id: &str| !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control);
        ensure!(
            valid(&target_id)
                && sources.len() <= 16
                && sources.keys().all(|id| valid(id))
                && sources.values().map(|rig| rig.joint_count()).sum::<usize>() <= 65536,
            "retarget rig binding limit or invalid rig identifier"
        );
        Ok(Self {
            target_id,
            target,
            sources,
        })
    }
}
impl Graph {
    /// The graph's retarget nodes in node order.
    pub fn retargets(&self) -> impl Iterator<Item = &RetargetClip> {
        self.nodes.iter().filter_map(|node| {
            if let Node::RetargetClip(source) = node {
                Some(source)
            } else {
                None
            }
        })
    }
    /// Sorted, deduplicated source rig IDs.
    pub fn source_rig_ids(&self) -> impl Iterator<Item = &str> {
        self.retargets()
            .map(|node| node.source_rig.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
    }
    /// Sorted, deduplicated source and target rig IDs.
    pub fn rig_ids(&self) -> impl Iterator<Item = &str> {
        self.retargets()
            .flat_map(|node| [node.source_rig.as_str(), node.target_rig.as_str()])
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
    }
    /// Sorted by asset kind then ID, with no duplicates; at most 273 entries.
    pub fn asset_dependencies(&self) -> Vec<GraphDependency<'_>> {
        self.clip_ids()
            .map(|id| GraphDependency {
                id,
                kind: GraphAssetKind::Animation,
            })
            .chain(self.rig_ids().map(|id| GraphDependency {
                id,
                kind: GraphAssetKind::Model,
            }))
            .collect()
    }
    /// Validates named rigs, map topology and clip counts without evaluating parameter defaults.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a retarget node's target rig differs from the bound one, a
    /// clip's joint count differs from its rig, or a retarget node names an absent clip;
    /// [`Error::Missing`] when a source rig is not bound; and any error of
    /// [`RetargetMap::new`] (including [`Error::Overflow`]), passed through.
    pub fn validate_retarget_bindings(
        &self,
        rigs: &GraphRigs,
        clips: &BTreeMap<String, Arc<Clip>>,
    ) -> Result<()> {
        self.bind_retargets(rigs, clips).map(|_| ())
    }
    pub(super) fn bind_retargets(
        &self,
        rigs: &GraphRigs,
        clips: &BTreeMap<String, Arc<Clip>>,
    ) -> Result<Vec<Option<RetargetMap>>> {
        self.nodes
            .iter()
            .map(|node| match node {
                Node::RetargetClip(spec) => {
                    ensure!(
                        spec.target_rig == rigs.target_id,
                        "retarget target rig differs from bound graph rig"
                    );
                    let source = rigs.sources.get(&spec.source_rig).ok_or_else(|| {
                        Error::Missing(format!("missing retarget source rig {}", spec.source_rig))
                    })?;
                    ensure!(
                        clips
                            .get(&spec.clip)
                            .is_some_and(|clip| clip.joint_count() == source.joint_count()),
                        "retarget clip/source rig joint count differs"
                    );
                    Ok(Some(RetargetMap::new(
                        source.clone(),
                        rigs.target.clone(),
                        &spec.mapping,
                    )?))
                }
                Node::Clip { id, .. } => {
                    ensure!(
                        clips
                            .get(id)
                            .is_some_and(|clip| clip.joint_count() == rigs.target.joint_count()),
                        "target clip/rig joint count differs"
                    );
                    Ok(None)
                }
                _ => Ok(None),
            })
            .collect()
    }
}

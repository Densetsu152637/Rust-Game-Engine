//! Attach presentation metadata to a draw without mutating the shared upload.
use super::*;
use engine_project::rendering3d::MotionSnapshot;
use engine_render_pipeline::motion_history::MotionKey;

pub(super) struct PoseUpload<'a> {
    pub gpu: &'a GpuContext,
    pub stats: &'a mut RenderStats,
    pub live: &'a mut HashSet<usize>,
    pub uploads: &'a mut SceneUploads,
}

impl PoseUpload<'_> {
    pub(super) fn upload(
        &mut self,
        source: &Arc<Mesh>,
        level: usize,
        snapshot: Option<&MotionSnapshot>,
    ) -> Result<Option<Arc<GpuMesh>>> {
        let uploaded = self.uploads.upload(self.gpu, source, self.stats)?;
        let (Some(mesh), Some(snapshot)) = (&uploaded, snapshot) else {
            return Ok(uploaded);
        };
        let displaced = if let Some(pose) = &snapshot.motion.displaced {
            ensure!(
                pose.vertices.len() == source.vertices.len()
                    && pose.indices == source.indices
                    && pose
                        .vertices
                        .iter()
                        .all(|v| Vec3::from(v.position).is_finite()),
                "displaced motion stream must match the selected mesh and be finite"
            );
            self.live.insert(address(pose));
            self.uploads.upload(self.gpu, pose, self.stats)?
        } else {
            None
        };
        let key = MotionKey::new(
            snapshot.owner,
            snapshot.motion.revision,
            level,
            source.vertices.len(),
            &source.indices,
        );
        Ok(Some(mesh.with_motion(key, displaced.as_deref())?))
    }
}

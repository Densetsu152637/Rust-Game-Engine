# Match custom motion to desktop mesh presentation

Add `engine_desktop::InterpolatePosition::default()` to each simulation entity
whose translation a custom feature follows. The entity needs a `Transform`.
Existing scenes keep their current mesh behaviour. The desktop runner samples
world translations, including parents, after simulation and changes only the
presented mesh. Rotation, scale, culling and gameplay use the current tick.
A translated mesh near a visibility boundary can therefore enter or leave
the draw list at tick resolution.

In `PipelineFeature::encode`, read `ctx.interpolation()`. The optional
`PresentationInterpolation` resource lives in the render world. Use
`position("floor")` for the same translation as the floor mesh, or read
`positions.get("floor")` for its `entity`, `previous` and `current` samples.
Keys are authored IDs, or `entity:<bits>` for unnamed entities.
For a conveyor, interpolate each axis as
`previous * (1 - fraction) + current * fraction`. Use the current value
when `previous` is absent. A missing resource or key means the presenter has
no track for that object. Fall back to the current extracted transform.
Each redraw supplies a fresh fraction, even if no simulation tick ran.

The first sample, entity replacement, scene or origin changes and jumps
larger than one logical camera screen on any axis discard the previous
position. Increment `InterpolatePosition::revision` on a shorter teleport.
Insert `engine_desktop::InterpolationPaused` into the simulation world for
paused ticks and remove it on resume. Both boundaries snap. Window resume,
restored visibility and explicit temporal resets discard the tracked blend.
Untracked 2D meshes keep their sprite history across these resets. A scene
revision change invalidates both histories.

The CPU regression `conveyor_tracks_the_mesh_at_30_hz_across_144_redraws`
advances the PBR example floor by 1/16 unit per tick for one second. It
compares the feature and mesh against the expected delayed trajectory at
every redraw. A separate render-thread test checks fraction refresh on a
held job. The ignored `conveyor_encode_receives_both_ticks_and_the_redraw_fraction`
test requires a native GPU adapter and exercises the overlay encode callback.
These checks cover position agreement, with no claim about rendering cost.

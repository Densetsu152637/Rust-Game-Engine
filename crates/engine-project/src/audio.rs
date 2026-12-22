//! ECS adapters for the independent mixer. Entity removal drops scoped source voices.
use crate::acoustics::{AcousticSource, AudioEmitter, AudioListener};
use crate::{Error, Project, Result, runtime::TriggerEvents};
use bevy_ecs::prelude::*;
use engine_audio::{
    AudioControl, AudioSources, Clip, Listener, ObserverHandle, PlayOptions, SourceAction,
    SourceHandle, VoiceHandle, VoiceState,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod create;

use create::{AuthoredSource, attach, merge_acoustics, source_prepared};
pub use create::{load_clip, procedural_source, source, stream_source};

fn audio_error(error: engine_audio::AudioError) -> Error {
    Error::new(error.code(), error.message().to_owned())
}
/// The host's mixer, for the audio functions of this module (`Runtime::set_audio`).
#[derive(Resource)]
pub struct RuntimeAudio {
    /// Control of the host's mixer.
    pub control: AudioControl,
    /// Decoded resident clips by asset ID, filled when a source first uses one.
    pub clips: BTreeMap<String, Arc<Clip>>,
    listener: Option<AttachedListener>,
}
struct AttachedListener {
    owner: Entity,
    attachment: Option<Entity>,
    value: Listener,
    /// Forward and up follow the attachment's world rotation (authored listener).
    oriented: bool,
}
impl RuntimeAudio {
    /// Audio for `project` through `control`, with no clip decoded yet.
    ///
    /// # Errors
    ///
    /// The errors of [`Project::resolve_asset`] for an `audio` asset of the project.
    pub fn new(control: AudioControl, project: &Project) -> Result<Self> {
        // Resolve catalog paths now, but never fully decode an unused/streamed asset.
        for asset in project.assets.values().filter(|a| a.kind == "audio") {
            project.resolve_asset(&asset.id)?;
        }
        let clips = BTreeMap::new();
        Ok(Self {
            control,
            clips,
            listener: None,
        })
    }
}
/// The sources an entity owns; removing it, or the entity, stops their voices.
#[derive(Component)]
pub struct EntityAudio {
    /// The owned sources.
    pub sources: AudioSources,
    attachments: BTreeMap<SourceHandle, (Entity, PlayOptions)>,
    /// Every source created through this module, attached or not.
    handles: BTreeSet<SourceHandle>,
}
/// Marks an entity whose `engine.AudioEmitter` already created its source.
#[derive(Component, Clone, Copy, Debug)]
pub struct AuthoredEmitter {
    /// The created source.
    pub source: SourceHandle,
}

/// Replace the options of `source`. With an `attachment` it is spatial and follows that entity;
/// without one it stops following.
///
/// # Errors
///
/// `audio.attachment.invalid` for an attachment without a live transform, `audio.play.invalid` for
/// bad options, `audio.source.missing` for an owner without audio or an unknown source, and the
/// mixer's errors.
pub fn configure(
    world: &mut World,
    owner: Entity,
    source: SourceHandle,
    mut options: PlayOptions,
    attachment: Option<Entity>,
) -> Result<()> {
    if let Some(entity) = attachment {
        attach(world, entity, &mut options)?;
    }
    merge_acoustics(world, owner, &mut options);
    options.validate().map_err(audio_error)?;
    let mut audio = world
        .get_mut::<EntityAudio>(owner)
        .ok_or_else(|| Error::new("audio.source.missing", "Unknown audio owner"))?;
    audio
        .sources
        .configure(source, options.clone())
        .map_err(audio_error)?;
    if let Some(entity) = attachment {
        audio.attachments.insert(source, (entity, options));
    } else {
        audio.attachments.remove(&source);
    }
    Ok(())
}
/// Apply a lifecycle action to `source`.
///
/// # Errors
///
/// `audio.owner.missing` when `owner` has no audio, `audio.source.missing` for an
/// unknown source, and the mixer's errors.
pub fn control(
    world: &mut World,
    owner: Entity,
    source: SourceHandle,
    action: SourceAction,
) -> Result<()> {
    world
        .get_mut::<EntityAudio>(owner)
        .ok_or_else(|| Error::new("audio.owner.missing", "Unknown owner"))?
        .sources
        .control(source, action)
        .map_err(audio_error)
}
/// Apply `action` to `source` whenever `event` is notified to `owner`.
///
/// # Errors
///
/// `audio.owner.missing` when `owner` has no audio, `audio.source.missing` for an
/// unknown source, `audio.observer.invalid` for a bad event name, and `audio.observer.limit`.
pub fn observe(
    world: &mut World,
    owner: Entity,
    event: impl Into<String>,
    source: SourceHandle,
    action: SourceAction,
) -> Result<ObserverHandle> {
    world
        .get_mut::<EntityAudio>(owner)
        .ok_or_else(|| Error::new("audio.owner.missing", "Unknown owner"))?
        .sources
        .observe(event, source, action)
        .map_err(audio_error)
}
/// Notify `event` to the observers of `owner` and return how many actions ran.
///
/// # Errors
///
/// `audio.owner.missing` when `owner` has no audio, `audio.observer.invalid` for
/// a bad event name, and the errors of the actions; earlier actions keep their effect.
pub fn notify(world: &mut World, owner: Entity, event: &str) -> Result<usize> {
    world
        .get_mut::<EntityAudio>(owner)
        .ok_or_else(|| Error::new("audio.owner.missing", "Unknown owner"))?
        .sources
        .notify(event)
        .map_err(audio_error)
}
/// Make `value` the mixer's listener on behalf of `owner`; the listener is reset once `owner` is
/// gone. With an `attachment` its position follows that entity.
///
/// # Errors
///
/// `audio.owner.dead`; `audio.attachment.invalid` for an attachment without a live transform;
/// `audio.listener.invalid` for a bad pose; `audio.unavailable` without host audio; and the
/// mixer's errors.
pub fn listener(
    world: &mut World,
    owner: Entity,
    mut value: Listener,
    attachment: Option<Entity>,
) -> Result<()> {
    if world.get_entity(owner).is_err() {
        return Err(Error::new(
            "audio.owner.dead",
            "Listener owner no longer exists",
        ));
    }
    if let Some(entity) = attachment {
        value.position = crate::world_transform(world, entity)
            .map_err(|_| {
                Error::new(
                    "audio.attachment.invalid",
                    "Attachment requires a live transformed entity",
                )
            })?
            .position();
    }
    value.validate().map_err(audio_error)?;
    let mut audio = world
        .get_resource_mut::<RuntimeAudio>()
        .ok_or_else(|| Error::new("audio.unavailable", "Host did not configure audio"))?;
    audio.control.set_listener(value).map_err(audio_error)?;
    audio.listener = Some(AttachedListener {
        owner,
        attachment,
        value,
        oriented: false,
    });
    Ok(())
}
/// Listener pose of an entity: world position, forward (-Z) and up (+Y) rotated
/// by the entity's world transform.
fn entity_listener(world: &World, entity: Entity) -> Result<Listener> {
    let matrix = glam::Mat4::from_cols_array_2d(
        &crate::world_transform(world, entity)
            .map_err(|_| {
                Error::new(
                    "audio.attachment.invalid",
                    "Listener requires a live transformed entity",
                )
            })?
            .matrix,
    );
    let direction = |axis: glam::Vec3| matrix.transform_vector3(axis).normalize_or_zero();
    Ok(Listener {
        position: matrix.w_axis.truncate().to_array(),
        forward: direction(glam::Vec3::NEG_Z).to_array(),
        up: direction(glam::Vec3::Y).to_array(),
    })
}
/// Make `entity`'s world pose the listener; it follows position and rotation each tick.
///
/// # Errors
///
/// `audio.attachment.invalid` when `entity` has no live transform, `audio.listener.invalid` when
/// its pose has no usable direction, `audio.unavailable` without host audio, and the mixer's
/// errors.
pub fn listener_from_entity(world: &mut World, entity: Entity) -> Result<()> {
    let value = entity_listener(world, entity)?;
    value.validate().map_err(audio_error)?;
    let mut audio = world
        .get_resource_mut::<RuntimeAudio>()
        .ok_or_else(|| Error::new("audio.unavailable", "Host did not configure audio"))?;
    audio.control.set_listener(value).map_err(audio_error)?;
    audio.listener = Some(AttachedListener {
        owner: entity,
        attachment: Some(entity),
        value,
        oriented: true,
    });
    Ok(())
}
/// Create the sources and listener that `engine.AudioEmitter` and
/// `engine.AudioListener` components author. Idempotent: emitters that already
/// have a source and an existing listener are left alone. A no-op without audio.
///
/// # Errors
///
/// `audio.emitter.source` for an emitter without clip and graph, an emitter that fails
/// validation, and the errors of [`source()`], [`stream_source`], [`procedural_source`],
/// [`observe`], [`control`] and [`listener_from_entity`].
///
/// # Panics
///
/// When there is an emitter and host audio, but `world` is not a runtime's world: it has no
/// project resource.
pub fn instantiate_authored(world: &mut World) -> Result<()> {
    if !world.contains_resource::<RuntimeAudio>() {
        return Ok(());
    }
    let key = |world: &World, entity: Entity| {
        world
            .get::<crate::runtime::AuthoredId>(entity)
            .map_or_else(|| entity.to_bits().to_string(), |a| a.id.clone())
    };
    let mut emitters: Vec<_> = crate::walk::with::<AudioEmitter>(world)
        .filter(|e| e.contains::<AudioEmitter>() && !e.contains::<AuthoredEmitter>())
        .map(|e| e.id())
        .collect();
    emitters.sort_by_key(|e| key(world, *e));
    for entity in emitters {
        let Some(emitter) = world.get::<AudioEmitter>(entity).cloned() else {
            continue;
        };
        let owner = format!("emitter:{}", key(world, entity));
        let attachment = emitter.spatial.is_some().then_some(entity);
        emitter.validate()?;
        if emitter.clip.is_empty() && emitter.graph.is_none() {
            return Err(Error::new(
                "audio.emitter.source",
                "Emitter requires a clip or graph asset",
            ));
        }
        let kind = if let Some(graph) = emitter.graph.as_deref() {
            AuthoredSource::Graph(
                graph,
                engine_audio::ProceduralSourceConfig {
                    queue_frames: emitter.queue_frames,
                    duration_frames: emitter.duration_frames,
                    parameters: emitter.parameters.clone(),
                },
            )
        } else if emitter.streamed {
            AuthoredSource::Stream(&emitter.clip, emitter.queue_frames)
        } else {
            AuthoredSource::Resident(&emitter.clip)
        };
        let handle = source_prepared(
            world,
            entity,
            kind,
            emitter.play_options(&owner),
            attachment,
        )?;
        for (event, action) in [
            (&emitter.play_on, SourceAction::Play),
            (&emitter.stop_on, SourceAction::Stop),
        ] {
            if let Some(event) = event {
                observe(world, entity, event.clone(), handle, action)?;
            }
        }
        if emitter.autoplay {
            control(world, entity, handle, SourceAction::Play)?;
        }
        world
            .entity_mut(entity)
            .insert(AuthoredEmitter { source: handle });
    }
    if world.resource::<RuntimeAudio>().listener.is_none() {
        let mut listeners: Vec<_> = crate::walk::with::<AudioListener>(world)
            .filter(|e| e.get::<AudioListener>().is_some_and(|l| l.active))
            .map(|e| e.id())
            .collect();
        listeners.sort_by_key(|e| key(world, *e));
        if let Some(entity) = listeners.first() {
            listener_from_entity(world, *entity)?;
        }
    }
    Ok(())
}
/// A playing spatial voice with acoustics enabled, for the propagation service.
pub(crate) struct AcousticVoice {
    pub owner: Entity,
    pub voice: VoiceHandle,
    /// World position in mixer units.
    pub position: [f32; 3],
    /// The owner's `engine.AcousticSource`, if any.
    pub component: Option<AcousticSource>,
}
pub(crate) fn acoustic_voices(world: &World) -> Vec<AcousticVoice> {
    let Some(audio) = world.get_resource::<RuntimeAudio>() else {
        return vec![];
    };
    let mut voices = vec![];
    for entity in crate::walk::with::<EntityAudio>(world) {
        let Some(owned) = entity.get::<EntityAudio>() else {
            continue;
        };
        for handle in &owned.handles {
            let (Some(options), Some(voice)) =
                (owned.sources.options(*handle), owned.sources.voice(*handle))
            else {
                continue;
            };
            if options.acoustics.enabled
                && options.spatial.enabled
                && audio.control.voice_state(voice) != VoiceState::Stopped
            {
                voices.push(AcousticVoice {
                    owner: entity.id(),
                    voice,
                    position: options.spatial.position,
                    component: entity.get::<AcousticSource>().cloned(),
                });
            }
        }
    }
    voices.sort_by_key(|v| v.voice);
    voices
}
/// The mixer's current listener, for the propagation service.
pub(crate) fn current_listener(world: &World) -> Option<Listener> {
    world
        .get_resource::<RuntimeAudio>()?
        .control
        .listener()
        .ok()
}
/// Bring sources and listener in line with the world: reclaim finished decoders, move attached
/// sources and the listener with their entities, and drop what is attached to an entity that lost
/// its transform. The runtime calls it every tick. A no-op without audio.
///
/// # Errors
///
/// The recorded failure of a source (for example of its decoder), and the mixer's errors.
pub fn synchronize(world: &mut World) -> Result<()> {
    if !world.contains_resource::<RuntimeAudio>() {
        return Ok(());
    }
    let owners: Vec<_> = crate::walk::with::<EntityAudio>(world)
        .filter(|e| e.contains::<EntityAudio>())
        .map(|e| e.id())
        .collect();
    for owner in owners {
        if let Some(mut audio) = world.get_mut::<EntityAudio>(owner) {
            audio.sources.refresh();
            if let Some(failure) = audio
                .handles
                .iter()
                .find_map(|handle| audio.sources.failure(*handle))
            {
                return Err(audio_error(failure));
            }
        }
    }
    let updates: Vec<_> = crate::walk::with::<EntityAudio>(world)
        .filter_map(|e| {
            e.get::<EntityAudio>()
                .map(|a| (e.id(), a.attachments.clone()))
        })
        .collect();
    for (owner, attachments) in updates {
        for (source, (attachment, mut options)) in attachments {
            let position = crate::world_transform(world, attachment)
                .ok()
                .map(|t| t.position());
            if position.is_some() {
                merge_acoustics(world, owner, &mut options);
            }
            let Some(mut audio) = world.get_mut::<EntityAudio>(owner) else {
                continue;
            };
            if let Some(position) = position {
                options.spatial.position = position;
                audio
                    .sources
                    .configure(source, options.clone())
                    .map_err(audio_error)?;
                audio.attachments.insert(source, (attachment, options));
            } else {
                audio.sources.remove(source);
                audio.attachments.remove(&source);
                audio.handles.remove(&source);
            }
        }
    }
    world.resource_scope(|world, mut audio: Mut<RuntimeAudio>| -> Result<()> {
        if let Some(attached) = audio.listener.take() {
            if world.get_entity(attached.owner).is_err() {
                audio.control.reset_listener().map_err(audio_error)?;
            } else {
                let mut value = attached.value;
                if let Some(entity) = attached.attachment {
                    if attached.oriented {
                        if let Ok(pose) = entity_listener(world, entity) {
                            value = pose;
                        } else {
                            audio.control.reset_listener().map_err(audio_error)?;
                            return Ok(());
                        }
                    } else if let Ok(t) = crate::world_transform(world, entity) {
                        value.position = t.position();
                    } else {
                        audio.control.reset_listener().map_err(audio_error)?;
                        return Ok(());
                    }
                }
                audio.control.set_listener(value).map_err(audio_error)?;
                audio.listener = Some(AttachedListener { value, ..attached });
            }
        }
        Ok(())
    })
}
/// Notify every owner of this tick's trigger events as `trigger:<entity>:<enter|stay|exit>`, for
/// both entities of each event.
///
/// # Errors
///
/// The errors of [`notify`].
///
/// # Panics
///
/// When `world` is not a runtime's world: it has no trigger events resource.
pub fn notify_triggers(world: &mut World) -> Result<()> {
    let events = world.resource::<TriggerEvents>().0.clone();
    if events.is_empty() {
        return Ok(());
    }
    let owners: Vec<_> = crate::walk::with::<EntityAudio>(world)
        .filter(|e| e.contains::<EntityAudio>())
        .map(|e| e.id())
        .collect();
    for event in events {
        let phase = match event.phase {
            crate::gameplay2d::TriggerPhase::Enter => "enter",
            crate::gameplay2d::TriggerPhase::Stay => "stay",
            crate::gameplay2d::TriggerPhase::Exit => "exit",
        };
        for owner in &owners {
            for id in [&event.first, &event.second] {
                notify(world, *owner, &format!("trigger:{id}:{phase}"))?;
            }
        }
    }
    Ok(())
}
/// Play accepted 3D physics contact transitions at their post-step attached positions.
pub(crate) fn notify_physics_contacts(world: &mut World) -> Result<()> {
    if !world.contains_resource::<RuntimeAudio>() {
        return Ok(());
    }
    for (target, name) in crate::events::pending_audio_contacts(world) {
        if world.get::<EntityAudio>(target).is_some() {
            notify(world, target, &name)?;
        }
    }
    Ok(())
}
/// Remove the sources of every entity and reset the listener.
///
/// # Errors
///
/// The mixer's error when the listener cannot be reset; the sources are gone all the same.
pub fn shutdown(world: &mut World) -> Result<()> {
    let owners: Vec<_> = crate::walk::with::<EntityAudio>(world)
        .filter(|e| e.contains::<EntityAudio>())
        .map(|e| e.id())
        .collect();
    for owner in owners {
        world.entity_mut(owner).remove::<EntityAudio>();
    }
    if let Some(mut audio) = world.get_resource_mut::<RuntimeAudio>() {
        audio.listener = None;
        audio.control.reset_listener().map_err(audio_error)?;
    }
    Ok(())
}
/// Seek an active streamed source to `frame`, or restart a procedural one at frame zero.
///
/// # Errors
///
/// `audio.owner.missing` when `owner` has no audio, `audio.source.missing` for an
/// unknown source, `audio.source.seek` when it cannot seek, and the errors of its worker.
pub fn seek_source(
    world: &mut World,
    owner: Entity,
    source: SourceHandle,
    frame: u64,
) -> Result<engine_audio::StreamGeneration> {
    world
        .get_mut::<EntityAudio>(owner)
        .ok_or_else(|| Error::new("audio.owner.missing", "Unknown owner"))?
        .sources
        .seek(source, frame)
        .map_err(audio_error)
}
/// Set graph parameters of a procedural source; later plays keep them.
///
/// # Errors
///
/// `audio.owner.missing` when `owner` has no audio, `audio.source.missing` for an
/// unknown source, `audio.source.parameters` for another source kind, and the errors of the batch.
pub fn set_parameters(
    world: &mut World,
    owner: Entity,
    source: SourceHandle,
    values: &[engine_audio::graph::ParameterUpdate<'_>],
) -> Result<()> {
    world
        .get_mut::<EntityAudio>(owner)
        .ok_or_else(|| Error::new("audio.owner.missing", "Unknown owner"))?
        .sources
        .set_parameters(source, values)
        .map_err(audio_error)
}

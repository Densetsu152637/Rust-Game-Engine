//! Creation of entity sources from resident clips, streamed files and procedural graphs.
use super::{EntityAudio, RuntimeAudio, audio_error};
use crate::{
    Error, Result,
    acoustics::{AcousticSource, AcousticUnits},
    runtime::ProjectResource,
};
use bevy_ecs::prelude::*;
use engine_audio::{AudioSources, Clip, PlayOptions, SourceHandle};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// While an enabled `engine.AcousticEnvironment` exists, an `engine.AcousticSource`
/// on the owner dictates the voice's acoustic options; otherwise the native
/// options are used as given.
pub(super) fn merge_acoustics(world: &World, owner: Entity, options: &mut PlayOptions) {
    if let (Some(units), Some(source)) = (
        world.get_resource::<AcousticUnits>(),
        world.get::<AcousticSource>(owner),
    ) {
        options.acoustics = source.voice_acoustics(units.0);
    }
}
/// Spatialise `options` at the world position of `entity`.
pub(super) fn attach(world: &World, entity: Entity, options: &mut PlayOptions) -> Result<()> {
    options.spatial.position = crate::world_transform(world, entity)
        .map_err(|_| {
            Error::new(
                "audio.attachment.invalid",
                "Attachment requires a live transformed entity",
            )
        })?
        .position();
    options.spatial.enabled = true;
    Ok(())
}

/// Create a source of `owner` from the resident clip `asset`, decoding it on first use. With an
/// `attachment` the source is spatial and follows that entity. It does not play yet.
///
/// # Errors
///
/// `audio.owner.dead`; `audio.attachment.invalid` for an attachment without a live transform;
/// `audio.play.invalid` for bad options; `audio.unavailable` without host audio;
/// `audio.asset.unknown` for an ID that is not an `audio` asset, and the other errors of
/// [`load_clip`]; `audio.resident.cache_limit` above 128 MiB of decoded clips; and
/// `audio.source.limit`.
///
/// # Panics
///
/// When host audio is configured but `world` is not a runtime's world: it has no project
/// resource.
pub fn source(
    world: &mut World,
    owner: Entity,
    asset: &str,
    options: PlayOptions,
    attachment: Option<Entity>,
) -> Result<SourceHandle> {
    source_prepared(
        world,
        owner,
        AuthoredSource::Resident(asset),
        options,
        attachment,
    )
}

/// The kind and asset of a source to create.
pub(super) enum AuthoredSource<'a> {
    Resident(&'a str),
    Stream(&'a str, usize),
    Graph(&'a str, engine_audio::ProceduralSourceConfig),
}

/// A source ready to be created: every asset is resolved, decoded or compiled.
enum Ready {
    Resident(Arc<Clip>),
    Stream(std::path::PathBuf, usize),
    Graph(
        Arc<engine_audio::graph::CompiledGraph>,
        engine_audio::ProceduralSourceConfig,
    ),
}

/// The decoded clip of `asset`, from the cache or added to it.
fn resident_clip(world: &mut World, asset: &str) -> Result<Arc<Clip>> {
    let cached = world.resource::<RuntimeAudio>().clips.get(asset).cloned();
    let clip = match cached {
        Some(clip) => clip,
        None => load_clip(world, asset).map_err(|e| {
            if e.diagnostics.first().is_some_and(|d| {
                matches!(
                    d.code.as_str(),
                    "project.asset.unknown" | "project.asset.kind"
                )
            }) {
                Error::new("audio.asset.unknown", asset)
            } else {
                e
            }
        })?,
    };
    let retained: usize = world
        .resource::<RuntimeAudio>()
        .clips
        .iter()
        .filter(|(id, _)| id.as_str() != asset)
        .fold(0usize, |bytes, (_, clip)| {
            bytes.saturating_add(std::mem::size_of_val(clip.samples()))
        });
    if retained.saturating_add(std::mem::size_of_val(clip.samples())) > 128 * 1024 * 1024 {
        return Err(Error::new(
            "audio.resident.cache_limit",
            "Resident cache exceeds 128 MiB",
        ));
    }
    world
        .resource_mut::<RuntimeAudio>()
        .clips
        .insert(asset.into(), clip.clone());
    Ok(clip)
}

/// Load and compile the graph asset `asset`.
fn compiled_graph(world: &World, asset: &str) -> Result<Arc<engine_audio::graph::CompiledGraph>> {
    let project = &world.resource::<ProjectResource>().0;
    project.require_asset(asset, "graph")?;
    let path = project.resolve_asset(asset)?;
    let bytes = crate::schema::read_bounded(&path, engine_graph::MAX_DOCUMENT_BYTES as u64)?;
    let document = engine_graph::GraphDocument::from_json(&bytes)
        .map_err(|e| Error::new(&e.code, e.message))?;
    engine_audio::graph::compile(&document).map_err(|e| crate::graphs::into_error(e, &path))
}

fn prepare(world: &mut World, kind: AuthoredSource<'_>) -> Result<Ready> {
    Ok(match kind {
        AuthoredSource::Resident(asset) => Ready::Resident(resident_clip(world, asset)?),
        AuthoredSource::Stream(asset, capacity) => {
            let project = &world.resource::<ProjectResource>().0;
            project.require_asset(asset, "audio")?;
            Ready::Stream(project.resolve_asset(asset)?, capacity)
        }
        AuthoredSource::Graph(asset, config) => Ready::Graph(compiled_graph(world, asset)?, config),
    })
}

pub(super) fn source_prepared(
    world: &mut World,
    owner: Entity,
    kind: AuthoredSource<'_>,
    mut options: PlayOptions,
    attachment: Option<Entity>,
) -> Result<SourceHandle> {
    if world.get_entity(owner).is_err() {
        return Err(Error::new(
            "audio.owner.dead",
            "Audio owner no longer exists",
        ));
    }
    if let Some(entity) = attachment {
        attach(world, entity, &mut options)?;
    }
    merge_acoustics(world, owner, &mut options);
    options.validate().map_err(audio_error)?;
    let control = world
        .get_resource::<RuntimeAudio>()
        .ok_or_else(|| Error::new("audio.unavailable", "Host did not configure audio"))?
        .control
        .clone();
    let prepared = prepare(world, kind)?;
    if world.get::<EntityAudio>(owner).is_none() {
        world.entity_mut(owner).insert(EntityAudio {
            sources: AudioSources::new(control, format!("entity:{}", owner.to_bits()))
                .map_err(audio_error)?,
            attachments: BTreeMap::new(),
            handles: BTreeSet::new(),
        });
    }
    #[allow(clippy::expect_used)]
    // Invariant: the live owner has its audio since the insertion above.
    let mut audio = world
        .get_mut::<EntityAudio>(owner)
        .expect("inserted entity audio");
    let handle = match prepared {
        Ready::Resident(clip) => audio.sources.create(clip, options.clone()),
        Ready::Stream(path, capacity) => audio.sources.create_stream(
            path,
            options.clone(),
            engine_audio::SourceStreamConfig {
                queue_frames: capacity,
                ..Default::default()
            },
        ),
        Ready::Graph(program, config) => {
            audio
                .sources
                .create_procedural(program, options.clone(), config)
        }
    }
    .map_err(audio_error)?;
    audio.handles.insert(handle);
    if let Some(entity) = attachment {
        audio.attachments.insert(handle, (entity, options));
    }
    Ok(handle)
}

/// Load a declared audio asset through the confined project catalog, or take it from the cache.
///
/// # Errors
///
/// `project.asset.unknown` or `project.asset.kind` when `id` is not an `audio` asset,
/// `audio.asset.unknown` without host audio, the errors of
/// [`Project::resolve_asset`](crate::Project::resolve_asset), and the decoder's `audio.*` errors.
///
/// # Panics
///
/// When `world` is not a runtime's world: it has no project resource.
pub fn load_clip(world: &World, id: &str) -> Result<Arc<Clip>> {
    let project = &world.resource::<ProjectResource>().0;
    project.require_asset(id, "audio")?;
    let audio = world
        .get_resource::<RuntimeAudio>()
        .ok_or_else(|| Error::new("audio.asset.unknown", id))?;
    if let Some(clip) = audio.clips.get(id) {
        return Ok(clip.clone());
    }
    engine_audio::load_resident(
        project.resolve_asset(id)?,
        engine_audio::DecodeLimits::default(),
        64 * 1024 * 1024,
    )
    .map_err(audio_error)
}

/// Native streamed file source, sharing regular handles, events, attachments and acoustics.
/// `queue_frames` is the capacity of its decode queue.
///
/// # Errors
///
/// `audio.owner.dead`; `audio.attachment.invalid` for an attachment without a live transform;
/// `audio.play.invalid` for bad options; `audio.unavailable` without host audio;
/// `project.asset.unknown` or `project.asset.kind` when `asset` is not an `audio` asset, and the
/// errors of its path; the mixer's errors for the queue size and the decoder; and
/// `audio.source.limit`.
///
/// # Panics
///
/// When host audio is configured but `world` is not a runtime's world: it has no project
/// resource.
pub fn stream_source(
    world: &mut World,
    owner: Entity,
    asset: &str,
    options: PlayOptions,
    attachment: Option<Entity>,
    queue_frames: usize,
) -> Result<SourceHandle> {
    source_prepared(
        world,
        owner,
        AuthoredSource::Stream(asset, queue_frames),
        options,
        attachment,
    )
}

/// Create a source of `owner` that synthesises the graph asset `asset`.
///
/// # Errors
///
/// `audio.owner.dead`; `audio.attachment.invalid` for an attachment without a live transform;
/// `audio.play.invalid` for bad options; `audio.unavailable` without host audio;
/// `project.asset.unknown` or `project.asset.kind` when `asset` is not a `graph` asset, and the
/// errors of its path; the errors of reading, parsing and compiling the graph; the mixer's
/// errors for `config`; and `audio.source.limit`.
///
/// # Panics
///
/// When host audio is configured but `world` is not a runtime's world: it has no project
/// resource.
pub fn procedural_source(
    world: &mut World,
    owner: Entity,
    asset: &str,
    options: PlayOptions,
    attachment: Option<Entity>,
    config: engine_audio::ProceduralSourceConfig,
) -> Result<SourceHandle> {
    source_prepared(
        world,
        owner,
        AuthoredSource::Graph(asset, config),
        options,
        attachment,
    )
}

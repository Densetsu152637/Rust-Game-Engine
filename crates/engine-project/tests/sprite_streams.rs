//! Texture streams on sprites: `SpriteRenderer.texture = "stream:<name>"` (`docs/video.md`).
use engine_project::{
    ActionFrame, Project, Runtime, SpriteRenderer,
    content::Texture,
    rendering3d::TextureStreams,
    runtime::Draw,
    video::{RuntimeVideos, VideoPlayerComponent},
};
use engine_video::{DecoderTools, PlaybackState, VideoPlayer};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

fn entity(id: &str, components: Value) -> Value {
    json!({"id": id, "name": id, "components": components})
}

fn sprite(id: &str, texture: &str, layer: i32) -> Value {
    entity(
        id,
        json!({"Transform": {"position": [0, 0, 0]},
            "SpriteRenderer": {"texture": texture, "size": [2, 2], "layer": layer}}),
    )
}

/// Write a project with `entities`, one texture and the `extra` assets into `dir`.
fn write_project(dir: &Path, entities: &[Value], extra: &[Value]) {
    let mut assets = vec![json!({"id": "texture", "kind": "texture", "path": "white.ppm"})];
    assets.extend_from_slice(extra);
    fs::write(dir.join("white.ppm"), "P3\n1 1\n255\n255 255 255\n").unwrap();
    fs::write(
        dir.join("scene.json"),
        json!({"schema": 1, "scene_id": "main", "entities": entities}).to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("project.json"),
        json!({"schema": 1, "name": "sprite-streams", "startup_scene": "scene.json",
            "assets": assets})
        .to_string(),
    )
    .unwrap();
}

fn streams(runtime: &mut Runtime) -> &mut TextureStreams {
    runtime
        .app_mut()
        .world_mut()
        .resource_mut::<TextureStreams>()
        .into_inner()
}

/// The texture the sprite `screen` is drawn with; `None` when it is not drawn.
fn shown(runtime: &Runtime) -> Option<Arc<Texture>> {
    let frame = runtime.extract_scene_frame().unwrap();
    let draw = frame
        .sprites
        .draws
        .into_iter()
        .find(|d| d.id == "sprite:screen")?;
    Some(draw.texture.expect("a sprite draw has a texture"))
}

#[test]
fn a_sprite_draws_the_current_frame_of_its_stream_and_nothing_without_it() {
    let dir = tempfile::tempdir().unwrap();
    write_project(
        dir.path(),
        &[
            sprite("above", "texture", 2),
            sprite("screen", "stream:movie", 1),
            sprite("below", "texture", 0),
        ],
        &[],
    );
    let mut runtime =
        Runtime::new(Project::load(dir.path().join("project.json")).unwrap()).unwrap();
    let ids = |draws: &[Draw]| -> Vec<String> { draws.iter().map(|d| d.id.clone()).collect() };

    // Unknown: hosts present before the first tick creates the stream of a video player.
    let unknown = runtime.extract_scene_frame().unwrap();
    assert_eq!(
        ids(&unknown.sprites.draws),
        ["sprite:below", "sprite:above"]
    );
    assert!(unknown.streams.is_empty());
    assert_eq!(runtime.extract_frame().unwrap().draws.len(), 2);
    assert_eq!(runtime.extract_scene_sprites().unwrap().draws.len(), 2);

    // Created but not decoded yet: transparent.
    streams(&mut runtime).create_cpu("movie", 2, 1).unwrap();
    let blank = runtime.extract_scene_frame().unwrap();
    assert_eq!(
        ids(&blank.sprites.draws),
        ["sprite:below", "sprite:screen", "sprite:above"]
    );
    assert_eq!(shown(&runtime).unwrap().pixels, [0; 8]);

    // Each upload shows through the same geometry, and the frame records the stream.
    streams(&mut runtime)
        .upload_rgba("movie", vec![255; 8])
        .unwrap();
    let decoded = runtime.extract_scene_frame().unwrap();
    assert_eq!(decoded.streams.len(), 1);
    assert_eq!(
        (
            decoded.streams[0].name.as_str(),
            decoded.streams[0].revision
        ),
        ("movie", 1)
    );
    let screen = &decoded.sprites.draws[1];
    assert!(Arc::ptr_eq(
        screen.texture.as_ref().unwrap(),
        &decoded.streams[0].texture
    ));
    assert!(Arc::ptr_eq(&screen.mesh, &blank.sprites.draws[1].mesh));
    // The neighbours of a stream sprite are what they were without it.
    for (with, without) in [(0, 0), (2, 1)] {
        let (with, without) = (
            &decoded.sprites.draws[with],
            &unknown.sprites.draws[without],
        );
        assert!(Arc::ptr_eq(&with.mesh, &without.mesh));
        assert!(Arc::ptr_eq(
            with.texture.as_ref().unwrap(),
            without.texture.as_ref().unwrap()
        ));
        assert_eq!((with.layer, with.state), (without.layer, without.state));
    }

    // Removed: the sprite disappears again.
    assert!(streams(&mut runtime).remove("movie"));
    assert!(shown(&runtime).is_none());
}

#[test]
fn sprites_and_sprite_materials_share_one_recorded_stream() {
    let dir = tempfile::tempdir().unwrap();
    let mut material = sprite("material", "texture", 0);
    material["components"]["MeshMaterial"] = json!({"texture": "stream:movie"});
    write_project(
        dir.path(),
        &[
            sprite("one", "stream:movie", 0),
            sprite("two", "stream:movie", 0),
            material,
        ],
        &[],
    );
    let mut runtime =
        Runtime::new(Project::load(dir.path().join("project.json")).unwrap()).unwrap();
    streams(&mut runtime)
        .create_external("movie", 4, 4)
        .unwrap();
    let frame = runtime.extract_scene_frame().unwrap();
    assert_eq!(frame.streams.len(), 1);
    assert_eq!(frame.sprites.draws.len(), 3);
    for draw in &frame.sprites.draws {
        assert!(
            Arc::ptr_eq(draw.texture.as_ref().unwrap(), &frame.streams[0].texture),
            "{}",
            draw.id
        );
    }
}

#[test]
fn stream_references_are_checked_by_name_and_keep_the_document_form() {
    let load = |texture: &str| {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), &[sprite("screen", texture, 0)], &[]);
        Project::load(dir.path().join("project.json"))
    };
    assert!(load("stream:intro.video_1-a").is_ok());
    for (texture, code) in [
        ("stream:bad name", "project.asset.stream"),
        ("stream:", "project.asset.stream"),
        ("missing", "project.asset.unknown"),
    ] {
        let Err(error) = load(texture) else {
            panic!("{texture} must be rejected");
        };
        assert_eq!(error.diagnostics[0].code, code, "{texture}");
    }
    // A stream is a value of the existing `texture` field: no document gains a field.
    let keys = |texture: &str| -> Vec<String> {
        let sprite = SpriteRenderer {
            texture: texture.into(),
            ..Default::default()
        };
        let value = serde_json::to_value(&sprite).unwrap();
        assert_eq!(value["texture"], texture);
        assert_eq!(
            serde_json::from_value::<SpriteRenderer>(value.clone()).unwrap(),
            sprite
        );
        value.as_object().unwrap().keys().cloned().collect()
    };
    assert_eq!(keys("stream:movie"), keys("texture"));
}

/// Tick until `done`, for at most ten seconds.
fn tick_until(runtime: &mut Runtime, what: &str, done: impl Fn(&Runtime) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        runtime.tick(0.01, ActionFrame::default()).unwrap();
        if done(runtime) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

/// Whether the sprite shows channel `channel` (0 red, 2 blue) and not the opposite one.
fn shows(runtime: &Runtime, channel: usize) -> bool {
    shown(runtime).is_some_and(|t| t.pixels[channel] > 240 && t.pixels[2 - channel] < 10)
}

#[test]
#[ignore = "requires explicitly configured real FFmpeg and ffprobe"]
fn video_sprites_follow_pause_seek_and_end_of_file() {
    let tools = DecoderTools {
        ffmpeg: std::env::var_os("ENGINE_VIDEO_FFMPEG").unwrap().into(),
        ffprobe: std::env::var_os("ENGINE_VIDEO_FFPROBE").unwrap().into(),
    };
    let dir = tempfile::tempdir().unwrap();
    // One second of red, then one second of blue, without audio.
    let status = Command::new(&tools.ffmpeg)
        .args(["-v", "error"])
        .args(["-f", "lavfi", "-i", "color=red:s=16x16:r=30:d=1"])
        .args(["-f", "lavfi", "-i", "color=blue:s=16x16:r=30:d=1"])
        .args(["-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0"])
        .args(["-c:v", "ffv1", "-threads", "1"])
        .arg(dir.path().join("clip.mkv"))
        .status()
        .unwrap();
    assert!(status.success());
    let player = json!({"custom": {"engine.VideoPlayer": {"version": 1,
        "data": {"asset": "intro", "stream": "movie"}}}});
    write_project(
        dir.path(),
        &[sprite("screen", "stream:movie", 0), entity("movie", player)],
        &[json!({"id": "intro", "kind": "video", "path": "clip.mkv"})],
    );
    let project = Project::load(dir.path().join("project.json")).unwrap();
    let mut runtime = Runtime::new_with_simulation(project, None).unwrap();
    runtime
        .app_mut()
        .world_mut()
        .insert_resource(RuntimeVideos::new(tools));
    runtime.start().unwrap();
    let owner = {
        let world = runtime.app_mut().world_mut();
        world
            .query::<(bevy_ecs::prelude::Entity, &VideoPlayerComponent)>()
            .iter(world)
            .next()
            .unwrap()
            .0
    };
    let control = |runtime: &mut Runtime, act: &dyn Fn(&mut VideoPlayer)| {
        act(runtime
            .app_mut()
            .world_mut()
            .resource_mut::<RuntimeVideos>()
            .player_mut(owner)
            .unwrap());
    };
    let state = |runtime: &Runtime| {
        let videos = runtime.app().world().resource::<RuntimeVideos>();
        videos.player(owner).unwrap().snapshot().state
    };
    assert!(shown(&runtime).is_none(), "no stream before the first tick");
    tick_until(&mut runtime, "the first frame", |r| shows(r, 0));

    // Paused: once the frames due at the held position arrived, the picture stays.
    let settle = |runtime: &mut Runtime| {
        for _ in 0..40 {
            runtime.tick(0.01, ActionFrame::default()).unwrap();
            thread::sleep(Duration::from_millis(5));
        }
        shown(runtime).unwrap()
    };
    control(&mut runtime, &|p| p.pause());
    let held = settle(&mut runtime);
    assert!(Arc::ptr_eq(&held, &settle(&mut runtime)));
    assert!(shows(&runtime, 0));
    assert_eq!(state(&runtime), PlaybackState::Paused);

    // A seek while paused shows the frame at the target.
    control(&mut runtime, &|p| p.seek(1.5).unwrap());
    tick_until(&mut runtime, "the frame at the seek target", |r| {
        shows(r, 2)
    });
    assert_eq!(state(&runtime), PlaybackState::Paused);

    // End of file: the last frame stays, and a seek plays again.
    control(&mut runtime, &|p| p.resume());
    tick_until(&mut runtime, "the end of the file", |r| {
        state(r) == PlaybackState::Ended
    });
    let last = shown(&runtime).unwrap();
    assert!(shows(&runtime, 2));
    assert!(Arc::ptr_eq(&last, &settle(&mut runtime)));
    control(&mut runtime, &|p| p.seek(0.0).unwrap());
    tick_until(&mut runtime, "the replay", |r| shows(r, 0));

    // Removing the player removes the stream, and the sprite with it.
    runtime.app_mut().world_mut().despawn(owner);
    runtime.tick(0.01, ActionFrame::default()).unwrap();
    assert!(shown(&runtime).is_none());
    runtime.stop().unwrap();
}

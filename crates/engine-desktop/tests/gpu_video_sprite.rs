//! Texture streams on authored sprites (`SpriteRenderer.texture = "stream:<name>"`), read back
//! from the GPU. The tests are ignored by default; run with `--ignored --test-threads=1`.
use engine_desktop::*;
use engine_project::{
    ActionFrame, Project, Runtime, rendering3d::TextureStreams, video::RuntimeVideos,
};
use engine_video::DecoderTools;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const SIZE: u32 = 64;

/// Load a project whose sprite `screen` covers the view with `stream:movie`.
fn load(dir: &Path, entities: &[Value], assets: &[Value]) -> anyhow::Result<Project> {
    let mut all = vec![
        json!({"id": "camera", "name": "Camera", "components": {
            "Camera2D": {"logicalSize": [64, 64], "pixelsPerUnit": 16}}}),
        json!({"id": "screen", "name": "Screen", "components": {
            "Transform": {"position": [0, 0, 0]},
            "SpriteRenderer": {"texture": "stream:movie", "size": [4, 4]}}}),
    ];
    all.extend_from_slice(entities);
    fs::write(
        dir.join("scene.json"),
        json!({"schema": 1, "scene_id": "main", "entities": all}).to_string(),
    )?;
    fs::write(
        dir.join("project.json"),
        json!({"schema": 1, "name": "video-sprite", "startup_scene": "scene.json",
            "assets": assets})
        .to_string(),
    )?;
    Ok(Project::load(dir.join("project.json"))?)
}

fn offscreen() -> anyhow::Result<OffscreenSprites> {
    Ok(OffscreenSprites::wgpu(
        WgpuBackends::Primary,
        SIZE,
        SIZE,
        RenderLimits::default(),
    )?)
}

/// Render the runtime's scene; the centre pixel and the frame's counters.
fn render(
    renderer: &mut OffscreenSprites,
    runtime: &Runtime,
) -> anyhow::Result<([u8; 4], RenderStats)> {
    let stats = renderer.render_scene(&runtime.extract_scene_frame()?)?;
    let pixels = renderer.read_rgba()?;
    let at = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    Ok((pixels[at..at + 4].try_into()?, stats))
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn stream_frames_show_on_an_authored_sprite() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runtime = Runtime::new(load(dir.path(), &[], &[])?)?;
    let mut renderer = offscreen()?;
    let background = [0, 0, 0, 255];
    let (pixel, stats) = render(&mut renderer, &runtime)?;
    assert_eq!((pixel, stats.draws), (background, 0), "unknown stream");

    let streams = |runtime: &mut Runtime, act: &dyn Fn(&mut TextureStreams)| {
        act(&mut runtime
            .app_mut()
            .world_mut()
            .resource_mut::<TextureStreams>());
    };
    streams(&mut runtime, &|s| s.create_cpu("movie", 2, 2).unwrap());
    let (pixel, stats) = render(&mut renderer, &runtime)?;
    assert_eq!((pixel, stats.draws), (background, 1), "no frame yet");
    for color in [[255u8, 0, 0, 255], [0, 255, 0, 255]] {
        streams(&mut runtime, &|s| {
            s.upload_rgba("movie", color.repeat(4)).unwrap();
        });
        let (pixel, stats) = render(&mut renderer, &runtime)?;
        assert_eq!(pixel, color);
        assert_eq!(stats.texture_uploads, 0, "written into the same texture");
    }
    streams(&mut runtime, &|s| assert!(s.remove("movie")));
    assert_eq!(render(&mut renderer, &runtime)?.0, background, "removed");

    // An external stream shows what the caller wrote into the GPU texture.
    streams(&mut runtime, &|s| s.create_external("movie", 2, 2).unwrap());
    let blue: [u8; 4] = [0, 0, 255, 255];
    let gpu = renderer.gpu_renderer().unwrap();
    let texture = gpu.stream_texture("movie", [2, 2])?;
    texture.write(&gpu.gpu.queue, &blue.repeat(4))?;
    assert_eq!(render(&mut renderer, &runtime)?.0, blue);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter, FFmpeg and ffprobe"]
fn a_decoded_video_frame_shows_on_a_sprite() -> anyhow::Result<()> {
    let tools = DecoderTools::discover();
    let dir = tempfile::tempdir()?;
    let status = Command::new(&tools.ffmpeg)
        .args(["-v", "error", "-f", "lavfi"])
        .args(["-i", "color=blue:s=16x16:r=30:d=1"])
        .args(["-c:v", "ffv1", "-threads", "1"])
        .arg(dir.path().join("clip.mkv"))
        .status()?;
    assert!(status.success());
    let player = json!({"id": "player", "name": "Player", "components": {"custom": {
        "engine.VideoPlayer": {"version": 1, "data": {"asset": "intro", "stream": "movie"}}}}});
    let project = load(
        dir.path(),
        &[player],
        &[json!({"id": "intro", "kind": "video", "path": "clip.mkv"})],
    )?;
    let mut runtime = Runtime::new(project)?;
    runtime
        .app_mut()
        .world_mut()
        .insert_resource(RuntimeVideos::new(tools));
    let mut renderer = offscreen()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        runtime.tick(0.01, ActionFrame::default())?;
        let decoded = runtime
            .app()
            .world()
            .resource::<TextureStreams>()
            .get("movie")
            .is_some_and(|stream| stream.revision > 0);
        if decoded {
            break;
        }
        assert!(Instant::now() < deadline, "no frame was decoded");
        thread::sleep(Duration::from_millis(2));
    }
    let (pixel, _) = render(&mut renderer, &runtime)?;
    assert!(
        pixel[0] < 10 && pixel[1] < 10 && pixel[2] > 240 && pixel[3] == 255,
        "{pixel:?}"
    );
    runtime.stop()?;
    Ok(())
}

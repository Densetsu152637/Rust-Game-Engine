use crate::{DecoderTools, MediaInfo, Result, VideoError, VideoFrame};
use engine_audio::{AudioError, StreamGeneration, StreamWriter};
use std::{
    io::{ErrorKind, Read},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const FORMATS: &str = "mov,matroska,webm";
fn command(executable: &Path) -> Command {
    let mut c = Command::new(executable);
    c.stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c
}
fn input(c: &mut Command, path: &Path) {
    c.args([
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        FORMATS,
        "-i",
    ])
    .arg(path);
}
struct ProbeProcess(Child);
impl Drop for ProbeProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn spawn_error(tool: &'static str, e: &std::io::Error) -> VideoError {
    VideoError::Spawn {
        tool,
        kind: e.kind(),
        message: e.to_string(),
    }
}
#[derive(Clone)]
pub(crate) struct DecodeInfo {
    pub(crate) media: MediaInfo,
    fps: u32,
}

impl DecodeInfo {
    fn video_times(&self, offset: f64) -> (f64, f64) {
        let fps = f64::from(self.fps);
        let seek = (offset * fps).floor() / fps;
        let first = seek.max((self.media.video_start * fps).round() / fps);
        (seek, first)
    }
}

pub(crate) fn probe(tools: &DecoderTools, path: &Path) -> Result<DecodeInfo> {
    parse_probe(&run_probe(tools, path)?)
}
/// Runs ffprobe under its time and output bounds and returns its JSON.
fn run_probe(tools: &DecoderTools, path: &Path) -> Result<Vec<u8>> {
    let mut c = command(&tools.ffprobe);
    c.args(["-v", "error", "-max_alloc", "67108864"]);
    input(&mut c, path);
    c.args([
        "-show_entries",
        "stream=codec_type,width,height,start_time,duration,r_frame_rate,avg_frame_rate:format=format_name,start_time,duration",
        "-of",
        "json",
    ])
    .stdout(Stdio::piped());
    let mut child = ProbeProcess(c.spawn().map_err(|e| spawn_error("ffprobe", &e))?);
    let mut stdout = child
        .0
        .stdout
        .take()
        .ok_or_else(|| VideoError::Playback("Missing probe pipe".into()))?;
    let read = thread::Builder::new()
        .name("media-probe".into())
        .spawn(move || {
            let mut data = vec![];
            stdout
                .by_ref()
                .take(65537)
                .read_to_end(&mut data)
                .map(|_| data)
        })?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match child.0.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.0.kill();
                let _ = child.0.wait();
                let _ = read.join();
                return Err(error.into());
            }
        }
        if Instant::now() >= deadline {
            let _ = child.0.kill();
            let _ = child.0.wait();
            let _ = read.join();
            return Err(VideoError::Limit(
                "Media probe timed out or exceeded output limit",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    };
    let bytes = read
        .join()
        .map_err(|_| VideoError::Playback("Probe reader panicked".into()))??;
    if !status.success() || bytes.len() > 65536 {
        return Err(VideoError::InvalidMedia(
            "Unsupported or invalid local media (probe failed)".into(),
        ));
    }
    Ok(bytes)
}
fn parse_probe(bytes: &[u8]) -> Result<DecodeInfo> {
    let v: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| VideoError::InvalidMedia(e.to_string()))?;
    let streams = v["streams"]
        .as_array()
        .ok_or_else(|| VideoError::InvalidMedia("No media streams".into()))?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .ok_or_else(|| VideoError::InvalidMedia("No video stream".into()))?;
    let width = video["width"].as_u64().unwrap_or(0);
    let height = video["height"].as_u64().unwrap_or(0);
    let start = v["format"]["start_time"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.);
    let video_start = video["start_time"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(start)
        - start;
    let reported_duration = v["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.);
    // Matroska Duration is the segment end timestamp. MOV reports elapsed duration;
    // prefer stream ends when all selected streams expose their timing.
    let selected: Vec<_> = [
        streams.iter().find(|s| s["codec_type"] == "video"),
        streams.iter().find(|s| s["codec_type"] == "audio"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let ends: Option<Vec<f64>> = selected
        .iter()
        .map(|s| {
            Some(
                s["start_time"].as_str()?.parse::<f64>().ok()?
                    + s["duration"].as_str()?.parse::<f64>().ok()?,
            )
        })
        .collect();
    let duration = if let Some(ends) = ends {
        ends.into_iter().fold(f64::NEG_INFINITY, f64::max) - start
    } else if v["format"]["format_name"]
        .as_str()
        .is_some_and(|f| f.contains("matroska"))
    {
        reported_duration - start
    } else {
        reported_duration
    };
    if !start.is_finite() {
        return Err(VideoError::InvalidMedia(
            "Invalid container time origin".into(),
        ));
    }
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || width * height > 8_388_608
        || !video_start.is_finite()
        || video_start < 0.
        || video_start >= duration
        || !duration.is_finite()
        || duration <= 0.
        || duration > 86400.
    {
        return Err(VideoError::Limit(
            "Media exceeds limits: 4096px edge, 8M pixels, duration (0,86400] seconds",
        ));
    }
    let media = MediaInfo {
        width: width as u32,
        height: height as u32,
        duration,
        video_start,
        has_audio: streams.iter().any(|s| s["codec_type"] == "audio"),
    };
    let fps = if !media.has_audio
        && video["r_frame_rate"] == "120/1"
        && video["avg_frame_rate"] == "120/1"
    {
        120
    } else {
        30
    };
    Ok(DecodeInfo { media, fps })
}
pub(crate) struct Workers {
    pub frames: Mutex<Receiver<VideoFrame>>,
    cancel: Arc<AtomicBool>,
    children: Vec<Arc<Mutex<Child>>>,
    threads: Vec<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
}
fn fail(error: &Mutex<Option<String>>, message: String) {
    if let Ok(mut e) = error.lock()
        && e.is_none()
    {
        *e = Some(message);
    }
}
fn send(sender: &SyncSender<VideoFrame>, mut frame: VideoFrame, cancel: &AtomicBool) -> bool {
    loop {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        match sender.try_send(frame) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Full(f)) => {
                frame = f;
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return false,
        }
    }
}
impl Workers {
    pub fn start(
        tools: &DecoderTools,
        path: &Path,
        info: &DecodeInfo,
        offset: f64,
        writer: Option<StreamWriter>,
        tail: Arc<Mutex<Option<engine_audio::StreamSnapshot>>>,
    ) -> Result<Self> {
        let (tx, frames) = mpsc::sync_channel(3);
        let mut w = Self {
            frames: Mutex::new(frames),
            cancel: Arc::new(AtomicBool::new(false)),
            children: vec![],
            threads: vec![],
            error: Arc::new(Mutex::new(None)),
        };
        w.start_video(tools, path, info, offset, tx)?;
        if let Some(writer) = writer {
            w.start_audio(tools, path, &info.media, offset, writer, tail)?;
        }
        Ok(w)
    }
    fn start_video(
        &mut self,
        tools: &DecoderTools,
        path: &Path,
        info: &DecodeInfo,
        offset: f64,
        tx: SyncSender<VideoFrame>,
    ) -> Result<()> {
        let (video_offset, first_video) = info.video_times(offset);
        let fps = f64::from(info.fps);
        let (child, out) = self.spawn(video_command(tools, path, info, video_offset))?;
        let monitor = self.monitor(child);
        let size = info.media.width as usize * info.media.height as usize * 4;
        self.threads.push(
            thread::Builder::new()
                .name("media-decode".into())
                .spawn(move || read_video(out, &tx, size, first_video, fps, &monitor))?,
        );
        Ok(())
    }
    fn start_audio(
        &mut self,
        tools: &DecoderTools,
        path: &Path,
        info: &MediaInfo,
        offset: f64,
        mut writer: StreamWriter,
        tail: Arc<Mutex<Option<engine_audio::StreamSnapshot>>>,
    ) -> Result<()> {
        let generation = writer.snapshot()?.generation;
        let (child, out) = self.spawn(audio_command(tools, path, info, offset))?;
        let monitor = self.monitor(child);
        self.threads.push(
            thread::Builder::new()
                .name("media-decode".into())
                .spawn(move || {
                    let result = write_audio(out, &mut writer, generation, &monitor, &tail);
                    if let Err(e) = result
                        && !monitor.cancel.load(Ordering::Acquire)
                    {
                        fail(&monitor.error, e.to_string());
                        let _ = writer.fail(generation, decode_failure(e.to_string()));
                    }
                })?,
        );
        Ok(())
    }
    fn monitor(&self, child: Arc<Mutex<Child>>) -> Monitor {
        Monitor {
            child,
            cancel: self.cancel.clone(),
            error: self.error.clone(),
        }
    }
    fn spawn(&mut self, mut c: Command) -> Result<(Arc<Mutex<Child>>, ChildStdout)> {
        let mut child = c.spawn().map_err(|e| spawn_error("ffmpeg", &e))?;
        let out = match child.stdout.take() {
            Some(out) => out,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(VideoError::Playback("Missing decoder pipe".into()));
            }
        };
        let child = Arc::new(Mutex::new(child));
        self.children.push(child.clone());
        Ok((child, out))
    }
    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|e| e.clone())
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        for child in &self.children {
            if let Ok(mut c) = child.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        self.children.clear();
    }
}
/// What a decoder thread shares with its owner.
struct Monitor {
    child: Arc<Mutex<Child>>,
    cancel: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
}
impl Monitor {
    fn check_exit(&self, stream: &str) {
        while !self.cancel.load(Ordering::Acquire) {
            let status = match self.child.lock() {
                Ok(mut c) => c.try_wait(),
                Err(_) => {
                    fail(&self.error, "Decoder process lock poisoned".into());
                    return;
                }
            };
            match status {
                Ok(Some(status)) => {
                    if !status.success() {
                        fail(
                            &self.error,
                            format!("FFmpeg {stream} decoder exited with {status}"),
                        );
                    }
                    return;
                }
                Ok(None) => thread::sleep(Duration::from_millis(2)),
                Err(e) => {
                    fail(&self.error, e.to_string());
                    return;
                }
            }
        }
    }
}
fn ffmpeg_command(tools: &DecoderTools) -> Command {
    let mut c = command(&tools.ffmpeg);
    c.args([
        "-nostdin",
        "-xerror",
        "-filter_threads",
        "1",
        "-v",
        "error",
        "-threads",
        "1",
        "-max_alloc",
        "67108864",
    ]);
    c
}
fn video_command(
    tools: &DecoderTools,
    path: &Path,
    decode: &DecodeInfo,
    video_offset: f64,
) -> Command {
    let info = &decode.media;
    let mut c = ffmpeg_command(tools);
    input(&mut c, path);
    c.args([
        "-ss",
        &video_offset.to_string(),
        "-t",
        &(info.duration - video_offset).to_string(),
        "-map",
        "0:v:0",
        "-an",
        "-vf",
        &format!(
            "scale={}:{}:flags=bilinear,tpad=stop_mode=clone:stop_duration={},fps=fps={}:start_time={}",
            info.width, info.height, info.duration, decode.fps, info.video_start
        ),
        "-fps_mode",
        "passthrough",
        "-threads",
        "1",
        "-pix_fmt",
        "rgba",
        "-f",
        "rawvideo",
        "pipe:1",
    ])
    .stdout(Stdio::piped());
    c
}
fn audio_command(tools: &DecoderTools, path: &Path, info: &MediaInfo, offset: f64) -> Command {
    let mut c = ffmpeg_command(tools);
    input(&mut c, path);
    c.args([
        "-ss",
        &offset.to_string(),
        "-map",
        "0:a:0",
        "-vn",
        "-af",
        &format!(
            "aresample=48000:async=1:first_pts=0,apad=whole_dur={}",
            info.duration
        ),
        "-t",
        &(info.duration - offset).to_string(),
        "-ac",
        "2",
        "-ar",
        "48000",
        "-f",
        "f32le",
        "pipe:1",
    ])
    .stdout(Stdio::piped());
    c
}
/// Reads raw RGBA frames of `size` bytes and queues them.
fn read_video(
    mut out: ChildStdout,
    tx: &SyncSender<VideoFrame>,
    size: usize,
    first_video: f64,
    fps: f64,
    monitor: &Monitor,
) {
    let mut index = 0u64;
    loop {
        let mut rgba = vec![0; size];
        match out.read(&mut rgba[..1]) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                if !monitor.cancel.load(Ordering::Acquire) {
                    fail(&monitor.error, e.to_string());
                }
                return;
            }
        }
        if let Err(e) = out.read_exact(&mut rgba[1..]) {
            if !monitor.cancel.load(Ordering::Acquire) {
                fail(&monitor.error, format!("Truncated video frame: {e}"));
            }
            return;
        }
        if !send(
            tx,
            VideoFrame {
                seconds: first_video + index as f64 / fps,
                rgba,
            },
            &monitor.cancel,
        ) {
            return;
        }
        index += 1;
    }
    if index == 0 && !monitor.cancel.load(Ordering::Acquire) {
        fail(&monitor.error, "Decoder produced no video frames".into());
    }
    monitor.check_exit("video");
}
fn decode_failure(message: String) -> AudioError {
    AudioError::new("video.decode", message)
}
/// Feeds decoded PCM into the audio stream, then publishes its tail until it drains.
fn write_audio(
    mut out: ChildStdout,
    writer: &mut StreamWriter,
    generation: StreamGeneration,
    monitor: &Monitor,
    tail: &Mutex<Option<engine_audio::StreamSnapshot>>,
) -> Result<()> {
    loop {
        let mut bytes = [0u8; 8192];
        let mut count = 0;
        while count < bytes.len() {
            match out.read(&mut bytes[count..]) {
                Ok(0) => break,
                Ok(n) => count += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }
        if count == 0 {
            break;
        }
        if count % 8 != 0 {
            return Err(VideoError::Playback("Truncated PCM frame".into()));
        }
        let pcm: Vec<f32> = bytes[..count]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b).clamp(-1., 1.))
            .collect();
        let mut at = 0;
        while at < pcm.len() {
            if monitor.cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            let n = writer.write(generation, &pcm[at..])?;
            at += n * 2;
            if n == 0 {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
    monitor.check_exit("audio");
    if let Some(message) = monitor.error.lock().ok().and_then(|e| e.clone()) {
        writer.fail(generation, decode_failure(message))?;
    } else {
        writer.finish(generation)?;
        while !monitor.cancel.load(Ordering::Acquire) {
            let snapshot = writer.snapshot()?;
            let done = matches!(
                snapshot.state,
                engine_audio::StreamState::Drained
                    | engine_audio::StreamState::Stopped
                    | engine_audio::StreamState::Failed
            );
            if let Ok(mut t) = tail.lock() {
                *t = Some(snapshot);
            }
            if done {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(())
}
impl Drop for Workers {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_silent_exact_120_fps_uses_the_finer_seek_grid() {
        for (rate, average, audio, fps) in [
            ("120/1", "120/1", false, 120),
            ("120/1", "120/1", true, 30),
            ("120/1", "60/1", false, 30),
            ("60/1", "120/1", false, 30),
            ("0/0", "0/0", false, 30),
        ] {
            let mut probe = serde_json::json!({
                "format": {"duration": "1"},
                "streams": [{"codec_type": "video", "width": 3840, "height": 2160,
                    "r_frame_rate": rate, "avg_frame_rate": average}]
            });
            if audio {
                probe["streams"]
                    .as_array_mut()
                    .unwrap()
                    .push(serde_json::json!({"codec_type": "audio"}));
            }
            let info = parse_probe(probe.to_string().as_bytes()).unwrap();
            let (seek, first) = info.video_times(0.01);
            assert_eq!(seek, if fps == 120 { 1. / 120. } else { 0. });
            assert_eq!(first, seek);
            let command =
                video_command(&DecoderTools::default(), Path::new("clip.mp4"), &info, seek);
            let filter = format!("fps=fps={fps}:");
            assert!(
                command
                    .get_args()
                    .any(|arg| arg.to_string_lossy().contains(&filter))
            );
        }
    }
}

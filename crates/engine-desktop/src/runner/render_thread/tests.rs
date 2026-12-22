//! The hand-off itself, with presenters that need no GPU. How the redraw uses it is tested
//! in `runner/desktop/pipelined_tests.rs`.
use super::*;
use engine_core::{EngineApp, RenderJob, bevy_ecs::world::World};
use engine_project::{
    particles::ParticleFrame, rendering3d::SceneRenderFrame, runtime::RenderFrame, schema::Camera2D,
};
use std::{
    sync::mpsc::{Receiver, Sender, channel},
    time::Instant,
};

/// Far above anything a passing test waits for.
const LONG: Duration = Duration::from_secs(3600);
const GENEROUS: Limits = Limits {
    start: LONG,
    packet: LONG,
    finish: LONG,
};

type Behaviour = Box<dyn FnMut(&SceneRenderFrame) -> Result<Presented>>;

/// Reports every call, and its own drop, over a channel.
struct Fake {
    calls: Sender<String>,
    present: Behaviour,
}

impl Fake {
    fn call(&self, call: impl Into<String>) {
        let _ = self.calls.send(call.into());
    }
}

impl Presenter for Fake {
    fn replace_surface(&mut self, _: wgpu::Surface<'static>) -> Result<()> {
        unreachable!("no test creates a surface")
    }
    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.call(format!("resize {width}x{height}"));
        Ok(())
    }
    fn advance_particles(&mut self, frame: &ParticleFrame) -> Result<()> {
        self.call(format!("particles {}", frame.tick));
        Ok(())
    }
    fn reset_history(&mut self) {
        self.call("reset");
    }
    fn present(
        &mut self,
        scene: &SceneRenderFrame,
        world: Option<&World>,
        _: Option<u64>,
    ) -> Result<Presented> {
        self.call(format!("present, world {}", world.is_some()));
        (self.present)(scene)
    }
    fn finish(&mut self) -> Result<Option<PresentEnd>> {
        self.call("finish");
        Ok(None)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.call("dropped");
    }
}

/// A started thread whose presents run `present`, and the calls its presenter gets.
fn started(
    limits: Limits,
    present: impl FnMut(&SceneRenderFrame) -> Result<Presented> + Send + 'static,
) -> (RenderThread, Receiver<String>) {
    let (calls, received) = channel();
    let thread = RenderThread::start(limits, move || {
        Ok(Fake {
            calls,
            present: Box::new(present),
        })
    })
    .unwrap();
    (thread, received)
}

fn shown(_: &SceneRenderFrame) -> Result<Presented> {
    Ok(Presented {
        shown: true,
        ..Presented::default()
    })
}

fn draw(world: FrameWorld) -> Packet {
    Packet {
        world,
        scene: Some(
            RenderFrame {
                camera: Camera2D::default(),
                draws: Vec::new(),
            }
            .into(),
        ),
        ..Packet::default()
    }
}

fn job(app: &mut EngineApp) -> Box<RenderJob> {
    assert!(app.tick_update(0.1, |_| Ok(())).unwrap());
    Box::new(app.tick_extract().unwrap().unwrap())
}

fn error_of(result: Result<impl Sized>) -> RenderThreadError {
    let error = result.err().expect("an error");
    error
        .downcast_ref::<RenderThreadError>()
        .unwrap_or_else(|| panic!("another error: {error:#}"))
        .clone()
}

/// The next call, or a failure instead of a hang.
fn next(calls: &Receiver<String>) -> String {
    calls.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn a_packet_is_worked_through_in_order_and_its_job_comes_back_run() {
    let mut app = EngineApp::new();
    let (mut thread, calls) = started(GENEROUS, shown);
    let mut packet = draw(FrameWorld::Job(job(&mut app)));
    packet.resize = Some([8, 4]);
    packet.reset_history = true;
    packet.particles = [5, 6]
        .map(|tick| ParticleFrame {
            tick,
            ..ParticleFrame::default()
        })
        .into();
    thread.send(packet).unwrap();
    let returned = thread.wait().unwrap().unwrap();
    assert!(returned.outcome.unwrap().unwrap().shown);
    let FrameWorld::Job(job) = returned.world else {
        panic!("the job was not returned");
    };
    assert!(job.has_run());
    app.finish_render(*job).unwrap();
    assert!(thread.wait().unwrap().is_none(), "nothing is in flight");
    assert!(thread.finish().unwrap().is_none());
    // The channel closed because the presenter is gone, so this ends.
    assert_eq!(
        calls.iter().collect::<Vec<_>>(),
        [
            "resize 8x4",
            "particles 5",
            "particles 6",
            "reset",
            "present, world true",
            "finish",
            "dropped"
        ]
    );
}

#[test]
fn a_presentation_error_returns_the_world_and_leaves_the_thread_usable() {
    let mut frames = 0;
    let (mut thread, _calls) = started(GENEROUS, move |scene| {
        frames += 1;
        anyhow::ensure!(frames > 1, "device lost");
        shown(scene)
    });
    let mut app = EngineApp::new();
    let mut world = FrameWorld::Job(job(&mut app));
    for failing in [true, false] {
        thread.send(draw(world)).unwrap();
        let returned = thread.wait().unwrap().unwrap();
        assert_eq!(returned.outcome.is_err(), failing);
        world = returned.world;
        assert!(matches!(world, FrameWorld::Job(_)));
    }
    thread.finish().unwrap();
}

#[test]
fn only_one_packet_is_in_flight() {
    let (release, held) = channel::<()>();
    let (mut thread, _calls) = started(GENEROUS, move |scene| {
        let _ = held.recv();
        shown(scene)
    });
    thread.send(draw(FrameWorld::None)).unwrap();
    assert!(thread.send(Packet::default()).is_err());
    assert!(thread.finish().is_err());
    // The refusals did not disturb the first packet.
    drop(release);
    assert!(thread.wait().unwrap().unwrap().outcome.unwrap().is_some());
    thread.finish().unwrap();
}

#[test]
fn a_panic_reaches_the_waiting_main_thread_after_the_presenter_is_dropped() {
    let (mut thread, calls) = started(GENEROUS, |_| panic!("boom {}", 7));
    thread.send(draw(FrameWorld::None)).unwrap();
    let expected = RenderThreadError::Panicked {
        message: "boom 7".into(),
    };
    assert_eq!(error_of(thread.wait()), expected);
    assert_eq!(calls.try_iter().last().as_deref(), Some("dropped"));
    // The thread is gone: nothing waits for it again, and nothing can be sent.
    assert!(thread.wait().unwrap().is_none());
    assert!(thread.finish().unwrap().is_none());
    let refused = thread.send(Packet::default());
    assert_eq!(error_of(refused), RenderThreadError::Gone);
}

#[test]
fn a_stuck_thread_is_waited_for_once_and_ends_when_its_call_returns() {
    let (release, held) = channel::<()>();
    let limits = Limits {
        packet: Duration::from_millis(50),
        ..GENEROUS
    };
    let mut frames = 0;
    let (mut thread, calls) = started(limits, move |scene| {
        frames += 1;
        if frames == 2 {
            let _ = held.recv();
        }
        shown(scene)
    });
    thread.send(draw(FrameWorld::None)).unwrap();
    // The first packet has the start limit, however long it takes.
    thread.wait().unwrap().unwrap();
    thread.send(draw(FrameWorld::None)).unwrap();
    assert!(matches!(
        error_of(thread.wait()),
        RenderThreadError::Timeout { limit, .. } if limit == limits.packet
    ));
    // These would block for an hour if they waited.
    assert!(thread.wait().unwrap().is_none());
    assert!(thread.finish().unwrap().is_none());
    for _ in 0..2 {
        assert!(next(&calls).starts_with("present"));
    }
    assert!(
        calls.try_recv().is_err(),
        "the stuck thread keeps its renderer"
    );
    drop(release);
    assert_eq!(next(&calls), "dropped");
}

#[test]
fn dropping_the_main_threads_end_ends_an_idle_and_a_busy_thread() {
    let (thread, calls) = started(GENEROUS, shown);
    drop(thread);
    assert_eq!(next(&calls), "dropped");

    let (release, held) = channel::<()>();
    let (mut thread, calls) = started(GENEROUS, move |scene| {
        let _ = held.recv();
        shown(scene)
    });
    thread.send(draw(FrameWorld::None)).unwrap();
    assert!(next(&calls).starts_with("present"));
    let dropping = Instant::now();
    drop(thread);
    assert!(
        dropping.elapsed() < Duration::from_secs(10),
        "it must not join"
    );
    drop(release);
    assert_eq!(next(&calls), "dropped");
}

#[test]
fn a_main_thread_panic_releases_the_render_thread() {
    let (thread, calls) = started(GENEROUS, shown);
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _thread = thread;
        panic!("main thread failure");
    }));
    assert!(unwound.is_err());
    assert_eq!(next(&calls), "dropped");
}

#[test]
fn a_renderer_that_cannot_be_built_fails_the_start() {
    let failed = RenderThread::start(GENEROUS, || -> Result<Fake> { anyhow::bail!("no device") });
    assert_eq!(failed.err().unwrap().to_string(), "no device");
    let panicked = RenderThread::start(GENEROUS, || -> Result<Fake> { panic!("no driver") });
    assert_eq!(
        error_of(panicked),
        RenderThreadError::Panicked {
            message: "no driver".into()
        }
    );
    let (release, held) = channel::<()>();
    let limits = Limits {
        start: Duration::from_millis(50),
        ..GENEROUS
    };
    let stuck = RenderThread::start(limits, move || -> Result<Fake> {
        let _ = held.recv();
        anyhow::bail!("too late")
    });
    assert!(matches!(error_of(stuck), RenderThreadError::Timeout { .. }));
    drop(release);
}

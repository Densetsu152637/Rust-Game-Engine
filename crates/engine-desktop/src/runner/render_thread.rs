//! The render thread of a pipelined run and the hand-off with the main thread.
//!
//! The two threads share nothing but two channels. Every value belongs to exactly one side
//! at each moment and changes hands by moving through a channel:
//!
//! | Value | Main thread | Render thread |
//! | --- | --- | --- |
//! | [`Packet`] (scene, particle ticks, surface, sizes) | until [`RenderThread::send`] | from then on; drops it |
//! | `RenderJob` or render world in the packet | before the send, and again after [`RenderThread::wait`] | in between |
//! | [`Returned`] | after `wait` | until it is sent |
//! | The [`Presenter`]: renderer, swapchain, NGX context | never | built, used and dropped there |
//!
//! No lock exists here, so none can be held across a wait. At most one packet is in flight.
//! Each side releases the other when it goes away: a render thread that ends or panics drops
//! its sender, which wakes the waiting main thread; a main thread that returns early, panics
//! or gives up drops [`RenderThread`], whose closed channel ends the render thread's loop.
//! See `docs/decisions/render-pipelining.md`.

use super::timing::PresentEnd;
use anyhow::{Context, Result};
use std::{
    any::Any,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread::JoinHandle,
    time::Duration,
};

mod packet;
mod surface;
#[cfg(test)]
mod tests;

pub(super) use packet::{FrameWorld, Packet, Presented, Presenter, Returned, Statuses};
pub(super) use surface::{RenderThreadWindow, SurfacePresenter};

/// How long the main thread waits for the render thread before it counts as stuck.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// Building the renderer, and the first packet: both compile shaders.
    pub(super) start: Duration,
    /// Every later packet: the renderer's own limit for a GPU wait.
    pub(super) packet: Duration,
    /// The report at the end, which may include one GPU wait of the renderer.
    pub(super) finish: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(120),
            packet: Duration::from_secs(30),
            finish: Duration::from_secs(60),
        }
    }
}

/// Why a pipelined run lost its render thread. The run ends with this error.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RenderThreadError {
    /// The render thread did not answer in time. It may be blocked in a call that needs the
    /// main thread's message loop, so it is abandoned: never waited for or joined again.
    #[error("the render thread did not finish {what} within {limit:?}")]
    Timeout {
        /// What the main thread waited for.
        what: &'static str,
        /// The limit that passed.
        limit: Duration,
    },
    /// The render thread panicked.
    #[error("the render thread panicked: {message}")]
    Panicked {
        /// The panic message.
        message: String,
    },
    /// The render thread ended without an answer, or was already gone.
    #[error("the render thread is gone")]
    Gone,
}

/// What the main thread asks for.
enum Request {
    Present(Box<Packet>),
    Finish,
}

/// What the render thread answers.
enum Reply {
    /// The presenter was built, or why not (the thread then ends).
    Ready(Result<()>),
    Returned(Box<Returned>),
    /// The GPU is idle and the presenter is dropped; the thread ends.
    Finished(Result<Option<PresentEnd>>),
}

/// Who has the packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The main thread; the render thread waits for a request.
    Idle,
    /// The render thread.
    InFlight,
    /// Nobody any more: the thread panicked, is stuck, or finished.
    Gone,
}

/// The main thread's end. Dropping it without [`Self::finish`] detaches the thread, which
/// ends as soon as it finds the channel closed; the drop never blocks.
pub(super) struct RenderThread {
    /// `None` once the thread is gone.
    link: Option<Link>,
    state: State,
    limits: Limits,
    /// A packet came back, so `limits.packet` applies.
    warm: bool,
}

struct Link {
    requests: Sender<Request>,
    replies: Receiver<Reply>,
    thread: JoinHandle<()>,
}

impl RenderThread {
    /// Start the thread and build its presenter on it. Returns once that is done.
    ///
    /// # Errors
    ///
    /// Returns an error if the thread cannot be started, `build` fails or panics, or it takes
    /// longer than `limits.start`.
    pub(super) fn start<P: Presenter>(
        limits: Limits,
        build: impl FnOnce() -> Result<P> + Send + 'static,
    ) -> Result<Self> {
        let (requests, incoming) = channel();
        let (outgoing, replies) = channel();
        let thread = std::thread::Builder::new()
            .name("engine render".into())
            .spawn(move || serve(&outgoing, &incoming, build))
            .context("starting the render thread")?;
        let mut started = Self {
            link: Some(Link {
                requests,
                replies,
                thread,
            }),
            state: State::Idle,
            limits,
            warm: false,
        };
        match started.receive(limits.start, "building the renderer")? {
            Reply::Ready(result) => result.map(|()| started),
            Reply::Returned(_) | Reply::Finished(_) => Err(RenderThreadError::Gone.into()),
        }
    }

    /// Hand `packet` over. Never blocks.
    ///
    /// # Errors
    ///
    /// Returns an error, and drops the packet, if the previous one was not taken back with
    /// [`Self::wait`] or the thread is gone.
    pub(super) fn send(&mut self, packet: Packet) -> Result<()> {
        anyhow::ensure!(
            self.state != State::InFlight,
            "a packet is already in flight"
        );
        let link = self.link.as_ref().ok_or(RenderThreadError::Gone)?;
        if link
            .requests
            .send(Request::Present(Box::new(packet)))
            .is_err()
        {
            return Err(self.ended().into());
        }
        self.state = State::InFlight;
        Ok(())
    }

    /// The sync point: take the packet in flight back, blocking until the render thread is
    /// done with it. `None` at once when nothing is in flight or the thread is gone, so a
    /// lost thread is waited for only once.
    ///
    /// # Errors
    ///
    /// Returns [`RenderThreadError`] if the thread panicked or the limit passed. What the
    /// packet lent is lost then. An error of the presentation itself is in [`Returned`].
    pub(super) fn wait(&mut self) -> Result<Option<Returned>> {
        if self.state != State::InFlight {
            return Ok(None);
        }
        let limit = if self.warm {
            self.limits.packet
        } else {
            self.limits.start
        };
        match self.receive(limit, "presenting a frame")? {
            Reply::Returned(returned) => {
                self.state = State::Idle;
                self.warm = true;
                Ok(Some(*returned))
            }
            Reply::Ready(_) | Reply::Finished(_) => {
                self.abandon();
                Err(RenderThreadError::Gone.into())
            }
        }
    }

    /// Let the thread wait for the GPU, drop the renderer and the surface, and end; then join
    /// it. Take the packet back first. `None` without waiting when the thread is gone.
    ///
    /// # Errors
    ///
    /// Returns the error of the GPU wait, or [`RenderThreadError`] if the thread panicked or
    /// `limits.finish` passed.
    pub(super) fn finish(&mut self) -> Result<Option<PresentEnd>> {
        anyhow::ensure!(self.state != State::InFlight, "a packet is still in flight");
        let Some(link) = &self.link else {
            return Ok(None);
        };
        if link.requests.send(Request::Finish).is_err() {
            return Err(self.ended().into());
        }
        let limit = self.limits.finish;
        match self.receive(limit, "waiting for the GPU")? {
            Reply::Finished(end) => {
                // The report is the thread's last act, so this join only sees it out.
                self.state = State::Gone;
                if let Some(link) = self.link.take()
                    && let Err(panic) = link.thread.join()
                {
                    return Err(panicked(&*panic).into());
                }
                end
            }
            Reply::Ready(_) | Reply::Returned(_) => {
                self.abandon();
                Err(RenderThreadError::Gone.into())
            }
        }
    }

    /// Wait for the next answer. On failure the thread is gone.
    fn receive(&mut self, limit: Duration, what: &'static str) -> Result<Reply, RenderThreadError> {
        let link = self.link.as_ref().ok_or(RenderThreadError::Gone)?;
        match link.replies.recv_timeout(limit) {
            Ok(reply) => Ok(reply),
            Err(RecvTimeoutError::Timeout) => {
                self.abandon();
                Err(RenderThreadError::Timeout { what, limit })
            }
            Err(RecvTimeoutError::Disconnected) => Err(self.ended()),
        }
    }

    /// Detach a thread that may be stuck. It keeps what it owns, so nothing is freed under
    /// it; if its call returns after all, the closed channel ends it.
    fn abandon(&mut self) {
        self.state = State::Gone;
        self.link = None;
    }

    /// The thread closed its channel end, which it drops last: it has already dropped the
    /// presenter and the packet, so joining it does not wait for the GPU.
    fn ended(&mut self) -> RenderThreadError {
        self.state = State::Gone;
        match self.link.take().map(|link| link.thread.join()) {
            Some(Err(panic)) => panicked(&*panic),
            Some(Ok(())) | None => RenderThreadError::Gone,
        }
    }
}

fn panicked(panic: &(dyn Any + Send)) -> RenderThreadError {
    let message = panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned());
    RenderThreadError::Panicked { message }
}

/// The render thread's life. `replies` and `requests` belong to the caller's closure, so on
/// every way out, unwinding included, they close after everything this function owns is
/// dropped: when the main thread sees the closed channel, the presenter is gone.
fn serve<P: Presenter>(
    replies: &Sender<Reply>,
    requests: &Receiver<Request>,
    build: impl FnOnce() -> Result<P>,
) {
    let placement = engine_cpu::enter_render_thread();
    let mut presenter = match build() {
        Ok(presenter) => presenter,
        Err(error) => {
            let _ = replies.send(Reply::Ready(Err(error)));
            return;
        }
    };
    if replies.send(Reply::Ready(Ok(()))).is_err() {
        return;
    }
    // A failed send or receive means the main thread gave this thread up.
    while let Ok(request) = requests.recv() {
        match request {
            Request::Present(packet) => {
                let returned = packet::present(&mut presenter, *packet);
                if replies.send(Reply::Returned(Box::new(returned))).is_err() {
                    return;
                }
            }
            Request::Finish => {
                let end = presenter.finish();
                drop(presenter);
                drop(placement);
                let _ = replies.send(Reply::Finished(end));
                return;
            }
        }
    }
}

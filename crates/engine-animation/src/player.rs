use crate::error::{Result, ensure};
use crate::{Clip, ClipEvent, LocalPose, blend_poses};
use std::sync::Arc;
/// How an [`Animator`] plays a clip.
#[derive(Clone, Copy, Debug)]
pub struct Playback {
    /// Wrap at the end instead of holding the last pose.
    pub looping: bool,
    /// Nonnegative playback rate; 1 is authored speed.
    pub speed: f32,
}
impl Default for Playback {
    fn default() -> Self {
        Self {
            looping: true,
            speed: 1.,
        }
    }
}
struct Playing {
    clip: Arc<Clip>,
    time: f32,
    options: Playback,
}
struct Fade {
    from: Vec<LocalPose>,
    elapsed: f32,
    duration: f32,
}
/// Plays one clip at a time over a rest pose, with crossfades between clips.
pub struct Animator {
    rest: Vec<LocalPose>,
    pose: Vec<LocalPose>,
    playing: Option<Playing>,
    fade: Option<Fade>,
}
impl Animator {
    /// Builds an animator that displays `rest` until a clip plays.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`](crate::Error::Invalid) when `rest` is empty, has over 4096
    /// joints or an entry fails [`LocalPose::validate`].
    pub fn new(rest: Vec<LocalPose>) -> Result<Self> {
        ensure!(
            !rest.is_empty() && rest.len() <= 4096,
            "invalid rest pose size"
        );
        for p in &rest {
            p.validate()?;
        }
        Ok(Self {
            pose: rest.clone(),
            rest,
            playing: None,
            fade: None,
        })
    }
    /// The displayed pose.
    #[must_use]
    pub fn pose(&self) -> &[LocalPose] {
        &self.pose
    }
    /// Switches to `clip` immediately, without a crossfade.
    ///
    /// # Errors
    ///
    /// The errors of [`Animator::transition`].
    pub fn play(&mut self, clip: Arc<Clip>, options: Playback) -> Result<()> {
        self.transition(clip, options, 0.)
    }
    /// Crossfades from the currently displayed pose, including interrupted fades, over
    /// `duration` seconds.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`](crate::Error::Invalid) when the clip's joint count differs from
    /// the rest pose, the speed or duration is negative or non-finite, or the first sample
    /// fails.
    pub fn transition(&mut self, clip: Arc<Clip>, options: Playback, duration: f32) -> Result<()> {
        ensure!(
            clip.joint_count() == self.rest.len()
                && options.speed.is_finite()
                && options.speed >= 0.
                && duration.is_finite()
                && duration >= 0.,
            "invalid playback"
        );
        let target = clip.sample(0., options.looping, &self.rest)?;
        self.fade = if duration > 0. {
            Some(Fade {
                from: self.pose.clone(),
                elapsed: 0.,
                duration,
            })
        } else {
            self.pose = target;
            None
        };
        self.playing = Some(Playing {
            clip,
            time: 0.,
            options,
        });
        Ok(())
    }
    /// Advances playback by `dt` seconds and returns the events crossed.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`](crate::Error::Invalid) when `dt` is outside `0..=60` or the
    /// sample or blend fails, and the errors of [`Clip::events_between`].
    pub fn update(&mut self, dt: f32) -> Result<Vec<ClipEvent>> {
        ensure!(
            dt.is_finite() && (0.0..=60.).contains(&dt),
            "invalid animation timestep"
        );
        let Some(playing) = &mut self.playing else {
            return Ok(Vec::new());
        };
        let next = playing.time + dt * playing.options.speed;
        let events = playing
            .clip
            .events_between(playing.time, next, playing.options.looping)?;
        let target = playing
            .clip
            .sample(next, playing.options.looping, &self.rest)?;
        let mut finished = false;
        let pose = if let Some(fade) = &mut self.fade {
            let elapsed = (fade.elapsed + dt).min(fade.duration);
            let pose = blend_poses(&fade.from, &target, elapsed / fade.duration)?;
            fade.elapsed = elapsed;
            finished = elapsed >= fade.duration;
            pose
        } else {
            target
        };
        playing.time = if playing.options.looping {
            next.rem_euclid(playing.clip.duration())
        } else {
            next.min(playing.clip.duration())
        };
        self.pose = pose;
        if finished {
            self.fade = None;
        }
        Ok(events)
    }
}

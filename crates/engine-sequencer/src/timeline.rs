use crate::error::{Result, ensure};
use engine_animation::{Clip, Interpolation, LocalPose, RotationTrack, VectorTrack};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Most host bindings a timeline may compile for.
pub const MAX_BINDINGS: usize = 128;
const MAX_TRACKS: usize = 256;
const MAX_KEYS: usize = 4096;
const MAX_MARKERS: usize = 1024;

/// How a channel samples between keys.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sampling {
    /// Hold the previous key's value.
    Step,
    /// Interpolate linearly (slerp for rotations).
    #[default]
    Linear,
}
impl From<Sampling> for Interpolation {
    fn from(value: Sampling) -> Self {
        match value {
            Sampling::Step => Self::Step,
            Sampling::Linear => Self::Linear,
        }
    }
}
/// The binding property a track animates.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Property {
    /// Local translation.
    Translation,
    /// Local rotation.
    Rotation,
    /// Local scale.
    Scale,
    /// Perspective camera vertical field of view, in radians.
    CameraFov,
}
/// One keyframe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key<T> {
    /// Time in seconds, in `0..=duration`.
    pub time: f32,
    /// Value at `time`.
    pub value: T,
}
/// Keys and their sampling mode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel<T> {
    /// Keys with strictly increasing times.
    pub keys: Vec<Key<T>>,
    /// Sampling between keys.
    #[serde(default)]
    pub sampling: Sampling,
}
/// One animated property of one binding.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "property", rename_all = "snake_case", deny_unknown_fields)]
pub enum Track {
    /// Local translation keys.
    Translation {
        /// Index of the animated host binding.
        binding: usize,
        /// Translation keys, finite and within one billion units.
        channel: Channel<[f32; 3]>,
    },
    /// Local rotation keys as `[x, y, z, w]` quaternions.
    Rotation {
        /// Index of the animated host binding.
        binding: usize,
        /// Normalized quaternion keys.
        channel: Channel<[f32; 4]>,
    },
    /// Local scale keys.
    Scale {
        /// Index of the animated host binding.
        binding: usize,
        /// Positive finite scale keys up to one million.
        channel: Channel<[f32; 3]>,
    },
    /// Camera field-of-view keys.
    CameraFov {
        /// Index of the animated camera binding.
        binding: usize,
        /// Field of view in radians, inside `0.01..PI - 0.01`.
        channel: Channel<f32>,
    },
}
impl Track {
    /// The binding index and property the track animates.
    #[must_use]
    pub fn target(&self) -> (usize, Property) {
        match self {
            Self::Translation { binding, .. } => (*binding, Property::Translation),
            Self::Rotation { binding, .. } => (*binding, Property::Rotation),
            Self::Scale { binding, .. } => (*binding, Property::Scale),
            Self::CameraFov { binding, .. } => (*binding, Property::CameraFov),
        }
    }
}
/// A switch of the active camera.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraCut {
    /// Time in seconds at which the cut takes effect.
    pub time: f32,
    /// Index of the camera binding that becomes active.
    pub binding: usize,
}
/// A named event the player reports when playback crosses it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    /// Time in seconds.
    pub time: f32,
    /// Event ID, 1 to 128 bytes without control characters.
    pub id: String,
}
/// An authored timeline document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timeline {
    /// Document format version; must be 1.
    pub version: u32,
    /// Length in seconds, positive and at most one million.
    pub duration: f32,
    /// Property tracks; at most one per binding and property.
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Camera cuts with strictly increasing times.
    #[serde(default)]
    pub camera_cuts: Vec<CameraCut>,
    /// Event markers; simultaneous markers keep their authored order.
    #[serde(default)]
    pub events: Vec<Marker>,
}
impl Default for Timeline {
    fn default() -> Self {
        Self {
            version: 1,
            duration: 1.,
            tracks: vec![],
            camera_cuts: vec![],
            events: vec![],
        }
    }
}
/// A sampled property value.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    /// A translation or scale.
    Vector([f32; 3]),
    /// A normalized `[x, y, z, w]` quaternion.
    Rotation([f32; 4]),
    /// A scalar such as a field of view.
    Scalar(f32),
}
/// One track's value at a sampled time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Index of the animated binding.
    pub binding: usize,
    /// The animated property.
    pub property: Property,
    /// The sampled value.
    pub value: Value,
}
/// A validated timeline compiled for a fixed number of host bindings.
#[derive(Clone, Debug)]
pub struct CompiledTimeline {
    document: Timeline,
    clip: Clip,
    bindings: usize,
}
fn keys<T>(channel: &Channel<T>, duration: f32, total: &mut usize) -> Result<()> {
    *total += channel.keys.len();
    ensure!(
        !channel.keys.is_empty() && *total <= MAX_KEYS,
        "invalid timeline key count"
    );
    ensure!(
        channel
            .keys
            .iter()
            .all(|k| k.time.is_finite() && (0. ..=duration).contains(&k.time))
            && channel.keys.windows(2).all(|p| p[0].time < p[1].time),
        "keys must have finite, strictly increasing in-range times"
    );
    Ok(())
}
fn vector(channel: &Channel<[f32; 3]>) -> Result<VectorTrack> {
    Ok(VectorTrack::new(
        channel.keys.iter().map(|k| k.time).collect(),
        channel.keys.iter().map(|k| Vec3::from(k.value)).collect(),
        channel.sampling.into(),
    )?)
}
impl Timeline {
    /// Validates the document and compiles it for `bindings` host bindings.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`](crate::Error::Invalid) when the version is not 1, the duration
    /// is out of range, `bindings` is 0 or over [`MAX_BINDINGS`], a capacity is exceeded
    /// (256 tracks, 4096 keys, 1024 markers or cuts), a track targets an unknown binding
    /// or repeats a target, keys are out of range or not increasing, a value is outside
    /// its property's limits, or a camera cut or marker is invalid;
    /// [`Error::Animation`](crate::Error::Animation) when a rotation key is not a
    /// normalized quaternion.
    pub fn compile(&self, bindings: usize) -> Result<CompiledTimeline> {
        ensure!(
            self.version == 1
                && self.duration.is_finite()
                && self.duration > 0.
                && self.duration <= 1_000_000.,
            "invalid timeline version/duration"
        );
        ensure!(
            (1..=MAX_BINDINGS).contains(&bindings)
                && self.tracks.len() <= MAX_TRACKS
                && self.events.len() <= MAX_MARKERS
                && self.camera_cuts.len() <= MAX_MARKERS,
            "timeline capacity exceeded"
        );
        let mut seen = BTreeSet::new();
        let mut channels = BTreeMap::<usize, engine_animation::Track>::new();
        let mut total = 0;
        for track in &self.tracks {
            let (binding, property) = track.target();
            ensure!(
                binding < bindings && seen.insert((binding, property)),
                "invalid/duplicate timeline target"
            );
            let pose = channels
                .entry(binding)
                .or_insert_with(|| engine_animation::Track {
                    joint: binding,
                    translation: None,
                    rotation: None,
                    scale: None,
                });
            bind_track(track, pose, self.duration, &mut total)?;
        }
        self.check_cuts_and_markers(bindings)?;
        let mut document = self.clone();
        // Stable sort preserves author order for simultaneous events in both directions.
        document.events.sort_by(|a, b| {
            if a.time == b.time {
                std::cmp::Ordering::Equal
            } else {
                a.time.total_cmp(&b.time)
            }
        });
        let clip = Clip::new(
            self.duration,
            bindings,
            channels.into_values().collect(),
            vec![],
        )?;
        Ok(CompiledTimeline {
            document,
            clip,
            bindings,
        })
    }
    fn check_cuts_and_markers(&self, bindings: usize) -> Result<()> {
        ensure!(
            self.camera_cuts.iter().all(|c| c.time.is_finite()
                && (0. ..=self.duration).contains(&c.time)
                && c.binding < bindings)
                && self.camera_cuts.windows(2).all(|p| p[0].time < p[1].time),
            "camera cuts must have increasing in-range times and valid bindings"
        );
        ensure!(
            self.events.iter().all(|e| e.time.is_finite()
                && (0. ..=self.duration).contains(&e.time)
                && !e.id.is_empty()
                && e.id.len() <= 128
                && !e.id.chars().any(char::is_control)),
            "invalid timeline marker"
        );
        Ok(())
    }
}
/// Validates one track's keys and stores its channel on the binding's clip track.
fn bind_track(
    track: &Track,
    pose: &mut engine_animation::Track,
    duration: f32,
    total: &mut usize,
) -> Result<()> {
    match track {
        Track::Translation { channel, .. } => {
            keys(channel, duration, total)?;
            ensure!(
                channel.keys.iter().all(|k| k
                    .value
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= 1_000_000_000.)),
                "translation key outside finite world limits"
            );
            pose.translation = Some(vector(channel)?);
        }
        Track::Scale { channel, .. } => {
            keys(channel, duration, total)?;
            ensure!(
                channel.keys.iter().all(|k| k
                    .value
                    .iter()
                    .all(|v| v.is_finite() && *v > 1e-6 && *v <= 1_000_000.)),
                "scale keys must be positive finite values"
            );
            pose.scale = Some(vector(channel)?);
        }
        Track::Rotation { channel, .. } => {
            keys(channel, duration, total)?;
            pose.rotation = Some(RotationTrack::new(
                channel.keys.iter().map(|k| k.time).collect(),
                channel
                    .keys
                    .iter()
                    .map(|k| Quat::from_array(k.value))
                    .collect(),
                channel.sampling.into(),
            )?);
        }
        Track::CameraFov { channel, .. } => {
            keys(channel, duration, total)?;
            ensure!(
                channel.keys.iter().all(|k| k.value.is_finite()
                    && k.value > 0.01
                    && k.value < std::f32::consts::PI - 0.01),
                "invalid perspective FOV key"
            );
        }
    }
    Ok(())
}
impl CompiledTimeline {
    /// The validated document, markers sorted by time.
    #[must_use]
    pub fn document(&self) -> &Timeline {
        &self.document
    }
    /// Length in seconds.
    #[must_use]
    pub fn duration(&self) -> f64 {
        f64::from(self.document.duration)
    }
    /// Number of host bindings the timeline was compiled for.
    #[must_use]
    pub fn bindings(&self) -> usize {
        self.bindings
    }
    /// Samples every track at `time`, in track order.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`](crate::Error::Invalid) when `time` is outside `0..=duration`,
    /// and [`Error::Animation`](crate::Error::Animation) when the clip sample fails.
    pub fn sample(&self, time: f64) -> Result<Vec<Sample>> {
        ensure!(
            time.is_finite() && time >= 0. && time <= self.duration(),
            "invalid timeline sample position"
        );
        let time = time as f32;
        let poses = self
            .clip
            .sample(time, false, &vec![LocalPose::default(); self.bindings])?;
        self.document
            .tracks
            .iter()
            .map(|track| {
                let (binding, property) = track.target();
                let pose = &poses[binding];
                let value = match track {
                    Track::Translation { .. } => Value::Vector(pose.translation.to_array()),
                    Track::Rotation { .. } => Value::Rotation(pose.rotation.to_array()),
                    Track::Scale { .. } => Value::Vector(pose.scale.to_array()),
                    Track::CameraFov { channel, .. } => Value::Scalar(scalar(channel, time)),
                };
                Ok(Sample {
                    binding,
                    property,
                    value,
                })
            })
            .collect()
    }
    /// The camera binding active at `time`, if a cut precedes it. Cuts are sampled
    /// state, so reverse playback and silent seeks select correctly.
    #[must_use]
    pub fn camera_at(&self, time: f64) -> Option<usize> {
        self.document
            .camera_cuts
            .iter()
            .rev()
            .find(|c| f64::from(c.time) <= time)
            .map(|c| c.binding)
    }
}
fn scalar(channel: &Channel<f32>, time: f32) -> f32 {
    let after = channel.keys.partition_point(|k| k.time <= time);
    let before = after.saturating_sub(1);
    let a = &channel.keys[before];
    if after == 0 || after == channel.keys.len() || channel.sampling == Sampling::Step {
        return a.value;
    }
    let b = &channel.keys[after];
    a.value + (b.value - a.value) * ((time - a.time) / (b.time - a.time))
}

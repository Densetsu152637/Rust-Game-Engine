use super::*;
use std::time::{Duration, Instant};

fn voice(n: u64) -> VoiceHandle {
    VoiceHandle(n)
}

#[test]
fn publish_then_poll_adopts_the_frame() {
    let (mut publisher, mut consumer) = channel();
    assert!(!consumer.poll());
    let sequence = publisher
        .publish(|frame| {
            frame.voices.push(VoicePropagation::new(voice(7)));
            frame.reverb.enabled = true;
            Ok(())
        })
        .unwrap();
    assert_eq!(sequence, 1);
    assert!(consumer.poll());
    assert_eq!(consumer.active().sequence, 1);
    assert_eq!(consumer.active().voices[0].voice, voice(7));
    assert!(consumer.active().reverb.enabled);
    assert!(!consumer.poll(), "no news means no change");
    let stats = publisher.stats();
    assert_eq!((stats.published, stats.consumed), (1, 1));
}

#[test]
fn latest_wins_and_previous_frame_is_kept_for_fading() {
    let (mut publisher, mut consumer) = channel();
    for n in 1..=3u64 {
        publisher
            .publish(|frame| {
                frame.voices.push(VoicePropagation::new(voice(n)));
                Ok(())
            })
            .unwrap();
    }
    assert!(consumer.poll());
    assert_eq!(consumer.active().sequence, 3);
    assert_eq!(consumer.active().voices.len(), 1);
    assert_eq!(consumer.active().voices[0].voice, voice(3));
    publisher.publish(|_| Ok(())).unwrap();
    assert!(consumer.poll());
    assert_eq!(consumer.active().sequence, 4);
    assert_eq!(consumer.fading().sequence, 3);
    assert_eq!(publisher.stats().consumed, 2);
}

#[test]
fn staging_is_cleared_between_publishes() {
    let (mut publisher, mut consumer) = channel();
    publisher
        .publish(|frame| {
            frame.voices.push(VoicePropagation::new(voice(1)));
            frame.reverb.enabled = true;
            Ok(())
        })
        .unwrap();
    publisher
        .publish(|frame| {
            assert!(frame.voices.is_empty() && !frame.reverb.enabled);
            Ok(())
        })
        .unwrap();
    consumer.poll();
    assert!(consumer.active().voices.is_empty());
}

#[test]
fn failed_fill_and_invalid_frames_publish_nothing() {
    let (mut publisher, mut consumer) = channel();
    let err = publisher
        .publish(|_| Err(AudioError::new("test.fill", "boom")))
        .unwrap_err();
    assert_eq!(err.code(), "test.fill");
    let unsorted = publisher.publish(|frame| {
        frame.voices.push(VoicePropagation::new(voice(2)));
        frame.voices.push(VoicePropagation::new(voice(1)));
        Ok(())
    });
    assert_eq!(unsorted.unwrap_err().code(), "audio.acoustic.invalid");
    let too_many_taps = publisher.publish(|frame| {
        let mut v = VoicePropagation::new(voice(1));
        v.tap_count = (MAX_REFLECTION_TAPS + 1) as u8;
        frame.voices.push(v);
        Ok(())
    });
    assert_eq!(too_many_taps.unwrap_err().code(), "audio.acoustic.invalid");
    assert!(!consumer.poll());
    assert_eq!(publisher.stats().published, 0);
}

#[test]
fn reset_to_dry_clears_voices_and_reverb() {
    let (mut publisher, mut consumer) = channel();
    publisher
        .publish(|frame| {
            frame.voices.push(VoicePropagation::new(voice(1)));
            frame.reverb.enabled = true;
            Ok(())
        })
        .unwrap();
    consumer.poll();
    assert_eq!(publisher.reset_to_dry().unwrap(), 2);
    consumer.poll();
    assert!(consumer.active().voices.is_empty());
    assert_eq!(consumer.active().reverb, ReverbParams::default());
}

#[test]
fn stalled_writer_never_blocks_the_consumer() {
    let (mut publisher, mut consumer) = channel();
    publisher.publish(|_| Ok(())).unwrap();
    let started = Instant::now();
    let (adopted, polls) = publisher
        .stall_for_test(|| {
            let mut adopted = false;
            for _ in 0..200 {
                adopted |= consumer.poll();
            }
            (adopted, 200u64)
        })
        .unwrap();
    assert!(!adopted);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(publisher.stats().audio_try_lock_misses, polls);
    assert_eq!(
        consumer.active().sequence,
        0,
        "stale parameters stay in force"
    );
    assert!(consumer.poll(), "adopts once the lock is free");
    assert_eq!(consumer.active().sequence, 1);
}

#[test]
fn publisher_and_consumer_work_across_threads() {
    let (mut publisher, mut consumer) = channel();
    let writer = std::thread::spawn(move || {
        for _ in 0..500 {
            publisher.publish(|_| Ok(())).unwrap();
        }
        publisher
    });
    let mut last = 0;
    while last < 500 {
        if consumer.poll() {
            assert!(consumer.active().sequence > last, "sequence is monotonic");
            last = consumer.active().sequence;
        }
        std::thread::yield_now();
    }
    let publisher = writer.join().unwrap();
    assert_eq!(publisher.stats().published, 500);
}

#[test]
fn defaults_validate_and_bad_values_are_rejected() {
    VoiceAcoustics::default().validate().unwrap();
    MixerEnvironment::default().validate().unwrap();
    for bad in [
        VoiceAcoustics {
            doppler: 5.0,
            ..Default::default()
        },
        VoiceAcoustics {
            max_delay_s: 0.0,
            ..Default::default()
        },
        VoiceAcoustics {
            metres_per_unit: f32::NAN,
            ..Default::default()
        },
        VoiceAcoustics {
            reverb_send: 1.5,
            ..Default::default()
        },
    ] {
        assert_eq!(bad.validate().unwrap_err().code(), "audio.play.invalid");
    }
    let env = MixerEnvironment {
        speed_of_sound: 100.0,
        ..Default::default()
    };
    assert_eq!(
        env.validate().unwrap_err().code(),
        "audio.environment.invalid"
    );
}

#[test]
fn kernel_preparation_validates_and_fingerprints() {
    let ir = StereoImpulseResponse {
        sample_rate: 48_000,
        left: vec![1.0],
        right: vec![1.0],
    };
    let a = ConvolutionKernel::prepare(&ir, 48_000).unwrap();
    assert_eq!(a.sample_rate(), 48_000);
    assert_eq!(a.fingerprint(), a.clone().fingerprint());
    let other = StereoImpulseResponse {
        left: vec![0.5],
        ..ir.clone()
    };
    assert_ne!(
        ConvolutionKernel::prepare(&other, 48_000)
            .unwrap()
            .fingerprint(),
        a.fingerprint()
    );
    let bad = StereoImpulseResponse {
        left: vec![f32::NAN],
        ..ir
    };
    assert_eq!(
        ConvolutionKernel::prepare(&bad, 48_000).unwrap_err().code(),
        "audio.kernel.invalid"
    );
}

#[test]
fn dropping_the_publisher_goes_dry_and_frees_the_slot() {
    let (mut publisher, mut consumer) = channel();
    publisher
        .publish(|frame| {
            frame.reverb.enabled = true;
            Ok(())
        })
        .unwrap();
    consumer.poll();
    assert!(consumer.writer_alive());
    drop(publisher);
    assert!(!consumer.writer_alive());
    assert!(consumer.poll());
    assert!(!consumer.active().reverb.enabled);
}

use super::*;
use cpal::ErrorKind;

fn headphones() -> AudioOutput {
    AudioOutput {
        id: cpal::DeviceId::new(cpal::ALL_HOSTS[0], "headphones"),
        name: "Headphones".into(),
    }
}

#[test]
fn default_and_failed_switch_leave_the_original_callback_in_charge() {
    let engine = AudioEngine::offline(AudioConfig::default()).unwrap();
    let mut live = None;
    Route::replace(&mut live, &engine, None, |target, state| {
        assert!(target.is_none());
        assert!(!state.active());
        Ok(())
    })
    .unwrap();
    let original = live.as_ref().unwrap().state.clone();
    let target = headphones();
    let failed = Route::replace(&mut live, &engine, Some(&target), |requested, _| {
        assert_eq!(requested, Some(&target));
        Err(device::unavailable("busy"))
    });
    assert_eq!(failed.unwrap_err().code(), "audio.device.unavailable");
    assert!(original.active());
    assert!(live.as_ref().unwrap().output.is_none());

    let failed = Route::replace(&mut live, &engine, Some(&target), |_, state| {
        assert!(!state.fatal(ErrorKind::DeviceNotAvailable));
        Ok(())
    });
    assert!(failed.is_err());
    assert!(original.active());
    assert!(!original.fatal(ErrorKind::DeviceChanged));
    assert!(original.active());
}

#[test]
fn removed_output_retries_default_and_ignores_retired_callback_errors() {
    let engine = AudioEngine::offline(AudioConfig::default()).unwrap();
    let mut live = None;
    let target = headphones();
    Route::replace(&mut live, &engine, Some(&target), |_, _| Ok(())).unwrap();
    let original = live.as_ref().unwrap().state.clone();
    assert_eq!(live.as_ref().unwrap().output.as_ref(), Some(&target));
    assert!(!Route::recover(&mut live, &engine, |_, _| panic!()).unwrap());
    assert!(!original.fatal(ErrorKind::DeviceNotAvailable));
    assert!(!original.active());
    let failed = Route::recover(&mut live, &engine, |_, _| {
        Err(device::unavailable("no default"))
    });
    assert!(failed.is_err());
    let recovered = Route::recover(&mut live, &engine, |target, _| {
        assert!(target.is_none());
        Ok(())
    });
    assert!(recovered.unwrap());
    assert!(!original.fatal(ErrorKind::DeviceBusy));
    let current = live.unwrap();
    assert!(current.output.is_none());
    assert!(current.active());
    assert!(current.state.fatal(ErrorKind::DeviceBusy));
}

#[test]
fn invalidated_default_reopens_on_the_replacement_device() {
    let engine = AudioEngine::offline(AudioConfig::default()).unwrap();
    let mut live = None;
    Route::replace(&mut live, &engine, None, |_, _| Ok("original")).unwrap();
    let original = live.as_ref().unwrap().state.clone();
    assert!(original.active());
    assert!(!original.fatal(ErrorKind::StreamInvalidated));
    assert!(!original.active());

    let recovered = Route::recover(&mut live, &engine, |target, _| {
        assert!(target.is_none());
        Ok("replacement")
    });
    assert!(recovered.unwrap());
    let current = live.unwrap();
    assert_eq!(current._stream, "replacement");
    assert!(current.active());
    assert!(!original.active());
}

#[test]
fn offline_engine_cannot_open_a_device_by_switching() {
    let mut engine = AudioEngine::offline(AudioConfig::default()).unwrap();
    assert!(engine.select_output(None).is_err());
    assert!(!engine.recover_output().unwrap());
    engine.mix(&mut [0.0; 2]).unwrap();
}

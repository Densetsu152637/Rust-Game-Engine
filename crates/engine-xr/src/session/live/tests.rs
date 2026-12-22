use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn right_eye_failure_drops_left_eye_and_retry_builds_a_complete_pair() {
    struct EyeResource(Arc<AtomicUsize>);
    impl Drop for EyeResource {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(AtomicUsize::new(0));
    let mut published = Vec::new();
    for attempt in 0..2 {
        let built = build_stereo(|eye| {
            if attempt == 0 && eye == Eye::Right {
                return Err("right-eye import failed");
            }
            Ok(EyeResource(dropped.clone()))
        });
        match built {
            Ok(pair) => published = Vec::from(pair),
            Err(_) => {
                assert!(published.is_empty());
                assert_eq!(dropped.load(Ordering::SeqCst), 1);
            }
        }
    }
    assert_eq!(published.len(), 2);
    // A right-eye mirror can now always index the complete pair.
    let _right = &published[Eye::Right.index()];
    drop(published);
    assert_eq!(dropped.load(Ordering::SeqCst), 3);
}

fn active_snapshot() -> (XrControllerState, XrTracking) {
    let pose = XrPose {
        tracked: true,
        position: [1.0; 3],
        ..Default::default()
    };
    (
        XrControllerState {
            connected: true,
            left: XrHandControls {
                trigger: 1.0,
                menu: true,
                ..Default::default()
            },
            right: XrHandControls {
                grip: 1.0,
                thumbstick: [0.5; 2],
                ..Default::default()
            },
        },
        XrTracking {
            head: pose,
            left: engine_project::xr::XrHandPose {
                grip: pose,
                aim: pose,
            },
            right: engine_project::xr::XrHandPose {
                grip: pose,
                aim: pose,
            },
            predicted_display_time_ns: 123,
            frame: 7,
        },
    )
}

#[test]
fn focus_loss_stop_exit_and_loss_invalidate_controls_and_all_poses_without_a_frame() {
    for next in [
        xr::SessionState::VISIBLE,
        xr::SessionState::SYNCHRONIZED,
        xr::SessionState::STOPPING,
        xr::SessionState::EXITING,
        xr::SessionState::LOSS_PENDING,
    ] {
        let mut lifecycle = SessionLifecycle::default();
        lifecycle.on_state_changed(xr::SessionState::READY);
        lifecycle.began();
        lifecycle.on_state_changed(xr::SessionState::FOCUSED);
        let (mut controls, mut tracking) = active_snapshot();
        clear_inactive_input(&lifecycle, &mut controls, &mut tracking);
        assert!(controls.connected && tracking.head.tracked);
        lifecycle.on_state_changed(next);
        clear_inactive_input(&lifecycle, &mut controls, &mut tracking);
        assert_eq!(controls, XrControllerState::default(), "{next:?}");
        assert_eq!(
            tracking,
            XrTracking {
                frame: 7,
                ..Default::default()
            },
            "{next:?}"
        );
    }
}

#[test]
fn image_ownership_failures_are_terminal_and_successful_steps_remain_running() {
    for operation in [
        "xrAcquireSwapchainImage",
        "xrWaitSwapchainImage",
        "xrReleaseSwapchainImage",
        "image lock",
    ] {
        let mut lifecycle = SessionLifecycle::default();
        lifecycle.began();
        lifecycle.on_state_changed(xr::SessionState::FOCUSED);
        let (mut controls, mut tracking) = active_snapshot();
        let failure = if operation == "image lock" {
            XrError::Render("XR swapchain lock poisoned".into())
        } else {
            XrError::Runtime {
                operation,
                result: sys::Result::ERROR_RUNTIME_FAILURE,
            }
        };
        let result = guard_image_ownership::<()>(
            Err(failure.clone()),
            &mut lifecycle,
            &mut controls,
            &mut tracking,
        );
        assert_eq!(result, Err(failure));
        assert!(lifecycle.is_finished());
        assert!(
            !lifecycle.frame_loop_active(),
            "a later frame must return before acquire/wait"
        );
        assert!(
            lifecycle
                .lost_reason()
                .unwrap()
                .contains("recreate the session")
        );
        assert_eq!(controls, XrControllerState::default());
        assert_eq!(
            tracking,
            XrTracking {
                frame: 7,
                ..Default::default()
            }
        );
    }
    let mut lifecycle = SessionLifecycle::default();
    lifecycle.began();
    lifecycle.on_state_changed(xr::SessionState::FOCUSED);
    let (mut controls, mut tracking) = active_snapshot();
    // Successful release steps do not change the running lifecycle.
    guard_image_ownership(Ok(()), &mut lifecycle, &mut controls, &mut tracking).unwrap();
    assert!(lifecycle.frame_loop_active());
    assert!(controls.connected && tracking.head.tracked);
}

#[test]
fn instance_loss_and_runtime_loss_invalidate_a_focused_snapshot() {
    for instance_event in [false, true] {
        let mut lifecycle = SessionLifecycle::default();
        lifecycle.began();
        lifecycle.on_state_changed(xr::SessionState::FOCUSED);
        let (mut controls, mut tracking) = active_snapshot();
        if instance_event {
            lifecycle.on_instance_loss_pending();
        } else {
            lifecycle.on_lost("xrWaitFrame returned XR_ERROR_SESSION_LOST");
        }
        clear_inactive_input(&lifecycle, &mut controls, &mut tracking);
        assert_eq!(controls, XrControllerState::default());
        assert_eq!(
            tracking,
            XrTracking {
                frame: 7,
                ..Default::default()
            }
        );
    }
}

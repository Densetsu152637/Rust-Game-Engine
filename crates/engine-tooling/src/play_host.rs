//! The native editor supplies an isolated Project clone. Compilation runs off the
//! UI thread; the source project is never saved as a side effect of Play. Unsaved
//! scene edits reach the game through a generated scene snapshot, and editor play
//! uses a private user-data directory inside the generation, never player saves.
use crate::{
    cli::{compile_request_with, compiler_diagnostic},
    compiler::{BuildFailure, RunningGeneration},
};
use anyhow::anyhow;
use engine_core::{Error, Result};
use engine_editor::{PlayHost, PlayStatus};
use engine_project::Project;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

#[cfg(feature = "lightmap")]
mod lightmap;

/// Builds the edited project natively and runs it for the editor. With the feature `lightmap` it
/// also bakes the lightmaps of the project.
///
/// ```
/// use engine_editor::PlayHost;
/// use engine_tooling::play_host::{NativePlayHost, PlayMode};
///
/// let mut host = NativePlayHost::with_mode(PlayMode::Headless);
/// // Nothing has been started, so there is no replacement to cancel.
/// assert!(host.cancel_reload().is_err());
/// ```
pub struct NativePlayHost {
    cancel: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<anyhow::Result<RunningGeneration>>>,
    active: Option<RunningGeneration>,
    mode: PlayMode,
    target_dir: Option<PathBuf>,
    reloading: bool,
    terminal: Option<PlayStatus>,
    #[cfg(feature = "lightmap")]
    lightmaps: lightmap::LightmapTask,
}
/// Whether editor play opens a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayMode {
    /// Run with a window.
    Visible,
    /// Run without a window.
    Headless,
}
impl Default for NativePlayHost {
    fn default() -> Self {
        Self::new()
    }
}
impl NativePlayHost {
    /// A visible host; `ENGINE_NATIVE_TARGET_DIR` selects a shared Cargo target
    /// directory.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            worker: None,
            active: None,
            mode: PlayMode::Visible,
            target_dir: std::env::var_os("ENGINE_NATIVE_TARGET_DIR").map(PathBuf::from),
            reloading: false,
            terminal: None,
            #[cfg(feature = "lightmap")]
            lightmaps: lightmap::LightmapTask::default(),
        }
    }
    /// As [`Self::new`] with the given mode.
    #[must_use]
    pub fn with_mode(mode: PlayMode) -> Self {
        let mut result = Self::new();
        result.mode = mode;
        result
    }
    /// Shares Cargo dependency output between projects (see `CompileRequest`).
    #[must_use]
    pub fn with_target_dir(mut self, target_dir: impl Into<PathBuf>) -> Self {
        self.target_dir = Some(target_dir.into());
        self
    }
    fn prepare(&mut self, project: Project) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let mode = self.mode;
        let target_dir = self.target_dir.clone();
        self.worker = Some(thread::spawn(move || {
            let (mut compiler, request) = compile_request_with(&project, target_dir)?;
            let artifact = compiler.compile(&request, &cancel)?;
            if cancel.load(Ordering::Acquire) {
                return Err(anyhow!(CANCELLED));
            }
            let snapshot = artifact.directory.join("editor-scene.json");
            std::fs::write(&snapshot, serde_json::to_vec(&project.scene)?)?;
            let mut arguments = vec![
                project.manifest.into_os_string(),
                "--ticks".into(),
                "1000000".into(),
                "--scene-override".into(),
                snapshot.into_os_string(),
                "--user-data".into(),
                artifact.directory.join("editor-user-data").into_os_string(),
            ];
            if mode == PlayMode::Headless {
                arguments.push("--headless".into());
            }
            RunningGeneration::prepare(artifact, &arguments, &cancel).map_err(Into::into)
        }));
    }

    /// Join and discard the pending candidate without ever starting gameplay.
    fn discard_candidate(&mut self) -> Result<()> {
        self.cancel.store(true, Ordering::Release);
        self.reloading = false;
        if let Some(worker) = self.worker.take() {
            // Dropping either a prepared generation or an error leaves the old
            // active generation alone. Even a panic cannot leak a prepared child.
            drop(
                worker
                    .join()
                    .map_err(|_| Error::msg("Editor compiler worker panicked"))?,
            );
        }
        Ok(())
    }

    fn stopped(&mut self, success: bool, message: String) -> PlayStatus {
        let status = PlayStatus::Stopped { success, message };
        self.terminal = Some(status.clone());
        status
    }

    fn candidate_failed(&mut self, error: anyhow::Error) -> PlayStatus {
        self.reloading = false;
        let message = describe(&error);
        if self.active.is_some() {
            PlayStatus::ReloadFailed {
                message: format!("Reload rejected; previous game continues: {message}"),
            }
        } else {
            let (previous_success, message) = match &self.terminal {
                Some(PlayStatus::Stopped {
                    success,
                    message: previous,
                }) => (*success, format!("{previous}; replacement: {message}")),
                _ => (true, message),
            };
            self.stopped(previous_success && is_cancellation(&error), message)
        }
    }

    fn activate(&mut self, mut candidate: RunningGeneration) -> PlayStatus {
        self.reloading = false;
        // Readiness was observed in the worker. A candidate may have exited
        // while waiting for the editor to poll; reject a known-dead candidate
        // before old-game teardown. It can still fail after this check.
        match candidate.try_wait() {
            Ok(None) => {}
            Ok(Some(exit)) => {
                return self.candidate_failed(anyhow!(
                    "Candidate exited after readiness before activation (exit {:?}); replacement not activated", exit.code
                ));
            }
            Err(error) => return self.candidate_failed(error.into()),
        }
        if let Some(mut old) = self.active.take() {
            let teardown = old.stop();
            match teardown {
                Ok(exit) if exit.success && !exit.forced => {}
                result => {
                    // Once teardown begins there is no rollback/state transfer.
                    // Drop owns final cleanup, and candidate never receives start.
                    let message = match result {
                        Ok(exit) => format!(
                            "Previous game teardown failed (exit {:?}, forced {}); candidate not started",
                            exit.code, exit.forced
                        ),
                        Err(error) => {
                            format!("Previous game teardown failed; candidate not started: {error}")
                        }
                    };
                    return self.stopped(false, message);
                }
            }
        }
        if let Err(error) = candidate.start() {
            return self.stopped(
                false,
                format!("Candidate activation failed; no game remains active: {error}"),
            );
        }
        self.active = Some(candidate);
        self.terminal = None;
        PlayStatus::Running
    }
}

/// Human-readable build failure for the editor log, led by compiler errors.
fn describe(error: &anyhow::Error) -> String {
    let Some(build) = error.downcast_ref::<BuildFailure>() else {
        return format!("{error:#}");
    };
    let mut message = build.to_string();
    for diagnostic in build.diagnostics.iter().filter(|d| d["level"] == "error") {
        let normalized = compiler_diagnostic(diagnostic);
        message.push_str(&format!(
            "\n{} {}:{} {}",
            normalized["code"].as_str().unwrap_or_default(),
            normalized["file"].as_str().unwrap_or_default(),
            normalized["path"].as_str().unwrap_or_default(),
            normalized["message"].as_str().unwrap_or_default()
        ));
    }
    message
}

fn is_cancellation(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<BuildFailure>()
        .is_some_and(|e| e.cancelled)
        || error.to_string() == CANCELLED
}
const CANCELLED: &str = "Editor play cancelled";

impl PlayHost for NativePlayHost {
    fn start(&mut self, project: Project) -> Result<()> {
        if self.worker.is_some() || self.active.is_some() {
            Err(Error::msg("Play is already active"))?;
        }
        self.reloading = false;
        self.terminal = None;
        self.prepare(project);
        Ok(())
    }
    fn reload(&mut self, project: Project) -> Result<()> {
        if self.active.is_none() {
            Err(Error::msg("No running game to reload"))?;
        }
        if self.worker.is_some() {
            Err(Error::msg("A replacement is already being prepared"))?;
        }
        self.reloading = true;
        self.prepare(project);
        Ok(())
    }
    fn cancel_reload(&mut self) -> Result<()> {
        if !self.reloading {
            Err(Error::msg("No replacement is being prepared"))?;
        }
        self.discard_candidate()
    }
    fn stop(&mut self) -> Result<()> {
        // Always release active even if joining the candidate reports a panic.
        let candidate_result = self.discard_candidate();
        let had_active = self.active.is_some();
        let active_result = if let Some(mut running) = self.active.take() {
            running
                .stop()
                .map_err(Into::into)
                .and_then(|exit| -> Result<()> {
                    if exit.forced {
                        Err(Error::msg(
                            "Editor play exceeded its graceful shutdown deadline",
                        ))?;
                    }
                    if !exit.success {
                        Err(Error::msg(format!(
                            "Editor play shutdown failed with {:?}",
                            exit.code
                        )))?;
                    }
                    Ok(())
                })
        } else {
            Ok(())
        };
        let result = candidate_result.and(active_result);
        if let Err(error) = &result {
            self.stopped(false, format!("{error:#}"));
        } else if had_active || self.terminal.is_none() {
            self.stopped(true, "Stopped".into());
        }
        result
    }
    fn poll(&mut self) -> Result<PlayStatus> {
        // Observe the old game even while compiling. If it exits, the explicitly
        // requested candidate may still complete, but failures cannot claim the
        // previous game is still running.
        if let Some(running) = self.active.as_mut()
            && let Some(exit) = running.try_wait()?
        {
            self.active.take();
            self.stopped(
                exit.success,
                format!("Native game exited with {:?}", exit.code),
            );
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return Ok(if self.reloading && self.active.is_some() {
                PlayStatus::Reloading
            } else {
                PlayStatus::Compiling
            });
        }
        if let Some(worker) = self.worker.take() {
            let candidate = worker
                .join()
                .unwrap_or_else(|_| Err(anyhow!("Editor compiler worker panicked")));
            return Ok(match candidate {
                Ok(candidate) if self.cancel.load(Ordering::Acquire) => {
                    drop(candidate);
                    self.candidate_failed(anyhow!(CANCELLED))
                }
                Ok(candidate) => self.activate(candidate),
                Err(error) => self.candidate_failed(error),
            });
        }
        if self.active.is_some() {
            return Ok(PlayStatus::Running);
        }
        Ok(self.terminal.clone().unwrap_or(PlayStatus::Stopped {
            success: true,
            message: "Stopped".into(),
        }))
    }
    // Without the feature the defaults of the trait say that there is no baker.
    #[cfg(feature = "lightmap")]
    fn offers_lightmaps(&self) -> bool {
        true
    }
    #[cfg(feature = "lightmap")]
    fn start_lightmaps(&mut self, request: engine_editor::LightmapRequest) -> Result<()> {
        self.lightmaps.start(request)
    }
    #[cfg(feature = "lightmap")]
    fn poll_lightmaps(&mut self) -> Result<engine_editor::LightmapStatus> {
        Ok(self.lightmaps.poll())
    }
    #[cfg(feature = "lightmap")]
    fn cancel_lightmaps(&mut self) -> Result<()> {
        self.lightmaps.cancel()
    }
}
impl Drop for NativePlayHost {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
#[path = "play_host_tests.rs"]
mod tests;

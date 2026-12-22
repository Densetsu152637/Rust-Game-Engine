//! Running generations and hot-replacement between them.

use super::native::NativeCompiler;
use super::process::*;
use super::{
    BuildArtifact, BuildFailure, CompileRequest, GENERATION_SEQUENCE, cancelled, failure, io_error,
};
use process_wrap::std::ChildWrapper;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// How long a running generation gets to finish its own cooperative shutdown
/// (game `on_destroy` hooks, saves, device teardown) after the stop request before
/// it is force-killed. Forcing a live game loses state and fails an editor reload,
/// so the deadline must tolerate a loaded machine (a debug build under concurrent
/// compilation measurably needs more than 2 seconds); an exiting game returns at
/// once, so only a hung one waits it out.
pub const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Owns and reaps a child process. Dropping it cancels a still-running child.
#[must_use]
pub struct RunningGeneration {
    /// The build this process runs.
    pub artifact: BuildArtifact,
    child: Box<dyn ChildWrapper>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    ready_file: PathBuf,
    stop_file: PathBuf,
    started: bool,
}

/// How a generation process ended.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenerationExit {
    /// The process reported success.
    pub success: bool,
    /// The exit code, when it has one.
    pub code: Option<i32>,
    /// The exit followed a stop request or a forced stop.
    pub cancelled: bool,
    /// The process tree was killed.
    pub forced: bool,
}

impl RunningGeneration {
    /// Prepares a generation and starts its gameplay.
    ///
    /// # Errors
    ///
    /// Returns the failures of [`Self::prepare`] and [`Self::start`].
    pub fn spawn(artifact: BuildArtifact, arguments: &[OsString]) -> Result<Self, BuildFailure> {
        let mut running = Self::prepare(artifact, arguments, &AtomicBool::new(false))?;
        running.start()?;
        Ok(running)
    }

    /// Start the executable behind its readiness barrier. No gameplay runs until
    /// `start` is called, so preparation cannot claim save/window ownership.
    ///
    /// # Errors
    ///
    /// Returns the failures of [`Self::prepare_with_output`].
    pub fn prepare(
        artifact: BuildArtifact,
        arguments: &[OsString],
        cancel: &AtomicBool,
    ) -> Result<Self, BuildFailure> {
        Self::prepare_with_output(artifact, arguments, cancel, false)
    }

    /// As [`Self::prepare`]; `capture_stdout` pipes the generation's standard
    /// output for [`Self::take_stdout`] instead of inheriting the caller's.
    ///
    /// # Errors
    ///
    /// Returns a failure when the process cannot be spawned or observed, when `cancel`
    /// is raised (`compiler.cancelled`), when it exits before readiness
    /// (`process.ready`) or when it is not ready within 5 seconds
    /// (`process.ready_timeout`).
    pub fn prepare_with_output(
        artifact: BuildArtifact,
        arguments: &[OsString],
        cancel: &AtomicBool,
        capture_stdout: bool,
    ) -> Result<Self, BuildFailure> {
        let control = format!(
            "control-{}",
            GENERATION_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let ready_file = artifact.directory.join(format!("{control}.ready"));
        let stop_file = artifact.directory.join(format!("{control}.stop"));
        let mut command =
            generation_command(&artifact.executable, arguments, &ready_file, &stop_file);
        if capture_stdout {
            command.stdout(Stdio::piped());
        }
        let mut child = spawn_owned(command)?;
        let stdin = child.stdin().take();
        let stdout = child.stdout().take();
        let mut result = Self {
            artifact,
            child,
            stdin,
            stdout,
            ready_file,
            stop_file,
            started: false,
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(cancelled());
            }
            if let Some(exit) = result.try_wait()? {
                return Err(failure(
                    "process.ready",
                    format!("Generation exited before readiness: {:?}", exit.code),
                ));
            }
            if result.ready_file.is_file() {
                return Ok(result);
            }
            if std::time::Instant::now() >= deadline {
                return Err(failure(
                    "process.ready_timeout",
                    "Generation did not reach its startup barrier",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    /// Releases a prepared generation from its readiness barrier.
    ///
    /// # Errors
    ///
    /// Returns `process.started` when already started, `process.start` when the control
    /// pipe is closed, or `compiler.io` when writing to it fails.
    pub fn start(&mut self) -> Result<(), BuildFailure> {
        if self.started {
            return Err(failure("process.started", "Generation has already started"));
        }
        let mut stdin = self
            .stdin
            .take()
            .ok_or_else(|| failure("process.start", "Generation control pipe is closed"))?;
        stdin
            .write_all(b"start\n")
            .and_then(|()| stdin.flush())
            .map_err(io_error)?;
        self.started = true;
        Ok(())
    }
    /// The piped standard output when prepared with `capture_stdout`.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.stdout.take()
    }
    /// Fault injection for lifecycle tests: retaining this handle keeps the real
    /// prepared child alive while activation exercises a missing control pipe.
    #[cfg(test)]
    pub(crate) fn take_start_pipe_for_test(&mut self) -> Option<ChildStdin> {
        self.stdin.take()
    }
    /// The operating system process ID.
    pub fn id(&self) -> u32 {
        self.child.id()
    }
    /// The exit status, or `None` while the process runs.
    ///
    /// # Errors
    ///
    /// Returns `compiler.io` when the process status cannot be read.
    pub fn try_wait(&mut self) -> Result<Option<GenerationExit>, BuildFailure> {
        self.child.try_wait().map_err(io_error).map(|status| {
            status.map(|s| GenerationExit {
                success: s.success(),
                code: s.code(),
                cancelled: false,
                forced: false,
            })
        })
    }
    /// Stops the generation, waiting [`GRACEFUL_STOP_TIMEOUT`] before killing it.
    ///
    /// # Errors
    ///
    /// Returns the failures of [`Self::stop_with_timeout`].
    pub fn stop(&mut self) -> Result<GenerationExit, BuildFailure> {
        self.stop_with_timeout(GRACEFUL_STOP_TIMEOUT)
    }
    /// Requests a cooperative shutdown of a started generation and kills the process
    /// tree when it does not exit within `timeout`; a generation that was never started
    /// is killed at once.
    ///
    /// # Errors
    ///
    /// Returns a failure when the status cannot be read, the stop request cannot be
    /// written, or the process tree cannot be terminated or reaped.
    pub fn stop_with_timeout(&mut self, timeout: Duration) -> Result<GenerationExit, BuildFailure> {
        if let Some(exit) = self.try_wait()? {
            // End descendants that outlived the leader; its status is known.
            terminate_tree(&mut self.child)?;
            return Ok(exit);
        }
        if self.started {
            fs::write(&self.stop_file, b"stop").map_err(io_error)?;
            let deadline = std::time::Instant::now() + timeout;
            while std::time::Instant::now() < deadline {
                if let Some(mut exit) = self.try_wait()? {
                    exit.cancelled = true;
                    return Ok(exit);
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        terminate_tree(&mut self.child)?;
        let status = reap(&mut self.child)?;
        Ok(GenerationExit {
            success: false,
            code: status.code(),
            cancelled: true,
            forced: true,
        })
    }
    /// Waits for the process to exit, stopping it when `cancel` is raised.
    ///
    /// # Errors
    ///
    /// Returns the failures of [`Self::try_wait`] and [`Self::stop`].
    pub fn wait(&mut self, cancel: &AtomicBool) -> Result<GenerationExit, BuildFailure> {
        loop {
            if cancel.load(Ordering::Acquire) {
                return self.stop();
            }
            if let Some(exit) = self.try_wait()? {
                return Ok(exit);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for RunningGeneration {
    fn drop(&mut self) {
        if self.stop().is_err() {
            let _ = terminate_tree(&mut self.child);
            let _ = reap(&mut self.child);
        }
        let _ = fs::remove_file(&self.ready_file);
        let _ = fs::remove_file(&self.stop_file);
    }
}

/// Candidate compilation/readiness happen before the previous process is stopped.
/// The candidate's gameplay starts only after successful graceful old teardown.
///
/// ```
/// use engine_tooling::compiler::{GenerationManager, NativeCompiler};
///
/// let manager = GenerationManager::new(NativeCompiler::new("cargo", "rustc"));
/// assert!(manager.active.is_none());
/// ```
pub struct GenerationManager {
    /// Builds the candidates and remembers the last good artifact.
    pub compiler: NativeCompiler,
    /// The running generation, if any.
    pub active: Option<RunningGeneration>,
}
impl GenerationManager {
    /// A manager with no active generation.
    #[must_use]
    pub fn new(compiler: NativeCompiler) -> Self {
        Self {
            compiler,
            active: None,
        }
    }
    /// Builds a candidate and replaces the active generation with it.
    ///
    /// # Errors
    ///
    /// Returns the build, readiness, cancellation or activation failure.
    /// `process.teardown` means the previous generation did not shut down cleanly and
    /// the candidate was not activated.
    pub fn rebuild_and_replace(
        &mut self,
        request: &CompileRequest,
        arguments: &[OsString],
        cancel: &AtomicBool,
    ) -> Result<&mut RunningGeneration, BuildFailure> {
        let previous_good = self.compiler.last_good.clone();
        let candidate = self.compiler.compile(request, cancel)?;
        if cancel.load(Ordering::Acquire) {
            self.compiler.last_good = previous_good;
            return Err(cancelled());
        }
        let mut running = match RunningGeneration::prepare(candidate, arguments, cancel) {
            Ok(running) => running,
            Err(error) => {
                self.compiler.last_good = previous_good;
                return Err(error);
            }
        };
        if cancel.load(Ordering::Acquire) {
            self.compiler.last_good = previous_good;
            return Err(cancelled());
        }
        if let Some(old) = self.active.as_mut() {
            match old.stop() {
                Ok(exit) if exit.success && !exit.forced => {}
                Ok(_) => {
                    self.compiler.last_good = previous_good;
                    return Err(failure(
                        "process.teardown",
                        "Previous generation did not shut down cleanly; candidate not activated",
                    ));
                }
                Err(error) => {
                    self.compiler.last_good = previous_good;
                    return Err(error);
                }
            }
        }
        if let Err(error) = running.start() {
            self.compiler.last_good = previous_good;
            return Err(error);
        }
        Ok(self.active.insert(running))
    }
}

/// The command of a generation with its control files. It presents on its main thread, so a
/// crash or a reload has one thread to unwind: the variable is set here because one inherited
/// from the caller would override the generation's own option.
fn generation_command(
    executable: &Path,
    arguments: &[OsString],
    ready_file: &Path,
    stop_file: &Path,
) -> Command {
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .stdin(Stdio::piped())
        .env("ENGINE_GENERATION_READY_FILE", ready_file)
        .env("ENGINE_GENERATION_STOP_FILE", stop_file)
        .env(engine_desktop::PIPELINED_ENV_VAR, "0");
    command
}

#[cfg(test)]
mod lifecycle_regressions {
    use super::super::process::run_compiler;
    use super::*;

    #[test]
    fn a_generation_never_inherits_a_render_thread() {
        let path = Path::new("file");
        let command = generation_command(path, &[], path, path);
        // What the generation will read, whatever this process's own variable says.
        let value = command
            .get_envs()
            .find(|(name, _)| *name == engine_desktop::PIPELINED_ENV_VAR)
            .and_then(|(_, value)| value?.to_str());
        assert!(!engine_desktop::resolve_pipelined(true, value).unwrap());
    }

    #[test]
    fn cancellation_remains_live_after_leader_exits_with_inherited_pipes() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("probe.rs");
        let executable = temp
            .path()
            .join(if cfg!(windows) { "probe.exe" } else { "probe" });
        fs::write(
            &source,
            r#"fn main(){
            if std::env::args().any(|a|a=="--warm"){
                return;
            }
            if std::env::args().any(|a|a=="--child"){
                std::thread::sleep(std::time::Duration::from_secs(60));
            }else{
                std::process::Command::new(std::env::current_exe().unwrap()).arg("--child")
                    .stdin(std::process::Stdio::null()).spawn().unwrap();
            }
        }"#,
        )
        .unwrap();
        let cargo = Path::new(env!("CARGO"));
        let rustc = cargo
            .parent()
            .unwrap()
            .join(if cfg!(windows) { "rustc.exe" } else { "rustc" });
        assert!(
            Command::new(rustc)
                .arg(&source)
                .arg("-o")
                .arg(&executable)
                .status()
                .unwrap()
                .success()
        );
        // The first launch of a freshly linked binary can take seconds on macOS runners while
        // the system assesses it; launch it once so the timed run measures only cancellation.
        assert!(
            Command::new(&executable)
                .arg("--warm")
                .status()
                .unwrap()
                .success()
        );
        let cancel = AtomicBool::new(false);
        let started = std::time::Instant::now();
        let output = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(150));
                cancel.store(true, Ordering::Release);
            });
            run_compiler(Command::new(executable), &cancel).unwrap()
        });
        assert!(output.cancelled);
        // A hang guard well under the descendant's 60 s sleep, not a latency bound.
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
    }
}

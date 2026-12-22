//! Cargo and toolchain invocation for generated workspaces.

use super::native::{NativeCompiler, PreparedGeneration};
use super::process::{CompilerOutput, run_compiler, run_compiler_with_timeout};
use super::{BuildFailure, CompileRequest, failure, io_error};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The x86_64 targets built for the x86-64-v3 baseline (docs/platforms.md). Kept in
/// step with the repository's and the game template's `.cargo/config.toml`.
pub(super) const BASELINE_TRIPLES: [&str; 3] = [
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "x86_64-apple-darwin",
];

/// The `rustflags` value every [`BASELINE_TRIPLES`] target gets, as a TOML array.
pub(super) const BASELINE_RUSTFLAGS: &str = r#"["-C", "target-cpu=x86-64-v3"]"#;

/// `--config` arguments that give each x86_64 target the baseline rustflags. Cargo
/// runs from a neutral directory, so neither the engine's nor the game's
/// `.cargo/config.toml` applies; passing the flags here keeps projects created before
/// the template carried them on the baseline too. Only the entry for the triple being
/// built takes effect. A `RUSTFLAGS` environment variable still replaces them.
pub(super) fn baseline_config_args() -> impl Iterator<Item = String> {
    BASELINE_TRIPLES.into_iter().flat_map(|triple| {
        [
            "--config".to_owned(),
            format!("target.{triple}.rustflags={BASELINE_RUSTFLAGS}"),
        ]
    })
}

impl NativeCompiler {
    pub(super) fn run_cargo(
        &self,
        prepared: &PreparedGeneration,
        request: &CompileRequest,
        subcommand: &str,
        cancel: &AtomicBool,
    ) -> Result<CompilerOutput, BuildFailure> {
        let command = self.generation_command(prepared, request, subcommand)?;
        run_compiler(command, cancel)
    }

    /// The Cargo `build` or `check` command for a prepared generation: the one
    /// command line behind `engine run`, editor play and `engine project package`.
    pub(super) fn generation_command(
        &self,
        prepared: &PreparedGeneration,
        request: &CompileRequest,
        subcommand: &str,
    ) -> Result<Command, BuildFailure> {
        let target_dir = match &request.target_dir {
            Some(directory) => {
                fs::create_dir_all(directory).map_err(io_error)?;
                directory.canonicalize().map_err(io_error)?
            }
            None => prepared.cache.join("target"),
        };
        let mut command = self.cargo_command(&prepared.neutral, request);
        command
            .arg(subcommand)
            .arg("--manifest-path")
            .arg(prepared.directory.join("Cargo.toml"))
            .arg("--message-format=json")
            .arg("--locked")
            .arg("--target-dir")
            .arg(target_dir)
            .args(baseline_config_args());
        if request.offline {
            command.arg("--offline");
        }
        if request.release {
            command.arg("--release");
        }
        if let Some(target) = &request.target {
            command.arg("--target").arg(target);
        }
        Ok(command)
    }

    /// Cargo discovers `.cargo/config*` from its working directory upwards. Using
    /// the selected toolchain's own directory keeps configuration above the game
    /// package, project or generated cache out of the build. Rustup proxies also
    /// resolve their toolchain from this directory rather than from the project.
    pub(super) fn neutral_directory(&self) -> Result<PathBuf, BuildFailure> {
        self.cargo
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .and_then(|parent| parent.canonicalize().ok())
            .or_else(cargo_home)
            .filter(|directory| directory.is_dir())
            .ok_or_else(|| {
                failure(
                    "compiler.toolchain",
                    "Cargo must be an explicit executable path or CARGO_HOME must exist",
                )
            })
    }

    pub(super) fn identity(
        &self,
        neutral: &Path,
        cancel: &AtomicBool,
    ) -> Result<String, BuildFailure> {
        let mut identity = String::new();
        for (program, argument) in [(&self.rustc, "-vV"), (&self.cargo, "--version")] {
            if cancel.load(Ordering::Acquire) {
                return Err(super::cancelled());
            }
            let mut command = Command::new(program);
            command.arg(argument).current_dir(neutral);
            let output = run_compiler_with_timeout(command, cancel, Duration::from_secs(5))?;
            if output.cancelled {
                return Err(super::cancelled());
            }
            if !output.status.success() {
                return Err(failure("compiler.toolchain", &output.stderr));
            }
            identity.push_str(&program.to_string_lossy());
            identity.push_str(&output.stdout);
        }
        Ok(identity)
    }

    pub(super) fn cargo_command(&self, neutral: &Path, request: &CompileRequest) -> Command {
        let mut command = Command::new(&self.cargo);
        command.env("RUSTC", &self.rustc).current_dir(neutral);
        if let Some(target) = &request.target {
            command.env("CARGO_BUILD_TARGET", target);
        }
        command
    }
}

pub(super) fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
        .and_then(|path| path.canonicalize().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(root: &Path) -> PreparedGeneration {
        PreparedGeneration {
            cache: root.join("cache"),
            generation: "g1".into(),
            directory: root.join("cache/g1"),
            binary_name: "runtime-000000000000".into(),
            roots: Vec::new(),
            neutral: root.to_path_buf(),
            identity: String::new(),
            fingerprint: String::new(),
            warnings: Vec::new(),
        }
    }

    fn request(root: &Path) -> CompileRequest {
        CompileRequest {
            engine_root: root.join("engine"),
            project_manifest: root.join("game/project.json"),
            cache_root: root.join("cache"),
            main_source: String::new(),
            features: Vec::new(),
            target: None,
            release: false,
            offline: false,
            target_dir: None,
        }
    }

    fn arguments(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    /// Asserts `--config target.<triple>.rustflags=["-C", "target-cpu=x86-64-v3"]` for
    /// each x86_64 triple, each value directly after its own `--config`.
    fn assert_baseline_configs(arguments: &[String]) {
        for triple in BASELINE_TRIPLES {
            let value = format!(r#"target.{triple}.rustflags=["-C", "target-cpu=x86-64-v3"]"#);
            let position = arguments
                .iter()
                .position(|argument| *argument == value)
                .unwrap_or_else(|| panic!("missing {value} in {arguments:?}"));
            assert_eq!(arguments[position - 1], "--config", "{arguments:?}");
        }
    }

    #[test]
    fn generated_runtime_command_carries_the_baseline_rustflags() {
        let root = tempfile::tempdir().unwrap();
        let compiler = NativeCompiler::new(env!("CARGO"), "rustc");
        let command = compiler
            .generation_command(&prepared(root.path()), &request(root.path()), "build")
            .unwrap();
        let arguments = arguments(&command);
        assert_eq!(arguments[0], "build");
        assert!(!arguments.contains(&"--release".to_owned()));
        assert_baseline_configs(&arguments);
    }

    /// `engine project package` builds a release generation, per Apple slice on macOS.
    #[test]
    fn packaging_command_carries_the_baseline_rustflags() {
        let root = tempfile::tempdir().unwrap();
        let compiler = NativeCompiler::new(env!("CARGO"), "rustc");
        let mut request = request(root.path());
        request.release = true;
        request.target = Some("x86_64-apple-darwin".into());
        let command = compiler
            .generation_command(&prepared(root.path()), &request, "build")
            .unwrap();
        let arguments = arguments(&command);
        assert!(arguments.contains(&"--release".to_owned()));
        let target = arguments.iter().position(|a| a == "--target").unwrap();
        assert_eq!(arguments[target + 1], "x86_64-apple-darwin");
        assert_baseline_configs(&arguments);
    }

    #[test]
    fn baseline_config_values_parse_as_cargo_config_toml() {
        for argument in baseline_config_args().skip(1).step_by(2) {
            let table: toml::Table = argument.parse().unwrap();
            let target = table["target"].as_table().unwrap();
            let (triple, entry) = target.iter().next().unwrap();
            assert!(BASELINE_TRIPLES.contains(&triple.as_str()), "{triple}");
            let flags: Vec<&str> = entry["rustflags"]
                .as_array()
                .unwrap()
                .iter()
                .map(|flag| flag.as_str().unwrap())
                .collect();
            assert_eq!(flags, ["-C", "target-cpu=x86-64-v3"]);
        }
    }

    /// The engine's and the game template's Cargo configs give exactly the
    /// [`BASELINE_TRIPLES`] the same rustflags this compiler passes.
    #[test]
    fn repository_and_template_configs_match_the_compiler_baseline() {
        for (name, text) in [
            (
                ".cargo/config.toml",
                include_str!("../../../../.cargo/config.toml"),
            ),
            (
                "templates/game/.cargo/config.toml",
                include_str!("../../../../templates/game/.cargo/config.toml"),
            ),
        ] {
            let config: toml::Table = text.parse().unwrap();
            let expected = format!("rustflags = {BASELINE_RUSTFLAGS}")
                .parse::<toml::Table>()
                .unwrap()["rustflags"]
                .clone();
            let targets = config["target"].as_table().unwrap();
            let mut with_flags: Vec<&str> = targets
                .iter()
                .filter(|(_, entry)| entry.get("rustflags").is_some())
                .map(|(triple, _)| triple.as_str())
                .collect();
            with_flags.sort_unstable();
            let mut triples = BASELINE_TRIPLES.to_vec();
            triples.sort_unstable();
            assert_eq!(with_flags, triples, "{name}");
            for triple in BASELINE_TRIPLES {
                assert_eq!(targets[triple]["rustflags"], expected, "{name} {triple}");
            }
        }
    }
    #[test]
    fn identity_probe_deadline_reaps_hanging_toolchain_and_descendant() {
        let scratch =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/editor-hotreload");
        fs::create_dir_all(&scratch).unwrap();
        let root = tempfile::tempdir_in(scratch).unwrap();
        let executable = super::super::test_support::build_hanging_probe(root.path());
        let compiler = NativeCompiler::new(env!("CARGO"), &executable);
        let started = std::time::Instant::now();
        let error = compiler
            .identity(root.path(), &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(error.code, "compiler.timeout");
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(executable.with_extension("child").is_file());
        // Returning from the owned output drain proves the descendant's
        // inherited pipes were released as well as the probe leader being reaped.
    }
}

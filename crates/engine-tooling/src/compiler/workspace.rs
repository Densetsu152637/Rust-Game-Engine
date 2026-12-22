//! Generated workspace contents: startup wrapper, manifest and local package roots.

use super::engine_source::GitPatch;
use super::{BuildFailure, failure, io_error};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const STARTUP_WRAPPER: &str = r#"
mod native_entry {
    include!("entry.rs");
    pub fn invoke() { main(); }
}
fn main() {
    engine_cpu::require_cpu_baseline();
    if let Some(ready) = std::env::var_os("ENGINE_GENERATION_READY_FILE") {
        if let Err(error) = std::fs::write(ready, b"ready") { eprintln!("generation readiness: {error}"); std::process::exit(3); }
        let mut start = String::new();
        if std::io::stdin().read_line(&mut start).is_err() || start.trim() != "start" { std::process::exit(3); }
    }
    native_entry::invoke();
}
"#;

/// The generated `main` for an engine checkout. The CPU baseline check is included
/// whenever the checkout has `engine-cpu` (every real engine does), the same
/// condition under which [`generated_manifest`] adds the dependency; minimal test
/// checkouts without it get the wrapper without the call.
pub(super) fn startup_wrapper(engine: &Path) -> std::borrow::Cow<'static, str> {
    if engine.join("crates/engine-cpu/Cargo.toml").is_file() {
        std::borrow::Cow::Borrowed(STARTUP_WRAPPER)
    } else {
        std::borrow::Cow::Owned(STARTUP_WRAPPER.replacen(
            "    engine_cpu::require_cpu_baseline();
",
            "",
            1,
        ))
    }
}

/// Build script of a Steam-variant generation (tooling built with `--features
/// steam`); default generations have none. The runtime links Valve's `steam_api`
/// library dynamically, so a package can only start it from the directory it is
/// staged in: an `$ORIGIN` run path on Linux (beside the runtime) and
/// `@executable_path/../Frameworks` on macOS (inside the `.app`; a plain directory
/// package there finds the library through the dylib's own `@loader_path` install
/// name). Windows finds a DLL beside the executable without help.
pub(super) const STEAM_BUILD_SCRIPT: &str = r#"
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN"),
        Ok("macos") => println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path/../Frameworks"),
        _ => {}
    }
}
"#;

pub(super) fn package_name(manifest: &Path) -> Result<String, BuildFailure> {
    let value: toml::Value = fs::read_to_string(manifest)
        .map_err(io_error)?
        .parse()
        .map_err(|e| failure("compiler.manifest", e))?;
    value
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            failure(
                "compiler.manifest",
                "External gameplay manifest requires [package].name",
            )
        })
}

pub(super) fn generated_manifest(
    package: &str,
    project: &Path,
    engine: &Path,
    features: &[String],
    binary_name: &str,
    patches: &[GitPatch],
) -> Result<String, BuildFailure> {
    let mut dependencies = toml::map::Map::new();
    let mut game = toml::map::Map::new();
    game.insert("package".into(), package.into());
    game.insert("path".into(), project.to_string_lossy().as_ref().into());
    game.insert(
        "features".into(),
        toml::Value::Array(features.iter().cloned().map(toml::Value::String).collect()),
    );
    dependencies.insert("gameplay".into(), toml::Value::Table(game));
    // engine-cpu provides the CPU baseline check that STARTUP_WRAPPER runs first.
    for name in [
        "engine-core",
        "engine-cpu",
        "engine-project",
        "engine-desktop",
        "engine-tooling",
    ] {
        let path = engine.join("crates").join(name);
        if path.join("Cargo.toml").is_file() {
            let mut dependency = toml::map::Map::new();
            dependency.insert("path".into(), path.to_string_lossy().as_ref().into());
            if name == "engine-tooling" {
                // The default features are authoring tools (the lightmap baker) that a
                // game never runs.
                dependency.insert("default-features".into(), false.into());
                if cfg!(feature = "steam") {
                    // A tooling binary built with `steam` produces Steam-variant generations.
                    dependency.insert(
                        "features".into(),
                        toml::Value::Array(vec![toml::Value::String("steam".into())]),
                    );
                }
            }
            dependencies.insert(name.into(), toml::Value::Table(dependency));
        }
    }
    let mut manifest = toml::map::Map::new();
    let mut package = toml::map::Map::new();
    package.insert("name".into(), "engine-runtime-generation".into());
    package.insert("version".into(), "0.0.0".into());
    package.insert("edition".into(), "2024".into());
    manifest.insert("package".into(), toml::Value::Table(package));
    let mut binary = toml::map::Map::new();
    binary.insert("name".into(), binary_name.into());
    binary.insert("path".into(), "src/main.rs".into());
    manifest.insert(
        "bin".into(),
        toml::Value::Array(vec![toml::Value::Table(binary)]),
    );
    manifest.insert("workspace".into(), toml::Value::Table(Default::default()));
    manifest.insert("dependencies".into(), toml::Value::Table(dependencies));
    if !patches.is_empty() {
        // The game's own `[patch]` is ignored under this root, so the redirect of
        // its git engine dependency to the running checkout lives here.
        let mut sources = toml::map::Map::new();
        for patch in patches {
            let mut crates = toml::map::Map::new();
            for name in &patch.crates {
                let mut entry = toml::map::Map::new();
                let path = engine.join("crates").join(name);
                entry.insert("path".into(), path.to_string_lossy().as_ref().into());
                crates.insert(name.clone(), toml::Value::Table(entry));
            }
            sources.insert(patch.url.clone(), toml::Value::Table(crates));
        }
        manifest.insert("patch".into(), toml::Value::Table(sources));
    }
    toml::to_string(&manifest).map_err(|e| failure("compiler.manifest", e))
}

pub(super) fn local_package_roots(
    metadata: &serde_json::Value,
    generation: &Path,
) -> Result<Vec<PathBuf>, BuildFailure> {
    let packages = metadata["packages"]
        .as_array()
        .ok_or_else(|| failure("compiler.metadata", "Cargo metadata has no packages"))?;
    let mut roots = Vec::new();
    for package in packages {
        if !package["source"].is_null() {
            continue;
        }
        let manifest = package["manifest_path"]
            .as_str()
            .ok_or_else(|| failure("compiler.metadata", "Package has no manifest path"))?;
        let root = Path::new(manifest)
            .parent()
            .ok_or_else(|| failure("compiler.metadata", "Package manifest has no parent"))?
            .canonicalize()
            .map_err(io_error)?;
        if root != generation {
            roots.push(root);
        }
    }
    roots.sort();
    roots.dedup();
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first statement of the body of the function whose header starts with
    /// `header`: the first non-blank line after the body's `{` that is not a `//`
    /// comment.
    fn first_statement<'a>(source: &'a str, header: &str) -> &'a str {
        let start = source
            .find(header)
            .unwrap_or_else(|| panic!("`{header}` not found"));
        let body = &source[start..];
        // A return type or parameters may contain braces only after `->`; none of
        // the checked entries has a brace before its body.
        let open = body.find('{').expect("function body");
        body[open + 1..]
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with("//"))
            .expect("a statement")
    }

    /// The CPU baseline check runs before anything else in every engine `main`:
    /// the generated runtime, the engine CLI and the desktop runner entry, which
    /// `engine_desktop::run` and `run_with_wgpu_backends` delegate to.
    #[test]
    fn wrapper_includes_the_cpu_check_only_when_the_engine_has_engine_cpu() {
        let engine = tempfile::tempdir().unwrap();
        assert!(!startup_wrapper(engine.path()).contains("engine_cpu"));
        let manifest = engine.path().join("crates/engine-cpu/Cargo.toml");
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        fs::write(
            &manifest,
            "[package]
name='engine-cpu'
",
        )
        .unwrap();
        assert_eq!(startup_wrapper(engine.path()), STARTUP_WRAPPER);
    }

    #[test]
    fn cpu_check_is_the_first_statement_of_every_entry() {
        assert_eq!(
            first_statement(STARTUP_WRAPPER, "fn main()"),
            "engine_cpu::require_cpu_baseline();"
        );
        assert_eq!(
            first_statement(include_str!("../main.rs"), "fn main()"),
            "engine_cpu::require_cpu_baseline();"
        );
        let runner = include_str!("../../../engine-desktop/src/runner.rs");
        let entry = &runner[runner.find("pub fn run_with_services(").unwrap()..];
        let body = &entry[entry.find(") -> Result<RunReport> {").unwrap()..];
        assert_eq!(
            first_statement(body, ") -> Result<RunReport>"),
            "engine_cpu::check_cpu_baseline()?;"
        );
        for delegate in ["pub fn run(", "pub fn run_with_wgpu_backends("] {
            let start = runner.find(delegate).unwrap();
            let statement = first_statement(&runner[start..], delegate);
            assert!(
                statement.starts_with("run_with_"),
                "{delegate} must delegate to run_with_services: {statement}"
            );
        }
    }

    #[test]
    fn generated_manifest_depends_on_engine_cpu() {
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let manifest =
            generated_manifest("game", Path::new("game"), &engine, &[], "runtime", &[]).unwrap();
        let value: toml::Value = manifest.parse().unwrap();
        assert!(
            value["dependencies"]["engine-cpu"]["path"]
                .as_str()
                .unwrap()
                .ends_with("engine-cpu"),
            "{manifest}"
        );
    }

    /// Games link engine-tooling for `runtime_entry`, so the baker must stay behind a
    /// default feature that the generated manifest turns off.
    #[test]
    fn generated_games_do_not_compile_the_lightmap_baker() {
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let manifest =
            generated_manifest("game", Path::new("game"), &engine, &[], "runtime", &[]).unwrap();
        let value: toml::Value = manifest.parse().unwrap();
        let dependency = &value["dependencies"]["engine-tooling"];
        assert_eq!(
            dependency["default-features"].as_bool(),
            Some(false),
            "{manifest}"
        );
        let features: Vec<&str> = dependency
            .get("features")
            .and_then(toml::Value::as_array)
            .map(|features| features.iter().filter_map(toml::Value::as_str).collect())
            .unwrap_or_default();
        let expected: Vec<&str> = if cfg!(feature = "steam") {
            vec!["steam"]
        } else {
            vec![]
        };
        assert_eq!(expected, features, "{manifest}");

        let tooling: toml::Value = include_str!("../../Cargo.toml").parse().unwrap();
        assert_eq!(
            tooling["dependencies"]["engine-lightmap"]["optional"].as_bool(),
            Some(true)
        );
    }
}

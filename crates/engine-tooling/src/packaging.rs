//! Desktop packaging: one staged directory layout, exported in several formats.
//!
//! [`stage`] is the single source of the package layout. Directory output renames
//! the staged tree into place; archive formats ([`archive`]) are built from the
//! same staged tree, so a new format only adds a writer.
//!
//! The destination is always the path of the thing created: the new directory for
//! [`PackageFormat::Dir`], the archive file for the archive formats. It must not
//! exist. Archives hold one top-level folder named after the destination file
//! name without its format suffix (`dist/game-1.0.tar.gz` holds `game-1.0/`).
//! [`PackageFormat::AppImage`] writes one executable file: the staged tree plus
//! the AppImage files ([`appimage`]) is the AppDir that `appimagetool` packs.
//! [`PackageFormat::App`] arranges the same content as a macOS application bundle
//! ([`macos`]): `stage` chooses the layout by format, so what is copied stays in
//! one place.
//!
//! A project with a `steam` manifest block packaged by tooling built with the real
//! Steam backend also gets Valve's `steam_api` library beside the runtime
//! ([`steam::SteamLibrary`]); [`PackageFormat::SteamDepot`] arranges the package as
//! a SteamPipe depot ([`steam`]).
//!
//! A Windows package also gets Microsoft's shader compiler beside the runtime when its
//! release archive is given ([`dxc::DxcLibrary`]).

pub mod appimage;
pub mod archive;
mod depot;
pub mod dxc;
pub mod macos;
mod staging;
pub mod steam;

pub use depot::{
    DepotInputs, package_steam_depot, package_steam_depot_app, package_steam_depot_app_with,
    package_steam_depot_with,
};
use staging::{Inputs, stage};

use crate::artifacts::{export_new_directory, reject_source_destination};
use crate::compiler::BuildArtifact;
use engine_project::{Error, Project, Result};
use std::path::{Path, PathBuf};

/// Output format of `engine project package`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PackageFormat {
    /// A directory (default).
    #[default]
    Dir,
    /// A zip archive (deflate) with one top-level folder.
    Zip,
    /// A gzip-compressed tar archive with one top-level folder.
    TarGz,
    /// A Linux AppImage file, built with `appimagetool` on a Linux host.
    AppImage,
    /// A macOS `<Name>.app` bundle with a universal runtime, built on a macOS host.
    App,
    /// A SteamPipe depot directory (`content/<platform>/`, `scripts/`, `README.txt`)
    /// for the host platform, from Steam-backend tooling and a `steam` manifest block.
    SteamDepot,
}

impl PackageFormat {
    /// Names accepted by `--format`, for usage messages.
    pub const NAMES: &'static str = "dir|zip|tar.gz|appimage|app|steam-depot";

    /// The format named `name` on the command line, or `None` for an unknown name.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "dir" => Some(Self::Dir),
            "zip" => Some(Self::Zip),
            "tar.gz" => Some(Self::TarGz),
            "appimage" => Some(Self::AppImage),
            "app" => Some(Self::App),
            "steam-depot" => Some(Self::SteamDepot),
            _ => None,
        }
    }

    /// The command line name of the format.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dir => "dir",
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
            Self::AppImage => "appimage",
            Self::App => "app",
            Self::SteamDepot => "steam-depot",
        }
    }

    /// File name suffix of the archive, `None` for a directory.
    fn suffix(self) -> Option<&'static str> {
        match self {
            Self::Dir | Self::AppImage | Self::App | Self::SteamDepot => None,
            Self::Zip => Some(".zip"),
            Self::TarGz => Some(".tar.gz"),
        }
    }
}

/// Prebuilt libraries to place beside the runtime; the default places none.
#[derive(Clone, Copy, Debug, Default)]
pub struct Libraries<'a> {
    /// Valve's `steam_api`, for a Steam-variant package.
    pub steam: Option<&'a steam::SteamLibrary>,
    /// Microsoft's DXC, for a Windows package.
    pub dxc: Option<&'a dxc::DxcLibrary>,
}

/// Package the already compiled native game in `format` at `destination`.
/// Launchers require neither Cargo nor source checkout paths. Gameplay sources
/// remain because authored script assets are stable content references, while
/// native execution uses the copied binary. For a Steam-variant package the
/// `steam_api` library is located from the process environment first
/// ([`steam::library_for_package`]), and for a Windows package DXC
/// ([`dxc::DxcLibrary::from_process`]).
///
/// # Errors
///
/// Returns the failures of [`steam::library_for_package`],
/// [`dxc::DxcLibrary::from_process`] and [`package_with_libraries`].
pub fn package(
    project: &Project,
    artifact: &BuildArtifact,
    destination: &Path,
    engine_root: &Path,
    format: PackageFormat,
) -> Result<PathBuf> {
    let steam = steam::library_for_package(project)?;
    let dxc = dxc::DxcLibrary::from_process()?;
    package_with_libraries(
        project,
        artifact,
        destination,
        engine_root,
        format,
        Libraries {
            steam: steam.as_ref(),
            dxc: dxc.as_ref(),
        },
    )
}

/// As [`package`] with the prebuilt libraries already resolved.
/// [`PackageFormat::App`] and [`PackageFormat::SteamDepot`] are refused
/// (`package.format.app`, `package.format.steam_depot`): they need
/// [`package_app`] and [`package_steam_depot`].
///
/// # Errors
///
/// Returns `package.format.app` or `package.format.steam_depot` for the formats with
/// their own functions, `tooling.appimage.*` for an AppImage on an unsupported host or
/// a tool failure, `package.platform.unsupported`, a `tooling.destination.*` diagnostic
/// for an unusable destination, `package.runtime.missing`, `package.license.missing`,
/// or a staging, archive or I/O failure.
pub fn package_with_libraries(
    project: &Project,
    artifact: &BuildArtifact,
    destination: &Path,
    engine_root: &Path,
    format: PackageFormat,
    libraries: Libraries<'_>,
) -> Result<PathBuf> {
    if format == PackageFormat::App {
        return Err(Error::new(
            "package.format.app",
            "--format app needs one build per architecture; use package_app",
        ));
    }
    if format == PackageFormat::SteamDepot {
        return Err(Error::new(
            "package.format.steam_depot",
            "--format steam-depot writes a depot layout; use package_steam_depot",
        ));
    }
    if format == PackageFormat::AppImage {
        // The host and tool are checked before anything is staged.
        let tooling = appimage::AppImageTooling::from_process()?;
        return package_appimage_with_library(
            project,
            artifact,
            destination,
            engine_root,
            &tooling,
            libraries.steam,
        );
    }
    let package_host = engine_platform::PackageHost::current()
        .map_err(|error| Error::new("package.platform.unsupported", error.to_string()))?;
    let engine_license = validate_inputs(project, artifact, destination, engine_root)?;
    let inputs = Inputs {
        project,
        artifact,
        package_host: &package_host,
        engine_license: &engine_license,
        format,
        libraries,
    };
    match format {
        PackageFormat::Dir => export_new_directory(destination, |staging| stage(&inputs, staging))
            .map(|()| destination.to_path_buf()),
        PackageFormat::AppImage | PackageFormat::App | PackageFormat::SteamDepot => {
            unreachable!("returned above")
        }
        PackageFormat::Zip | PackageFormat::TarGz => {
            let folder = archive_folder(destination, format)?;
            // Relative to the package root.
            let executables = [package_host.runtime_filename.as_str(), "run.sh"];
            archive::export_new_archive(destination, &folder, format, &executables, |staging| {
                stage(&inputs, staging)
            })
            .map(|()| destination.to_path_buf())
        }
    }
}

/// Fail early when `format` cannot be produced on this host: AppImage needs a
/// Linux host and `appimagetool` (see [`appimage::AppImageTooling`]); an app bundle
/// needs a macOS host with `lipo` and `codesign` (see [`macos::MacosTooling`]).
/// Other formats need nothing.
///
/// # Errors
///
/// Returns the `tooling.appimage.*` or `tooling.app.*` diagnostic of the missing host
/// or tool.
pub fn check_format_available(format: PackageFormat) -> Result<()> {
    match format {
        PackageFormat::AppImage => {
            appimage::AppImageTooling::from_process()?;
        }
        PackageFormat::App => {
            macos::MacosTooling::from_process()?;
        }
        PackageFormat::SteamDepot if cfg!(target_os = "macos") => {
            macos::MacosTooling::from_process()?;
        }
        PackageFormat::Dir
        | PackageFormat::Zip
        | PackageFormat::TarGz
        | PackageFormat::SteamDepot => {}
    }
    Ok(())
}

/// Refuse a destination name the format cannot use, before anything is compiled:
/// an app bundle must end in `.app` (`tooling.destination.invalid`).
///
/// # Errors
///
/// Returns `tooling.destination.invalid` when an app bundle destination does not end in
/// `.app`.
pub fn check_destination_name(format: PackageFormat, destination: &Path) -> Result<()> {
    if format == PackageFormat::App {
        macos::bundle_file_stem(destination)?;
    }
    Ok(())
}

/// The two single-architecture generations an app bundle joins into one runtime.
pub struct AppBuilds<'a> {
    /// Built for `aarch64-apple-darwin`; its generation is recorded in the bundle.
    pub arm64: &'a BuildArtifact,
    /// Built for `x86_64-apple-darwin`.
    pub x86_64: &'a BuildArtifact,
}

/// Package a macOS `.app` bundle at `destination` (a new directory ending in
/// `.app`) with the host and tools already resolved: stage the bundle, join the
/// two runtimes with `lipo`, sign it and publish it with a no-clobber rename. A
/// Steam-variant project also gets Valve's library in `Contents/Frameworks`
/// ([`steam::library_for_package`]).
///
/// # Errors
///
/// Returns the failures of [`steam::library_for_package`] and
/// [`package_app_with_library`].
pub fn package_app(
    project: &Project,
    builds: &AppBuilds<'_>,
    destination: &Path,
    engine_root: &Path,
    bundle_id: Option<&str>,
    tooling: &macos::MacosTooling,
) -> Result<PathBuf> {
    let library = steam::library_for_package(project)?;
    let app = AppInputs {
        project,
        builds,
        destination,
        engine_root,
        bundle_id,
        tooling,
    };
    package_app_with_library(&app, library.as_ref())
}

/// The host-side inputs of a macOS app bundle, plain or inside a depot.
pub struct AppInputs<'a> {
    /// The project being packaged.
    pub project: &'a Project,
    /// One compiled generation per Apple architecture.
    pub builds: &'a AppBuilds<'a>,
    /// The bundle or depot directory to create; it must not exist.
    pub destination: &'a Path,
    /// The engine checkout that supplies the licence file.
    pub engine_root: &'a Path,
    /// The bundle identifier; `None` derives one from the project name.
    pub bundle_id: Option<&'a str>,
    /// The resolved macOS tools and signing identity.
    pub tooling: &'a macos::MacosTooling,
}

/// As [`package_app`] with the Steam library already resolved.
///
/// # Errors
///
/// Returns `package.runtime.missing`, `package.license.missing`, a
/// `tooling.destination.*` or `tooling.app.*` diagnostic (bundle identifier, Steam
/// requirements, `lipo`, `xattr`, `codesign`), or a staging or I/O failure.
pub fn package_app_with_library(
    app: &AppInputs<'_>,
    library: Option<&steam::SteamLibrary>,
) -> Result<PathBuf> {
    let AppInputs {
        project,
        builds,
        destination,
        engine_root,
        bundle_id,
        tooling,
    } = *app;
    macos::bundle_file_stem(destination)?;
    macos::bundle_identifier(&project.name, bundle_id)?;
    macos::check_steam_bundle(tooling, library.is_some())?;
    check_app_builds(project, builds, destination, engine_root)?;
    macos::export_new_app(destination, |bundle| build_app(app, bundle, library))
        .map(|()| destination.to_path_buf())
}

fn check_app_builds(
    project: &Project,
    builds: &AppBuilds<'_>,
    destination: &Path,
    engine_root: &Path,
) -> Result<()> {
    if !builds.x86_64.executable.is_file() {
        return Err(Error::new(
            "package.runtime.missing",
            "Compiled x86_64 generation executable is missing",
        ));
    }
    validate_inputs(project, builds.arm64, destination, engine_root).map(|_| ())
}

/// Everything that goes into the empty directory `bundle` (named `*.app`): the
/// staged package, the universal runtime, the Steam library when there is one,
/// then the signature. The Steam library is signed by Valve and is never signed
/// again (see [`macos::sign_bundle`]).
fn build_app(
    app: &AppInputs<'_>,
    bundle: &Path,
    library: Option<&steam::SteamLibrary>,
) -> Result<()> {
    let AppInputs {
        project,
        builds,
        engine_root,
        bundle_id,
        tooling,
        ..
    } = *app;
    stage_bundle_with_library(
        project,
        builds.arm64,
        bundle,
        engine_root,
        bundle_id,
        library,
    )?;
    macos::make_universal(
        tooling,
        &builds.arm64.executable,
        &builds.x86_64.executable,
        bundle,
    )?;
    if let Some(library) = library {
        macos::point_runtime_at_frameworks(tooling, bundle, library)?;
    }
    macos::strip_extended_attributes(tooling, bundle)?;
    macos::sign_bundle(tooling, bundle)?;
    if library.is_some() {
        macos::verify_bundle(tooling, bundle)?;
    }
    Ok(())
}

/// The pure part of an app bundle build: stage the package, `Info.plist`,
/// `PkgInfo`, the icon and `Frameworks/` into the empty directory `bundle`, with
/// `artifact`'s executable as the runtime. Needs no macOS tool. Returns the bundle
/// identifier.
///
/// # Errors
///
/// Returns the failures of [`stage_bundle_with_library`].
pub fn stage_bundle(
    project: &Project,
    artifact: &BuildArtifact,
    bundle: &Path,
    engine_root: &Path,
    bundle_id: Option<&str>,
) -> Result<String> {
    stage_bundle_with_library(project, artifact, bundle, engine_root, bundle_id, None)
}

/// As [`stage_bundle`], also placing `library` in `Contents/Frameworks`.
///
/// # Errors
///
/// Returns `tooling.app.bundle_id_invalid`, `package.license.missing`, or a staging or
/// I/O failure.
pub fn stage_bundle_with_library(
    project: &Project,
    artifact: &BuildArtifact,
    bundle: &Path,
    engine_root: &Path,
    bundle_id: Option<&str>,
    library: Option<&steam::SteamLibrary>,
) -> Result<String> {
    let bundle_id = macos::bundle_identifier(&project.name, bundle_id)?;
    let package_host = app_host();
    let engine_license = engine_license(engine_root)?;
    let inputs = Inputs {
        project,
        artifact,
        package_host: &package_host,
        engine_license: &engine_license,
        format: PackageFormat::App,
        libraries: Libraries {
            steam: library,
            dxc: None,
        },
    };
    stage(&inputs, bundle)?;
    macos::write_bundle_files(bundle, &project.name, &bundle_id)?;
    Ok(bundle_id)
}

/// Package as an AppImage with the host and tool already resolved (tests inject a
/// fake tool; [`package`] resolves them from the process). `destination` is the
/// `.AppImage` file to create.
///
/// # Errors
///
/// Returns the failures of [`steam::library_for_package`] and
/// [`package_appimage_with_library`].
pub fn package_appimage(
    project: &Project,
    artifact: &BuildArtifact,
    destination: &Path,
    engine_root: &Path,
    tooling: &appimage::AppImageTooling,
) -> Result<PathBuf> {
    let library = steam::library_for_package(project)?;
    package_appimage_with_library(
        project,
        artifact,
        destination,
        engine_root,
        tooling,
        library.as_ref(),
    )
}

/// As [`package_appimage`] with the Steam library already resolved.
///
/// # Errors
///
/// Returns `package.runtime.missing`, `package.license.missing`, a
/// `tooling.destination.*` diagnostic, `tooling.appimage.failed`, or a staging or I/O
/// failure.
pub fn package_appimage_with_library(
    project: &Project,
    artifact: &BuildArtifact,
    destination: &Path,
    engine_root: &Path,
    tooling: &appimage::AppImageTooling,
    library: Option<&steam::SteamLibrary>,
) -> Result<PathBuf> {
    let package_host = appimage_host();
    let engine_license = validate_inputs(project, artifact, destination, engine_root)?;
    let inputs = Inputs {
        project,
        artifact,
        package_host: &package_host,
        engine_license: &engine_license,
        format: PackageFormat::AppImage,
        libraries: Libraries {
            steam: library,
            dxc: None,
        },
    };
    appimage::export_new_appimage(destination, &project.name, tooling, |appdir| {
        stage(&inputs, appdir)
    })
    .map(|()| destination.to_path_buf())
}

/// Common checks before staging; returns the canonical engine LICENSE path.
fn validate_inputs(
    project: &Project,
    artifact: &BuildArtifact,
    destination: &Path,
    engine_root: &Path,
) -> Result<PathBuf> {
    reject_source_destination(&project.root, destination, true)?;
    if !artifact.executable.is_file() {
        return Err(Error::new(
            "package.runtime.missing",
            "Compiled generation executable is missing",
        ));
    }
    engine_license(engine_root)
}

/// An AppImage always holds a Linux runtime, named `runtime`, whatever host
/// generated the AppDir files (the AppDir step is testable on every OS).
fn appimage_host() -> engine_platform::PackageHost {
    engine_platform::PackageHost {
        schema: 1,
        platform: engine_platform::HostPlatform::Linux,
        architecture: std::env::consts::ARCH.into(),
        runtime_filename: "runtime".into(),
        launcher_filename: "run.sh".into(),
    }
}

/// An app bundle holds one runtime for both Apple architectures, named `runtime`,
/// whatever host staged the files (the staging step is testable on every OS).
fn app_host() -> engine_platform::PackageHost {
    engine_platform::PackageHost {
        schema: 1,
        platform: engine_platform::HostPlatform::Macos,
        architecture: "universal".into(),
        runtime_filename: "runtime".into(),
        launcher_filename: "Contents/MacOS/runtime".into(),
    }
}

fn engine_license(engine_root: &Path) -> Result<PathBuf> {
    let engine_license = engine_root.canonicalize()?.join("LICENSE");
    if !engine_license.is_file() {
        return Err(Error::new(
            "package.license.missing",
            "Engine LICENSE is required",
        ));
    }
    Ok(engine_license)
}

/// The pure part of an AppImage build: stage the package and the AppImage files
/// (`AppRun`, `.desktop`, icons) into the empty directory `appdir`, as
/// `package` does before it runs `appimagetool`. Needs neither the tool nor a
/// Linux host. Returns the sanitised project id.
///
/// # Errors
///
/// Returns the failures of [`stage_appdir_with_library`].
pub fn stage_appdir(
    project: &Project,
    artifact: &BuildArtifact,
    appdir: &Path,
    engine_root: &Path,
) -> Result<String> {
    stage_appdir_with_library(project, artifact, appdir, engine_root, None)
}

/// As [`stage_appdir`], also placing `library` beside the runtime.
///
/// # Errors
///
/// Returns `package.license.missing`, or a staging or I/O failure.
pub fn stage_appdir_with_library(
    project: &Project,
    artifact: &BuildArtifact,
    appdir: &Path,
    engine_root: &Path,
    library: Option<&steam::SteamLibrary>,
) -> Result<String> {
    let package_host = appimage_host();
    let engine_license = engine_license(engine_root)?;
    let inputs = Inputs {
        project,
        artifact,
        package_host: &package_host,
        engine_license: &engine_license,
        format: PackageFormat::AppImage,
        libraries: Libraries {
            steam: library,
            dxc: None,
        },
    };
    stage(&inputs, appdir)?;
    appimage::write_appdir_files(appdir, &project.name)
}

/// The top-level folder of an archive: the destination file name without the
/// format suffix (matched case-insensitively). A name left as `.` or `..`
/// (`...zip`, `..zip`) would not be a folder and is refused with
/// `tooling.destination.invalid`.
fn archive_folder(destination: &Path, format: PackageFormat) -> Result<String> {
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            Error::new(
                "tooling.destination.invalid",
                "Destination requires a UTF-8 file name",
            )
        })?;
    let stem = match format.suffix() {
        Some(suffix)
            if name.len() > suffix.len()
                && name.is_char_boundary(name.len() - suffix.len())
                && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix) =>
        {
            &name[..name.len() - suffix.len()]
        }
        _ => name,
    };
    if matches!(stem, "." | "..") {
        return Err(Error::new(
            "tooling.destination.invalid",
            "Archive name must leave a folder name other than . or ..",
        ));
    }
    Ok(stem.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_parse_and_name_round_trip() {
        for format in [
            PackageFormat::Dir,
            PackageFormat::Zip,
            PackageFormat::TarGz,
            PackageFormat::AppImage,
            PackageFormat::App,
        ] {
            assert_eq!(PackageFormat::parse(format.name()), Some(format));
        }
        assert_eq!(PackageFormat::parse("AppImage"), None);
        assert_eq!(PackageFormat::parse("App"), None);
        assert_eq!(PackageFormat::parse("tgz"), None);
        assert_eq!(PackageFormat::parse("json"), None);
    }

    #[test]
    fn archive_folder_drops_the_format_suffix_only() {
        let folder = |name: &str, format| archive_folder(Path::new(name), format).unwrap();
        assert_eq!(
            folder("out/game-1.0.tar.gz", PackageFormat::TarGz),
            "game-1.0"
        );
        assert_eq!(folder("GAME.ZIP", PackageFormat::Zip), "GAME");
        assert_eq!(folder("game.zip", PackageFormat::TarGz), "game.zip");
        assert_eq!(folder("game", PackageFormat::Zip), "game");
        assert_eq!(folder(".zip", PackageFormat::Zip), ".zip");
        for name in ["...zip", "..zip", "a/...zip"] {
            let error = archive_folder(Path::new(name), PackageFormat::Zip).unwrap_err();
            assert_eq!(error.diagnostics[0].code, "tooling.destination.invalid");
        }
        let error = archive_folder(Path::new("...tar.gz"), PackageFormat::TarGz).unwrap_err();
        assert_eq!(error.diagnostics[0].code, "tooling.destination.invalid");
    }
}

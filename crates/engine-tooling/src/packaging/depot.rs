//! SteamPipe depot layouts: a flat per-platform folder on Windows and Linux, the
//! signed app bundle on macOS.

use super::{
    AppInputs, Inputs, Libraries, PackageFormat, appimage, build_app, check_app_builds, dxc, macos,
    stage, steam, validate_inputs,
};
use crate::artifacts::export_new_directory;
use crate::compiler::BuildArtifact;
use engine_project::{Error, Project, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// Package a SteamPipe depot for the host platform at `destination` (a new
/// directory) from one compiled generation, for Windows and Linux. The Steam
/// backend, the manifest and the library are resolved from the process
/// ([`steam::check_depot`]), and DXC for Windows
/// ([`dxc::DxcLibrary::from_process`]); a macOS host uses [`package_steam_depot_app`].
///
/// # Errors
///
/// Returns the failures of [`steam::check_depot`] and
/// [`dxc::DxcLibrary::from_process`], `package.platform.unsupported`, or the failures of
/// [`package_steam_depot_with`].
pub fn package_steam_depot(
    project: &Project,
    artifact: &BuildArtifact,
    destination: &Path,
    engine_root: &Path,
    depot_id: Option<u32>,
) -> Result<PathBuf> {
    let (plan, library) = steam::check_depot(project, depot_id)?;
    let dxc = dxc::DxcLibrary::from_process()?;
    let host = engine_platform::PackageHost::current()
        .map_err(|error| Error::new("package.platform.unsupported", error.to_string()))?;
    let inputs = DepotInputs {
        project,
        artifact,
        destination,
        engine_root,
    };
    package_steam_depot_with(&inputs, plan, &host, &library, dxc.as_ref())
}

/// The host-side inputs of a flat (Windows or Linux) depot.
pub struct DepotInputs<'a> {
    /// The project being packaged.
    pub project: &'a Project,
    /// The compiled generation to ship.
    pub artifact: &'a BuildArtifact,
    /// The depot directory to create; it must not exist.
    pub destination: &'a Path,
    /// The engine checkout that supplies the licence file.
    pub engine_root: &'a Path,
}

/// As [`package_steam_depot`] with the plan, host and libraries injected (tests run
/// every platform's layout on any OS). `host` must be Windows or Linux, and `dxc` is for
/// Windows only.
///
/// # Errors
///
/// Returns `tooling.steam.platform_unsupported` for a host other than Windows or Linux,
/// `package.runtime.missing`, `package.license.missing`, a `tooling.destination.*`
/// diagnostic, or a staging or I/O failure.
pub fn package_steam_depot_with(
    depot: &DepotInputs<'_>,
    plan: steam::DepotPlan,
    host: &engine_platform::PackageHost,
    library: &steam::SteamLibrary,
    dxc: Option<&dxc::DxcLibrary>,
) -> Result<PathBuf> {
    let platform = steam::DepotPlatform::of(host)
        .filter(|platform| *platform != steam::DepotPlatform::Macos)
        .ok_or_else(|| {
            Error::new(
                "tooling.steam.platform_unsupported",
                "A flat steam-depot is built on Windows or Linux; macOS uses the app bundle",
            )
        })?;
    let DepotInputs {
        project,
        artifact,
        destination,
        engine_root,
    } = *depot;
    let engine_license = validate_inputs(project, artifact, destination, engine_root)?;
    let inputs = Inputs {
        project,
        artifact,
        package_host: host,
        engine_license: &engine_license,
        format: PackageFormat::SteamDepot,
        libraries: Libraries {
            steam: Some(library),
            dxc,
        },
    };
    export_new_directory(destination, |staging| {
        let content = staging.join("content").join(platform.name());
        fs::create_dir_all(&content)?;
        stage(&inputs, &content)?;
        steam::write_depot_files(staging, plan, platform, &host.runtime_filename)
    })
    .map(|()| destination.to_path_buf())
}

/// Package a SteamPipe depot on a macOS host: the universal, signed app bundle goes
/// to `content/macos/<id>.app` (`<id>` is the sanitised project id), with Valve's
/// library in `Contents/Frameworks`. Backend, manifest and library are resolved
/// from the process.
///
/// # Errors
///
/// Returns the failures of [`steam::check_depot`] and [`package_steam_depot_app_with`].
pub fn package_steam_depot_app(app: &AppInputs<'_>, depot_id: Option<u32>) -> Result<PathBuf> {
    let (plan, library) = steam::check_depot(app.project, depot_id)?;
    package_steam_depot_app_with(app, plan, &library)
}

/// As [`package_steam_depot_app`] with the plan and library injected.
///
/// # Errors
///
/// Returns `package.runtime.missing`, `package.license.missing`, a
/// `tooling.destination.*` or `tooling.app.*` diagnostic (bundle identifier, Steam
/// requirements, `lipo`, `xattr`, `codesign`), or a staging or I/O failure.
pub fn package_steam_depot_app_with(
    app: &AppInputs<'_>,
    plan: steam::DepotPlan,
    library: &steam::SteamLibrary,
) -> Result<PathBuf> {
    let AppInputs {
        project,
        builds,
        destination,
        engine_root,
        bundle_id,
        tooling,
    } = *app;
    macos::bundle_identifier(&project.name, bundle_id)?;
    macos::check_steam_bundle(tooling, true)?;
    check_app_builds(project, builds, destination, engine_root)?;
    let app_name = format!("{}.app", appimage::sanitize_id(&project.name));
    export_new_directory(destination, |staging| {
        let content = staging.join("content/macos");
        fs::create_dir_all(&content)?;
        let bundle = content.join(&app_name);
        fs::create_dir(&bundle)?;
        build_app(app, &bundle, Some(library))?;
        steam::write_depot_files(staging, plan, steam::DepotPlatform::Macos, &app_name)
    })
    .map(|()| destination.to_path_buf())
}

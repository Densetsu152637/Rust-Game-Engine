//! Microsoft's DirectX Shader Compiler (DXC) in Windows packages.
//!
//! The runtime compiles DX12 shaders with `dxcompiler.dll` when the file is beside the
//! executable and with the much slower FXC of Windows when it is not. The library is a
//! prebuilt binary that Cargo cannot supply, so the package step takes it from the
//! release archive that Microsoft publishes. [`ARCHIVE_ENV`] names a downloaded copy
//! (`scripts/package/fetch-dxc.sh` fetches it); this module never uses the network. The
//! archive is read once into memory and must have the pinned SHA-256 before any of it is
//! interpreted, so the bytes that were checked are the bytes that are packaged.
//!
//! `dxil.dll` is not packaged: DXC has used its internal validator since 1.8.2505, and
//! that file has other licence terms.

use engine_project::{Error, Result};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::Path;

/// Names the downloaded release archive to take the library from.
pub const ARCHIVE_ENV: &str = "ENGINE_DXC_ARCHIVE";
/// Release tag of the pinned archive.
pub const VERSION: &str = "v1.10.2611";
/// Where the pinned archive is published.
pub const ARCHIVE_URL: &str = "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/dxc_2026_11_26.zip";
/// SHA-256 of the pinned archive, in lowercase hexadecimal.
pub const ARCHIVE_SHA256: &str = "c3a3a2ae487b80907671eb2b141749a875fe316f50de228d1bf20eb96374f113";
/// Name of the packaged library.
pub const LIBRARY_FILE: &str = engine_desktop::DXC_FILE;
/// Folder of the notices below the package's `licenses/`.
pub const NOTICE_FOLDER: &str = "DirectXShaderCompiler";

/// The licence of `dxcompiler.dll`; an archive without it is refused.
const LLVM_LICENSE: &str = "LICENSE-LLVM.txt";
/// Written beside the notices; [`notice_name`] refuses an archive entry of this name.
const SOURCE_NOTE: &str = "SOURCE.txt";
/// The pinned archive has 32.5 MB and its libraries less than 25 MB each.
const MAX_ARCHIVE_BYTES: u64 = 64 << 20;
const MAX_LIBRARY_BYTES: u64 = 64 << 20;
const MAX_NOTICE_BYTES: u64 = 1 << 20;
const MAX_NOTICES: usize = 16;

/// A verified DXC library for one architecture, with its notices.
#[derive(Clone, Debug)]
pub struct DxcLibrary {
    /// The bytes of `dxcompiler.dll`.
    pub library: Vec<u8>,
    /// File name and content of each licence and notice file of the archive.
    pub notices: Vec<(String, Vec<u8>)>,
}

impl DxcLibrary {
    /// The library for a package made by this process, from the archive that
    /// [`ARCHIVE_ENV`] names (see [`Self::locate`]).
    ///
    /// # Errors
    ///
    /// Returns the failures of [`Self::locate`].
    pub fn from_process() -> Result<Option<Self>> {
        Self::locate(
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::env::var_os(ARCHIVE_ENV).as_deref(),
        )
    }

    /// The library for `os` and `arch` from `archive`. `None` when the target is not
    /// Windows, or when no archive is named: the package then has no DXC and the
    /// runtime uses FXC. A named archive is used or refused, never skipped.
    ///
    /// # Errors
    ///
    /// - `tooling.dxc.platform_unsupported`: the release has no library for `arch`.
    /// - `tooling.dxc.archive_invalid`: `archive` is not a readable file of a possible
    ///   size, or it lacks the library or its licence.
    /// - `tooling.dxc.checksum_mismatch`: `archive` is not the pinned release.
    pub fn locate(os: &str, arch: &str, archive: Option<&OsStr>) -> Result<Option<Self>> {
        if os != "windows" {
            return Ok(None);
        }
        let Some(archive) = archive.filter(|value| !value.is_empty()) else {
            return Ok(None);
        };
        Self::load(Path::new(archive), arch, ARCHIVE_SHA256).map(Some)
    }

    fn load(archive: &Path, arch: &str, sha256: &str) -> Result<Self> {
        let entry = library_entry(arch).ok_or_else(|| {
            Error::new(
                "tooling.dxc.platform_unsupported",
                format!("The DXC release has no {LIBRARY_FILE} for Windows on {arch}"),
            )
        })?;
        let bytes = File::open(archive)
            .map_err(|error| invalid(format!("{ARCHIVE_ENV} cannot be opened: {error}")))
            .and_then(|file| read_bounded(file, MAX_ARCHIVE_BYTES, "The archive"))?;
        let found = format!("{:x}", Sha256::digest(&bytes));
        if found != sha256 {
            return Err(Error::new(
                "tooling.dxc.checksum_mismatch",
                format!(
                    "{ARCHIVE_ENV} is not the pinned DXC release {VERSION}: its SHA-256 is \
                     {found}, expected {sha256}. Download {ARCHIVE_URL} again"
                ),
            ));
        }
        Self::extract(&bytes, entry)
    }

    fn extract(archive: &[u8], library_entry: &str) -> Result<Self> {
        let mut archive = zip::ZipArchive::new(Cursor::new(archive)).map_err(unreadable)?;
        let library = archive
            .by_name(library_entry)
            .map_err(|error| invalid(format!("No {library_entry} in the DXC archive: {error}")))
            .and_then(|entry| read_bounded(entry, MAX_LIBRARY_BYTES, library_entry))?;
        let mut notices = Vec::new();
        for index in 0..archive.len() {
            let entry = archive.by_index(index).map_err(unreadable)?;
            let name = entry.name().map_err(unreadable)?.into_owned();
            if !notice_name(&name) {
                continue;
            }
            if notices.len() == MAX_NOTICES {
                return Err(invalid("Too many notice files in the DXC archive"));
            }
            let text = read_bounded(entry, MAX_NOTICE_BYTES, &name)?;
            notices.push((name, text));
        }
        if !notices.iter().any(|(name, _)| name == LLVM_LICENSE) {
            return Err(invalid(format!("No {LLVM_LICENSE} in the DXC archive")));
        }
        Ok(Self { library, notices })
    }

    /// Write the library into `directory`, where the runtime is, and its notices into a
    /// new [`NOTICE_FOLDER`] of `licenses`.
    ///
    /// # Errors
    ///
    /// Returns an I/O failure writing the files.
    pub fn write_into(&self, directory: &Path, licenses: &Path) -> Result<()> {
        fs::write(directory.join(LIBRARY_FILE), &self.library)?;
        let folder = licenses.join(NOTICE_FOLDER);
        fs::create_dir_all(&folder)?;
        for (name, text) in &self.notices {
            fs::write(folder.join(name), text)?;
        }
        fs::write(folder.join(SOURCE_NOTE), source_note())?;
        Ok(())
    }
}

/// The library's path in the archive for a Rust architecture name.
fn library_entry(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("bin/x64/dxcompiler.dll"),
        "aarch64" => Some("bin/arm64/dxcompiler.dll"),
        _ => None,
    }
}

/// Whether an archive entry is a licence or notice at the top level. The name becomes a
/// file name, so only plain characters are accepted.
fn notice_name(name: &str) -> bool {
    let plain = name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    let lower = name.to_ascii_lowercase();
    plain
        && ["license", "thirdparty", "notice"]
            .iter()
            .any(|start| lower.starts_with(start))
}

fn source_note() -> String {
    format!(
        "{LIBRARY_FILE} beside the runtime is the unmodified DirectX Shader Compiler library of\n\
         Microsoft's release {VERSION}:\n{ARCHIVE_URL}\nSHA-256 of the archive: {ARCHIVE_SHA256}\n\n\
         The other files in this folder are the licences and notices of that archive.\n\
         {LLVM_LICENSE} covers {LIBRARY_FILE}. Terms for dxil.dll, if there are any, cover a file\n\
         that this package does not contain.\n"
    )
}

fn read_bounded(source: impl Read, limit: u64, what: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| invalid(format!("{what} cannot be read: {error}")))?;
    if bytes.len() as u64 > limit {
        return Err(invalid(format!("{what} has more than {limit} bytes")));
    }
    Ok(bytes)
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new("tooling.dxc.archive_invalid", message)
}

fn unreadable(error: zip::result::ZipError) -> Error {
    invalid(format!("The DXC archive cannot be read: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    /// Stores `entries` in a zip file and returns its path and SHA-256.
    fn archive(folder: &Path, entries: &[(&str, &[u8])]) -> (PathBuf, String) {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(content).unwrap();
        }
        let bytes = writer.finish().unwrap().into_inner();
        let path = folder.join("dxc.zip");
        fs::write(&path, &bytes).unwrap();
        (path, format!("{:x}", Sha256::digest(&bytes)))
    }

    const RELEASE: &[(&str, &[u8])] = &[
        ("bin/x64/dxcompiler.dll", b"x64 library"),
        ("bin/x64/dxil.dll", b"validator"),
        ("bin/arm64/dxcompiler.dll", b"arm64 library"),
        ("LICENSE-LLVM.txt", b"llvm terms"),
        ("LICENSE-MIT.txt", b"mit terms"),
        ("docs/LICENSE.txt", b"not at the top"),
        ("README.md", b"readme"),
    ];

    fn code<T>(result: Result<T>) -> String {
        match result {
            Ok(_) => "ok".into(),
            Err(error) => error.diagnostics[0].code.clone(),
        }
    }

    #[test]
    fn the_library_of_the_target_architecture_and_the_top_level_notices_are_taken() {
        let temp = tempfile::tempdir().unwrap();
        let (path, sha256) = archive(temp.path(), RELEASE);
        for (arch, library) in [
            ("x86_64", b"x64 library".as_slice()),
            ("aarch64", b"arm64 library".as_slice()),
        ] {
            let dxc = DxcLibrary::load(&path, arch, &sha256).unwrap();
            assert_eq!(dxc.library, library);
            let names: Vec<&str> = dxc.notices.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, ["LICENSE-LLVM.txt", "LICENSE-MIT.txt"]);
        }
        assert_eq!(
            code(DxcLibrary::load(&path, "x86", &sha256)),
            "tooling.dxc.platform_unsupported"
        );
    }

    #[test]
    fn an_archive_with_another_checksum_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let (path, sha256) = archive(temp.path(), RELEASE);
        // A complete archive that is not the pinned release.
        assert_eq!(
            code(DxcLibrary::locate(
                "windows",
                "x86_64",
                Some(path.as_os_str())
            )),
            "tooling.dxc.checksum_mismatch"
        );
        // One more byte after the checksum was taken.
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(0);
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            code(DxcLibrary::load(&path, "x86_64", &sha256)),
            "tooling.dxc.checksum_mismatch"
        );
    }

    #[test]
    fn no_archive_or_another_system_means_no_library() {
        for (os, archive) in [
            ("windows", None),
            ("windows", Some(OsStr::new(""))),
            ("linux", Some(OsStr::new("missing.zip"))),
            ("macos", Some(OsStr::new("missing.zip"))),
        ] {
            let found = DxcLibrary::locate(os, "x86_64", archive).unwrap();
            assert!(found.is_none(), "{os} {archive:?}");
        }
        assert_eq!(
            code(DxcLibrary::locate(
                "windows",
                "x86_64",
                Some(OsStr::new("missing.zip"))
            )),
            "tooling.dxc.archive_invalid"
        );
    }

    #[test]
    fn an_archive_without_the_library_or_its_licence_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        for entries in [&RELEASE[3..], &RELEASE[..3]] {
            let (path, sha256) = archive(temp.path(), entries);
            assert_eq!(
                code(DxcLibrary::load(&path, "x86_64", &sha256)),
                "tooling.dxc.archive_invalid"
            );
        }
        let path = temp.path().join("text.zip");
        fs::write(&path, "not a zip").unwrap();
        let sha256 = format!("{:x}", Sha256::digest(b"not a zip"));
        assert_eq!(
            code(DxcLibrary::load(&path, "x86_64", &sha256)),
            "tooling.dxc.archive_invalid"
        );
    }

    #[test]
    fn the_download_script_has_the_same_pin() {
        let script = include_str!("../../../../scripts/package/fetch-dxc.sh");
        for line in [
            format!("URL={ARCHIVE_URL}"),
            format!("SHA256={ARCHIVE_SHA256}"),
        ] {
            assert!(script.lines().any(|found| found == line), "{line}");
        }
        assert!(ARCHIVE_URL.contains(VERSION));
    }

    #[test]
    fn notice_names_are_plain_top_level_files() {
        for name in ["LICENSE-LLVM.txt", "ThirdPartyNotices.txt", "NOTICE"] {
            assert!(notice_name(name), "{name}");
        }
        for name in [
            "",
            "README.md",
            "SOURCE.txt",
            "bin/LICENSE.txt",
            "LICENSE/../../x",
            "license\\x",
            "LICENSE:x",
        ] {
            assert!(!notice_name(name), "{name}");
        }
    }

    #[test]
    fn input_over_the_limit_is_refused() {
        assert_eq!(read_bounded(&b"1234"[..], 4, "x").unwrap(), b"1234");
        assert_eq!(
            code(read_bounded(&b"12345"[..], 4, "x")),
            "tooling.dxc.archive_invalid"
        );
    }
}

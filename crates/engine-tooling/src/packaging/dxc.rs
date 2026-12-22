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
//! `dxil.dll` is not packaged: DXC has used its internal validator since 1.8.2505.
//!
//! The archive has the licence of the library but not the notices of the third-party code
//! compiled into it. Copies of those are embedded here, and every package with the library
//! gets both.

mod third_party;

use engine_project::{Error, Result};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::Path;
use third_party::{THIRD_PARTY, ThirdPartyNotice};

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
/// Microsoft terms that name no file. The release notes do not list them and put
/// `dxcompiler.dll` under [`LLVM_LICENSE`], so the file is left out: beside the library it
/// would look like its licence.
const UNSHIPPED_LICENSE: &str = "LICENSE-MS.txt";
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
    /// File name and content of each licence and notice file of the archive, except
    /// `LICENSE-MS.txt`, which is not a licence of the library. [`Self::write_into`] adds
    /// the notices of the third-party code.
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
    ///   size, or it lacks the library or its licence, or two entries share a name.
    /// - `tooling.dxc.checksum_mismatch`: `archive` is not the pinned release.
    /// - `tooling.dxc.notice_invalid`: a licence or notice is empty, too large or there
    ///   twice.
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
        // `by_index` below gives only one of several entries with the same name.
        if archive.has_duplicate_names() {
            return Err(invalid("Two entries of the DXC archive have the same name"));
        }
        let mut library = None;
        let mut notices = Vec::new();
        for index in 0..archive.len() {
            let entry = archive.by_index(index).map_err(unreadable)?;
            let name = entry.name().map_err(unreadable)?.into_owned();
            // Microsoft's archive has backslashes between folders, most others have slashes.
            if name.replace('\\', "/") == library_entry {
                if library.is_some() {
                    return Err(invalid(format!(
                        "{library_entry} is in the DXC archive twice"
                    )));
                }
                library = Some(read_bounded(entry, MAX_LIBRARY_BYTES, library_entry)?);
                continue;
            }
            if !notice_name(&name) {
                continue;
            }
            if notices.len() == MAX_NOTICES {
                return Err(invalid("Too many notice files in the DXC archive"));
            }
            // One byte over the limit is enough for `checked_texts` to refuse the text.
            let limit = MAX_NOTICE_BYTES + 1;
            let text = read_bounded(entry.take(limit), limit, &name)?;
            notices.push((name, text));
        }
        let library =
            library.ok_or_else(|| invalid(format!("No {library_entry} in the DXC archive")))?;
        let dxc = Self { library, notices };
        dxc.checked_texts(THIRD_PARTY)?;
        Ok(dxc)
    }

    /// Write the library into `directory`, where the runtime is, and its notices with those
    /// of the third-party code inside it into the folder [`NOTICE_FOLDER`] of `licenses`.
    /// The library is written last, so it is never there without its notices.
    ///
    /// # Errors
    ///
    /// Returns an I/O failure writing the files. These stop before anything is written:
    ///
    /// - `tooling.dxc.archive_invalid`: the licence of the library is not in
    ///   [`Self::notices`].
    /// - `tooling.dxc.notice_invalid`: a licence or notice is empty, too large or there
    ///   twice.
    pub fn write_into(&self, directory: &Path, licenses: &Path) -> Result<()> {
        self.write_with(THIRD_PARTY, directory, licenses)
    }

    fn write_with(
        &self,
        third_party: &[ThirdPartyNotice],
        directory: &Path,
        licenses: &Path,
    ) -> Result<()> {
        let texts = self.checked_texts(third_party)?;
        let folder = licenses.join(NOTICE_FOLDER);
        fs::create_dir_all(&folder)?;
        for (name, text) in texts {
            fs::write(folder.join(name), text)?;
        }
        fs::write(folder.join(SOURCE_NOTE), source_note(third_party))?;
        fs::write(directory.join(LIBRARY_FILE), &self.library)?;
        Ok(())
    }

    /// Name and content of every text to write: those of the archive, then `third_party`.
    /// Fails when the library's licence is missing or a text cannot be a complete notice.
    fn checked_texts<'a>(
        &'a self,
        third_party: &'a [ThirdPartyNotice],
    ) -> Result<Vec<(&'a str, &'a [u8])>> {
        if !self.notices.iter().any(|(name, _)| name == LLVM_LICENSE) {
            return Err(invalid(format!("No {LLVM_LICENSE} in the DXC archive")));
        }
        let archived = self
            .notices
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_slice()));
        let embedded = third_party.iter().map(|notice| (notice.file, notice.text));
        let mut texts: Vec<(&str, &[u8])> = Vec::new();
        for (name, text) in archived.chain(embedded) {
            let problem = if text.trim_ascii().is_empty() {
                "is empty"
            } else if text.len() as u64 > MAX_NOTICE_BYTES {
                "is too large"
            } else if texts.iter().any(|(old, _)| old.eq_ignore_ascii_case(name)) {
                "is there twice"
            } else {
                texts.push((name, text));
                continue;
            };
            return Err(Error::new(
                "tooling.dxc.notice_invalid",
                format!("The DXC notice {name} {problem}"),
            ));
        }
        Ok(texts)
    }
}

/// The library's path in the archive for a Rust architecture name, with `/` between folders.
fn library_entry(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("bin/x64/dxcompiler.dll"),
        "aarch64" => Some("bin/arm64/dxcompiler.dll"),
        _ => None,
    }
}

/// Whether an archive entry is a licence or notice at the top level, other than
/// [`UNSHIPPED_LICENSE`]. The name becomes a file name, so only plain characters are
/// accepted. The pinned archive spells one name `LICENCE-MIT.txt`.
fn notice_name(name: &str) -> bool {
    let plain = name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    let lower = name.to_ascii_lowercase();
    plain
        && !name.eq_ignore_ascii_case(UNSHIPPED_LICENSE)
        && ["license", "licence", "thirdparty", "notice"]
            .iter()
            .any(|start| lower.starts_with(start))
}

fn source_note(third_party: &[ThirdPartyNotice]) -> String {
    let mut note = format!(
        "{LIBRARY_FILE} beside the runtime is the unmodified DirectX Shader Compiler library of\n\
         Microsoft's release {VERSION}:\n{ARCHIVE_URL}\nSHA-256 of the archive: {ARCHIVE_SHA256}\n\n\
         {LLVM_LICENSE} is from that archive and covers {LIBRARY_FILE}. An MIT licence from the\n\
         archive covers its header d3d12shader.h, which is not in this package. The archive\n\
         also has Microsoft terms that name no file. They are left out, because the release\n\
         notes do not list them and put {LIBRARY_FILE} under {LLVM_LICENSE}.\n\n\
         The archive has no notices for the third-party code inside {LIBRARY_FILE}. These files\n\
         are copies of the originals at the commits of that release:\n"
    );
    for ThirdPartyNotice {
        file,
        covers,
        source,
        ..
    } in third_party
    {
        note.push_str(&format!("\n{file}\n  for {covers}\n  {source}\n"));
    }
    note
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
        store(folder, &zip_bytes(entries))
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn store(folder: &Path, bytes: &[u8]) -> (PathBuf, String) {
        let path = folder.join("dxc.zip");
        fs::write(&path, bytes).unwrap();
        (path, format!("{:x}", Sha256::digest(bytes)))
    }

    /// Entry names as in Microsoft's archive, which has backslashes in them.
    const RELEASE: &[(&str, &[u8])] = &[
        (r"bin\arm64\dxcompiler.dll", b"arm64 library"),
        (r"bin\x64\dxcompiler.dll", b"x64 library"),
        (r"bin\x64\dxil.dll", b"validator"),
        (r"inc\hlsl\LICENCE.txt", b"not at the top"),
        (r"inc\hlsl\README.txt", b"readme"),
        ("LICENCE-MIT.txt", b"mit terms"),
        ("LICENSE-LLVM.txt", b"llvm terms"),
        ("LICENSE-MS.txt", b"terms that name no file"),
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
        let names: Vec<String> = RELEASE
            .iter()
            .map(|(name, _)| name.replace('\\', "/"))
            .collect();
        let with_slashes: Vec<(&str, &[u8])> = names
            .iter()
            .zip(RELEASE)
            .map(|(name, (_, content))| (name.as_str(), *content))
            .collect();
        for entries in [RELEASE, &with_slashes] {
            let (path, sha256) = archive(temp.path(), entries);
            for (arch, library) in [
                ("x86_64", b"x64 library".as_slice()),
                ("aarch64", b"arm64 library".as_slice()),
            ] {
                let dxc = DxcLibrary::load(&path, arch, &sha256).unwrap();
                assert_eq!(dxc.library, library);
                let names: Vec<&str> = dxc.notices.iter().map(|(name, _)| name.as_str()).collect();
                assert_eq!(names, ["LICENCE-MIT.txt", "LICENSE-LLVM.txt"]);
            }
            assert_eq!(
                code(DxcLibrary::load(&path, "x86", &sha256)),
                "tooling.dxc.platform_unsupported"
            );
        }
    }

    #[test]
    fn an_archive_with_the_library_twice_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let refusal = |bytes: &[u8]| {
            let (path, sha256) = store(temp.path(), bytes);
            let error = DxcLibrary::load(&path, "x86_64", &sha256).unwrap_err();
            assert_eq!(error.diagnostics[0].code, "tooling.dxc.archive_invalid");
            error.diagnostics[0].message.clone()
        };
        let mut entries = RELEASE.to_vec();
        entries.push(("bin/x64/dxcompiler.dll", b"another library"));
        let message = refusal(&zip_bytes(&entries));
        assert!(message.contains("twice"), "{message}");

        // The zip writer refuses equal names, so the second name is made equal in the bytes.
        entries.pop();
        entries.push((r"bin\x64\dxcompiler.xyz", b"another library"));
        let mut bytes = zip_bytes(&entries);
        for at in 0..bytes.len() {
            if bytes[at..].starts_with(b".xyz") {
                bytes[at..at + 4].copy_from_slice(b".dll");
            }
        }
        let message = refusal(&bytes);
        assert!(message.contains("same name"), "{message}");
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

    fn library_with(notices: &[(&str, &[u8])]) -> DxcLibrary {
        DxcLibrary {
            library: b"library".to_vec(),
            notices: notices
                .iter()
                .map(|(name, text)| ((*name).to_owned(), text.to_vec()))
                .collect(),
        }
    }

    #[test]
    fn an_empty_or_oversized_notice_in_the_archive_is_refused() {
        let limit = MAX_NOTICE_BYTES as usize;
        let large = vec![b'x'; 2 * limit];
        for (text, expected) in [
            (b" \r\n".as_slice(), "tooling.dxc.notice_invalid"),
            (&large[..limit], "ok"),
            (&large[..=limit], "tooling.dxc.notice_invalid"),
            (&large[..], "tooling.dxc.notice_invalid"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let mut entries = RELEASE.to_vec();
            entries.push(("NOTICE.txt", text));
            let (path, sha256) = archive(temp.path(), &entries);
            assert_eq!(
                code(DxcLibrary::load(&path, "x86_64", &sha256)),
                expected,
                "{} bytes",
                text.len()
            );
        }
    }

    #[test]
    fn the_library_is_not_written_without_every_notice() {
        const LICENSE: (&str, &[u8]) = (LLVM_LICENSE, b"llvm terms");
        static LARGE: [u8; MAX_NOTICE_BYTES as usize + 1] = [b'x'; MAX_NOTICE_BYTES as usize + 1];
        fn embedded(file: &'static str, text: &'static [u8]) -> ThirdPartyNotice {
            ThirdPartyNotice {
                file,
                covers: "a test",
                source: "nowhere",
                text,
            }
        }
        let good = embedded("Other.txt", b"other terms");
        let invalid_notice = "tooling.dxc.notice_invalid";
        for (dxc, third_party, expected) in [
            (library_with(&[]), good, "tooling.dxc.archive_invalid"),
            (library_with(&[(LLVM_LICENSE, b"")]), good, invalid_notice),
            (
                library_with(&[(LLVM_LICENSE, &LARGE)]),
                good,
                invalid_notice,
            ),
            (
                library_with(&[LICENSE]),
                embedded("Other.txt", b"\n"),
                invalid_notice,
            ),
            (
                library_with(&[LICENSE]),
                embedded("Other.txt", &LARGE),
                invalid_notice,
            ),
            (
                library_with(&[LICENSE]),
                embedded("license-llvm.txt", b"other terms"),
                invalid_notice,
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let result = dxc.write_with(&[third_party], temp.path(), &temp.path().join("licenses"));
            assert_eq!(code(result), expected, "{}", third_party.file);
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
        }
        let temp = tempfile::tempdir().unwrap();
        library_with(&[LICENSE])
            .write_with(&[good], temp.path(), &temp.path().join("licenses"))
            .unwrap();
        assert_eq!(
            fs::read(temp.path().join(LIBRARY_FILE)).unwrap(),
            b"library"
        );
    }

    #[test]
    fn a_package_has_the_licence_and_all_embedded_notices_with_their_sources() {
        let temp = tempfile::tempdir().unwrap();
        let (path, sha256) = archive(temp.path(), RELEASE);
        let dxc = DxcLibrary::load(&path, "x86_64", &sha256).unwrap();
        let package = temp.path().join("package");
        fs::create_dir(&package).unwrap();
        dxc.write_into(&package, &package.join("licenses")).unwrap();
        let folder = package.join("licenses").join(NOTICE_FOLDER);
        assert_eq!(fs::read(folder.join(LLVM_LICENSE)).unwrap(), b"llvm terms");
        assert!(!folder.join(UNSHIPPED_LICENSE).exists());
        let note = fs::read_to_string(folder.join(SOURCE_NOTE)).unwrap();
        assert!(!note.contains(UNSHIPPED_LICENSE), "{note}");
        for notice in THIRD_PARTY {
            assert_eq!(fs::read(folder.join(notice.file)).unwrap(), notice.text);
            assert!(
                note.contains(notice.file) && note.contains(notice.source),
                "{note}"
            );
        }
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
        for name in [
            "LICENSE-LLVM.txt",
            "LICENCE-MIT.txt",
            "ThirdPartyNotices.txt",
            "NOTICE",
        ] {
            assert!(notice_name(name), "{name}");
        }
        for name in [
            "",
            "README.md",
            "SOURCE.txt",
            "LICENSE-MS.txt",
            "license-ms.TXT",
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

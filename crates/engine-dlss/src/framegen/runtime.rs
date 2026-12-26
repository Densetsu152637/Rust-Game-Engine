//! Native plugin preflight also exercised without an installed SDK.
use crate::{Error, Result};

/// Match the pinned SDK's official NGX plugin filename.
pub(crate) const FG_RUNTIME: &str = if cfg!(windows) {
    "nvngx_dlssg.dll"
} else {
    "libnvidia-ngx-dlssg.so.310.9.16"
};

pub(crate) fn validate_runtime(directory: &std::path::Path) -> Result<()> {
    let path = directory.join(FG_RUNTIME);
    #[cfg(windows)]
    let expected = b"MZ";
    #[cfg(not(windows))]
    let expected = b"\x7fELF";
    let mut magic = [0u8; 4];
    use std::io::Read;
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Linux x86_64 and aarch64 O_NONBLOCK. A FIFO must not stall startup.
        const O_NONBLOCK: i32 = 0o4000;
        options.custom_flags(O_NONBLOCK);
    }
    let unavailable = |e: std::io::Error| {
        Error::Unavailable(format!(
            "official DLSS Frame Generation runtime missing or unreadable: {} ({e})",
            path.display()
        ))
    };
    let mut file = options.open(&path).map_err(unavailable)?;
    if !file.metadata().map_err(unavailable)?.is_file() {
        return Err(Error::InvalidInput(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    file.read_exact(&mut magic[..expected.len()])
        .map_err(unavailable)?;
    if &magic[..expected.len()] != expected {
        return Err(Error::InvalidInput(format!(
            "{} is not a native library for this platform",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_and_malformed_frame_generation_runtime() {
        let folder =
            std::env::temp_dir().join(format!("engine-dlss-fg-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("temporary directory");
        let error = validate_runtime(&folder).expect_err("missing runtime");
        assert!(matches!(&error, Error::Unavailable(m) if m.contains(FG_RUNTIME)));
        let library = folder.join(FG_RUNTIME);
        std::fs::write(&library, b"not a library").expect("test library");
        assert!(matches!(
            validate_runtime(&folder),
            Err(Error::InvalidInput(_))
        ));
        std::fs::remove_file(library).expect("remove test library");
        std::fs::remove_dir(folder).expect("remove temporary directory");
    }
    #[test]
    #[cfg(target_os = "linux")]
    fn rejects_pipe_as_runtime() {
        use std::os::fd::AsRawFd;
        let folder = std::env::temp_dir().join(format!("engine-dlss-pipe-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let library = folder.join(FG_RUNTIME);
        let (reader, mut writer) = std::io::pipe().unwrap();
        std::io::Write::write_all(&mut writer, b"\x7fELF").unwrap();
        std::os::unix::fs::symlink(format!("/proc/self/fd/{}", reader.as_raw_fd()), &library)
            .unwrap();
        let result = validate_runtime(&folder);
        std::fs::remove_file(library).unwrap();
        std::fs::remove_dir(folder).unwrap();
        assert!(matches!(result, Err(Error::InvalidInput(m)) if m.contains("regular file")));
    }
}

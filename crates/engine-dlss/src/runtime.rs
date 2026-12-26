//! Native plugin preflight also exercised without an installed SDK.
use crate::{Error, Feature, Result};

/// Match the pinned SDK's official NGX plugin filename.
pub(crate) const FG_RUNTIME: &str = if cfg!(windows) {
    "nvngx_dlssg.dll"
} else {
    "libnvidia-ngx-dlssg.so.310.9.16"
};

pub(crate) fn validate_runtimes(directory: &std::path::Path, features: &[Feature]) -> Result<()> {
    if features.contains(&Feature::FrameGeneration) {
        validate_library(&directory.join(FG_RUNTIME), Feature::FrameGeneration)?;
    }
    if features.contains(&Feature::RayReconstruction) {
        let name = if cfg!(windows) {
            "nvngx_dlssd.dll"
        } else {
            "libnvidia-ngx-dlssd.so.310.9.16"
        };
        validate_library(&directory.join(name), Feature::RayReconstruction)?;
    }
    if !features.contains(&Feature::SuperResolution) {
        return Ok(());
    }
    let name = if cfg!(windows) {
        "nvngx_dlss.dll"
    } else {
        "libnvidia-ngx-dlss.so.310.9.16"
    };
    validate_library(&directory.join(name), Feature::SuperResolution)
}

fn open_library(path: &std::path::Path) -> Result<std::fs::File> {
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
            "official DLSS runtime missing or unreadable: {} ({e})",
            path.display()
        ))
    };
    let file = options.open(path).map_err(unavailable)?;
    if !file.metadata().map_err(unavailable)?.is_file() {
        return Err(Error::InvalidInput(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    Ok(file)
}

fn validate_library(path: &std::path::Path, feature: Feature) -> Result<()> {
    use std::io::Read;
    let mut file = open_library(path)?;
    let mut magic = [0; 4];
    // Windows FG accepts the two-byte MZ signature alone. SR and RR require four bytes.
    let header_len = if cfg!(windows) && feature == Feature::FrameGeneration {
        2
    } else {
        4
    };
    file.read_exact(&mut magic[..header_len]).map_err(|e| {
        if feature == Feature::FrameGeneration {
            Error::Unavailable(format!("cannot read {}: {e}", path.display()))
        } else {
            Error::InvalidInput(format!("cannot read DLSS runtime header: {e}"))
        }
    })?;
    if (cfg!(windows) && magic[..2] != *b"MZ") || (cfg!(not(windows)) && magic != *b"\x7fELF") {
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
    #[cfg(target_os = "linux")]
    fn rejects_writerless_runtime_fifos_without_waiting() {
        use crate::Feature::{RayReconstruction, SuperResolution};
        use std::sync::mpsc;
        use std::time::Duration;

        let folder = std::env::temp_dir().join(format!("engine-dlss-fifo-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        for (feature, name) in [
            (RayReconstruction, "libnvidia-ngx-dlssd.so.310.9.16"),
            (SuperResolution, "libnvidia-ngx-dlss.so.310.9.16"),
        ] {
            let path = folder.join(name);
            let status = std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            let (sender, receiver) = mpsc::channel();
            let directory = folder.clone();
            let worker = std::thread::spawn(move || {
                let result = validate_runtimes(&directory, &[feature]);
                let _ = sender.send(result);
            });
            let result = receiver.recv_timeout(Duration::from_secs(5));
            if result.is_err() {
                // Release a regressed blocking open so the worker can exit.
                let mut pipe = std::fs::File::options()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .unwrap();
                std::io::Write::write_all(&mut pipe, b"\x7fELF").unwrap();
                let _ = receiver.recv_timeout(Duration::from_secs(1));
            } else {
                worker.join().unwrap();
            }
            std::fs::remove_file(path).unwrap();
            let error = result.expect("runtime check blocked").unwrap_err();
            assert!(matches!(error, Error::InvalidInput(m) if m.contains("regular file")));
        }
        std::fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn rejects_missing_and_malformed_frame_generation_runtime() {
        let folder =
            std::env::temp_dir().join(format!("engine-dlss-fg-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("temporary directory");
        let features = [Feature::FrameGeneration];
        let error = validate_runtimes(&folder, &features).expect_err("missing runtime");
        assert!(matches!(&error, Error::Unavailable(m) if m.contains(FG_RUNTIME)));
        let library = folder.join(FG_RUNTIME);
        std::fs::write(&library, b"not a library").expect("test library");
        assert!(matches!(
            validate_runtimes(&folder, &features),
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
        let result = validate_runtimes(&folder, &[Feature::FrameGeneration]);
        std::fs::remove_file(library).unwrap();
        std::fs::remove_dir(folder).unwrap();
        assert!(matches!(result, Err(Error::InvalidInput(m)) if m.contains("regular file")));
    }
}
